use gateway_control::store::{Tenant, operations::Journal};
use gateway_mcp::{
    catalog::{Catalog, Effect, Tool, VERSION},
    transport::{Access, Request},
};
use gateway_runtime::ports::ExecutionContext;
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

fn message(method: &str, name: Option<&str>) -> Value {
    let mut params = json!({"_meta":{"io.modelcontextprotocol/protocolVersion":VERSION,"io.modelcontextprotocol/clientCapabilities":{}}});
    if let Some(name) = name {
        params["name"] = json!(name);
        params["arguments"] = json!({"pr":7});
    }
    json!({"jsonrpc":"2.0","method":method,"id":1,"params":params})
}
fn catalog(ctx: &ExecutionContext) -> Catalog {
    let tool = |server: &str, op: &str, effect| Tool {
        server: server.into(),
        operation: op.into(),
        effect,
        version: VERSION.into(),
        destination: format!("https://{server}.invalid/mcp"),
        input: json!({"type":"object","properties":{"pr":{"type":"integer"}},"required":["pr"],"additionalProperties":false}),
    };
    Catalog::build(
        ctx.scope.clone(),
        ctx.policy_revision,
        &[
            "https://github.invalid/mcp".into(),
            "https://mirror.invalid/mcp".into(),
        ]
        .into(),
        vec![
            tool("github", "read_pr", Effect::Read),
            tool("mirror", "read_pr", Effect::Read),
            tool("github", "merge_pr", Effect::Write),
        ],
    )
    .unwrap()
}

fn identity() -> ExecutionContext {
    let mut ctx: ExecutionContext = serde_json::from_str(include_str!(
        "../../../spec/fixtures/contracts/ExecutionContext.json"
    ))
    .unwrap();
    let id = "aaaaaaaa-0000-0000-0000-000000000000".to_string();
    ctx.scope.org_id = id.clone();
    ctx.scope.project_id = id.clone();
    ctx.principal_id = id;
    ctx
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL"]
async fn discover_list_and_record_before_invocation() {
    let journal = Journal(
        PgPool::connect(&std::env::var("CELESTIA_TEST_URL").unwrap())
            .await
            .unwrap(),
    );
    let ctx = identity();
    let scope = Tenant {
        org: ctx.scope.org_id.parse().unwrap(),
        project: ctx.scope.project_id.parse().unwrap(),
    };
    let tools = catalog(&ctx);
    let name = "github__read_pr";
    let access = Access {
        context: &ctx,
        tools: &[name.into()].into(),
    };
    for method in ["server/discover", "tools/list"] {
        let result = tools
            .query(
                &access,
                &Request {
                    method,
                    name: None,
                    message: &message(method, None),
                },
            )
            .unwrap();
        assert_eq!(result["result"]["ttlMs"], 0);
        assert_eq!(result["result"]["cacheScope"], "private");
        if method == "tools/list" {
            let entries = result["result"]["tools"].as_array().unwrap();
            assert_eq!(entries.len(), 1);
            assert_eq!(entries[0]["name"], name);
        }
    }
    let id = Uuid::new_v4();
    let req = Request {
        method: "tools/call",
        name: Some(name),
        message: &message("tools/call", Some(name)),
    };
    let response = tools
        .invoke(&access, &req, &id.to_string(), &journal, |tool, args| {
            assert_eq!(tool.server, "github");
            assert_eq!(args["pr"], 7);
            let pool = &journal.0;
            async move {
                let mut tx = scope.begin(pool).await.unwrap();
                let state: String = sqlx::query_scalar(
                    "SELECT outcome FROM celestia.operations WHERE operation_id=$1",
                )
                .bind(id)
                .fetch_one(&mut *tx)
                .await
                .unwrap();
                assert_eq!(state, "dispatched");
                tx.commit().await.unwrap();
                Ok("synthetic".into())
            }
        })
        .await
        .unwrap();
    assert_eq!(response["result"]["content"][0]["text"], "synthetic");
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL"]
async fn e05_e06_e12_reauthorize_and_never_retry_uncertain_writes() {
    use gateway_mcp::transport::Error;
    let journal = Journal(
        PgPool::connect(&std::env::var("CELESTIA_TEST_URL").unwrap())
            .await
            .unwrap(),
    );
    let ctx = identity();
    let tools = catalog(&ctx);
    let full = Access {
        context: &ctx,
        tools: &[
            "github__read_pr".into(),
            "mirror__read_pr".into(),
            "github__merge_pr".into(),
        ]
        .into(),
    };
    let denied = Access {
        context: &ctx,
        tools: &Default::default(),
    };
    let list = message("tools/list", None);
    let req = Request {
        method: "tools/list",
        name: None,
        message: &list,
    };
    assert_eq!(
        tools.query(&full, &req).unwrap()["result"]["tools"]
            .as_array()
            .unwrap()
            .len(),
        3
    );
    assert_eq!(
        tools.query(&denied, &req).unwrap()["result"]["tools"],
        json!([])
    );
    let mut other = ctx.clone();
    other.scope.org_id = "other".into();
    assert_eq!(
        tools.query(
            &Access {
                context: &other,
                tools: full.tools
            },
            &req
        ),
        Err(Error::Denied)
    );
    for server in ["github", "mirror"] {
        let name = format!("{server}__read_pr");
        let msg = message("tools/call", Some(&name));
        let req = Request {
            method: "tools/call",
            name: Some(&name),
            message: &msg,
        };
        tools
            .invoke(
                &full,
                &req,
                &Uuid::new_v4().to_string(),
                &journal,
                |tool, _| {
                    assert_eq!(tool.server, server);
                    async { Ok("read".into()) }
                },
            )
            .await
            .unwrap();
    }
    let name = "github__merge_pr";
    let mut msg = message("tools/call", Some(name));
    let id = Uuid::new_v4().to_string();
    let mut calls = 0;
    let mut invoke = |_: &Tool, _: &Value| {
        calls += 1;
        async { Err(Error::Unavailable) }
    };
    let req = Request {
        method: "tools/call",
        name: Some(name),
        message: &msg,
    };
    assert_eq!(
        tools
            .invoke(&denied, &req, &id, &journal, &mut invoke)
            .await,
        Err(Error::Denied)
    );
    assert_eq!(
        tools
            .invoke(
                &full,
                &Request {
                    name: Some("github__read_pr"),
                    ..req
                },
                &id,
                &journal,
                &mut invoke
            )
            .await,
        Err(Error::Invalid)
    );
    for _ in 0..2 {
        assert_eq!(
            tools.invoke(&full, &req, &id, &journal, &mut invoke).await,
            Err(Error::Unknown)
        );
    }
    msg["params"]["arguments"]["pr"] = json!(8);
    let req = Request {
        method: "tools/call",
        name: Some(name),
        message: &msg,
    };
    assert_eq!(
        tools.invoke(&full, &req, &id, &journal, &mut invoke).await,
        Err(Error::Conflict)
    );
    msg["params"]["_meta"]["io.modelcontextprotocol/protocolVersion"] = json!("2025-11-25");
    let req = Request {
        method: "tools/call",
        name: Some(name),
        message: &msg,
    };
    assert_eq!(
        tools.invoke(&full, &req, &id, &journal, &mut invoke).await,
        Err(Error::Version)
    );
    assert_eq!(calls, 1);
}
