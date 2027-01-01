use gateway_control::{
    approvals::Approval,
    identity::roles::{self, Role},
    store::Tenant,
};
use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;

const A: &str = "aaaaaaaa-0000-0000-0000-000000000000";
async fn setup() -> (PgPool, Tenant) {
    let pool = PgPool::connect(&std::env::var("CELESTIA_TEST_URL").unwrap())
        .await
        .unwrap();
    let org = Uuid::parse_str(A).unwrap();
    (pool, Tenant { org, project: org })
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL"]
async fn approved_action_can_commit_only_once() {
    let (pool, scope) = setup().await;
    let (actor, role) = roles::lookup(&pool, scope, "developer")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(role, Role::Owner);
    let mut tx = scope.begin(&pool).await.unwrap();
    let approval = Approval {
        principal: actor,
        action: "revision.publish",
        arguments: &json!({"rev":1}),
    };
    let id = approval
        .grant(&mut tx, scope, actor, 60)
        .await
        .unwrap()
        .unwrap();
    assert!(approval.consume(&mut tx, id).await.unwrap());
    assert!(!approval.consume(&mut tx, id).await.unwrap());
    tx.commit().await.unwrap();
}

use axum::{
    Router,
    body::{Body, to_bytes},
    http::Request,
};
use gateway_control::{
    admin::{self, Management},
    config::publish::Registry,
    identity::roles::IdentityProvider,
};
use jsonwebtoken::{Algorithm, DecodingKey, EncodingKey, Header, encode};
use serde_json::Value;
use std::sync::Arc;
use tower::ServiceExt;

struct Client {
    router: Router,
    secret: [u8; 32],
    principal: &'static str,
}
impl Client {
    async fn new() -> Self {
        let (pool, tenant) = setup().await;
        let mut secret = [0; 32];
        getrandom::fill(&mut secret).unwrap();
        let idp = IdentityProvider::new(
            "https://id.invalid",
            "celestia",
            DecodingKey::from_secret(&secret).unwrap(),
            Algorithm::HS256,
        );
        let registry = Registry {
            tenant,
            pool,
            inventory: Default::default(),
        };
        let router = admin::routes(Arc::new(Management { idp, registry }));
        Self {
            router,
            secret,
            principal: "developer",
        }
    }
    async fn call(
        &self,
        verb: &str,
        path: &str,
        input: Value,
        version: Option<i64>,
        status: u16,
    ) -> Value {
        let now = jsonwebtoken::get_current_timestamp();
        let claims = json!({"iss":"https://id.invalid","aud":"celestia","sub":self.principal,"iat":now,"exp":now+120,"role":"owner"});
        let token = encode(
            &Header::default(),
            &claims,
            &EncodingKey::from_secret(&self.secret).unwrap(),
        )
        .unwrap();
        let suffix = if let Some(tail) = path.strip_prefix("org/") {
            tail.into()
        } else {
            format!("projects/{A}/{path}")
        };
        let mut builder = Request::builder()
            .method(verb)
            .uri(format!("/admin/v1/orgs/{A}/{suffix}"))
            .header("authorization", format!("Bearer {token}"))
            .header(
                "idempotency-key",
                input["test_id"].as_str().unwrap_or("admin-test"),
            );
        if let Some(version) = version {
            builder = builder.header("if-match", format!("\"{version}\""));
        }
        let response = self
            .router
            .clone()
            .oneshot(builder.body(Body::from(input.to_string())).unwrap())
            .await
            .unwrap();
        if status == 0 {
            return json!(response.status().as_u16());
        }
        assert_eq!(response.status(), status, "{verb} {path}");
        let bytes = to_bytes(response.into_body(), 1_048_576).await.unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL"]
async fn management_round_trip() {
    let client = Client::new().await;
    let session = client.call("GET", "session", Value::Null, None, 200).await;
    assert_eq!(session["role"], "Owner");
    assert!(
        session["permissions"]
            .as_array()
            .unwrap()
            .contains(&json!("Publish"))
    );
    let saved = client
        .call(
            "POST",
            "models",
            json!({"name":"weather","settings":{"model":"weather"},"reason":"testing"}),
            None,
            200,
        )
        .await;
    let path = format!("models/{}", saved["id"].as_str().unwrap());
    let edit =
        json!({"settings":{"model":"weather"},"enabled":false,"reason":"testing","confirm":true});
    client.call("PATCH", &path, edit.clone(), None, 412).await;
    client
        .call("PATCH", &path, edit.clone(), Some(1), 200)
        .await;
    client.call("PATCH", &path, edit, Some(1), 412).await;
    let list = client
        .call("GET", "models?limit=1", Value::Null, None, 200)
        .await;
    assert_eq!(list["data"][0]["enabled"], false);
    let new = json!({"principal":A,"permissions":["model:review"],"expires_ms":(jsonwebtoken::get_current_timestamp()+60)*1000,"confirm":true,"reason":"testing"});
    let created = client.call("POST", "keys", new.clone(), None, 200).await;
    assert!(created["key"].is_string());
    let replay = client.call("POST", "keys", new, None, 200).await;
    assert!(replay["key"].is_null());
    let keylist = client.call("GET", "keys", Value::Null, None, 200).await;
    assert!(!keylist.to_string().contains("verifier"));
    let key = keylist["data"]
        .as_array()
        .unwrap()
        .iter()
        .find(|k| k["id"] == created["id"])
        .unwrap();
    assert!(key["server_time"].as_str().unwrap() < key["expires_at"].as_str().unwrap());

    assert!(
        !keylist
            .to_string()
            .contains(created["key"].as_str().unwrap())
    );
    let revoke = format!("keys/{}/revoke", created["id"].as_str().unwrap());
    client
        .call(
            "POST",
            &revoke,
            json!({"reason":created["key"],"confirm":true}),
            Some(1),
            422,
        )
        .await;
    client
        .call(
            "POST",
            &revoke,
            json!({"reason":"test","confirm":true}),
            Some(1),
            200,
        )
        .await;
    let history = client.call("GET", "audit", Value::Null, None, 200).await;
    assert!(
        !history
            .to_string()
            .contains(created["key"].as_str().unwrap())
    );
    assert!(
        history["data"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["action"] == "key.revoke"
                && r["reason"] == "test"
                && r["resource"] == created["id"]
                && r["changes"]["revoked"] == true)
    );
    for path in [
        "org/members",
        "org/projects",
        "audit",
        "usage",
        "tasks",
        "current",
        "balances",
        "traces",
        "traces/test",
        "revisions",
    ] {
        client.call("GET", path, Value::Null, None, 200).await;
    }
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL"]
async fn privilege_escalation_denied() {
    let mut client = Client::new().await;
    for role in ["auditor", "developer", "admin"] {
        client.principal = "developer"; // owner subject in the seed
        let subject = match role {
            "admin" => "admin-test",
            "developer" => "developer-test",
            _ => "auditor-test",
        };
        client
            .call(
                "POST",
                "org/members",
                json!({"reason":"test","confirm":true,"subject":subject,"role":role}),
                None,
                200,
            )
            .await;
        client.principal = subject;
        client
            .call(
                "POST",
                "org/members",
                json!({"reason":"test","role":"admin","subject":"extra","confirm":true}),
                None,
                403,
            )
            .await;
        client
            .call(
                "POST",
                "revisions/1/rollback",
                json!({"reason":"test","confirm":true}),
                Some(1),
                403,
            )
            .await;
        client
            .call(
                "POST",
                "budgets",
                json!({"name":"limit","settings":{"limit":"1000"},"reason":"test","confirm":true}),
                None,
                403,
            )
            .await;
        client
            .call(
                "GET",
                "keys",
                Value::Null,
                None,
                if role == "admin" { 200 } else { 403 },
            )
            .await;
    }
    client.principal = "unassigned";
    client.call("GET", "keys", Value::Null, None, 403).await;
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL"]
async fn expired_tampered_and_concurrent_approvals() {
    let (pool, scope) = setup().await;
    let actor = scope.org;
    let approval = Approval {
        principal: actor,
        action: "sensitive",
        arguments: &json!({"id":"x"}),
    };
    let mut tx = scope.begin(&pool).await.unwrap();
    let expired:Uuid=sqlx::query_scalar("INSERT INTO celestia.approvals
        (org_id,project_id,principal,approver,action,input_digest,expires_at)
        VALUES ($1,$2,$1,$1,'sensitive',sha256(convert_to($3,'UTF8')),now()-interval '1 second') RETURNING id")
        .bind(scope.org).bind(scope.project).bind(approval.arguments.to_string()).fetch_one(&mut *tx).await.unwrap();
    assert!(!approval.consume(&mut tx, expired).await.unwrap());
    let receipt = approval
        .grant(&mut tx, scope, actor, 60)
        .await
        .unwrap()
        .unwrap();
    let tampered = Approval {
        arguments: &json!({"id":"y"}),
        ..approval
    };
    assert!(!tampered.consume(&mut tx, receipt).await.unwrap());
    tx.commit().await.unwrap();
    let mut jobs = tokio::task::JoinSet::new();
    for _ in 0..20 {
        let pool = pool.clone();
        jobs.spawn(async move {
            let mut tx = scope.begin(&pool).await.unwrap();
            let approval = Approval {
                principal: actor,
                action: "sensitive",
                arguments: &json!({"id":"x"}),
            };
            let ok = approval.consume(&mut tx, receipt).await.unwrap();
            tx.commit().await.unwrap();
            ok
        });
    }
    let mut successes = 0;
    while let Some(result) = jobs.join_next().await {
        if result.unwrap() {
            successes += 1;
        }
    }
    assert_eq!(successes, 1);
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL after the accounting fixtures"]
async fn review_pending() {
    use gateway_control::quota::{Ledger, reserve::Hold};
    use gateway_runtime::ports::TokenUsage;
    let (pool, scope) = setup().await;
    let ledger = Ledger {
        pool: pool.clone(),
        tenant: scope,
    };
    let client = Client::new().await;
    let mut ids = vec![];
    for _ in 0..2 {
        let hold = Hold {
            request: Uuid::new_v4(),
            attempt: Uuid::new_v4(),
            key: None,
            task: None,
            rate: "text-v1".into(),
            estimate: "0.01".parse().unwrap(),
        };
        let id = ledger.reserve(&hold, 1_769_903_999).await.unwrap();
        assert!(ledger.dispatch(id).await.unwrap());
        ledger.uncertain(id).await.unwrap();
        ids.push(id);
    }
    let assigned = ids[0];
    let path = format!("reconciliations/{assigned}");
    let edit = json!({"reason":"investigate","confirm":true,"assignee":A,"next_action":"verify_usage","due_in_minutes":60});
    client.call("PATCH", &path, edit.clone(), None, 412).await;
    let mut illegal = edit.clone();
    illegal["state"] = json!("released");
    client.call("PATCH", &path, illegal, Some(0), 422).await;
    let (left, right) = tokio::join!(
        client.call("PATCH", &path, edit.clone(), Some(0), 0),
        client.call("PATCH", &path, edit.clone(), Some(0), 0)
    );
    assert!((left == 200 && right == 412) || (left == 412 && right == 200));
    let mut tx = scope.begin(&pool).await.unwrap();
    let counts:(i64,i64,i64)=sqlx::query_as(
        "SELECT (SELECT count(*) FROM celestia.audit_events WHERE resource=$1 AND action='reconciliation.assign'),
          (SELECT count(*) FROM celestia.outbox WHERE kind='reconciliation.assigned' AND payload->>'reservation_id'=$1::uuid::text),
          (SELECT count(*) FROM celestia.ledger_entries WHERE reservation_id=$1)")
        .bind(assigned).fetch_one(&mut *tx).await.unwrap();
    assert_eq!(counts, (1, 1, 0));
    sqlx::query("UPDATE celestia.reconciliation_reviews SET due_at=now()-interval '1 minute' WHERE reservation_id=$1").bind(assigned).execute(&mut *tx).await.unwrap();
    tx.commit().await.unwrap();
    let other = Uuid::parse_str("bbbbbbbb-0000-0000-0000-000000000000").unwrap();
    let mut foreign = Tenant {
        org: other,
        project: other,
    }
    .begin(&pool)
    .await
    .unwrap();
    let hidden: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM celestia.reconciliation_reviews WHERE reservation_id=$1",
    )
    .bind(assigned)
    .fetch_one(&mut *foreign)
    .await
    .unwrap();
    assert_eq!(hidden, 0);
    foreign.commit().await.unwrap();
    let mine = client
        .call("GET", "reconciliations?filter=mine", Value::Null, None, 200)
        .await;
    assert!(
        mine["data"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["id"] == json!(assigned) && r["overdue"] == true && r["version"] == 1)
    );
    let page = client
        .call("GET", "reconciliations?limit=1", Value::Null, None, 200)
        .await;
    let second = client
        .call(
            "GET",
            &format!(
                "reconciliations?limit=1&after={}",
                page["next"].as_str().unwrap()
            ),
            Value::Null,
            None,
            200,
        )
        .await;
    assert_ne!(page["data"][0]["id"], second["data"][0]["id"]);
    let mut auditor = Client::new().await;
    client.call("POST","org/members",json!({"confirm":true,"subject":"reconciliation-auditor","role":"auditor","reason":"review"}),None,200).await;
    auditor.principal = "reconciliation-auditor";
    auditor
        .call(
            "GET",
            "reconciliations?filter=overdue",
            Value::Null,
            None,
            200,
        )
        .await;
    auditor
        .call("PATCH", &path, edit.clone(), Some(1), 403)
        .await;
    let mut unassignable = edit.clone();
    unassignable["assignee"] = json!(other);
    client
        .call("PATCH", &path, unassignable, Some(1), 422)
        .await;
    let saved = client
        .call("PATCH", &path, edit.clone(), Some(1), 200)
        .await;
    assert_eq!(saved["version"], 2);
    for id in ids {
        ledger
            .settle(
                id,
                Uuid::new_v4(),
                &TokenUsage {
                    input_uncached: 1,
                    input_cached: 0,
                    output: 1,
                },
            )
            .await
            .unwrap();
    }
    ledger
        .adjust(
            assigned,
            Uuid::new_v4(),
            scope.org,
            "-0.000001".parse().unwrap(),
            "correct one token",
        )
        .await
        .unwrap();
    let mut cursor = 0;
    let mut found = 0;
    loop {
        let page = auditor
            .call(
                "GET",
                &format!("usage?limit=50&cursor={cursor}"),
                Value::Null,
                None,
                200,
            )
            .await;
        for row in page["data"].as_array().unwrap() {
            if row["id"] == json!(assigned) {
                assert_eq!(row["provider"], "local");
                assert_eq!(row["model"], "mock-text");
                assert_eq!(row["posted"], "0.000009000000");
                assert!(row.get("key_prefix").unwrap().is_null());
                found += 1;
            }
        }
        let Some(next) = page["next_cursor"].as_i64() else {
            break;
        };
        cursor = next;
    }
    assert_eq!(found, 1);
    client.call("PATCH", &path, edit, Some(2), 404).await;
    let after = client
        .call("GET", "reconciliations?filter=mine", Value::Null, None, 200)
        .await;
    assert!(
        !after["data"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["id"] == json!(assigned))
    );
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL"]
async fn budget_warnings() {
    use gateway_control::quota::{Ledger, reserve::Hold};
    let (pool, tenant) = setup().await;
    let ledger = Ledger {
        pool: pool.clone(),
        tenant,
    };
    let client = Client::new().await;
    let list = "balances?since=1767225600&until=1772323200";
    let before = client.call("GET", list, Value::Null, None, 200).await;
    let windows = before["data"].as_array().unwrap();
    assert_eq!(windows.len(), 2);
    for window in windows {
        assert_eq!(window["thresholds"], json!([80, 95]));
        let path = format!("balances/{}/warnings", window["id"].as_str().unwrap());
        let config = json!({"thresholds":[30,10],"confirm":true,"reason":"test alerts"});
        client
            .call(
                "PATCH",
                &path,
                json!({"thresholds":[10,10],"confirm":true,"reason":"duplicate"}),
                Some(1),
                422,
            )
            .await;
        client
            .call("PATCH", &path, config.clone(), Some(1), 200)
            .await;
        client.call("PATCH", &path, config, Some(1), 412).await;
    }
    for (rate, at) in [("text-v1", 1769903999), ("text-v2", 1769904000)] {
        for _ in 0..2 {
            let hold = Hold {
                request: Uuid::new_v4(),
                attempt: Uuid::new_v4(),
                key: None,
                task: None,
                rate: rate.into(),
                estimate: "0.12".parse().unwrap(),
            };
            let id = ledger.reserve(&hold, at).await.unwrap();
            ledger.release(id).await.unwrap();
        }
    }
    let after = client.call("GET", list, Value::Null, None, 200).await;
    for (initial, latest) in windows.iter().zip(after["data"].as_array().unwrap()) {
        assert_eq!(latest["crossed"], json!([10]));
        assert_eq!(latest["available"], initial["available"]);
    }
    let mut tx = tenant.begin(&pool).await.unwrap();
    let count:i64=sqlx::query_scalar("SELECT count(*) FROM celestia.outbox WHERE kind='budget.threshold' AND payload->>'threshold'='10'").fetch_one(&mut *tx).await.unwrap();
    assert_eq!(count, 2);
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL"]
async fn webhook_replay() {
    let (pool, tenant) = setup().await;
    let mut tx = tenant.begin(&pool).await.unwrap();
    let event = Uuid::new_v4();
    let delivery:Uuid=sqlx::query_scalar("WITH created AS (
        INSERT INTO celestia.outbox(org_id,project_id,event_id,kind,payload) VALUES($1,$2,$3,'usage.conflict','{}')
        RETURNING org_id,project_id,event_id)
        INSERT INTO celestia.webhook_deliveries(org_id,project_id,event_id,sink,state,attempts,last_result)
        SELECT org_id,project_id,event_id,$4,'failed',5,'http_503' FROM created RETURNING id")
        .bind(tenant.org).bind(tenant.project).bind(event).bind(Uuid::new_v4()).fetch_one(&mut *tx).await.unwrap();
    tx.commit().await.unwrap();
    let client = Client::new().await;
    let route = format!("deliveries/{delivery}/replay");
    let change = json!({"confirm":true,"reason":"Receiver restored"});
    let reply = client
        .call("POST", &route, change.clone(), Some(1), 200)
        .await;
    assert_eq!(reply["event_id"], json!(event));
    client.call("POST", &route, change, Some(1), 412).await;
    let list = client
        .call("GET", "deliveries", Value::Null, None, 200)
        .await;
    assert!(
        list["data"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v["event_id"] == json!(event) && v["state"] == "queued")
    );
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL"]
async fn owner_project_directory() {
    let mut client = Client::new().await;
    let body = json!({"name":"directory-test","reason":"test"});
    client.call("POST", "org/projects", body, None, 422).await;
    let created = client
        .call(
            "POST",
            "org/projects",
            json!({"name":"directory-test","reason":"test","confirm":true}),
            None,
            200,
        )
        .await;
    let rows = client
        .call("GET", "org/projects", Value::Null, None, 200)
        .await;
    assert!(
        rows["data"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["id"] == created["id"])
    );
    client
        .call(
            "POST",
            "org/members",
            json!({"confirm":true,"subject":"directory-reader","role":"developer","reason":"test"}),
            None,
            200,
        )
        .await;
    client.principal = "directory-reader";
    let rows = client
        .call("GET", "org/projects", Value::Null, None, 200)
        .await;
    assert_eq!(rows["data"].as_array().unwrap().len(), 1);
    assert_eq!(rows["data"][0]["id"], A);
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL"]
async fn project_team_members() {
    let mut c = Client::new().await;
    let mut body =
        json!({"name":"platform","reason":"test","confirm":true,"members":[Uuid::new_v4()]});
    c.call("POST", "teams", body.clone(), None, 422).await;
    body["members"] = json!([A]);
    let created = c.call("POST", "teams", body.clone(), None, 200).await;
    let path = format!("teams/{}", created["id"].as_str().unwrap());
    let list = c.call("GET", "teams", Value::Null, None, 200).await;
    assert_eq!(list["data"][0]["members"], json!([A]));
    body["members"] = json!([]);
    c.call("PATCH", &path, body.clone(), Some(1), 200).await;
    c.call("PATCH", &path, body.clone(), Some(1), 412).await;
    c.call(
        "POST",
        "org/members",
        json!({"confirm":true,"subject":"team-reader","role":"developer","reason":"test"}),
        None,
        200,
    )
    .await;
    c.principal = "team-reader";
    c.call("GET", "teams", Value::Null, None, 403).await;
    c.call("PATCH", &path, body, Some(2), 403).await;
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL"]
async fn virtual_key_limits_survive_rotation() {
    use gateway_control::quota::{Error, Ledger, reserve::Hold};
    let client = Client::new().await;
    let (pool, tenant) = setup().await;
    let ledger = Ledger { pool, tenant };
    let now = jsonwebtoken::get_current_timestamp() as i64;
    let mut body = json!({"test_id":"key-controls","principal":A,"permissions":["model:review"],"expires_ms":(now+600)*1000,
        "limits":{"budget":"0.5","currency":"XTS","rpm":1,"tpm":20},"reason":"limits","confirm":true});
    let first = client.call("POST", "keys", body.clone(), None, 200).await;
    let key = first["id"].as_str().unwrap();
    let path = format!("keys/{key}/pause");
    let pause = json!({"reason":"test","confirm":true,"paused":true});
    client
        .call("POST", &path, pause.clone(), Some(1), 200)
        .await;
    client.call("POST", &path, pause, Some(1), 412).await;
    let hold = |k: &str| Hold {
        request: Uuid::new_v4(),
        attempt: Uuid::new_v4(),
        key: Some(k.parse().unwrap()),
        task: None,
        rate: "limited-v1".into(),
        estimate: "0.3".parse().unwrap(),
    };
    assert!(matches!(
        ledger.reserve_model(&hold(key), now, 20).await,
        Err(Error::Exhausted)
    ));
    client
        .call(
            "POST",
            &path,
            json!({"reason":"test","confirm":true,"paused":false}),
            Some(2),
            200,
        )
        .await;
    assert!(matches!(
        ledger.reserve_model(&hold(key), now, 21).await,
        Err(Error::RateLimited)
    ));
    let reservation = ledger.reserve_model(&hold(key), now, 20).await.unwrap();
    body.as_object_mut().unwrap().remove("limits");
    body["grace_ms"] = json!(0);
    let second = client
        .call("POST", &format!("keys/{key}/rotate"), body, Some(3), 200)
        .await;
    let new_key = second["id"].as_str().unwrap();
    assert!(matches!(
        ledger.reserve_model(&hold(new_key), now, 1).await,
        Err(Error::RateLimited)
    ));
    assert!(matches!(
        ledger.reserve_model(&hold(new_key), now + 60, 1).await,
        Err(Error::Exhausted)
    ));
    ledger.release(reservation).await.unwrap();
    let id = ledger
        .reserve_model(&hold(new_key), now + 60, 1)
        .await
        .unwrap();
    ledger.release(id).await.unwrap();
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL"]
async fn personal_replacement_cannot_expand_access() {
    let mut c = Client::new().await;
    let member = c
        .call(
            "POST",
            "org/members",
            json!({"confirm":true,"subject":"personal-reader","role":"developer","reason":"test"}),
            None,
            200,
        )
        .await;
    let mut request = json!({"test_id":"personal","principal":member["id"],"permissions":["model:review"],"expires_ms":(jsonwebtoken::get_current_timestamp()+600)*1000,"confirm":true,"reason":"testing"});
    let key = c.call("POST", "keys", request.clone(), None, 200).await;
    let id = key["id"].as_str().unwrap();
    c.principal = "personal-reader";
    c.call("GET", "keys", Value::Null, None, 403).await;
    c.call("POST", "keys", request.clone(), None, 403).await;
    c.call("GET", "inventory", Value::Null, None, 403).await;
    c.call("GET", "provider-access", Value::Null, None, 403)
        .await;
    let list = c.call("GET", "my-keys", Value::Null, None, 200).await;
    assert_eq!(list["data"].as_array().unwrap().len(), 1);
    assert_eq!(list["data"][0]["id"], id);
    assert!(!list.to_string().contains(key["key"].as_str().unwrap()));
    let models = c.call("GET", "my-models", Value::Null, None, 200).await;
    assert_eq!(models["data"], json!([]));
    let path = format!("keys/{id}/rotate");
    request["grace_ms"] = json!(0);
    let mut bad = request.clone();
    bad["principal"] = json!(A);
    c.call("POST", &path, bad, Some(1), 403).await;
    let mut bad = request.clone();
    bad["expires_ms"] = json!(request["expires_ms"].as_i64().unwrap() + 60000);
    c.call("POST", &path, bad, Some(1), 409).await;
    let new = c.call("POST", &path, request, Some(1), 200).await;
    assert!(new["key"].is_string());
    c.call(
        "POST",
        &format!("keys/{}/revoke", new["id"].as_str().unwrap()),
        json!({"reason":"test","confirm":true}),
        Some(1),
        200,
    )
    .await;
}
