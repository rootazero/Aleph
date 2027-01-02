use super::*;
use TradeCommand::*;

const EXAMPLE: &[u8] = include_bytes!("../../../qa/workbench/market.csv");
fn fixed<const N: u32>(s: &str) -> Fixed<N> {
    s.parse().unwrap()
}
fn sim() -> Simulation {
    simulation("example", EXAMPLE, fixed("100")).unwrap()
}
fn place(symbol: &str, quantity: &str, kind: OrderKind) -> TradeCommand {
    Place {
        symbol: symbol.into(),
        quantity: fixed(quantity),
        kind,
    }
}
fn rejected(s: &mut Simulation, cmd: TradeCommand) {
    let before = s.clone();
    assert!(s.apply(cmd).is_err());
    assert_eq!(*s, before);
}
fn check(s: &Simulation, cash: &str, frozen: &str, units: &str, held: &str) {
    assert_eq!(s.cash.total, fixed(cash));
    assert_eq!(s.cash.frozen, fixed(frozen));
    let a = s.positions["AAA"];
    assert_eq!(a.total, fixed(units));
    assert_eq!(a.frozen, fixed(held));
    for b in s.positions.values() {
        let free = subtract(b.total, b.frozen).unwrap();
        assert_eq!(add(free, b.frozen).unwrap(), b.total);
    }
    let free = subtract(s.cash.total, s.cash.frozen).unwrap();
    assert_eq!(add(free, s.cash.frozen).unwrap(), s.cash.total);
}
#[test]
fn frozen_funds_cannot_be_reused() {
    let mut s = sim();
    s.apply(place("AAA", "4", LimitBuy { limit: fixed("10") }))
        .unwrap();
    check(&s, "100", "40", "0", "0");
    s.apply(place(
        "BBB",
        "1",
        MarketBuy {
            budget: fixed("50"),
        },
    ))
    .unwrap();
    check(&s, "100", "90", "0", "0");
    assert_eq!(subtract(s.cash.total, s.cash.frozen).unwrap(), fixed("10"));
    rejected(
        &mut s,
        place(
            "AAA",
            "1",
            MarketBuy {
                budget: fixed("11"),
            },
        ),
    );
    s.apply(Cancel(1)).unwrap();
    check(&s, "100", "50", "0", "0");
    rejected(&mut s, Cancel(1));
}
#[test]
fn next_bar_only() {
    let mut s = sim();
    s.apply(place("AAA", "2", LimitBuy { limit: fixed("10") }))
        .unwrap();
    assert!(s.fills.is_empty());
    s.apply(Advance).unwrap();
    assert_eq!(s.fills[0].price, fixed("9"));
    check(&s, "82", "0", "2", "0");
    s.apply(place("AAA", "1.5", LimitSell { limit: fixed("10") }))
        .unwrap();
    rejected(&mut s, place("AAA", "1", MarketSell));
    check(&s, "82", "0", "2", "1.5");
    s.apply(place("AAA", "0.5", MarketSell)).unwrap();
    s.apply(Advance).unwrap();
    assert_eq!(s.fills[1].price, fixed("11"));
    check(&s, "104", "0", "0", "0");
    rejected(&mut s, Cancel(2));
}
#[test]
fn gap_budget_releases() {
    let mut s = sim();
    s.apply(Advance).unwrap();
    s.apply(place(
        "AAA",
        "2",
        MarketBuy {
            budget: fixed("20"),
        },
    ))
    .unwrap();
    check(&s, "100", "20", "0", "0");
    s.apply(Advance).unwrap();
    assert!(s.fills.is_empty());
    assert_eq!(s.orders[0].status, OrderStatus::Rejected);
    check(&s, "100", "0", "0", "0");
}
#[test]
fn merged_time_and_missing_bars() {
    let mut s = sim();
    s.apply(Play).unwrap();
    assert!(s.playing);
    s.apply(Pause).unwrap();
    assert!(!s.playing);
    s.apply(place("BBB", "1", MarketBuy { budget: fixed("8") }))
        .unwrap();
    s.apply(place("AAA", "1", LimitBuy { limit: fixed("7") }))
        .unwrap();
    s.apply(Advance).unwrap();
    check(&s, "100", "15", "0", "0");
    s.apply(place("AAA", "1", LimitBuy { limit: fixed("9") }))
        .unwrap();
    s.apply(Advance).unwrap();
    assert_eq!(
        s.fills.iter().map(|f| f.order_id).collect::<Vec<_>>(),
        [1, 3]
    );
    assert_eq!(s.fills[0].timestamp, s.fills[1].timestamp);
    assert_eq!(s.positions["BBB"].total, fixed("1"));
    check(&s, "84", "7", "1", "0");
    s.apply(place("AAA", "1", MarketSell)).unwrap();
    rejected(&mut s, Advance);
    check(&s, "84", "7", "1", "1");
    s.apply(Cancel(4)).unwrap();
    s.apply(Cancel(2)).unwrap();
    check(&s, "84", "0", "1", "0");
}
#[test]
fn checked_import() {
    assert_eq!(import_bars(EXAMPLE).unwrap().len(), 5);
    for row in [
        "",
        "A,1,1,1,1,1,1\nA,1,1,1,1,1,1",
        "A,2,1,1,1,1,1\nA,1,1,1,1,1,1",
        "A,1,1,1,1,1,-1",
        "A,1,2,1,1,1,0",
        "A,1,1,2,1,3,1",
        "A,1,1,2,2,2,1",
        "A,1,1,1,0,1,0",
        "A,1,1,1,1,1,0.000000001",
        "A,1,1,1,1,1,1e3",
        ",1,1,1,1,1,1",
        "A,1,1,1,1,1,1,2",
        "A,1,1,1,1,1,9999999999999999999999999999999999",
    ] {
        assert!(
            import_bars(format!("symbol,timestamp,open,high,low,close,volume\n{row}").as_bytes())
                .is_err(),
            "{row}"
        );
    }
    assert!(import_bars(b"wrong\nA,1,1,1,1,1,1").is_err());
}
#[test]
fn exact_precision_and_atomic_overflow() {
    let mut s = sim();
    for cmd in [
        place("AAA", "0", MarketSell),
        place("AAA", "1", LimitBuy { limit: fixed("0") }),
        place("AAA", "1", MarketBuy { budget: fixed("0") }),
        place("XXX", "1", MarketSell),
        place(
            "AAA",
            "100000000000000000000000",
            LimitBuy { limit: fixed("10") },
        ),
    ] {
        rejected(&mut s, cmd);
    }
    let max = fixed::<16>("17014118346046923173168.7303715884105727");
    assert_eq!(max.units(), i128::MAX);
    assert!("17014118346046923173168.7303715884105728"
        .parse::<Amount>()
        .is_err());
    assert_eq!(
        serde_json::from_value::<Amount>(serde_json::to_value(max).unwrap()).unwrap(),
        max
    );
    assert!(serde_json::from_str::<Units>("1").is_err());
    assert!("1.000000000".parse::<Fixed<8>>().is_err());
    assert!("0.00000000000000001".parse::<Fixed<16>>().is_err());
    s.apply(place(
        "AAA",
        "0.00000001",
        LimitBuy {
            limit: fixed("0.00000001"),
        },
    ))
    .unwrap();
    check(&s, "100", "0.0000000000000001", "0", "0");
    s.apply(place(
        "AAA",
        "1",
        MarketBuy {
            budget: fixed("10"),
        },
    ))
    .unwrap();
    s.apply(place(
        "AAA",
        "10000000000000000000000",
        MarketBuy { budget: fixed("1") },
    ))
    .unwrap();
    rejected(&mut s, Advance);
}
#[test]
fn wire_round_trip_and_office_isolation() {
    use crate::workbench::{formats, Access, Action, Command, Store};
    use aleph_protocol::workbench::{Body, Document, ResourceKey, ResourceKind, Revision};
    let mut ledger = sim();
    ledger
        .apply(place(
            "AAA",
            "1",
            MarketBuy {
                budget: fixed("10"),
            },
        ))
        .unwrap();
    ledger.apply(Advance).unwrap();
    let mut doc = Document {
        key: ResourceKey {
            session: "s".into(),
            kind: ResourceKind::Simulation,
            id: "a".into(),
        },
        revision: Revision(0),
        body: Body::Simulation(ledger),
    };
    let wire = serde_json::to_value(&doc).unwrap();
    assert!(wire["body"]["cash"]["total"].is_string());
    assert!(wire["body"]["bars"][0]["open"].is_string());
    assert_eq!(serde_json::from_value::<Document>(wire).unwrap(), doc);
    // Only catalog references and published application snapshots may read simulations.
    let mut schema = serde_json::to_value(schemars::schema_for!(Command)).unwrap();
    use serde_json::json;
    // Removing the allowed fields below is safe only if no pointer can alias them.
    fn assert_direct_refs(value: &serde_json::Value) {
        match value {
            serde_json::Value::Object(fields) => {
                if let Some(reference) = fields.get("$ref") {
                    let name = reference
                        .as_str()
                        .and_then(|path| path.strip_prefix("#/$defs/"))
                        .unwrap_or_default();
                    assert!(
                        name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
                            && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'),
                        "unexpected schema reference: {reference}"
                    );
                }
                fields.values().for_each(assert_direct_refs);
            }
            serde_json::Value::Array(items) => items.iter().for_each(assert_direct_refs),
            _ => {}
        }
    }
    assert_direct_refs(&schema);
    let mut publications = schema["oneOf"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .filter(|branch| branch["properties"]["action"]["const"] == "publish_application");
    let publication = &mut publications.next().unwrap()["properties"];
    assert!(publications.next().is_none());
    assert_eq!(
        publication["key"]["properties"]["kind"],
        json!({"type": "string", "enum": ["application"]})
    );
    assert_eq!(
        publication["bundle"].take(),
        json!({"$ref": "#/$defs/AppBundle"})
    );
    let defs = &mut schema["$defs"];
    assert_eq!(
        defs["AppBundle"]["properties"]["sources"].take(),
        json!({"type": "array", "items": {"$ref": "#/$defs/SnapshotRef"}})
    );
    assert_eq!(
        defs["SnapshotRef"]["properties"]["key"]["properties"]["kind"].take(),
        json!({"type": "string", "enum": ["simulation"]})
    );
    assert_eq!(
        defs["Reference"]["properties"]["key"].take(),
        json!({"$ref": "#/$defs/SourceKey"})
    );
    assert_eq!(
        defs["SourceKey"]["properties"]["kind"].take(),
        json!({"$ref": "#/$defs/SourceKind"})
    );
    let kinds = defs["SourceKind"]["enum"].as_array_mut().unwrap();
    let index = kinds.iter().position(|kind| kind == "simulation").unwrap();
    kinds.remove(index);
    // Any remaining reference would expose a source type through another field.
    let remaining = schema.to_string();
    assert!(!remaining.contains("simulation"));
    for name in ["AppBundle", "SnapshotRef", "SourceKey", "SourceKind"] {
        assert!(!remaining.contains(&format!("#/$defs/{name}")), "{name}");
    }
    assert!(formats::snapshot(
        &doc,
        Revision(0),
        aleph_protocol::workbench::OfficeFormat::Html
    )
    .is_err());
    assert!(formats::render_body(&doc, 1024).is_err());
    let access = Access {
        subject: "owner".into(),
        session: "s".into(),
        project: None,
        actions: [Action::Create, Action::Edit].into(),
    };
    let mut store = Store::open(":memory:").unwrap();
    assert!(store.create(&access, doc.clone(), "a").is_err());
    doc.key.kind = ResourceKind::Sheet;
    assert!(store.create(&access, doc, "b").is_err());
}

#[test]
fn simulation_create_and_apply_cannot_replace_a_ledger() {
    use crate::workbench::{playback::TradeRequest, Access, Action, Store};
    use aleph_protocol::workbench::{ResourceKey, ResourceKind};
    use serde_json::json;
    let key = ResourceKey {
        session: "s".into(),
        kind: ResourceKind::Simulation,
        id: "ledger".into(),
    };
    let access = Access {
        subject: "owner".into(),
        session: key.session.clone(),
        project: None,
        actions: [Action::Read, Action::Create, Action::Edit].into(),
    };
    let mut store = Store::open(":memory:").unwrap();
    let req:TradeRequest=serde_json::from_value(json!({"key":key,"request_id":"create","base_revision":"0","cursor":0,"dataset_id":"market","command":{"type":"create","csv":std::str::from_utf8(EXAMPLE).unwrap(),"initial_cash":"100"}})).unwrap();
    store.trade(&access, req, || false, || Ok(())).unwrap();
    let original = store.get(&access, &key).unwrap();
    let receipt = store.receipt(&access, &key, "create").unwrap().unwrap();
    let mut forged = original.clone();
    forged.revision = aleph_protocol::workbench::Revision(0);
    assert!(store.create(&access, forged, "replace").is_err());
    let edit = serde_json::from_value(
        json!({"key":key,"base_revision":"1","request_id":"overwrite","ops":[]}),
    )
    .unwrap();
    assert!(store.apply(&access, edit).is_err());
    assert_eq!(store.get(&access, &key).unwrap(), original);
    assert_eq!(
        store.receipt(&access, &key, "create").unwrap(),
        Some(receipt)
    );
    for request in ["replace", "overwrite"] {
        assert!(store.receipt(&access, &key, request).unwrap().is_none());
    }
}
