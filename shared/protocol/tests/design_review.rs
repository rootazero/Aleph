use aleph_protocol::{
    canvas::{CanvasDoc, Shape},
    workbench::{design_review::*, Revision},
};
use serde_json::{from_value, json, to_value};

fn doc(id: &str, rev: u64, x: i32) -> CanvasDoc {
    from_value(json!({"id":id,"title":"Same","revision":rev,"created_at_ms":0,"updated_at_ms":0,"shapes":[
        {"type":"text","id":"box","x":x,"y":2,"w":100,"h":30,"z":"a2","text":id,"style":{"color":if id=="a" {"red"} else {"blue"}}},
        {"type":"text","id":"row","x":0,"y":60,"w":100,"h":30,"z":"a1","text":format!("{id} result")}
    ]})).unwrap()
}
fn docs() -> Vec<CanvasDoc> {
    vec![doc("a", 1, 10), doc("b", 1, 20), doc("c", 1, 30)]
}
fn source(id: &str) -> Source {
    Source {
        canvas_id: id.into(),
        revision: Revision(1),
    }
}
fn element(id: &str) -> Element {
    Element {
        source: source(id),
        element_id: "box".into(),
    }
}
fn start(d: &[CanvasDoc]) -> Review {
    Review::new(
        "review".into(),
        vec![source("a"), source("b"), source("c")],
        d,
    )
    .unwrap()
}
fn rule() -> Interaction {
    Interaction {
        input: "box".into(),
        action: Action::Filter,
        targets: vec!["row".into()],
    }
}
fn configure() -> Change {
    Change::Configure {
        source: source("c"),
        interaction: rule(),
    }
}
fn compose() -> Change {
    Change::Compose {
        appearance: element("a"),
        layout: element("b"),
        behavior: source("c"),
    }
}
#[test]
fn composed_input_and_real_targets_survive_reconfiguration() {
    let d = docs();
    let initial = start(&d);
    assert!(initial.apply(compose(), &d).is_err());
    let configured = initial.apply(configure(), &d).unwrap();
    let combined = configured.apply(compose(), &d).unwrap();
    let later = combined
        .apply(
            Change::ClearInteraction {
                source: source("c"),
            },
            &d,
        )
        .unwrap();
    assert_eq!(later.revision, Revision(4));
    assert_eq!(initial, start(&d));
    assert_eq!(d, docs());
    let restored: Review = from_value(to_value(&combined).unwrap()).unwrap();
    assert_eq!(restored, combined);
    for review in [&restored, &later] {
        let demo = review.prototype(&d).unwrap().unwrap();
        let Shape::Text {
            common,
            text,
            style,
        } = &demo.input
        else {
            panic!()
        };
        assert_eq!(
            (text.as_str(), style.color.as_str(), common.x),
            ("a", "red", 20.)
        );
        assert_eq!(demo.visible_targets("bad", false).count(), 0);
        assert_eq!(
            demo.visible_targets("C RESULT", false).next(),
            Some(&d[2].shapes[1])
        );
        assert_eq!(demo.visible_targets("", false).count(), 1);
    }
}
fn decide(id: &str) -> Change {
    Change::Decide {
        source: source(id),
        decision: Decision::Discard,
    }
}
#[test]
fn ordered_exact_versions_and_discard() {
    let mut d = docs();
    let r = start(&d).apply(configure(), &d).unwrap();
    for id in ["a", "b", "c"] {
        assert!(r
            .apply(decide(id), &d)
            .unwrap()
            .apply(compose(), &d)
            .is_err());
    }
    assert!(r.apply(decide("unknown"), &d).is_err());
    for n in [1, 2, 8, 9] {
        let versions: Vec<_> = (1..=n).map(|v| doc("a", v, 10)).collect();
        let keys = (1..=n)
            .rev()
            .map(|v| Source {
                revision: Revision(v),
                ..source("a")
            })
            .collect();
        let result = Review::new("r".into(), keys, &versions);
        assert_eq!(result.is_ok(), (2..=8).contains(&n));
        if let Ok(review) = result {
            assert_eq!(review.sources[0].source.revision, Revision(n));
        }
    }
    assert!(Review::new("r".into(), vec![source("a"); 2], &d).is_err());
    d.reverse();
    assert!(r.apply(compose(), &d).is_ok());
    d[0].revision = 2;
    assert!(r.apply(decide("a"), &d).is_err());
    d[0].revision = 1;
    let shape = d[0].shapes.pop().unwrap();
    assert!(r.apply(compose(), &d).is_err());
    d[0].shapes.extend([shape.clone(), shape]);
    assert!(r.apply(compose(), &d).is_err());
}
fn note(x: u16) -> Change {
    Change::Annotate {
        source: source("b"),
        annotation: Annotation {
            id: "n".into(),
            text: "feedback".into(),
            anchor: Anchor::Position {
                x,
                y: 0,
                width: 500,
                height: 300,
                element_id: Some("box".into()),
            },
        },
    }
}
#[test]
fn bounded_feedback_rechecks_original() {
    let mut d = docs();
    let r = start(&d);
    assert!(r.apply(note(10001), &d).is_err());
    let r = r.apply(note(10000), &d).unwrap();
    assert!(r.apply(note(0), &d).is_err());
    d[1].shapes.remove(0);
    assert!(r.apply(decide("a"), &d).is_err());
}
#[test]
fn only_local_actions_with_unique_targets() {
    let d = docs();
    let r = start(&d);
    for targets in [vec![], vec!["box"], vec!["row", "row"], vec!["missing"]] {
        assert!(r
            .apply(
                Change::Configure {
                    source: source("c"),
                    interaction: Interaction {
                        targets: targets.into_iter().map(str::to_owned).collect(),
                        ..rule()
                    }
                },
                &d
            )
            .is_err());
    }
    let toggle = Interaction {
        action: Action::Toggle,
        ..rule()
    };
    let configured = r
        .apply(
            Change::Configure {
                source: source("c"),
                interaction: toggle,
            },
            &d,
        )
        .unwrap();
    let option = &configured.sources[2];
    assert!(option.prototype(&d[..2]).is_err());
    let demo = option.prototype(&d).unwrap().unwrap();
    assert_eq!(demo.visible_targets("", false).count(), 0);
    assert_eq!(demo.visible_targets("", true).count(), 1);
}
#[test]
fn strict_wire() {
    assert!(from_value::<Change>(json!({"op":"configure","source":source("a")})).is_err());
    assert!(from_value::<Change>(
        json!({"op":"decide","source":source("a"),"decision":{"keep":null}})
    )
    .is_err());
    let mut change = to_value(configure()).unwrap();
    assert_eq!(change["source"]["revision"], "1");
    assert_eq!(from_value::<Change>(change.clone()).unwrap(), configure());
    for bad in [
        json!(["c", "1"]),
        json!({"canvas_id":"c","revision":1}),
        json!({"canvas_id":"c","revision":"1","url":"https://example.org"}),
    ] {
        change["source"] = bad;
        assert!(from_value::<Change>(change.clone()).is_err());
    }
    for bad in [
        json!("script"),
        json!({"filter":null}),
        json!("https://example.org"),
    ] {
        let mut v = to_value(configure()).unwrap();
        v["interaction"]["action"] = bad;
        assert!(from_value::<Change>(v).is_err());
    }
    assert!(
        from_value::<Change>(json!(["compose", element("a"), element("b"), source("c")])).is_err()
    );
    assert!(from_value::<Anchor>(json!(["element", "box"])).is_err());
    let mut v = to_value(compose()).unwrap();
    v.as_object_mut().unwrap().remove("layout");
    assert!(from_value::<Change>(v).is_err());
}
#[test]
fn annotation_limits_and_invalid_geometry() {
    let mut d = docs();
    let mut r = start(&d);
    let annotation = |n: usize, len: usize| Change::Annotate {
        source: source("a"),
        annotation: Annotation {
            id: format!("n{n}"),
            text: "a".repeat(len),
            anchor: Anchor::Element {
                element_id: "row".into(),
            },
        },
    };
    assert!(r.apply(annotation(0, MAX_NOTE_BYTES + 1), &d).is_err());
    assert!(r.apply(annotation(0, 0), &d).is_err());
    for i in 0..MAX_ANNOTATIONS {
        r = r.apply(annotation(i, 1), &d).unwrap();
    }
    assert!(r.apply(annotation(MAX_ANNOTATIONS, 1), &d).is_err());
    for note in &mut r.sources[0].annotations {
        note.text = "x".repeat(MAX_NOTE_BYTES);
    }
    assert_eq!(r.validate(&d), Err("review too large"));
    let mut r = start(&d);
    r.revision = Revision(u64::MAX);
    assert!(r.apply(configure(), &d).is_err());
    let r = start(&d).apply(configure(), &d).unwrap();
    let mut common = d[0].shapes[0].common().clone();
    d[0].shapes[0] = Shape::Html {
        common: common.clone(),
        asset_id: "asset".into(),
    };
    assert!(r.apply(compose(), &d).is_err());
    common.w = 0.;
    d[0].shapes[0] = Shape::Text {
        common,
        style: Default::default(),
        text: "bad".into(),
    };
    assert!(r.apply(compose(), &d).is_err());
}

#[test]
fn one_canvas_two_revisions_do_not_share_elements() {
    let d = [doc("a", 1, 10), doc("a", 2, 20)];
    let old = source("a");
    let new = Source {
        revision: Revision(2),
        ..old.clone()
    };
    let mut r = Review::new("r".into(), vec![old.clone(), new.clone()], &d).unwrap();
    for decision in [Decision::Keep, Decision::Adopt] {
        r = r
            .apply(
                Change::Decide {
                    source: new.clone(),
                    decision,
                },
                &d,
            )
            .unwrap();
        assert_eq!(r.sources[0].decision, None);
        assert_eq!(r.sources[1].decision, Some(decision));
    }
    let change = Change::Configure {
        source: old,
        interaction: rule(),
    };
    let mut broken = d.clone();
    broken[0].shapes.pop();
    assert!(r.apply(change.clone(), &broken).is_err());
    assert!(r
        .apply(change.clone(), &[d[0].clone(), d[0].clone(), d[1].clone()])
        .is_err());
    assert!(r.apply(change, &d).is_ok());
}
