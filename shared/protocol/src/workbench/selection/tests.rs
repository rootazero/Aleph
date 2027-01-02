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

#[test]
fn v3_locators_are_strict_and_homogeneous() {
    let paragraph = json!({"key":{"session":"s","id":"a","kind":"document"},"revision":"1","session_instance":"i","component":"paragraph","range":{"type":"paragraph","block":"chosen"}});
    let chart = json!({"key":{"session":"s","id":"a","kind":"simulation"},"revision":"1","session_instance":"i","component":"chart","range":{"type":"time","symbol":"AAA","start":"0","end":"18446744073709551615"}});
    let parse =
        |items: Value| serde_json::from_value::<Selection>(json!({"version":3,"items":items}));
    for item in [&paragraph, &chart] {
        let decoded = parse(json!([item])).unwrap();
        assert_eq!(serde_json::to_value(&decoded).unwrap()["items"][0], *item);
        assert!(parse(json!([item, item])).is_err());
        for version in [1, 2, 4] {
            assert!(
                serde_json::from_value::<Selection>(json!({"version":version,"items":[item]}))
                    .is_err()
            );
        }
        for field in [
            "text",
            "rows",
            "owner",
            "path",
            "side",
            "version",
            "columns",
            "reference",
        ] {
            let mut bad = item.clone();
            bad["range"][field] = json!(null);
            assert!(parse(json!([bad])).is_err());
        }
    }
    assert!(parse(json!([])).is_err());
    assert!(parse(json!([chart, paragraph])).is_err());
    for value in [
        json!(0),
        json!(["0"]),
        json!(""),
        json!("00"),
        json!("+1"),
        json!("-1"),
        json!("1.0"),
        json!("18446744073709551616"),
    ] {
        let mut bad = chart.clone();
        bad["range"]["start"] = value;
        assert!(parse(json!([bad])).is_err());
    }
    for (path, value) in [
        ("/revision", json!("0")),
        ("/key/kind", json!("document")),
        ("/component", json!("paragraph")),
        ("/range/symbol", json!(" ")),
        ("/range", json!(["time", "AAA", "0", "0"])),
    ] {
        let mut bad = chart.clone();
        *bad.pointer_mut(path).unwrap() = value;
        assert!(parse(json!([bad])).is_err());
    }
    let mut bad = chart.clone();
    bad["range"]["start"] = json!("10");
    bad["range"]["end"] = json!("9");
    assert!(parse(json!([bad])).is_err());
    let wire = json!({"version":3,"items":[paragraph]}).to_string();
    for replacement in [
        r#""block":"b","block":"chosen""#,
        r#""block":" ""#,
        r#""block":"chosen","symbol":"AAA""#,
    ] {
        assert!(serde_json::from_str::<Selection>(
            &wire.replace(r#""block":"chosen""#, replacement)
        )
        .is_err());
    }
}

fn research_selection() -> Value {
    // SHA-256 of the stored excerpt "April was 8 QA-CHOSEN-482".
    json!({"version":4,"items":[{
        "key":{"kind":"research","session":"room","id":"b463a546-5122-4b55-86cc-072088c1f499"},
        "revision":"7","session_instance":"live","component":"evidence",
        "range":{"type":"evidence","run_id":"b5b3477d-6dad-4537-b3c4-c689b95b22fa","source_id":"source-2",
        "digest":"f204ec92bd09ce48d79a2dbcf2f524b33afa6b4922dce754ccd15509fa2dcb78"}
    }]})
}

#[test]
fn selection_v4_roundtrips_one_stored_source() {
    let mut wire = message();
    wire["selection"] = research_selection();
    let feedback: WorkspaceFeedback = serde_json::from_value(wire.clone()).unwrap();
    assert_eq!(serde_json::to_value(feedback).unwrap(), wire);
}

#[test]
fn selection_v4_rejects_mixed_ranges_and_invalid_coordinates() {
    let wire = research_selection();
    let item = &wire["items"][0];
    let reject = |v: Value| {
        assert!(
            serde_json::from_value::<Selection>(v.clone()).is_err(),
            "{v}"
        )
    };
    for (pointer, bad) in [
        ("/version", json!([1, 2, 3, 5])),
        ("/items", json!([[], [item, item], {}])),
        ("/items/0", json!([{}, [item]])),
        ("/items/0/key", json!([{}, ["room", "research", "id"]])),
        ("/items/0/key/kind", json!(["sheet",{"research":null}])),
        ("/items/0/component", json!(["chart",{"evidence":null}])),
        (
            "/items/0/revision",
            json!([7, "0", "07", "+7", "18446744073709551616"]),
        ),
        (
            "/items/0/range",
            json!([{},["evidence","run","source","hash"],{"type":"paragraph","block":"b"}]),
        ),
        (
            "/items/0/range/digest",
            json!([
                "a".repeat(63),
                "A".repeat(64),
                "g".repeat(64),
                "a".repeat(65)
            ]),
        ),
    ] {
        for value in bad.as_array().unwrap() {
            let mut v = wire.clone();
            *v.pointer_mut(pointer).unwrap() = value.clone();
            reject(v);
        }
    }
    for field in [
        "key/session",
        "key/id",
        "session_instance",
        "range/run_id",
        "range/source_id",
    ] {
        for bad in [
            json!(""),
            json!(" \t"),
            json!("é".repeat(4097)),
            Value::Null,
        ] {
            let mut v = wire.clone();
            *v.pointer_mut(&format!("/items/0/{field}")).unwrap() = bad;
            reject(v);
        }
    }
    for path in ["", "/items/0", "/items/0/key", "/items/0/range"] {
        for field in ["excerpt", "title", "path", "block", "rows", "unknown"] {
            let mut v = wire.clone();
            v.pointer_mut(path).unwrap()[field] = json!("forged");
            reject(v);
        }
    }
    let raw = wire.to_string();
    for path in [
        "/version",
        "/items",
        "/items/0/key",
        "/items/0/key/session",
        "/items/0/key/id",
        "/items/0/key/kind",
        "/items/0/revision",
        "/items/0/session_instance",
        "/items/0/component",
        "/items/0/range",
        "/items/0/range/type",
        "/items/0/range/run_id",
        "/items/0/range/source_id",
        "/items/0/range/digest",
    ] {
        let field = path.rsplit('/').next().unwrap();
        let pair = format!("\"{field}\":{}", wire.pointer(path).unwrap());
        let duplicate = raw.replacen(&pair, &format!("{pair},{pair}"), 1);
        assert_eq!(serde_json::from_str::<Value>(&duplicate).unwrap(), wire);
        assert!(
            serde_json::from_str::<Selection>(&duplicate).is_err(),
            "{path}"
        );
    }
    for field in ["type", "run_id", "source_id", "digest"] {
        let mut v = wire.clone();
        v["items"][0]["range"]
            .as_object_mut()
            .unwrap()
            .remove(field);
        reject(v);
    }
    let mut boundary = wire.clone();
    boundary["items"][0]["range"]["source_id"] = json!("é".repeat(4096));
    assert!(serde_json::from_value::<Selection>(boundary).is_ok());
    let mut legacy = message()["selection"].take();
    legacy["items"][0]["range"]["source_id"] = json!("source-2");
    reject(legacy);
}
