use super::*;
use serde_json::{json, Value};

fn example() -> Value {
    json!({"catalog_version":2,"id":"estimate","fallback":"预计总价 40 元","complete":true,
        "layout":[{"id":"count"},{"id":"table"},{"id":"chart"}],
        "components":[{"type":"input","id":"count","label":"数量"},
            {"type":"table","id":"table","reference":"prices"},
            {"type":"chart","id":"chart","reference":"prices"}],
        "inputs":{"count":"2"},"series":[{"id":"prices","multiplier":"count",
            "rows":[{"label":"甲","value":20}]}]})
}

fn first() -> Value {
    let mut v = example();
    v["complete"] = json!(false);
    for key in ["layout", "components"] {
        v[key].as_array_mut().unwrap().truncate(1);
    }
    v["series"] = json!([]);
    v
}

fn rejected(v: Value) {
    let mut stream = AnswerStream::default();
    assert!(
        stream
            .update(Revision(0), v.to_string().as_bytes())
            .is_err(),
        "{v}"
    );
    assert_eq!(stream.revision(), Revision(0));
    assert!(stream.current().is_none());
}

#[test]
fn streamed_reordering_completion_and_retries_match_batch() {
    let mut stream = AnswerStream::default();
    let mut mid = example();
    mid["complete"] = json!(false);
    mid["layout"].as_array_mut().unwrap().reverse();
    mid["components"].as_array_mut().unwrap().reverse();
    mid["series"][0]["rows"] = json!([]);
    for (i, v) in [first(), mid, example()].into_iter().enumerate() {
        let bytes = v.to_string();
        for _ in 0..2 {
            stream.update(Revision(i as u64), bytes.as_bytes()).unwrap();
        }
        assert_eq!(stream.revision(), Revision(i as u64 + 1));
    }
    let batch: AnswerBlock = serde_json::from_value(example()).unwrap();
    let mut decoded = AnswerStream::default();
    decoded.update_block(Revision(0), batch).unwrap();
    assert_eq!(stream.current(), decoded.current());
    assert!(stream
        .update(Revision(3), first().to_string().as_bytes())
        .is_err());
    let presentation = stream.present("session", "run").unwrap();
    let wire = serde_json::to_value(presentation).unwrap();
    assert_eq!(
        wire,
        json!({"session_instance":"session","run_id":"run","revision":"3","block":example()})
    );
    rejected(wire);
}

#[test]
fn invalid_updates_never_replace_last_good_snapshot() {
    let mut stream = AnswerStream::default();
    let mut mid = example();
    mid["complete"] = json!(false);
    stream
        .update(Revision(0), mid.to_string().as_bytes())
        .unwrap();
    let last = stream.current().cloned();
    let bytes = example().to_string();
    for end in 0..bytes.len() {
        assert!(stream
            .update(Revision(1), &bytes.as_bytes()[..end])
            .is_err());
    }
    for stale in [0, 2] {
        assert!(stream.update(Revision(stale), bytes.as_bytes()).is_err());
    }
    for (path, change) in [
        ("/id", json!("other")),
        ("/inputs/count", json!("3")),
        ("/components/0/label", json!("重量")),
        ("/components/1/type", json!("chart")),
        ("/series/0/multiplier", Value::Null),
        ("/series/0/rows/0/value", json!(21)),
    ] {
        let mut v = example();
        *v.pointer_mut(path).unwrap() = change;
        assert!(stream
            .update(Revision(1), v.to_string().as_bytes())
            .is_err());
    }
    assert!(stream
        .update(Revision(1), first().to_string().as_bytes())
        .is_err());
    assert_eq!(stream.current(), last.as_ref());
    assert_eq!(stream.revision(), Revision(1));
}

#[test]
fn closed_catalog_and_local_references_only() {
    for key in [
        "revision",
        "run_id",
        "session_instance",
        "permissions",
        "action",
    ] {
        let mut v = example();
        v[key] = json!("x");
        rejected(v);
    }
    for (path, change) in [
        ("/catalog_version", json!(1)),
        ("/catalog_version", json!(3)),
        ("/components/1/type", json!("iframe")),
        ("/components/2/reference", json!("other")),
        ("/series/0/multiplier", json!("table")),
        ("/inputs", json!({"chart":"1"})),
        ("/layout/2/id", json!("table")),
        ("/components/2/id", json!("table")),
        ("/fallback", json!("  ")),
        ("/components/0/label", json!("JaVa\nScript:alert(1)")),
        ("/series/0/rows/0/label", json!("<script>")),
        ("/series/0/rows/0/value", json!(1.1)),
    ] {
        let mut v = example();
        *v.pointer_mut(path).unwrap() = change;
        rejected(v);
    }
    for c in [
        json!({"type":"button","id":"table","label":"go","action":{"type":"send_to_chat","fields":["count"]}}),
        json!({"type":"embed","id":"table","reference":"prices","role":"grid"}),
        json!({"type":"design_selection","id":"table","options":["x"]}),
    ] {
        let mut v = example();
        v["components"][1] = c;
        rejected(v);
    }
    let mut v = example();
    v["series"][0]["url"] = json!("https://example.org");
    rejected(v);
    let mut v = example();
    v["series"] = json!([v["series"][0], v["series"][0]]);
    rejected(v);
    let duplicate = example()
        .to_string()
        .replace("\"count\":\"2\"", "\"count\":\"1\",\"count\":\"2\"");
    assert!(AnswerStream::default()
        .update(Revision(0), duplicate.as_bytes())
        .is_err());
}

#[test]
fn numeric_and_total_budgets() {
    for bad in ["-1", "10001", "+1", "", "1.0"] {
        let mut v = example();
        v["inputs"]["count"] = json!(bad);
        rejected(v);
    }
    for n in [i64::MIN, 9_007_199_254_740_992, 4_503_599_627_370_496] {
        let mut v = example();
        v["series"][0]["rows"][0]["value"] = json!(n);
        rejected(v);
    }
    let mut v = example();
    v["inputs"] = json!({});
    v["series"][0]["multiplier"] = Value::Null;
    v["series"][0]["rows"][0]["value"] = json!(-9_007_199_254_740_991i64);
    serde_json::from_value::<AnswerBlock>(v.clone())
        .unwrap()
        .validate()
        .unwrap();
    v["series"][0]["rows"] = json!(vec![json!({"label":"x","value":1}); 256]);
    serde_json::from_value::<AnswerBlock>(v.clone())
        .unwrap()
        .validate()
        .unwrap();
    v["series"]
        .as_array_mut()
        .unwrap()
        .push(json!({"id":"more","rows":[{"label":"x","value":1}]}));
    rejected(v);
    let mut bytes = example().to_string();
    bytes.push_str(&" ".repeat(16384 - bytes.len()));
    AnswerStream::default()
        .update(Revision(0), bytes.as_bytes())
        .unwrap();
    bytes.push(' ');
    assert!(AnswerStream::default()
        .update(Revision(0), bytes.as_bytes())
        .is_err());
}

#[test]
fn bounded_text_stream() {
    let mut stream = AnswerStream::default();
    let mut v = first();
    v["inputs"] = json!({});
    for i in 0..33 {
        v["components"][0] = json!({"type":"text","id":"count","text":"a".repeat(i+1)});
        assert_eq!(
            stream
                .update(Revision(i as u64), v.to_string().as_bytes())
                .is_ok(),
            i < 32
        );
    }
    assert_eq!(stream.revision(), Revision(32));
}

#[test]
fn schema_advertises_only_allowed_components() {
    let schema = serde_json::to_value(schemars::schema_for!(AnswerBlock)).unwrap();
    for object in [
        &schema,
        &schema["$defs"]["Placement"],
        &schema["$defs"]["AnswerSeries"],
        &schema["$defs"]["AnswerRow"],
    ] {
        assert_eq!(object["type"], "object");
        assert_eq!(object["additionalProperties"], false);
    }
    let variants = schema["properties"]["components"]["items"]["oneOf"]
        .as_array()
        .unwrap();
    let mut names = variants
        .iter()
        .map(|v| v["properties"]["type"]["const"].as_str().unwrap())
        .collect::<Vec<_>>();
    names.sort();
    assert_eq!(names, ["chart", "input", "table", "text"]);
}

#[test]
fn legacy_surface_and_layout_limits_are_preserved() {
    use crate::workbench::catalog::{can_present_catalog, Surface, MAX_DEPTH};
    let legacy = json!({"catalog_version":1,"surface_kind":"form","layout":[{"id":"name"}],"components":[{"type":"input","id":"name","label":"姓名"}],"inputs":{},"references":[],"complete":true});
    let surface = serde_json::from_value::<Surface>(legacy.clone()).unwrap();
    assert!(valid_layout(&surface.components, &surface.layout));
    assert_eq!(serde_json::to_value(surface).unwrap(), legacy);
    let mut positional = legacy.clone();
    positional["layout"][0] = json!(["name", null]);
    let surface = serde_json::from_value::<Surface>(positional).unwrap();
    assert_eq!(serde_json::to_value(surface).unwrap(), legacy);
    assert!(can_present_catalog(1, true, false));
    assert!(!can_present_catalog(2, true, false));
    for size in [MAX_DEPTH, MAX_DEPTH + 1, MAX_COMPONENTS, MAX_COMPONENTS + 1] {
        let components: Vec<_> = (0..size)
            .map(|i| Component::Text {
                id: i.to_string(),
                text: "x".into(),
            })
            .collect();
        let mut layout: Vec<_> = (0..size)
            .map(|i| Placement {
                id: i.to_string(),
                parent: i.checked_sub(1).map(|p| p.to_string()),
            })
            .collect();
        assert_eq!(valid_layout(&components, &layout), size <= MAX_DEPTH);
        layout[0].parent = Some("1".into());
        assert!(!valid_layout(&components, &layout));
        layout[0].parent = Some("unknown".into());
        assert!(!valid_layout(&components, &layout));
        layout.iter_mut().for_each(|p| p.parent = None);
        assert_eq!(valid_layout(&components, &layout), size <= MAX_COMPONENTS);
    }
}

#[test]
fn existing_source_and_component_bindings_survive_reordering() {
    let mut old = example();
    old["complete"] = json!(false);
    let mut stream = AnswerStream::default();
    stream
        .update(Revision(0), old.to_string().as_bytes())
        .unwrap();
    let mut next = example();
    next["series"]
        .as_array_mut()
        .unwrap()
        .push(json!({"id":"more","rows":[{"label":"x","value":1}]}));
    next["components"][1]["reference"] = json!("more");
    assert_eq!(
        stream.update(Revision(1), next.to_string().as_bytes()),
        Err(AnswerError::Conflict)
    );
    next["components"][1]["reference"] = json!("prices");
    next["series"].as_array_mut().unwrap().reverse();
    assert_eq!(
        stream.update(Revision(1), next.to_string().as_bytes()),
        Ok(Revision(2))
    );
}

#[test]
fn validate_limits_typed_blocks_and_multiplier_extremes() {
    for factor in ["0", "10000"] {
        let mut v = example();
        v["inputs"]["count"] = json!(factor);
        let mut block: AnswerBlock = serde_json::from_value(v).unwrap();
        block.validate().unwrap();
        block.series[0].rows[0].value = i64::MAX;
        assert_eq!(block.validate(), Err(AnswerError::InvalidBlock));
        block.series[0].rows[0].value = 0;
        block.fallback = "x".repeat(MAX_ANSWER_BYTES);
        assert_eq!(block.validate(), Err(AnswerError::LimitExceeded));
    }
}

#[test]
fn multiplier_is_safe_for_every_local_choice_even_when_initially_zero_or_omitted() {
    for defaults in [json!({"count":"0"}), json!({}), json!({"count":"1"})] {
        let mut v = example();
        v["inputs"] = defaults;
        v["series"][0]["rows"][0]["value"] = json!(-900_719_925_474i64);
        serde_json::from_value::<AnswerBlock>(v.clone())
            .unwrap()
            .validate()
            .unwrap();
        v["series"][0]["rows"][0]["value"] = json!(-900_719_925_475i64);
        rejected(v);
    }
}

#[test]
fn omitted_input_default_cannot_be_replaced_later() {
    let mut initial = first();
    initial["inputs"] = json!({});
    let mut stream = AnswerStream::default();
    stream
        .update(Revision(0), initial.to_string().as_bytes())
        .unwrap();
    assert_eq!(
        stream.update(Revision(1), example().to_string().as_bytes()),
        Err(AnswerError::Conflict)
    );
    assert_eq!(stream.revision(), Revision(1));
}

#[test]
fn chat_answer_requires_core_coordinates_and_valid_inline_data() {
    let mut stream = AnswerStream::default();
    stream
        .update(Revision(0), example().to_string().as_bytes())
        .unwrap();
    let event = ChatAnswer {
        session_key: "session".into(),
        answer: stream.present("instance", "run").unwrap(),
    };
    assert!(event.is_valid());
    let wire = serde_json::to_value(&event).unwrap();
    assert_eq!(
        serde_json::from_value::<ChatAnswer>(wire.clone()).unwrap(),
        event
    );
    for path in ["/session_key", "/answer/session_instance", "/answer/run_id"] {
        let mut bad = wire.clone();
        *bad.pointer_mut(path).unwrap() = json!(" ");
        assert!(!serde_json::from_value::<ChatAnswer>(bad)
            .unwrap()
            .is_valid());
    }
    for revision in [0, MAX_ANSWER_SNAPSHOTS + 1] {
        let mut bad = event.clone();
        bad.answer.revision = Revision(revision);
        assert!(!bad.is_valid());
    }
    let mut bad = event;
    bad.answer.block.catalog_version = 3;
    assert!(!bad.is_valid());
    let mut forged = wire;
    forged["user"] = json!("owner");
    assert!(serde_json::from_value::<ChatAnswer>(forged).is_err());
}

#[test]
fn positional_answers_never_replace_the_last_snapshot() {
    assert!(serde_json::from_value::<AnswerRow>(json!(["甲", 20])).is_err());
    assert!(serde_json::from_value::<AnswerSeries>(json!(["prices", null, []])).is_err());
    let valid = example();
    let mut stream = AnswerStream::default();
    stream
        .update(Revision(0), first().to_string().as_bytes())
        .unwrap();
    let last = stream.current().cloned();
    for (path, positional) in [
        (
            "",
            json!([
                2,
                "estimate",
                "预计总价 40 元",
                true,
                valid["layout"],
                valid["components"],
                valid["inputs"],
                valid["series"]
            ]),
        ),
        ("/layout/0", json!(["count", null])),
        ("/components/0", json!(["input", "count", "数量"])),
        (
            "/series/0",
            json!(["prices", "count", valid["series"][0]["rows"]]),
        ),
        ("/series/0/rows/0", json!(["甲", 20])),
    ] {
        let mut bad = valid.clone();
        *bad.pointer_mut(path).unwrap() = positional;
        assert_eq!(
            stream.update(Revision(1), bad.to_string().as_bytes()),
            Err(AnswerError::InvalidJson),
            "{path}"
        );
        assert!(
            serde_json::from_value::<AnswerBlock>(bad).is_err(),
            "{path}"
        );
        assert_eq!(stream.current(), last.as_ref());
        assert_eq!(stream.revision(), Revision(1));
    }
    let duplicate = valid
        .to_string()
        .replace("\"value\":20", "\"value\":0,\"value\":20");
    assert_eq!(
        stream.update(Revision(1), duplicate.as_bytes()),
        Err(AnswerError::InvalidJson)
    );
    assert_eq!(stream.current(), last.as_ref());
    assert_eq!(
        stream.update(Revision(1), valid.to_string().as_bytes()),
        Ok(Revision(2))
    );
}

#[test]
fn answer_envelopes_require_objects_and_support_flattened_events() {
    use crate::events::StreamEvent;
    let presented = json!({"session_instance":"i","run_id":"r","revision":"1","block":example()});
    let positional = json!(["i", "r", "1", example()]);
    assert!(serde_json::from_value::<PresentedAnswer>(positional.clone()).is_err());
    assert!(
        serde_json::from_value::<ChatAnswer>(json!({"session_key":"s","answer":positional}))
            .is_err()
    );
    assert!(serde_json::from_value::<ChatAnswer>(json!(["s", presented])).is_err());
    let mut wire = presented;
    wire["type"] = json!("chat_answer");
    wire["session_key"] = json!("s");
    let event: StreamEvent = serde_json::from_slice(wire.to_string().as_bytes()).unwrap();
    assert_eq!(serde_json::to_value(event).unwrap(), wire);
    wire["block"]["layout"][0] = json!(["count", null]);
    assert!(serde_json::from_value::<StreamEvent>(wire).is_err());
}
