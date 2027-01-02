use super::*;
use serde_json::{json, Value};

const STRATEGY: &str = include_str!("../../../../../qa/workbench/fixtures/strategy/index.html");

fn sample() -> Value {
    json!({
        "entry":"index.html", "summary":"均线 Moving average",
        "assets":{"index.html":{"media_type":"text/html","content":STRATEGY}},
        "inputs":[{"id":"period","kind":"integer","min":2,"max":10,"default":3},
                  {"id":"toggle","kind":"boolean","default":false}],
        "outputs":["quote","save_version"],
        "sources":[{"key":{"session":"session:1","kind":"simulation","id":"sim-1"},
                    "revision":"1","fields":["bars.close"]}]
    })
}

fn bundle(value: Value) -> AppBundle {
    serde_json::from_value(value).unwrap()
}
fn rejected(value: Value) {
    if let Ok(app) = serde_json::from_value::<AppBundle>(value) {
        assert!(
            validate_bundle(&app).is_err(),
            "accepted invalid bundle: {:?}",
            app.inputs
        );
    }
}

#[test]
fn strategy_round_trip_and_saved_config() {
    let value = sample();
    let app = bundle(value.clone());
    validate_bundle(&app).unwrap();
    assert_eq!(serde_json::to_value(&app).unwrap(), value);
    for (id, val) in [
        ("period", "2"),
        ("period", "10"),
        ("toggle", "true"),
        ("toggle", "false"),
    ] {
        validate_config(&app, &BTreeMap::from([(id.into(), val.into())])).unwrap();
    }
    for (id, val) in [
        ("period", "1"),
        ("period", "11"),
        ("period", "03"),
        ("period", "+3"),
        ("period", "true"),
        ("toggle", "1"),
        ("toggle", "True"),
        ("unknown", "3"),
    ] {
        assert!(validate_config(&app, &BTreeMap::from([(id.into(), val.into())])).is_err());
    }
}

#[test]
fn duplicate_json_keys_fail_before_map_collection() {
    let text = sample().to_string();
    for (key, extra) in [
        ("entry", "\"index.html\""),
        (
            "index.html",
            "{\"media_type\":\"text/html\",\"content\":\"x\"}",
        ),
        ("content", "\"x\""),
        ("min", "2"),
        ("revision", "\"2\""),
        ("session", "\"other\""),
    ] {
        let prefix = format!("\"{key}\":");
        let bad = text.replacen(&prefix, &format!("{prefix}{extra},{prefix}"), 1);
        assert!(serde_json::from_str::<AppBundle>(&bad).is_err(), "{key}");
    }
}

#[test]
fn objects_are_strict_at_every_level() {
    for path in [
        "",
        "/assets/index.html",
        "/inputs/0",
        "/inputs/1",
        "/sources/0",
        "/sources/0/key",
    ] {
        let mut v = sample();
        v.pointer_mut(path).unwrap()["extra"] = json!(true);
        assert!(serde_json::from_value::<AppBundle>(v).is_err(), "{path}");
    }
    for (path, bad) in [
        ("/assets/index.html", json!(["text/html", "x"])),
        ("/inputs/0", json!(["period", "integer", 3, 2, 10])),
        ("/sources/0/key", json!(["s", "simulation", "i"])),
        (
            "/sources/0",
            json!([{"session":"s","kind":"simulation","id":"i"},"1",["bars.close"]]),
        ),
        ("/inputs/0/default", json!("3")),
        ("/inputs/1/default", json!(1)),
        ("/inputs/0/kind", json!(0)),
        ("/outputs/0", json!(0)),
        ("/sources/0/revision", json!(1)),
        ("/assets/index.html/content", json!([255])),
    ] {
        let mut v = sample();
        *v.pointer_mut(path).unwrap() = bad;
        assert!(serde_json::from_value::<AppBundle>(v).is_err(), "{path}");
    }
    let v = sample();
    assert!(serde_json::from_value::<AppBundle>(json!([
        v["entry"],
        v["assets"],
        v["summary"],
        v["inputs"],
        v["outputs"],
        v["sources"]
    ]))
    .is_err());
}

#[test]
fn entry_paths_and_media_must_match() {
    for path in [
        "",
        "/a.js",
        "C:/a.js",
        "../a.js",
        "lib/./a.js",
        "lib//a.js",
        "lib/../a.js",
        "lib\\a.js",
        "https://a.js",
        "%2e%2e/a.js",
        "x?y.js",
        "x#y.js",
        "a.js\0.js",
        "a.css",
        "a.png",
        "a.JS",
    ] {
        let mut v = sample();
        v["assets"][path] = json!({"media_type":"text/javascript","content":"x"});
        rejected(v);
    }
    for (path, bad) in [
        ("/entry", json!("./index.html")),
        ("/assets", json!({})),
        (
            "/assets",
            json!({"a.html":{"media_type":"text/html","content":"x"}}),
        ),
        ("/assets/index.html/media_type", json!("text/css")),
        ("/assets/index.html/media_type", json!("text/plain")),
        ("/assets/index.html/content", json!("")),
    ] {
        let mut v = sample();
        *v.pointer_mut(path).unwrap() = bad;
        rejected(v);
    }
}

#[test]
fn file_and_decoded_utf8_budgets_are_inclusive() {
    let mut v = sample();
    for i in 1..64 {
        v["assets"][format!("lib/{i}.js")] = json!({"media_type":"text/javascript","content":"x"});
    }
    let mut app = bundle(v.clone());
    validate_bundle(&app).unwrap();
    app.assets.insert(
        "a.css".into(),
        Asset {
            media_type: MediaType::Css,
            content: "x".into(),
        },
    );
    assert!(validate_bundle(&app).is_err());
    v["assets"]["a.css"] = json!({"media_type":"text/css","content":"x"});
    rejected(v);
    let mut v = sample();
    v["assets"]["a.css"] = json!({"media_type":"text/css","content":"中"});
    v["assets"]["index.html"]["content"] = json!("x".repeat(2 * 1024 * 1024 - 3));
    validate_bundle(&bundle(v.clone())).unwrap();
    v["assets"]["a.css"]["content"] = json!("中x");
    rejected(v);
}

#[test]
fn invalid_declarations_and_metadata() {
    for (path, bad) in [
        ("/summary", json!(" \n")),
        ("/summary", json!("中".repeat(683))),
        ("/inputs/0/id", json!("")),
        ("/inputs/0/min", json!(0)),
        ("/inputs/0/min", json!(11)),
        ("/inputs/0/default", json!(11)),
        ("/inputs/0/default", json!(1)),
        ("/inputs/1/id", json!("period")),
        ("/outputs/0", json!("save_version")),
        ("/outputs/0", json!("publish")),
        ("/sources/0/key/kind", json!("canvas")),
        ("/sources/0/key/session", json!("")),
        ("/sources/0/key/id", json!("")),
        ("/sources/0/revision", json!("0")),
        ("/sources/0/fields", json!([])),
        ("/sources/0/fields", json!(["bars.close", "bars.close"])),
        ("/sources/0/fields", json!(["bars.secret"])),
        ("/sources/0/fields", json!(["bars"])),
    ] {
        let mut v = sample();
        *v.pointer_mut(path).unwrap() = bad;
        rejected(v);
    }
    let mut v = sample();
    v["inputs"][1]["min"] = json!(1);
    rejected(v);
    let mut v = sample();
    let source = v["sources"][0].clone();
    v["sources"].as_array_mut().unwrap().push(source);
    rejected(v);
}

#[test]
fn tagged_inputs_never_decode_positional_variants() {
    for value in [
        json!(["integer", "period", 2, 10, 3]),
        json!(["boolean", "toggle", false]),
        json!(["integer",{"id":"period","min":2,"max":10,"default":3}]),
    ] {
        assert!(
            serde_json::from_value::<InputSpec>(value.clone()).is_err(),
            "{value}"
        );
    }
}

#[test]
fn metadata_limits_apply_to_in_memory_bundles() {
    let mut app = bundle(sample());
    app.summary = "x".repeat(2048);
    app.inputs = (0..32)
        .map(|i| InputSpec::Boolean {
            id: format!("flag_{i}"),
            default: false,
        })
        .collect();
    let source = app.sources[0].clone();
    app.sources = (0..8)
        .map(|i| {
            let mut s = source.clone();
            s.key.id = format!("simulation_{i}");
            s
        })
        .collect();
    validate_bundle(&app).unwrap();
    app.sources.push(source);
    assert!(validate_bundle(&app).is_err());
    app.sources.pop();
    app.inputs.push(InputSpec::Boolean {
        id: "extra".into(),
        default: true,
    });
    assert!(validate_bundle(&app).is_err());
    app.inputs.pop();
    app.sources[0].key.kind = ResourceKind::File;
    assert!(validate_bundle(&app).is_err());
}

#[test]
fn snapshot_needs_a_revision_and_individual_bar_fields() {
    let mut v = sample();
    v["sources"][0]["fields"] = json!([
        "bars.symbol",
        "bars.timestamp",
        "bars.open",
        "bars.high",
        "bars.low",
        "bars.close",
        "bars.volume"
    ]);
    validate_bundle(&bundle(v.clone())).unwrap();
    v["sources"][0].as_object_mut().unwrap().remove("revision");
    assert!(serde_json::from_value::<AppBundle>(v).is_err());
}

#[test]
fn raw_wire_requires_utf8_and_preserves_the_strategy() {
    let mut wire = serde_json::to_vec(&sample()).unwrap();
    let app: AppBundle = serde_json::from_slice(&wire).unwrap();
    assert_eq!(app.assets["index.html"].content, STRATEGY);
    let start = wire.iter().position(|b| *b == b'<').unwrap();
    wire[start] = 0xff;
    assert!(serde_json::from_slice::<AppBundle>(&wire).is_err());
}

fn version() -> Value {
    json!({"key":{"session":"session:1","kind":"application","id":"app-1"},
        "revision":"1","parent":null,"bundle":sample(),"config":{"period":"3"}})
}

#[test]
fn application_version_round_trip_and_legacy_schema() {
    let first: AppVersion = serde_json::from_value(version()).unwrap();
    validate_version(&first).unwrap();
    assert_eq!(first.key.kind, ResourceKind::Application);
    assert_eq!(serde_json::to_value(&first).unwrap(), version());
    let mut fork = first.clone();
    fork.parent = Some(first.revision);
    fork.revision = Revision(u64::MAX);
    fork.config.insert("period".into(), "4".into());
    validate_version(&fork).unwrap();
    assert_eq!(
        serde_json::from_str::<AppVersion>(&serde_json::to_string(&fork).unwrap()).unwrap(),
        fork
    );
    let schema = serde_json::to_string(&schemars::schema_for!(ResourceKey)).unwrap();
    assert!(schema.contains("document") && schema.contains("sheet"));
    assert!(!schema.contains("simulation") && !schema.contains("application"));
}

#[test]
fn application_version_checks_key_history_bundle_and_config() {
    let mut value: AppVersion = serde_json::from_value(version()).unwrap();
    for (revision, parent) in [
        (0, None),
        (1, Some(1)),
        (2, None),
        (2, Some(0)),
        (2, Some(2)),
        (2, Some(3)),
    ] {
        value.revision = Revision(revision);
        value.parent = parent.map(Revision);
        assert!(validate_version(&value).is_err());
    }
    value.parent = Some(Revision(1));
    validate_version(&value).unwrap();
    value.key.kind = ResourceKind::Document;
    assert!(validate_version(&value).is_err());
    for (path, invalid) in [
        ("/key/session", json!(" ")),
        ("/key/id", json!("x\n")),
        ("/key/id", json!("x".repeat(257))),
        ("/bundle/entry", json!("missing")),
        ("/config/period", json!("11")),
        ("/config", json!({"unknown":"false"})),
    ] {
        let mut wire = version();
        *wire.pointer_mut(path).unwrap() = invalid;
        assert!(
            validate_version(&serde_json::from_value(wire).unwrap()).is_err(),
            "{path}"
        );
    }
}

#[test]
fn application_version_requires_unique_named_fields() {
    let wire = version();
    for replacement in [
        r#""config":{"period":"2","period":"3"}"#,
        r#""config":{},"config":{"period":"3"}"#,
    ] {
        let raw = wire
            .to_string()
            .replace(r#""config":{"period":"3"}"#, replacement);
        assert!(serde_json::from_str::<AppVersion>(&raw).is_err());
    }
    for (path, invalid) in [
        (
            "",
            json!([wire["key"], "1", null, sample(), wire["config"]]),
        ),
        ("/key", json!(["session:1", "application", "app-1"])),
        ("/key/kind", json!({"application":null})),
        ("/revision", json!("01")),
        ("/config", json!([])),
    ] {
        let mut v = wire.clone();
        *v.pointer_mut(path).unwrap() = invalid;
        assert!(serde_json::from_value::<AppVersion>(v).is_err(), "{path}");
    }
}

#[test]
fn application_summary_is_strict_and_consistent() {
    let base = json!({"key":version()["key"],"revision":"1","summary":"授权摘要","runnable":true});
    for reason in [None, Some("remote_read_only"), Some("runtime_unavailable")] {
        let mut wire = base.clone();
        if let Some(reason) = reason {
            wire["reason"] = json!(reason);
            wire["runnable"] = json!(false);
        }
        let summary: AppSummary = serde_json::from_value(wire.clone()).unwrap();
        assert_eq!(serde_json::to_value(summary).unwrap(), wire);
        wire["runnable"] = json!(reason.is_some());
        assert!(serde_json::from_value::<AppSummary>(wire).is_err());
    }
    let mut invalid_reason = base.clone();
    invalid_reason["runnable"] = json!(false);
    for reason in [
        json!("unknown"),
        json!({"remote_read_only":null}),
        json!(null),
    ] {
        invalid_reason["reason"] = reason;
        assert!(serde_json::from_value::<AppSummary>(invalid_reason.clone()).is_err());
    }
    let mut boundary = base.clone();
    boundary["summary"] = json!("é".repeat(MAX_SUMMARY_BYTES / 2));
    assert!(serde_json::from_value::<AppSummary>(boundary).is_ok());
    for (field, value) in [
        ("key", sample()["sources"][0]["key"].clone()),
        ("key", json!(["session:1", "application", "app-1"])),
        ("revision", json!("0")),
        ("summary", json!(" \n")),
        ("summary", json!("é".repeat(MAX_SUMMARY_BYTES / 2 + 1))),
        ("reason", json!("unknown")),
    ] {
        let mut wire = base.clone();
        wire[field] = value;
        assert!(serde_json::from_value::<AppSummary>(wire).is_err());
    }
    for private in ["bundle", "sources", "config", "content", "snapshot"] {
        let mut wire = base.clone();
        wire[private] = json!("secret");
        assert!(serde_json::from_value::<AppSummary>(wire).is_err());
    }
    assert!(
        serde_json::from_value::<AppSummary>(json!([base["key"], "1", "text", true, null]))
            .is_err()
    );
}
