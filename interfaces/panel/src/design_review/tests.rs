use super::DesignReviewModel;
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Value};

fn key() -> Value {
    json!({"session_instance":"session-1","review_id":"choices","revision":"9007199254740993"})
}

fn source(index: usize) -> Value {
    json!({"canvas_id":"same","revision":(9007199254740992u64+index as u64).to_string()})
}

fn reply() -> Value {
    let mut options: Vec<_> = (0..3)
        .map(|i| json!({"source":source(i),"annotations":[],"decision":null,"interaction":null}))
        .collect();
    options[2]["interaction"] = json!({"input":"box","action":"toggle","targets":["item"]});
    json!({"session_instance":key()["session_instance"],"review":{
        "review_id":"choices","revision":key()["revision"],"sources":options,
        "derived":{"appearance":{"source":source(0),"element_id":"box"},
        "layout":{"source":source(1),"element_id":"box"},"behavior":source(2),
        "interaction":{"input":"box","action":"filter","targets":["item"]}}}})
}

fn drawing(index: usize) -> Value {
    let shape = |id, text| json!({"type":"text","id":id,"text":text,"x":index+1,"y":0,"w":40,"h":10,"z":"a1","style":{"color":"blue"}});
    json!({"title":"demo","shapes":[shape("box",format!("input{index}")),shape("item",format!("Match{index}"))],"decks":[],"timeline":null})
}

fn request(index: usize, chunk: usize) -> Value {
    let mut req = key();
    req["source"] = source(index);
    req["chunk"] = json!(chunk);
    req
}

fn parts(index: usize, bytes: &[u8]) -> Vec<Value> {
    bytes
        .chunks(524288)
        .enumerate()
        .map(|(i, b)| {
            let mut part = request(index, i);
            part["chunks"] = json!(bytes.len().div_ceil(524288));
            part["data"] = json!(b
                .chunks(49152)
                .map(|s| STANDARD.encode(s))
                .collect::<Vec<_>>());
            part
        })
        .collect()
}

fn single(i: usize) -> Value {
    parts(i, drawing(i).to_string().as_bytes()).remove(0)
}

fn closed(model: &DesignReviewModel) {
    assert!(model.review().is_null());
    for which in [source(0), Value::Null] {
        assert!(model.preview(which.clone()).is_null());
        assert!(model.visible_targets(which, String::new(), true).is_null());
    }
}

#[test]
fn ordered_snapshots_keep_composed_filter_after_c_changes_to_toggle() {
    let mut model = DesignReviewModel::new();
    assert_eq!(model.begin(key(), reply()), request(0, 0));
    let mut doc = drawing(0);
    doc["title"] = json!("标".repeat(200000));
    let mut wire = doc.to_string();
    // Split the same UTF-8 string at both segment and chunk boundaries.
    while wire.is_char_boundary(49152) || wire.is_char_boundary(524288) {
        wire.insert(0, ' ');
    }
    for (i, part) in parts(0, wire.as_bytes()).into_iter().enumerate() {
        closed(&model);
        assert_eq!(
            model.accept(part),
            if i == 0 { request(0, 1) } else { request(1, 0) }
        );
    }
    assert_eq!(model.accept(single(1)), request(2, 0));
    closed(&model);
    assert_eq!(model.accept(single(2)), json!(true));
    assert_eq!(model.review(), reply()["review"]);
    for i in 0..3 {
        assert_eq!(
            model.preview(source(i))["shapes"][0]["text"],
            format!("input{i}")
        );
    }
    assert!(model.preview(source(3)).is_null());
    let derived = model.preview(Value::Null);
    assert_eq!(derived["shapes"][0]["text"], "input0");
    assert_eq!(derived["shapes"][0]["x"], 2.0);
    assert_eq!(derived["shapes"][1]["text"], "Match2");
    for (which, q, expanded, expected) in [
        (Value::Null, "MATCH2", false, json!(["item"])),
        (Value::Null, "Match0", true, json!([])),
        (source(2), "", false, json!([])),
        (source(2), "xx", true, json!(["item"])),
    ] {
        assert_eq!(model.visible_targets(which, q.into(), expanded), expected);
    }
    assert!(model.accept(single(2)).is_null());
    closed(&model);
}

#[test]
fn malformed_identity_or_projection_and_invalid_final_review_fail_closed() {
    let mut model = DesignReviewModel::new();
    for (field, v) in [
        ("revision", json!(9007199254740992u64)),
        ("review_id", json!("other")),
        ("session_instance", json!("wrong")),
        ("extra", Value::Null),
    ] {
        let mut k = key();
        k[field] = v;
        assert!(model.begin(k, reply()).is_null());
        closed(&model);
    }
    for field in ["owner_user_id", "project_id", "assets", "timeline", "decks"] {
        let mut doc = drawing(0);
        if doc.get(field).is_some() {
            doc.as_object_mut().unwrap().remove(field);
        } else {
            doc[field] = Value::Null;
        }
        model.begin(key(), reply());
        assert!(model
            .accept(parts(0, doc.to_string().as_bytes()).remove(0))
            .is_null());
        closed(&model);
    }
    for field in ["review_id", "revision"] {
        let mut changed = reply();
        changed["review"][field] = json!("2");
        assert!(model.begin(key(), changed).is_null());
        closed(&model);
    }
    let mut bad = reply();
    bad["review"]["derived"]["interaction"]["targets"] = json!(["missing"]);
    assert_eq!(model.begin(key(), bad), request(0, 0));
    model.accept(single(0));
    model.accept(single(1));
    assert!(model.accept(single(2)).is_null());
    closed(&model);
}

#[test]
fn mixed_replayed_or_noncanonical_chunks_invalidate_the_load() {
    let mut model = DesignReviewModel::new();
    for (field, v) in [
        ("revision", json!("3")),
        ("session_instance", json!("new")),
        ("review_id", json!("other")),
        ("source", source(1)),
        ("chunk", json!(1)),
        ("chunks", json!(0)),
        ("chunks", json!(17)),
        ("chunks", json!(2)),
        ("data", json!([])),
        ("data", json!([""])),
        ("data", json!(["@@@@"])),
        ("data", json!(["e30=", "e30="])),
        ("data", json!(["A".repeat(65540)])),
        ("extra", json!(0)),
    ] {
        model.begin(key(), reply());
        let mut part = single(0);
        part[field] = v;
        assert!(model.accept(part).is_null(), "{field}");
        closed(&model);
        assert!(model.accept(single(0)).is_null());
    }
    let mut wire = drawing(0).to_string().into_bytes();
    wire.resize(2 * 524288, b' ');
    let mut split = parts(0, &wire);
    for bad in [split[0].clone(), {
        split[1]["chunks"] = json!(3);
        split[1].clone()
    }] {
        model.begin(key(), reply());
        assert_eq!(model.accept(split[0].clone()), request(0, 1));
        assert!(model.accept(bad).is_null());
        closed(&model);
    }
}

#[test]
fn eight_mib_projection_never_reserves_past_the_document_limit() {
    let mut model = DesignReviewModel::new();
    model.begin(key(), reply());
    let mut wire = drawing(0).to_string().into_bytes();
    wire.resize(8 * 1024 * 1024, b' ');
    for (index, part) in parts(0, &wire).into_iter().enumerate() {
        let next = model.accept(part);
        assert!(model.load.as_ref().unwrap().bytes.capacity() <= wire.len());
        assert_eq!(
            next,
            if index == 15 {
                request(1, 0)
            } else {
                request(0, index + 1)
            }
        );
    }
    model.begin(key(), reply());
    wire.push(b' ');
    assert!(model.accept(parts(0, &wire).remove(0)).is_null());
    closed(&model);
}

#[test]
fn invalid_utf8_or_oversized_last_segment_fails_before_next_source() {
    let mut model = DesignReviewModel::new();
    let mut oversized = drawing(0).to_string().into_bytes();
    oversized.resize(524289, b' ');
    for raw in [vec![0xff], oversized] {
        model.begin(key(), reply());
        let mut part = single(0);
        part["data"] = json!(raw
            .chunks(49152)
            .map(|s| STANDARD.encode(s))
            .collect::<Vec<_>>());
        assert!(model.accept(part).is_null());
        closed(&model);
    }
}

#[test]
fn drawing_requires_exactly_one_of_each_projection_field() {
    let mut model = DesignReviewModel::new();
    let doc = drawing(0);
    let wire = doc.to_string();
    let mut invalid = vec![json!([doc["title"], doc["shapes"], [], null]).to_string()];
    for (name, value) in doc.as_object().unwrap() {
        let mut missing = doc.clone();
        missing.as_object_mut().unwrap().remove(name);
        invalid.push(missing.to_string());
        invalid.push(format!("{{\"{name}\":{value},{}", &wire[1..]));
    }
    invalid.push(format!(r#"{{"sh\u0061pes":[],{}"#, &wire[1..]));
    for raw in invalid {
        model.begin(key(), reply());
        assert!(
            model.accept(parts(0, raw.as_bytes()).remove(0)).is_null(),
            "{raw}"
        );
        closed(&model);
    }
}

#[test]
fn visible_targets_follow_loaded_snapshot_and_protocol_order() {
    let mut model = DesignReviewModel::new();
    for (label, expected) in [
        ("中文École", json!(["other", "item"])),
        ("不同", json!(["other"])),
    ] {
        let mut header = reply();
        header["review"]["derived"]["interaction"]["targets"] = json!(["other", "item"]);
        model.begin(key(), header);
        closed(&model);
        model.accept(single(0));
        model.accept(single(1));
        let mut doc = drawing(2);
        doc["shapes"][1]["text"] = json!(label);
        let mut other = doc["shapes"][1].clone();
        other["id"] = json!("other");
        other["text"] = json!("中文éCOLE");
        doc["shapes"].as_array_mut().unwrap().push(other);
        assert_eq!(
            model.accept(parts(2, doc.to_string().as_bytes()).remove(0)),
            json!(true)
        );
        assert_eq!(
            model.visible_targets(Value::Null, String::new(), false),
            json!(["other", "item"])
        );
        assert_eq!(
            model.visible_targets(source(2), String::new(), true),
            json!(["item"])
        );
        assert!(model
            .visible_targets(source(0), String::new(), true)
            .is_null());
        assert!(model
            .visible_targets(source(3), String::new(), true)
            .is_null());
        assert_eq!(
            model.visible_targets(Value::Null, "中文éCo".into(), false),
            expected
        );
    }
    model.begin(key(), reply());
    assert!(model.accept(single(1)).is_null());
    closed(&model);
}
