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

#[test]
fn selection_lines_strict_roundtrip() {
    let item = json!({"key":{"session":"s","kind":"surface","id":"review"},"revision":"1","session_instance":"live","component":"diff",
        "range":{"type":"lines","reference":"r","owner":{"session":"s","run":"run","message":"m","call":"c"},"path":"src/a.rs","side":"after","version":"a".repeat(64),"start":1,"end":2}});
    let wire = json!({"version":2,"items":[item]});
    let parsed: Selection = serde_json::from_value(wire.clone()).unwrap();
    assert_eq!(serde_json::to_value(parsed).unwrap(), wire);
    for (path, bad) in [
        ("/key/kind", json!("sheet")),
        ("/revision", json!("0")),
        ("/component", json!("grid")),
        ("/range/type", json!("cells")),
        ("/range/start", json!(0)),
        ("/range/end", json!(4294967296u64)),
        ("/range/end", json!("2")),
        ("/range/owner", json!(["s", "run", "m", "c"])),
        ("/range/owner/session", json!("other")),
        ("/range/owner/run", json!(" ")),
        ("/range/side", json!({"after":null})),
        ("/range/version", json!("abc")),
        ("/range", json!([])),
    ] {
        let mut invalid = wire.clone();
        *invalid["items"][0].pointer_mut(path).unwrap() = bad;
        assert!(
            serde_json::from_value::<Selection>(invalid).is_err(),
            "{path}"
        );
    }
    let duplicate = wire
        .to_string()
        .replace("\"start\":1", "\"start\":1,\"start\":2");
    assert!(serde_json::from_str::<Selection>(&duplicate).is_err());
    for path in ["/range", "/range/owner", ""] {
        let mut invalid = wire.clone();
        invalid["items"][0].pointer_mut(path).unwrap()["rows"] = Value::Null;
        assert!(serde_json::from_value::<Selection>(invalid).is_err());
    }
    assert!(serde_json::from_value::<Selection>(json!({"version":1,"items":[item]})).is_err());
    assert!(serde_json::from_value::<Selection>(
        json!({"version":2,"items":[item,message()["selection"]["items"][0]]})
    )
    .is_err());
    assert!(serde_json::from_value::<Selection>(json!({"version":2,"items":[]})).is_err());
}
