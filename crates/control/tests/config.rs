use gateway_contracts::registry::{Draft, Node};
use gateway_control::{config::compile, store::Tenant};
use gateway_runtime::snapshot::{Installed, Inventory};

fn fixture() -> (Draft, Inventory) {
    let draft: Draft =
        serde_json::from_str(include_str!("../../../spec/fixtures/registry/draft.json")).unwrap();
    let inventory = Inventory {
        secrets: ["vault://test/mock".into()].into(),
        rates: [("local".into(), "mock-text".into(), "text-v1".into())].into(),
        backends: ["github".into(), "review_backend".into()].into(),
        nodes: draft
            .nodes
            .iter()
            .map(|id| {
                (
                    id.clone(),
                    Node {
                        id: id.clone(),
                        scope: draft.scope.clone(),
                        adapters: ["openai_compatible".into()].into(),
                        bindings: ["1.0".into(), "2026-07-28".into()].into(),
                    },
                )
            })
            .collect(),
    };
    (draft, inventory)
}

#[test]
fn reject_invalid_drafts_and_preserve_active_snapshot() {
    let (draft, mut inv) = fixture();
    let old = compile(draft.clone(), &inv, 1, 0).unwrap();
    let node = Installed::new(inv.nodes["east"].clone(), "control".into());
    assert!(node.read(0).is_none());
    assert!(node.apply("control", old.clone(), &inv, 0).accepted);
    let pinned = node.read(1).unwrap();
    let mut cycle = draft.clone();
    cycle.fallbacks.insert("review".into(), "review".into());
    assert!(compile(cycle, &inv, 2, 1).is_err());
    let mut collision = draft.clone();
    collision.tools.push(collision.tools[0].clone());
    assert!(compile(collision, &inv, 2, 1).is_err());
    let mut conflict = draft.clone();
    conflict.policies[0].deny.push("model:review".into());
    assert!(compile(conflict, &inv, 2, 1).is_err());
    let new = compile(draft.clone(), &inv, 2, 1).unwrap();
    assert!(!node.apply("spoofed", new.clone(), &inv, 1).accepted);
    let mut corrupt = new.clone();
    corrupt.revision.payload.policies.clear();
    assert!(!node.apply("control", corrupt, &inv, 1).accepted);
    assert_eq!(node.read(1).unwrap().revision.revision, 1);
    assert!(node.apply("control", new, &inv, 1).accepted);
    assert_eq!(pinned.revision.revision, 1);
    assert!(!node.apply("control", old, &inv, 1).accepted);
    assert!(node.read(901).is_none());
    inv.nodes.get_mut("west").unwrap().adapters.clear();
    assert!(compile(draft.clone(), &inv, 3, 1).is_err());
    inv.rates.clear();
    assert_eq!(
        compile(draft.clone(), &inv, 3, 1).unwrap_err(),
        "invalid target or price"
    );
    inv.secrets.clear();
    assert_eq!(
        compile(draft, &inv, 3, 1).unwrap_err(),
        "invalid provider reference"
    );
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL"]
async fn publish_poll_and_ack() {
    use gateway_control::config::publish::{Error, Registry};
    use std::time::Duration;
    let (draft, inventory) = fixture();
    let tenant = Tenant {
        org: draft.scope.org_id.parse().unwrap(),
        project: draft.scope.project_id.parse().unwrap(),
    };
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .connect(&std::env::var("CELESTIA_TEST_URL").unwrap())
        .await
        .unwrap();
    let registry = Registry {
        pool,
        tenant,
        inventory,
    };
    let actor = tenant.org;
    let (first, poll) = tokio::join!(
        registry.publish(actor, draft.clone(), 0, 10),
        registry.poll("east", "", Duration::from_secs(3))
    );
    let first = first.unwrap();
    assert_eq!(poll.unwrap().unwrap(), first);
    assert!(
        registry
            .poll("east", &first.digest, Duration::ZERO)
            .await
            .unwrap()
            .is_none()
    );
    assert!(matches!(
        registry.poll("unknown", "", Duration::ZERO).await,
        Err(Error::Forbidden)
    ));
    assert!(matches!(
        registry.publish(actor, draft.clone(), 0, 10).await,
        Err(Error::Conflict)
    ));
    let mut tx = tenant.begin(&registry.pool).await.unwrap();
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM celestia.outbox o JOIN celestia.audit_events a
        ON a.resource=o.event_id WHERE o.kind='revision.publish'",
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    assert_eq!(count, 1);
    tx.commit().await.unwrap();
    for id in ["east", "west"] {
        assert!(!registry.applied(1).await.unwrap());
        let node = Installed::new(registry.inventory.nodes[id].clone(), "control".into());
        let ack = node.apply("control", first.clone(), &registry.inventory, 10);
        assert!(registry.acknowledge("other", &ack).await.is_err());
        registry.acknowledge(id, &ack).await.unwrap();
        registry.acknowledge(id, &ack).await.unwrap();
    }
    assert!(registry.applied(1).await.unwrap());
    e09_rollback(&registry, first).await;
}

struct TestClock;
impl gateway_runtime::ports::Clock for TestClock {
    fn now_ms(&self) -> u64 {
        1000
    }
}

async fn e09_rollback(
    registry: &gateway_control::config::publish::Registry,
    first: gateway_contracts::registry::Envelope,
) {
    use gateway_control::identity::keys::{Failure, Issue, KeyService};
    let scope = registry.tenant;
    let owner = scope.org;
    let keys = KeyService {
        pool: registry.pool.clone(),
        clock: TestClock,
    };
    let issued = keys
        .issue(
            scope,
            owner,
            Issue {
                principal: owner,
                permissions: vec!["model:review".into()],
                expires_ms: 120000,
                idempotency_key: "rollback".into(),
                rotate: None,
            },
        )
        .await
        .unwrap();
    let key = issued.plaintext.unwrap();
    keys.authorize(&key, "model", "review").await.unwrap();
    let mut draft = first.revision.payload.clone();
    draft.policies[0].allow.clear();
    let second = registry.publish(owner, draft, 1, 11).await.unwrap();
    keys.revoke(scope, owner, issued.id).await.unwrap();
    let restored = registry.rollback(owner, 1, 2, 12).await.unwrap();
    assert_eq!(restored.revision.revision, 3);
    assert_eq!(restored.revision.payload, first.revision.payload);
    assert_ne!(restored.digest, first.digest);
    assert_eq!(
        keys.authorize(&key, "model", "review").await.unwrap_err(),
        Failure::Unauthorized
    );
    for id in ["east", "west"] {
        let node = Installed::new(registry.inventory.nodes[id].clone(), "control".into());
        assert!(
            node.apply("control", second.clone(), &registry.inventory, 11)
                .accepted
        );
        if id == "west" {
            let mut bad = restored.clone();
            bad.digest = "wrong".into();
            let nack = node.apply("control", bad, &registry.inventory, 12);
            assert!(!nack.accepted);
            assert_eq!(node.read(12).unwrap().revision.revision, 2);
            registry.acknowledge(id, &nack).await.unwrap();
            assert!(!registry.applied(3).await.unwrap());
        }
        let ack = node.apply("control", restored.clone(), &registry.inventory, 12);
        registry.acknowledge(id, &ack).await.unwrap();
    }
    assert!(registry.applied(3).await.unwrap());
}
