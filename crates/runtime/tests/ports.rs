mod support;

use gateway_contracts::*;
use gateway_runtime::ports::*;
use serde_json::Value;
use support::*;

macro_rules! sample {
    ($path:literal) => {
        serde_json::from_str(include_str!(concat!(
            "../../../spec/fixtures/",
            $path,
            ".json"
        )))
        .unwrap()
    };
}

fn other() -> Scope {
    Scope {
        org_id: "org_b".into(),
        project_id: "p1".into(),
    }
}

#[test]
fn snapshots_check_scope_expiry_revision_and_script() {
    let policy: PolicySnapshot = sample!("contracts/PolicySnapshot");
    let scope = policy.scope.clone();
    let mut mock = Mock::new(policy);
    mock.script
        .steps
        .extend([Step::Delay(10), Step::Disconnect, Step::MissingField]);
    assert_eq!(mock.fetch(&scope, 0).unwrap().unwrap().revision, 42);
    assert_eq!(mock.script.clock.now_ms(), 10);
    assert_eq!(
        mock.fetch(&scope, 0).unwrap_err().code,
        ErrorCode::Unavailable
    );
    assert_eq!(
        mock.fetch(&scope, 0).unwrap_err().code,
        ErrorCode::InvalidContent
    );
    assert_eq!(mock.script.calls, 3);
    mock.script.reset();
    assert_eq!(mock.script.calls, 0);
    assert!(mock.fetch(&scope, 42).unwrap().is_none());
    assert!(mock.fetch(&scope, 43).is_err());
    assert!(mock.fetch(&other(), 0).is_err());
    mock.script.clock.advance(mock.data.expires_at * 1000);
    assert!(mock.fetch(&scope, 42).is_err());
}

#[test]
fn only_the_registered_credential_sets_scope() {
    let mut auth = Mock::new(Grant {
        credential: "synthetic".into(),
        action: "read".into(),
        resource: "pr".into(),
        context: sample!("contracts/ExecutionContext"),
    });
    assert_eq!(
        auth.authorize("synthetic", "read", "pr")
            .unwrap()
            .scope
            .org_id,
        "org_a"
    );
    assert!(auth.authorize("X-Org: org_a", "read", "pr").is_err());
    assert!(auth.authorize("synthetic", "merge", "pr").is_err());
}

#[test]
fn reserve_once_and_release_only_before_dispatch() {
    let r: Reservation = sample!("contracts/Reservation");
    let mut quota = Mock::new(Holds {
        ids: Ids(41),
        ..Default::default()
    });
    let mut a = Attempt {
        scope: r.scope,
        attempt_id: r.attempt_id,
        request_id: r.request_id,
        pricing_revision: r.pricing_revision,
        currency: r.currency,
        estimate: r.estimate,
    };
    let prior = quota.reserve(a.clone()).unwrap();
    assert_eq!(prior.reservation_id, "test-42");
    assert_eq!(quota.reserve(a.clone()).unwrap(), prior);
    a.estimate = "1".into();
    assert!(quota.reserve(a.clone()).is_err());
    assert_eq!(quota.data.rows.len(), 1);
    quota.data.dispatched.push(prior.reservation_id);
    assert!(quota.release_undispatched(&a.scope, &a.attempt_id).is_err());
    a.attempt_id = "next".into();
    quota.reserve(a.clone()).unwrap();
    for _ in 0..2 {
        quota.release_undispatched(&a.scope, &a.attempt_id).unwrap();
    }
    assert_eq!(quota.data.released.len(), 1);
}

#[test]
fn lost_and_partial_acks_are_replayable() {
    let event: UsageEvent = sample!("contracts/UsageEvent");
    let mut sink = Mock::new(Vec::new());
    sink.script
        .steps
        .extend([Step::LostAck, Step::PartialAck(1)]);
    let mut second = event.clone();
    second.event_id = "e2".into();
    let batch = [event, second];
    assert_eq!(sink.submit(&batch).unwrap_err().code, ErrorCode::Timeout);
    assert_eq!(sink.submit(&batch).unwrap().len(), 1);
    assert!(
        sink.submit(&batch)
            .unwrap()
            .iter()
            .all(|(_, ack)| *ack == Ack::Duplicate)
    );
    assert_eq!(sink.data.len(), 2);
}

#[test]
fn unknown_operation_is_not_registered_again() {
    let mut ops = Mock::new(Vec::<ToolOperation>::new());
    let scope = other();
    assert_eq!(
        ops.register(&scope, "1", "write", "a").unwrap(),
        Registration::Registered
    );
    let mut op = ops.data[0].clone();
    op.outcome = OperationOutcome::Unknown;
    ops.update(op, 1).unwrap();
    assert_eq!(
        ops.register(&scope, "1", "write", "a").unwrap(),
        Registration::Existing(OperationOutcome::Unknown)
    );
    assert!(ops.register(&scope, "1", "write", "b").is_err());
    assert_eq!(ops.data.len(), 1);
}

#[test]
fn completion_beats_late_cancellation() {
    let mut tasks = Mock::new(Vec::<TaskProjection>::new());
    let mut task: TaskProjection = sample!("contracts/TaskProjection");
    let fixture: Value = sample!("a2a/replay");
    let states: Vec<TaskState> = serde_json::from_value(fixture["race"].clone()).unwrap();
    for (i, state) in states.into_iter().enumerate() {
        task.state = state;
        let result = tasks.save(task.clone(), i as u64);
        if i == 3 {
            assert!(result.is_err())
        } else {
            result.unwrap();
        }
    }
    assert!(tasks.save(task.clone(), 1).is_err());
    assert!(tasks.get(&other(), &task.task_id).is_err());
    assert_eq!(
        tasks.get(&task.scope, &task.task_id).unwrap().state,
        TaskState::Completed
    );
}

#[test]
fn replay_only_registered_synthetic_routes() {
    let mut mock = Replay::default();
    let llm: Value = sample!("llm/replay");
    for key in [
        "text",
        "rate_limit",
        "split",
        "interrupted",
        "missing_usage",
    ] {
        mock.enqueue("llm", llm[key].clone());
    }
    assert_eq!(
        mock.request("external", 10).unwrap_err().code,
        ErrorCode::Forbidden
    );
    assert_eq!(mock.script.calls, 0);
    assert_eq!(
        mock.request("llm", 10).unwrap()["choices"][0]["message"]["content"],
        "hello"
    );
    assert_eq!(mock.request("llm", 10).unwrap()["status"], 429);
    for complete in [true, false] {
        let chunks: Vec<String> = serde_json::from_value(mock.request("llm", 10).unwrap()).unwrap();
        assert_eq!(chunks.concat().contains("[DONE]"), complete);
    }
    assert!(mock.request("llm", 10).unwrap().get("usage").is_none());
    let mcp: Value = sample!("mcp/replay");
    for server in mcp["servers"].as_array().unwrap() {
        mock.enqueue(server["alias"].as_str().unwrap(), server["tools"].clone());
    }
    let tools = mock.request("github", 10).unwrap();
    assert_eq!(tools[0], mock.request("mirror", 10).unwrap()[0]);
    assert_eq!(
        mock.request(mcp["forbidden"].as_str().unwrap(), 10)
            .unwrap_err()
            .code,
        ErrorCode::Forbidden
    );
    mock.enqueue("slow", tools);
    mock.script
        .steps
        .push_back(Step::Delay(mcp["timeout_ms"].as_u64().unwrap()));
    assert_eq!(
        mock.request("slow", 100).unwrap_err().code,
        ErrorCode::Timeout
    );
    let a2a: Value = sample!("a2a/replay");
    mock.enqueue("agent", a2a["message"].clone());
    mock.enqueue("agent", a2a["delayed"]["task"].clone());
    mock.script.steps.extend([
        Step::Pass,
        Step::Delay(a2a["delayed"]["after_ms"].as_u64().unwrap()),
    ]);
    assert!(mock.request("agent", 100).unwrap()["result"]["message"].is_object());
    assert_eq!(mock.request("agent", 100).unwrap()["id"], "ext1");
    let mut seen = std::collections::HashSet::new();
    for event in a2a["events"].as_array().unwrap() {
        seen.insert(event.as_str().unwrap());
    }
    assert_eq!(seen.len(), 2);
}
