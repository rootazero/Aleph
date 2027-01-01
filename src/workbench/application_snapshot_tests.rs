use super::snapshot_for;
use crate::workbench::{Access, Action, WorkbenchError};
use aleph_protocol::workbench::{application::AppVersion, Body, Document, ResourceKind, Revision};
use serde_json::json;

fn fixture() -> (Access, AppVersion, Document) {
    let access = Access {
        subject: "owner".into(),
        session: "s".into(),
        project: Some("p".into()),
        actions: [Action::Read].into_iter().collect(),
    };
    let version = serde_json::from_value(json!({
        "key":{"session":"s","kind":"application","id":"a"},"revision":"1",
        "bundle":{"entry":"index.html","summary":"summary",
            "assets":{"index.html":{"media_type":"text/html","content":"private"}},
            "inputs":[],"outputs":[],"sources":[
                {"key":{"session":"s","kind":"simulation","id":"other"},"revision":"7","fields":["bars.volume"]},
                {"key":{"session":"s","kind":"simulation","id":"sim"},"revision":"7","fields":["bars.close"]}
            ]},"config":{}
    })).unwrap();
    let source = serde_json::from_value(json!({
        "key":{"session":"s","kind":"simulation","id":"sim"},"revision":"7",
        "body":{"kind":"simulation","source":"secret","cursor":1,"playing":true,
        "bars":[{"symbol":"A","timestamp":9007199254740993u64,"open":"1","high":"9999999999999999","low":"0.1","close":"9007199254740993.00000001","volume":"4.5"},
                {"symbol":"B","timestamp":9007199254740994u64,"open":"2","high":"3","low":"1","close":"2.1","volume":"7"}],
        "initial_cash":"10","cash":{"total":"10","frozen":"1"},"positions":{},
        "orders":[{"id":1,"symbol":"A","quantity":"1","kind":{"kind":"limit_buy","limit":"1"},"status":"pending"}],"fills":[]}
    })).unwrap();
    (access, version, source)
}

#[test]
fn application_snapshot_exact_visible_fields() {
    let (access, mut version, mut source) = fixture();
    let project = |version: &AppVersion, source: &Document| {
        serde_json::to_value(snapshot_for(&access, version, source).unwrap()).unwrap()
    };
    let mut expected =
        json!({"key":source.key,"revision":"7","bars":[{"close":"9007199254740993.00000001"}]});
    assert_eq!(project(&version, &source), expected);
    let first = json!({"symbol":"A","timestamp":9007199254740993u64,"open":"1","high":"9999999999999999","low":"0.1","close":"9007199254740993.00000001","volume":"4.5"});
    for (name, value) in first.as_object().unwrap() {
        version.bundle.sources[1].fields = vec![format!("bars.{name}")];
        expected["bars"] = json!([{(name):value}]);
        assert_eq!(project(&version, &source), expected);
    }
    version.bundle.sources[1].fields = first
        .as_object()
        .unwrap()
        .keys()
        .map(|name| format!("bars.{name}"))
        .collect();
    for cursor in [0, 2] {
        let Body::Simulation(sim) = &mut source.body else {
            unreachable!()
        };
        sim.cursor = cursor;
        expected["bars"] = if cursor == 0 {
            json!([])
        } else {
            json!([first,{"symbol":"B","timestamp":9007199254740994u64,"open":"2","high":"3","low":"1","close":"2.1","volume":"7"}])
        };
        assert_eq!(project(&version, &source), expected);
    }
}

#[test]
fn application_snapshot_denies_invalid_access() {
    #[track_caller]
    fn denied(change: impl FnOnce(&mut Access, &mut AppVersion)) {
        let (mut access, mut version, source) = fixture();
        change(&mut access, &mut version);
        assert!(matches!(
            snapshot_for(&access, &version, &source),
            Err(WorkbenchError::Denied)
        ));
    }
    denied(|access, _| access.actions.clear());
    denied(|access, _| access.subject.clear());
    denied(|access, _| access.project = Some(" ".into()));
    denied(|access, _| access.session = "other".into());
    denied(|_, version| version.key.session = "other".into());
}

#[test]
fn application_snapshot_rejects_invalid_version_or_source() {
    #[track_caller]
    fn rejected(change: impl FnOnce(&mut AppVersion, &mut Document)) {
        let (access, mut version, mut source) = fixture();
        change(&mut version, &mut source);
        assert!(snapshot_for(&access, &version, &source).is_err());
    }
    rejected(|v, _| v.revision = Revision(0));
    rejected(|v, _| v.key.kind = ResourceKind::Sheet);
    rejected(|v, _| v.bundle.sources.clear());
    rejected(|v, _| v.bundle.sources.push(v.bundle.sources[1].clone()));
    rejected(|v, _| v.bundle.sources[1].fields.clear());
    rejected(|v, _| v.bundle.sources[1].fields.push("bars.close".into()));
    rejected(|v, _| v.bundle.sources[1].fields.push("bars.future".into()));
    rejected(|v, _| v.bundle.sources[0].fields.push("cash".into()));
    rejected(|v, _| v.bundle.sources[0].key.session = "other".into());
    rejected(|_, source| source.key.id = "missing".into());
    rejected(|_, source| source.revision = Revision(8));
    rejected(|_, source| source.key.kind = ResourceKind::Sheet);
    rejected(|_, source| source.body = Body::Document(vec![]));
    for cursor in [3, u64::MAX, 1] {
        rejected(|_, source| {
            let Body::Simulation(sim) = &mut source.body else {
                unreachable!()
            };
            sim.cursor = cursor;
            sim.bars[1].timestamp = sim.bars[0].timestamp;
        });
    }
}
