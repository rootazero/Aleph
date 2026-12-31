use super::*;
use crate::workbench::tests::{access, document, setup};
use serde_json::{json, Value};

fn cells(item: &mut SelectionItem) -> &mut aleph_protocol::workbench::selection::CellRange {
    let SelectionRange::Cells(range) = &mut item.range else {
        panic!("expected grid")
    };
    range
}

fn selection() -> Selection {
    serde_json::from_value(json!({"version":1,"items":[{
        "key":{"session":"session","kind":"sheet","id":"sheet"},"revision":"1","session_instance":"live",
        "component":"grid","range":{"type":"cells","rows":["r"],"columns":["c"]}
    }]})).unwrap()
}

#[test]
fn selection_read_is_atomic_and_scoped() {
    let (_dir, db) = setup();
    let mut reader = access();
    reader.actions = [Action::Read].into();
    let pick = selection();
    let read = |s: &Selection| db.read_selection(&reader, "live", s);
    assert!(read(&pick).is_ok());
    let mut bad = pick.clone();
    bad.items.clear();
    assert!(read(&bad).is_err());
    bad.items = vec![pick.items[0].clone(); MAX_ITEMS + 1];
    assert!(read(&bad).is_err());
    for n in 0..12 {
        let mut bad = pick.clone();
        let mut item = pick.items[0].clone();
        match n {
            0 => item.revision.0 += 1,
            1 => item.session_instance = "other".into(),
            2 => item.key.session = "elsewhere".into(),
            3 => item.key.kind = ResourceKind::Document,
            4 => item.key.id = "other".into(),
            5 => cells(&mut item).rows.clear(),
            6 => cells(&mut item).columns.clear(),
            7 => cells(&mut item).rows.push("r".into()),
            8 => cells(&mut item).columns.push("c".into()),
            9 => cells(&mut item).rows.push("r2".into()),
            10 => cells(&mut item).columns.push("c2".into()),
            _ => cells(&mut item).rows = vec![" ".into()],
        }
        bad.items.push(item);
        assert!(read(&bad).is_err(), "case {n}");
    }
    for case in 0..4 {
        let mut other = access();
        match case {
            0 => other.actions.clear(),
            1 => other.project = None,
            2 => other.subject = "bob".into(),
            _ => other.session = "other".into(),
        }
        assert!(db.read_selection(&other, "live", &pick).is_err());
    }
    db.prepare_deletion("session", "live").unwrap();
    assert!(read(&pick).is_err());
}

#[test]
fn selection_only_exposes_static_rendered_values_in_requested_order() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("workbench.db");
    let mut db = Store::open(&path).unwrap();
    let mut doc = document();
    doc.body=serde_json::from_value(json!({"kind":"sheet","rows":["r","secret-row"],"columns":["c","b","a"],
        "cells":{"r":{"a":"chosen"},"secret-row":{"c":"omit-me"}},"sources":{"r":{"c":{"formula":"=2+3"}}}})).unwrap();
    db.create(&access(), doc, "new").unwrap();
    let mut pick = selection();
    cells(&mut pick.items[0]).columns = vec!["a".into(), "b".into(), "c".into()];
    assert!(Store::open_selection(&path, Default::default()).is_err());
    let db = Store::open_selection(
        &path,
        crate::workbench::SourceAccess {
            sheets: true,
            ..Default::default()
        },
    )
    .unwrap();
    assert!(db.prepare_deletion("session", "live").is_err());
    let out = db.read_selection(&access(), "live", &pick).unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&out).unwrap(),
        json!([{"source":pick.items[0],"values":[["chosen",null,"5"]]}])
    );
    assert!(!serde_json::to_string(&pick).unwrap().contains("chosen"));
}

#[test]
fn selection_caps_total_serialized_utf8_including_escaped_labels_and_values() {
    let dir = tempfile::tempdir().unwrap();
    let mut db = Store::open(dir.path().join("workbench.db")).unwrap();
    let mut doc = document();
    let label = "反\\\u{0003}\"".repeat(20);
    let value = "汉\\\n\u{0007}".repeat(200);
    let Body::Sheet(grid) = &mut doc.body else {
        unreachable!()
    };
    grid.rows = vec![label.clone()];
    grid.cells
        .insert(label.clone(), [("c".into(), value.clone())].into());
    db.create(&access(), doc, "new").unwrap();
    let mut pick = selection();
    cells(&mut pick.items[0]).rows = vec![label];
    let one = db.read_selection(&access(), "live", &pick).unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&one).unwrap()[0]["values"][0][0],
        value
    );
    pick.items = vec![pick.items[0].clone(); MAX_ITEMS];
    let read = |s: &Selection| db.read_selection(&access(), "live", s);
    let bytes = read(&pick).unwrap().len();
    assert!(bytes < MAX_BYTES);
    let pad = (MAX_BYTES - bytes) / MAX_ITEMS;
    for n in [pad, pad + 1] {
        let instance = format!("live{}", "a".repeat(n));
        for item in &mut pick.items {
            item.session_instance = instance.clone();
        }
        let result = db.read_selection(&access(), &instance, &pick);
        if n == pad {
            assert_eq!(result.unwrap().len(), bytes + pad * MAX_ITEMS);
        } else {
            assert!(matches!(result, Err(TooLarge)));
        }
    }
}

#[test]
fn selection_cell_count_is_cumulative() {
    let dir = tempfile::tempdir().unwrap();
    let mut db = Store::open(dir.path().join("workbench.db")).unwrap();
    let mut doc = document();
    let Body::Sheet(grid) = &mut doc.body else {
        unreachable!()
    };
    grid.rows = (0..MAX_UNITS).map(|index| index.to_string()).collect();
    let mut pick = selection();
    cells(&mut pick.items[0]).rows = grid.rows.clone();
    db.create(&access(), doc, "new").unwrap();
    assert!(db.read_selection(&access(), "live", &pick).is_ok());
    let mut extra = pick.items[0].clone();
    cells(&mut extra).rows.truncate(1);
    pick.items.push(extra);
    assert!(matches!(
        db.read_selection(&access(), "live", &pick),
        Err(TooLarge)
    ));
}

#[test]
fn selection_caps_markup_escaped_json_at_exact_byte_boundary() {
    let dir = tempfile::tempdir().unwrap();
    let mut db = Store::open(dir.path().join("workbench.db")).unwrap();
    let mut doc = document();
    let label = "<行>\"\\\u{0003}";
    let value = "<汉>\\\"\n\u{0007}\\u003c".repeat(100);
    let Body::Sheet(grid) = &mut doc.body else {
        unreachable!()
    };
    grid.rows = vec![label.into()];
    grid.cells
        .insert(label.into(), [("c".into(), value.clone())].into());
    db.create(&access(), doc, "new").unwrap();
    let mut pick = selection();
    cells(&mut pick.items[0]).rows = vec![label.into()];
    let expected = json!([{"source": pick.items[0], "values": [[value]]}]);
    let escaped = expected
        .to_string()
        .replace('<', "\\u003c")
        .replace('>', "\\u003e");
    let mut instance = format!("live{}", "a".repeat(MAX_BYTES + 1 - escaped.len()));
    pick.items[0].session_instance = instance.clone();
    assert!(matches!(
        db.read_selection(&access(), &instance, &pick),
        Err(TooLarge)
    ));
    instance.pop();
    pick.items[0].session_instance = instance.clone();
    let output = db.read_selection(&access(), &instance, &pick).unwrap();
    assert_eq!(output.len(), MAX_BYTES);
    assert!(!output.contains(['<', '>']));
    assert_eq!(
        serde_json::from_str::<Value>(&output).unwrap(),
        json!([{"source": pick.items[0], "values": [[value]]}])
    );
}

#[test]
fn selection_rejects_expanded_markup_but_accepts_equal_size_chinese() {
    for value in ["汉".repeat(30), "<>".repeat(45)] {
        let dir = tempfile::tempdir().unwrap();
        let mut db = Store::open(dir.path().join("workbench.db")).unwrap();
        let mut doc = document();
        let Body::Sheet(grid) = &mut doc.body else {
            unreachable!()
        };
        grid.rows = (0..MAX_UNITS).map(|i| format!("r{i}")).collect();
        let mut pick = selection();
        cells(&mut pick.items[0]).rows = grid.rows.clone();
        grid.cells = grid
            .rows
            .iter()
            .map(|r| (r.clone(), [("c".into(), value.clone())].into()))
            .collect();
        db.create(&access(), doc, "new").unwrap();
        let result = db.read_selection(&access(), "live", &pick);
        if value.contains('<') {
            assert!(matches!(result, Err(TooLarge)));
        } else {
            let output = result.unwrap();
            assert!(output.len() <= MAX_BYTES);
            assert_eq!(
                serde_json::from_str::<Value>(&output).unwrap()[0]["values"],
                json!(vec![vec![value]; MAX_UNITS])
            );
        }
    }
}
