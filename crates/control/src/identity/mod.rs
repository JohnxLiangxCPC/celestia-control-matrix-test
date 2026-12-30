pub mod keys;
pub mod roles;

/// Keep the attribution needed for an audit without copying any input or match.
pub async fn blocked(
    pool: &sqlx::PgPool,
    ctx: &gateway_contracts::ExecutionContext,
    rule: gateway_runtime::input::Rule,
) -> Result<(), sqlx::Error> {
    let parse = |id: &str| {
        id.parse::<uuid::Uuid>()
            .map_err(|_| sqlx::Error::Protocol("invalid identity".into()))
    };
    let scope = crate::store::Tenant {
        org: parse(&ctx.scope.org_id)?,
        project: parse(&ctx.scope.project_id)?,
    };
    let mut tx = scope.begin(pool).await?;
    sqlx::query(
        "INSERT INTO celestia.audit_events(org_id,project_id,actor,action,resource,changes)
        VALUES($1,$2,$3,'input.blocked',$4,jsonb_build_object('rule',$5::jsonb))",
    )
    .bind(scope.org)
    .bind(scope.project)
    .bind(parse(&ctx.principal_id)?)
    .bind(parse(&ctx.request_id)?)
    .bind(serde_json::json!(rule).to_string())
    .execute(&mut *tx)
    .await?;
    tx.commit().await
}
