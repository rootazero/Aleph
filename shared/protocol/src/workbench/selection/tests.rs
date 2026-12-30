use super::*;
use serde_json::{json, Value};

fn message() -> Value {
    json!({"type":"workspace_feedback","text":"{\"message\":1}","selection":{"version":1,"items":[{
        "key":{"session":"session","kind":"sheet","id":"sheet"},"revision":"1","session_instance":"live",
        "component":"grid","range":{"type":"cells","rows":["r"],"columns":["c"]}
    }]}})
}

#[test]
fn selection_wire_roundtrip_and_rejection() {
    let wire = message();
    let feedback: WorkspaceFeedback = serde_json::from_value(wire.clone()).unwrap();
    assert_eq!(serde_json::to_value(feedback).unwrap(), wire);
    let item = &wire["selection"]["items"][0];
    for (path, value) in [
        ("", json!(["workspace_feedback", "text", wire["selection"]])),
        ("", json!(wire.to_string())),
        ("/selection", json!([1, [item]])),
        (
            "/selection/items/0",
            json!([item["key"], "1", "live", "grid", item["range"]]),
        ),
        (
            "/selection/items/0/key",
            json!(["session", "sheet", "sheet"]),
        ),
        ("/selection/items/0/range", json!(["cells", ["r"], ["c"]])),
        ("/selection/items/0/revision", json!("01")),
        ("/selection/items/0/revision", json!(1)),
        ("/selection/version", json!(2)),
        ("/selection/items/0/component", json!("other")),
        ("/selection/items/0/range/type", json!("other")),
        ("/type", json!("other")),
    ] {
        let mut bad = wire.clone();
        *bad.pointer_mut(path).unwrap() = value;
        assert!(
            serde_json::from_value::<WorkspaceFeedback>(bad).is_err(),
            "{path}"
        );
    }
    for path in [
        "",
        "/selection",
        "/selection/items/0",
        "/selection/items/0/key",
        "/selection/items/0/range",
    ] {
        for field in [
            "owner",
            "recipient",
            "project",
            "content",
            "permissions",
            "summary",
        ] {
            let mut bad = wire.clone();
            bad.pointer_mut(path).unwrap()[field] = json!("imposter");
            assert!(
                serde_json::from_value::<WorkspaceFeedback>(bad).is_err(),
                "{path}/{field}"
            );
        }
    }
}

#[test]
fn selection_rejects_duplicate_keys_and_non_string_tags() {
    let wire = message().to_string();
    for field in [
        "version",
        "session_instance",
        "session",
        "rows",
        "type",
        "text",
    ] {
        let prefix = format!("\"{field}\":");
        let value = match field {
            "version" => "1",
            "rows" => "[\"r\"]",
            "type" => "\"cells\"",
            _ => "\"duplicate\"",
        };
        let bad = wire.replacen(&prefix, &format!("{prefix}{value},{prefix}"), 1);
        assert!(serde_json::from_str::<WorkspaceFeedback>(&bad).is_err());
    }
    for path in [
        "/type",
        "/selection/items/0/component",
        "/selection/items/0/key/kind",
        "/selection/items/0/range/type",
    ] {
        let mut bad = message();
        let v = bad.pointer_mut(path).unwrap();
        *v = json!({(v.as_str().unwrap()):null});
        assert!(
            serde_json::from_value::<WorkspaceFeedback>(bad).is_err(),
            "{path}"
        );
    }
}
