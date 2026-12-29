use gateway_contracts::*;
use serde_json::{Value, json};

macro_rules! fixture {
    ($ty:ty) => {{
        let value: Value = serde_json::from_str(include_str!(concat!(
            "../../../spec/fixtures/contracts/",
            stringify!($ty),
            ".json"
        )))
        .unwrap();
        let decoded: $ty = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(serde_json::to_value(decoded).unwrap(), value);
        value
    }};
}

#[test]
fn wire_samples_round_trip() {
    fixture!(ExecutionContext);
    fixture!(PolicySnapshot);
    fixture!(Reservation);
    fixture!(UsageEvent);
    fixture!(ToolOperation);
    fixture!(TaskProjection);
    fixture!(GatewayError);
}

#[test]
fn accept_additive_fields_but_reject_unsupported_versions() {
    let mut event = fixture!(UsageEvent);
    event["new_field"] = json!("future");
    assert!(serde_json::from_value::<UsageEvent>(event.clone()).is_ok());
    for version in [json!(0), json!(2), Value::Null] {
        event["schema_version"] = version;
        assert!(serde_json::from_value::<UsageEvent>(event.clone()).is_err());
    }
}

#[test]
fn upstream_id_cannot_replace_the_platform_id() {
    let mut task = fixture!(TaskProjection);
    task.as_object_mut().unwrap().remove("task_id");
    assert!(serde_json::from_value::<TaskProjection>(task).is_err());
}
