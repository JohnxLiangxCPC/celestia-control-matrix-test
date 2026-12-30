use gateway_contracts::TokenUsage;
use gateway_control::{
    quota::{Amount, Error, Ledger, reserve::Hold, settle::Posting},
    store::Tenant,
};
use sqlx::postgres::PgPoolOptions;
use uuid::Uuid;

const JAN_END: i64 = 1_769_903_999;
async fn setup(org: &str) -> Ledger {
    let pool = PgPoolOptions::new()
        .max_connections(12)
        .connect(&std::env::var("CELESTIA_TEST_URL").unwrap())
        .await
        .unwrap();
    let org = org.parse().unwrap();
    Ledger {
        pool,
        tenant: Tenant { org, project: org },
    }
}
fn attempt(estimate: &str) -> Hold {
    Hold {
        attempt: Uuid::new_v4(),
        request: Uuid::new_v4(),
        key: None,
        task: None,
        rate: "text-v1".into(),
        estimate: estimate.parse().unwrap(),
    }
}
async fn balances(db: &Ledger, at: i64, held: &str, spent: &str) {
    let mut tx = db.tenant.begin(&db.pool).await.unwrap();
    let rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT held::text,spent::text FROM celestia.budget_windows
        WHERE starts_at<=to_timestamp($1::bigint) AND ends_at>to_timestamp($1::bigint)",
    )
    .bind(at)
    .fetch_all(&mut *tx)
    .await
    .unwrap();
    assert_eq!(rows.len(), 2);
    for (h, s) in rows {
        assert_eq!(h.parse::<Amount>().unwrap(), held.parse().unwrap());
        assert_eq!(s.parse::<Amount>().unwrap(), spent.parse().unwrap());
    }
    tx.commit().await.unwrap();
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL"]
async fn holds_dispatch_settlement_and_adjustment() {
    let db = setup("aaaaaaaa-0000-0000-0000-000000000000").await;
    let h = attempt("0.01");
    let id = db.reserve(&h, JAN_END).await.unwrap();
    assert_eq!(db.reserve(&h, JAN_END).await.unwrap(), id);
    balances(&db, JAN_END, "0.01", "0").await;
    assert!(db.dispatch(id).await.unwrap());
    assert!(!db.dispatch(id).await.unwrap());
    assert!(matches!(db.release(id).await, Err(Error::Conflict)));
    let usage = TokenUsage {
        input_uncached: 1000,
        input_cached: 0,
        output: 200,
    };
    let event = Uuid::new_v4();
    let posted = db.settle(id, event, &usage).await.unwrap();
    assert_eq!(posted, Posting::Posted("0.0036".parse().unwrap()));
    balances(&db, JAN_END, "0", "0.0036").await;
    db.adjust(
        id,
        Uuid::new_v4(),
        db.tenant.org,
        "-0.0006".parse().unwrap(),
        "correction",
    )
    .await
    .unwrap();
    balances(&db, JAN_END, "0", "0.003").await;
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL"]
async fn e02_concurrent_reservations_and_crash_recovery() {
    let db = setup("bbbbbbbb-0000-0000-0000-000000000000").await;
    let mut jobs = tokio::task::JoinSet::new();
    for _ in 0..100 {
        let worker = db.clone();
        jobs.spawn(async move { worker.reserve(&attempt("0.10"), JAN_END).await });
    }
    let mut accepted = vec![];
    let mut denied = 0;
    while let Some(result) = jobs.join_next().await {
        match result.unwrap() {
            Ok(id) => accepted.push(id),
            Err(Error::Exhausted) => denied += 1,
            other => panic!("unexpected {other:?}"),
        }
    }
    assert_eq!((accepted.len(), denied), (10, 90));
    balances(&db, JAN_END, "1", "0").await;
    // Simulate a crash after one dispatch and before the remaining nine.
    let dispatched = accepted[0];
    assert!(db.dispatch(dispatched).await.unwrap());
    let cutoff = 4_102_444_800;
    assert_eq!(db.scan(cutoff).await.unwrap(), [dispatched]);
    balances(&db, JAN_END, "0.1", "0").await;
    for id in accepted.into_iter().skip(1) {
        assert!(!db.dispatch(id).await.unwrap());
        db.release(id).await.unwrap();
    }
    let usage = TokenUsage {
        input_uncached: 1000,
        input_cached: 0,
        output: 200,
    };
    db.settle(dispatched, Uuid::new_v4(), &usage).await.unwrap();
    assert!(db.scan(cutoff).await.unwrap().is_empty());
    balances(&db, JAN_END, "0", "0.0036").await;
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL"]
async fn e04_event_replay_at_month_boundary() {
    let db = setup("aaaaaaaa-0000-0000-0000-000000000000").await;
    let mut h = attempt("0.01");
    let feb = JAN_END + 1;
    assert!(matches!(db.reserve(&h, feb).await, Err(Error::Missing)));
    h.rate = "text-v2".into();
    let id = db.reserve(&h, feb).await.unwrap();
    h.estimate = "0.02".parse().unwrap();
    assert!(matches!(db.reserve(&h, feb).await, Err(Error::Conflict)));
    assert!(db.dispatch(id).await.unwrap());
    let mut usage = TokenUsage {
        input_uncached: 500,
        input_cached: 0,
        output: 100,
    };
    let event = Uuid::new_v4();
    db.settle(id, event, &usage).await.unwrap();
    for replay in [event, Uuid::new_v4()] {
        assert_eq!(
            db.settle(id, replay, &usage).await.unwrap(),
            Posting::Duplicate
        );
    }
    usage.output += 1;
    assert_eq!(
        db.settle(id, event, &usage).await.unwrap(),
        Posting::Quarantined
    );
    balances(&db, feb, "0", "0.0036").await;
    let mut tx = db.tenant.begin(&db.pool).await.unwrap();
    let rows: (i64, String) = sqlx::query_as(
        "SELECT count(*),sum(amount)::text FROM celestia.ledger_entries WHERE reservation_id=$1",
    )
    .bind(id)
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    assert_eq!(rows, (1, "0.003600000000".to_string()));
    let conflicts:i64=sqlx::query_scalar("SELECT count(*) FROM celestia.outbox WHERE kind='usage.conflict' AND payload->>'event_id'=$1")
        .bind(event.to_string()).fetch_one(&mut *tx).await.unwrap();
    assert_eq!(conflicts, 1);
    tx.commit().await.unwrap();
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL"]
async fn one_checkout_quotes_all_routes_and_fees() {
    use gateway_contracts::registry::Target;
    use gateway_control::quota::reserve::QuoteRequest;
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    let checkouts = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&checkouts);
    let pool = PgPoolOptions::new()
        .max_connections(1)
        .before_acquire(move |_, _| {
            counter.fetch_add(1, Ordering::SeqCst);
            Box::pin(async { Ok(true) })
        })
        .connect(&std::env::var("CELESTIA_TEST_URL").unwrap())
        .await
        .unwrap();
    let org = "aaaaaaaa-0000-0000-0000-000000000000".parse().unwrap();
    let db = Ledger {
        pool,
        tenant: Tenant { org, project: org },
    };
    let regular = Target {
        provider: "local".into(),
        model: "mock-text".into(),
        rate_id: "text-v2".into(),
        priority: 1,
        weight: 100,
    };
    let cheaper = Target {
        model: "discount".into(),
        rate_id: "discount-v2".into(),
        ..regular.clone()
    };
    let stale = Target {
        rate_id: "text-v1".into(),
        ..regular.clone()
    };
    let mismatch = Target {
        model: "other".into(),
        ..regular.clone()
    };
    let standard = QuoteRequest {
        target: &regular,
        input: 2000,
        output: 80,
    };
    let cases = [
        QuoteRequest {
            target: &stale,
            ..standard
        },
        QuoteRequest {
            target: &cheaper,
            ..standard
        },
        QuoteRequest {
            target: &mismatch,
            ..standard
        },
        standard,
        QuoteRequest {
            output: 40,
            ..standard
        },
    ];
    let now = JAN_END + 1;
    let before = checkouts.load(Ordering::SeqCst);
    let quotes = db
        .quote_routes(&cases.repeat(16), Some("USD"), now, None)
        .await
        .unwrap();
    assert_eq!(checkouts.load(Ordering::SeqCst) - before, 1);
    assert_eq!(quotes.len(), 48);
    for &group in quotes.as_chunks::<3>().0 {
        assert_eq!(
            group,
            [
                (&cheaper, "0.00464".parse().unwrap()),
                (&regular, "0.00928".parse().unwrap()),
                (&regular, "0.00864".parse().unwrap()),
            ]
        );
    }
    let with_tool = db
        .quote_routes(&cases, None, now, Some("web_search"))
        .await
        .unwrap();
    assert_eq!(
        with_tool,
        [
            (&regular, "0.00948".parse().unwrap()),
            (&regular, "0.00884".parse().unwrap()),
        ]
    );
    assert!(
        db.quote_routes(&cases, Some("EUR"), now, None)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        db.quote_routes(&cases, None, now, Some("unknown"))
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        db.quote_routes(&cases, None, JAN_END, None).await.unwrap(),
        [(&stale, "0.00464".parse().unwrap())]
    );
    let before = checkouts.load(Ordering::SeqCst);
    assert!(
        db.quote_routes(&[], None, now, None)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(checkouts.load(Ordering::SeqCst), before);
}
