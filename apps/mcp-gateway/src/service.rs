//! Streamable HTTP subset over the registered MCP node.
use axum::{
    Json, Router,
    extract::State,
    http::{HeaderMap, StatusCode as Code},
    routing::post,
};
use gateway_mcp::{
    catalog::{Catalog, Effect, Tool, VERSION},
    transport::{Access, Error, Request},
};
use gateway_runtime::cluster::Shared;
use serde_json::{Value, json};
const NAME: &str = "github__read_pr";
pub fn routes() -> Router<Shared> {
    Router::new().route("/mcp/github", post(handle))
}
async fn handle(
    State(s): State<Shared>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Result<Json<Value>, Code> {
    let ctx = s
        .authorize_input(&headers, "tool", NAME, &body["params"]["arguments"])
        .await?;
    let destination = "https://github.invalid/mcp".to_owned();
    let tools=Catalog::build(ctx.scope.clone(),ctx.policy_revision,&[destination.clone()].into(),vec![Tool{
 server:"github".into(),operation:"read_pr".into(),version:VERSION.into(),effect:Effect::Read,destination,
 input:json!({"type":"object","properties":{"pr":{"type":"integer"}},"required":["pr"],"additionalProperties":false})
 }]).map_err(|_|Code::SERVICE_UNAVAILABLE)?;
    let req = Request {
        method: body["method"].as_str().ok_or(Code::BAD_REQUEST)?,
        name: body["params"]["name"].as_str(),
        message: &body,
    };
    let access = Access {
        context: &ctx,
        tools: &[NAME.into()].into(),
    };
    let result = if req.method == "tools/call" {
        tools
            .invoke(&access, &req, &ctx.request_id, &s.client, |_, _| async {
                Ok("Synthetic PR changes documentation".into())
            })
            .await
    } else {
        tools.query(&access, &req)
    };
    match result {
        Ok(reply) => Ok(Json(reply)),
        Err(Error::Denied) => Err(Code::FORBIDDEN),
        Err(Error::Invalid | Error::Version) => Ok(Json(
            json!({"jsonrpc":"2.0","id":body["id"],"error":{"code":-32602,"message":"Unsupported protocol or invalid parameters"}}),
        )),
        Err(_) => Err(Code::SERVICE_UNAVAILABLE),
    }
}
