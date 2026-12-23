//! Rules every method and type of the contract must follow.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Value, json};
use windagent_api_v4::error::{ApiError, ErrorCode};
use windagent_api_v4::frame::{Request, Response};
use windagent_api_v4::method::MethodKind;
use windagent_api_v4::ns::session::{ItemBody, SessionCreateParams, SessionEvent};
use windagent_api_v4::ns::turn::{ContentBlock, ImageSource, TurnStartParams};
use windagent_api_v4::registry;
use windagent_api_v4::value::SafeU64;

fn definitions() -> BTreeMap<String, Value> {
    registry()
        .schemas
        .take_definitions(true)
        .into_iter()
        .collect()
}

#[test]
fn names_map_onto_a_nested_client() {
    let names: Vec<_> = registry().methods.iter().map(|m| m.spec.name).collect();
    let unique: BTreeSet<_> = names.iter().copied().collect();
    assert_eq!(unique.len(), names.len(), "duplicate method name");
    for name in &names {
        assert!(name.split('.').count() >= 2, "{name}: needs a namespace");
        assert!(
            name.split('.').all(|part| {
                part.starts_with(|c: char| c.is_ascii_lowercase())
                    && part
                        .chars()
                        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
            }),
            "{name}: use snake_case"
        );
        assert!(
            !names
                .iter()
                .any(|other| other.starts_with(&format!("{name}."))),
            "{name} is both a method and a namespace"
        );
    }
}

#[test]
fn every_method_follows_its_kind() {
    let definitions = definitions();
    for method in registry().methods {
        let name = method.spec.name;
        let is_job = method.spec.kind == MethodKind::Job;
        assert_eq!(
            is_job,
            method.result == "JobAccepted",
            "{name}: jobs, and only jobs, return JobAccepted"
        );
        assert!(!method.spec.doc.trim().is_empty(), "{name}: needs a doc");

        let params = &definitions[&method.params];
        assert_eq!(params["type"], "object", "{name}: params must be an object");
        assert_eq!(
            params["additionalProperties"], false,
            "{name}: params must reject unknown fields"
        );
        match &method.job_result {
            Some(job_result) => {
                assert!(is_job, "{name}: only jobs have job_result");
                assert!(
                    definitions.contains_key(job_result),
                    "{name}: job_result {job_result} is missing from the schema"
                );
            }
            None => assert!(!is_job, "{name}: a job must declare job_result"),
        }
        if name.ends_with(".list") {
            let result = &definitions[&method.result]["properties"];
            assert_eq!(result["items"]["type"], "array", "{name}: needs `items`");
            assert!(
                result.get("next_cursor").is_none() == params["properties"].get("cursor").is_none(),
                "{name}: `cursor` and `next_cursor` go together"
            );
        }
    }
}

#[test]
fn types_have_one_definition_each() {
    // schemars renames the second type of the same name to `Name2`.
    let definitions = definitions();
    for name in definitions.keys() {
        let base = name.trim_end_matches(|c: char| c.is_ascii_digit());
        assert!(
            base == name || !definitions.contains_key(base),
            "two types are called {base}"
        );
    }
}

#[test]
fn optional_fields_are_never_nullable() {
    fn visit(path: &str, value: &Value) {
        match value {
            Value::Object(map) => {
                let kind = &map.get("type");
                assert!(
                    !matches!(kind, Some(Value::Array(types)) if types.contains(&json!("null")))
                        && *kind != Some(&json!("null")),
                    "{path} allows null"
                );
                for (key, value) in map {
                    visit(&format!("{path}.{key}"), value);
                }
            }
            Value::Array(values) => values.iter().for_each(|value| visit(path, value)),
            _ => {}
        }
    }
    for (name, schema) in definitions() {
        visit(&name, &schema);
    }
    let base =
        json!({"workspace_id": "w", "model_ref": {"provider_id": "auto", "model_id": "auto"}});
    let params: SessionCreateParams = serde_json::from_value(base.clone()).unwrap();
    assert_eq!(serde_json::to_value(&params).unwrap(), base);
    for bad in [json!({"title": null}), json!({"colour": "blue"})] {
        let mut value = base.clone();
        value
            .as_object_mut()
            .unwrap()
            .extend(bad.as_object().unwrap().clone());
        assert!(
            serde_json::from_value::<SessionCreateParams>(value).is_err(),
            "{bad}"
        );
    }
}

#[test]
fn integers_stay_exact_in_javascript() {
    let limit = SafeU64::MAX;
    assert_eq!(
        serde_json::from_value::<SafeU64>(json!(limit))
            .unwrap()
            .get(),
        limit
    );
    assert!(serde_json::from_value::<SafeU64>(json!(limit + 1)).is_err());
    assert_eq!(SafeU64::new(u64::MAX).get(), limit);
}

#[test]
fn messages_carry_text_files_and_images() {
    let value = json!({
        "session_id": "s",
        "content": [
            {"type": "text", "text": "Xem ảnh"},
            {"type": "file", "path": "src/a.rs", "range": {"start_line": 1, "end_line": 9}},
            {"type": "image", "media_type": "image/png", "source": {"kind": "inline", "base64": "aGk="}},
        ],
    });
    let params: TurnStartParams = serde_json::from_value(value.clone()).unwrap();
    assert!(matches!(
        &params.content[2],
        ContentBlock::Image { source: ImageSource::Inline { base64 }, .. } if base64 == "aGk="
    ));
    assert_eq!(serde_json::to_value(params).unwrap(), value);
}

#[test]
fn events_are_tagged_by_type_and_data() {
    let event = SessionEvent::ItemText {
        item_id: "i1".into(),
        text: "Đang".into(),
    };
    assert_eq!(
        serde_json::to_value(event).unwrap(),
        json!({"type": "item.text", "data": {"item_id": "i1", "text": "Đang"}})
    );
    assert_eq!(
        serde_json::to_value(ItemBody::AssistantMessage {
            text: "x".into(),
            spoken: false
        })
        .unwrap(),
        json!({"type": "assistant_message", "text": "x", "spoken": false})
    );
}

#[test]
fn envelopes_follow_json_rpc() {
    let request: Request = serde_json::from_value(json!({
        "jsonrpc": "2.0", "id": 7, "method": "turn.cancel", "request_id": "r1",
        "params": {"session_id": "s", "turn_id": "t"},
    }))
    .unwrap();
    assert_eq!(request.id, 7);
    assert!(
        serde_json::from_value::<Request>(json!({"jsonrpc": "1.0", "id": 1, "method": "x"}))
            .is_err()
    );

    let ok = Response::new(7, Ok(json!({})));
    assert_eq!(
        serde_json::to_value(ok).unwrap(),
        json!({"jsonrpc": "2.0", "id": 7, "result": {}})
    );
    let failed = Response::new(
        7,
        Err(ApiError::new(ErrorCode::Timeout, "Quá thời gian chờ.")),
    );
    let failed = serde_json::to_value(failed).unwrap();
    assert_eq!(failed["error"]["data"]["code"], "timeout");
    assert_eq!(failed["error"]["data"]["retryable"], true);
}
