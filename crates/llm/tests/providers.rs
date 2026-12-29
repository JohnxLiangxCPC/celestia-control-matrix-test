use serde_json::Value;

fn samples() -> [Value; 3] {
    [
        include_str!("../../../spec/fixtures/providers/openai.json"),
        include_str!("../../../spec/fixtures/providers/anthropic.json"),
        include_str!("../../../spec/fixtures/providers/gemini.json"),
    ]
    .map(|raw| serde_json::from_str(raw).unwrap())
}

#[test]
fn provider_fixtures_include_messages_tools_usage_streams_and_errors() {
    let fixtures = samples();
    for example in &fixtures {
        assert!(example["request"].is_object());
        assert!(example["stream"].as_array().unwrap().len() >= 2);
        assert!(example["error"]["error"].is_object());
        assert!(example["response"].to_string().contains("Taipei"));
    }
    assert_eq!(fixtures[0]["response"]["usage"]["prompt_tokens"], 30);
    assert_eq!(
        fixtures[1]["response"]["usage"]["cache_read_input_tokens"],
        10
    );
    assert_eq!(
        fixtures[2]["response"]["usageMetadata"]["candidatesTokenCount"],
        5
    );
}

use gateway_llm::providers::{Event, anthropic};

#[test]
fn anthropic_text_usage_and_tool() {
    let example = &samples()[1];
    assert_eq!(
        anthropic::request("mock-text", "weather", 64),
        example["request"]
    );
    let events = anthropic::decode(&example["response"]).unwrap();
    assert_eq!(events[0], Event::Text("sunny".into()));
    assert_eq!(
        events[1],
        Event::Tool {
            name: "weather".into(),
            arguments: serde_json::json!({"city":"Taipei"})
        }
    );
    let mut stream = anthropic::Stream::default();
    let decoded: Vec<_> = example["stream"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|frame| stream.decode(frame).unwrap())
        .collect();
    assert_eq!(decoded, [events[0].clone(), events[2].clone()]);
    assert_eq!(
        anthropic::decode(&example["error"]).unwrap(),
        [Event::RateLimited]
    );
}

use gateway_llm::providers::{gemini, openai_compatible};

#[test]
fn normalize_cached_counts_and_function_calls() {
    let [chat, messages, generate] = samples();
    let expected = anthropic::decode(&messages["response"]).unwrap();
    assert_eq!(gemini::request("weather", 64), generate["request"]);
    for (fixture, decode) in [
        (&generate, gemini::decode as fn(&Value) -> _),
        (&chat, openai_compatible::decode),
    ] {
        assert_eq!(decode(&fixture["response"]).unwrap(), expected);
        assert_eq!(decode(&fixture["error"]).unwrap(), [Event::RateLimited]);
        let chunks: Vec<_> = fixture["stream"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|v| decode(v).unwrap())
            .collect();
        assert_eq!(chunks, [expected[0].clone(), expected[2].clone()]);
    }
    let Event::Usage(counts) = &expected[2] else {
        panic!("missing usage")
    };
    assert_eq!(
        (counts.input_uncached, counts.input_cached, counts.output),
        (20, 10, 5)
    );
}

#[test]
fn e12_missing_usage_stays_unknown_and_incompatible_frames_fail() {
    use serde_json::json;
    let [mut chat, mut messages, mut generate] = samples();
    for (fixture, key, decode) in [
        (
            &mut chat,
            "usage",
            openai_compatible::decode as fn(&Value) -> _,
        ),
        (&mut messages, "usage", anthropic::decode),
        (&mut generate, "usageMetadata", gemini::decode),
    ] {
        fixture["response"].as_object_mut().unwrap().remove(key);
        let events = decode(&fixture["response"]).unwrap();
        assert!(!events.iter().any(|e| matches!(e, Event::Usage(_))));
        assert!(decode(&json!({"unexpected":"future"})).is_err());
    }
    generate["response"]["usageMetadata"] =
        json!({"promptTokenCount":2,"cachedContentTokenCount":3,"candidatesTokenCount":1});
    assert!(gemini::decode(&generate["response"]).is_err());
    messages["response"]["content"][0]["type"] = json!("thinking");
    assert!(anthropic::decode(&messages["response"]).is_err());
    chat["response"]["choices"][0]["message"]["tool_calls"][0]["function"]["arguments"] =
        json!("bad");
    assert!(openai_compatible::decode(&chat["response"]).is_err());
}
