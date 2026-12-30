use super::*;
use serde_json::json;

fn submission() -> Value {
    json!({"session_key":"agent:main:main", "idempotency_key":"stable", "mode":"work",
        "message":{"type":"workspace_feedback", "text":"  A1\n", "selection":{"version":1,
            "items":[{"key":{"session":"agent:main:main","kind":"sheet","id":"sheet"},
            "session_instance":"instance","revision":"1","component":"grid",
            "range":{"type":"cells","rows":["r1"],"columns":["c1"]}}]}}})
}

#[test]
fn feedback_preserves_text_and_never_parses_typed_json() {
    let mut p = submission();
    let (params, source) = decode(&p).unwrap();
    assert_eq!(params.agent.input, "  A1\n");
    assert_eq!(params.agent.mode.as_deref(), Some("work"));
    assert_eq!(source.unwrap().items[0].session_instance, "instance");
    let literal = p["message"].to_string();
    p["message"] = json!(literal);
    let (params, source) = decode(&p).unwrap();
    assert_eq!(params.agent.input, literal);
    assert!(source.is_none());
}

#[test]
fn feedback_rejects_non_null_routing_and_payload_fields() {
    let key = json!({"session":"agent:main:main","kind":"sheet","id":"sheet"});
    for (field, value) in [
        ("input", json!("replacement")),
        ("queue_mode", json!("queue")),
        ("interrupt_run_id", json!("running")),
        ("retry_message_id", json!("retry")),
        (
            "catalog_submission",
            json!({"key":key,"review":{"key":key,"message":"replacement",
            "preview":{"action":"send_to_chat","recipient":"agent:main:main"}}}),
        ),
        ("reply_to_task_id", json!("task")),
        ("agent_id", json!("other")),
        (
            "attachments",
            json!([{"name":"feedback.json","mime_type":"application/json","data":"e30="}]),
        ),
        ("run_only", json!(true)),
    ] {
        let mut p = submission();
        p[field] = value;
        assert!(decode(&p).is_err(), "{field}");
    }
}

#[test]
fn feedback_cannot_be_downgraded_or_retargeted() {
    for field in [
        "input",
        "queue_mode",
        "interrupt_run_id",
        "retry_message_id",
        "catalog_submission",
        "reply_to_task_id",
        "agent_id",
        "project_id",
        "exec_tier",
        "attachments",
        "run_only",
    ] {
        let mut p = submission();
        p[field] = Value::Null;
        assert!(decode(&p).is_err(), "{field}");
    }
    for field in ["session_key", "idempotency_key"] {
        let mut p = submission();
        p[field] = json!(" ");
        assert!(decode(&p).is_err());
    }
    for text in ["", "  ", " /btw hi", "/workflow run task"] {
        let mut p = submission();
        p["message"]["text"] = json!(text);
        assert!(decode(&p).is_err());
    }
    let mut p = submission();
    p["message"] = json!({"workspace_feedback_recovery":p["message"]});
    assert!(decode(&p).is_err());
}

#[test]
fn feedback_accepts_panel_options_only_on_the_existing_chat() {
    let mut p = submission();
    p["channel"] = json!("gui:chat");
    p["stream"] = json!(true);
    p["exec_tier"] = json!("plan");
    p["model_override"] = json!({"kind":"qualified","provider":"local","model":"test"});
    p["project_id"] = json!("room");
    let (params, _) = decode(&p).unwrap();
    assert_eq!(params.agent.project_id.as_deref(), Some("room"));
    assert_eq!(params.agent.exec_tier.as_deref(), Some("plan"));
    assert!(params.agent.model_override.is_some());
    p.as_object_mut().unwrap().remove("project_id");
    p["expected_revision"] = json!(3);
    assert_eq!(decode(&p).unwrap().0.expected_revision, Some(3));
    p["channel"] = json!("foreign");
    assert!(decode(&p).is_err());
    p["channel"] = json!("gui:chat");
    p["independent_chat"] = json!(true);
    assert!(decode(&p).is_err());
}
