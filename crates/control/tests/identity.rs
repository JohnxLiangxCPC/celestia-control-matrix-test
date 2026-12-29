//! Run via bash tests/db/run.sh against a disposable cluster.
use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Request, StatusCode},
};
use gateway_control::{
    identity::keys::{Failure, Issue, KeyService},
    internal,
    store::Tenant,
};
use gateway_runtime::ports::Clock;
use serde_json::{Value, json};
use sqlx::postgres::PgPoolOptions;
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};
use tower::ServiceExt;
use uuid::Uuid;

struct FakeClock(AtomicU64);
impl Clock for FakeClock {
    fn now_ms(&self) -> u64 {
        self.0.load(Ordering::SeqCst)
    }
}

async fn service() -> Arc<KeyService<FakeClock>> {
    let pool = PgPoolOptions::new()
        .max_connections(1)
        .connect(&std::env::var("CELESTIA_TEST_URL").unwrap())
        .await
        .unwrap();
    Arc::new(KeyService {
        pool,
        clock: FakeClock(AtomicU64::new(1000)),
    })
}

fn tenant(id: &str) -> Tenant {
    let org = Uuid::parse_str(id).unwrap();
    Tenant { org, project: org }
}
const A: &str = "aaaaaaaa-0000-0000-0000-000000000000";
const B: &str = "bbbbbbbb-0000-0000-0000-000000000000";

fn request(scope: Tenant, idem: &str) -> Issue {
    Issue {
        principal: scope.org,
        permissions: vec!["model:review".into()],
        expires_ms: 10000,
        idempotency_key: idem.into(),
        rotate: None,
    }
}

async fn probe(router: &Router, key: &str, status: StatusCode) -> Value {
    let req = Request::post("/internal/v1/authorize")
        .header("content-type", "application/json")
        .header("x-org-id", B)
        .body(Body::from(
            json!({"credentials":key,"action":"model","resource":"review"}).to_string(),
        ))
        .unwrap();
    let response = router.clone().oneshot(req).await.unwrap();
    assert_eq!(response.status(), status);
    let bytes = to_bytes(response.into_body(), 8192).await.unwrap();
    assert!(!String::from_utf8_lossy(&bytes).contains(key));
    if status == StatusCode::OK {
        serde_json::from_slice(&bytes).unwrap()
    } else {
        Value::Null
    }
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL"]
async fn key_lifecycle() {
    let svc = service().await;
    let router = internal::routes(svc.clone());
    let a = tenant(A);
    assert!(matches!(
        svc.issue(tenant(B), a.org, request(tenant(B), "1")).await,
        Err(Failure::Forbidden)
    ));
    let issued = svc.issue(a, a.org, request(a, "1")).await.unwrap();
    let key = issued.plaintext.unwrap();
    let replay = svc.issue(a, a.org, request(a, "1")).await.unwrap();
    assert!(replay.plaintext.is_none());
    assert_eq!(replay.id, issued.id);
    let mut changed = request(a, "1");
    changed.expires_ms += 1;
    assert!(matches!(
        svc.issue(a, a.org, changed).await,
        Err(Failure::Conflict)
    ));
    assert_eq!(probe(&router, &key, StatusCode::OK).await["org_id"], A);
    probe(&router, "unknown", StatusCode::UNAUTHORIZED).await;
    probe(
        &router,
        &format!("{}z", &key[..key.len() - 1]),
        StatusCode::UNAUTHORIZED,
    )
    .await;
    assert_eq!(
        svc.authorize(&key, "tool", "merge").await.unwrap_err(),
        Failure::Forbidden
    );
    let mut rotate = request(a, "2");
    rotate.rotate = Some((issued.id, 500));
    let new = svc.issue(a, a.org, rotate).await.unwrap();
    let replacement = new.plaintext.unwrap();
    svc.clock.0.store(1499, Ordering::SeqCst);
    probe(&router, &key, StatusCode::OK).await;
    svc.clock.0.store(1500, Ordering::SeqCst);
    probe(&router, &key, StatusCode::UNAUTHORIZED).await;
    probe(&router, &replacement, StatusCode::OK).await;
    svc.revoke(a, a.org, new.id).await.unwrap();
    probe(&router, &replacement, StatusCode::UNAUTHORIZED).await;
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL"]
async fn e01_single_connection() {
    use gateway_control::store::ProjectNames;
    let svc = service().await;
    let a = tenant(A);
    let b = tenant(B);
    let pool = &svc.pool;
    let (pid, role, bypass, owns): (i32, String, bool, bool) = sqlx::query_as(
        "SELECT pg_backend_pid(),current_user,rolbypassrls OR rolsuper,
           pg_has_role(current_user,'celestia_owner','MEMBER')
         FROM pg_roles WHERE rolname=current_user",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(role, "celestia_app");
    assert!(!bypass && !owns);
    println!("E01 migration 0001 role={role} single backend={pid}");
    let mut names = ProjectNames::default();
    let mut upstream_calls = 0;
    let router = internal::routes(svc.clone());
    for (scope, other) in [(a, b), (b, a), (a, b), (b, a)] {
        let key = svc
            .issue(
                scope,
                scope.org,
                request(scope, &Uuid::new_v4().to_string()),
            )
            .await
            .unwrap()
            .plaintext
            .unwrap();
        let verified = probe(&router, &key, StatusCode::OK).await;
        let trusted = Tenant {
            org: Uuid::parse_str(verified["org_id"].as_str().unwrap()).unwrap(),
            project: Uuid::parse_str(verified["project_id"].as_str().unwrap()).unwrap(),
        };
        assert_eq!(trusted, scope);
        let context = serde_json::from_value(verified).unwrap();
        let name = internal::with_project(pool, &mut names, &context, scope.project, str::to_owned)
            .await
            .unwrap();
        assert_eq!(name, "review");
        for id in [other.project, Uuid::new_v4()] {
            let result =
                internal::with_project(pool, &mut names, &context, id, |_| upstream_calls += 1)
                    .await;
            assert_eq!(result, Err(StatusCode::NOT_FOUND));
        }

        let mut tx = trusted.begin(pool).await.unwrap();
        let rows: Vec<(Uuid, String)> = sqlx::query_as("SELECT org_id,name FROM celestia.projects")
            .fetch_all(&mut *tx)
            .await
            .unwrap();
        assert_eq!(rows, [(scope.org, "review".into())]);
        for missing in [other.project, Uuid::new_v4()] {
            assert!(
                sqlx::query("SELECT 1 FROM celestia.projects WHERE project_id=$1")
                    .bind(missing)
                    .fetch_optional(&mut *tx)
                    .await
                    .unwrap()
                    .is_none()
            );
        }
        let audit_orgs: Vec<Uuid> =
            sqlx::query_scalar("SELECT DISTINCT org_id FROM celestia.audit_events")
                .fetch_all(&mut *tx)
                .await
                .unwrap();
        assert_eq!(audit_orgs, [trusted.org]);
        tx.commit().await.unwrap();

        let mut tx = trusted.begin(pool).await.unwrap();
        let err = sqlx::query(
            "INSERT INTO celestia.audit_events(org_id,project_id,actor,action,resource)
            VALUES ($1,$1,$1,'wrong tenant',$1)",
        )
        .bind(other.org)
        .execute(&mut *tx)
        .await
        .unwrap_err();
        assert_eq!(
            err.as_database_error().unwrap().code().as_deref(),
            Some("42501")
        );
        tx.rollback().await.unwrap();
        let (actual, visible): (i32, i64) =
            sqlx::query_as("SELECT pg_backend_pid(),count(*) FROM celestia.projects")
                .fetch_one(pool)
                .await
                .unwrap();
        assert_eq!((actual, visible), (pid, 0));
    }
    assert_eq!(upstream_calls, 0);
}
