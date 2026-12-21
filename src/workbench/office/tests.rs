use super::*;
use serde_json::json;
fn operation(v: serde_json::Value) -> Op {
    serde_json::from_value(v).unwrap()
}
fn grid() -> Grid {
    serde_json::from_value(json!({"rows":["r","s"],"columns":["a","b"],"cells":{}})).unwrap()
}
#[test]
fn formula_tracks_ids() {
    let mut g = grid();
    apply(&mut g,vec![operation(json!({"op":"paste","row_id":"r","column_id":"a","values":[[{"number":"2"},{"formula":"=SUM(A1:A2)*2"}],[{"number":"3"}]]}))]).unwrap();
    assert_eq!(g.cells["r"]["b"], "10");
    apply(
        &mut g,
        vec![operation(json!({"op":"insert_row","index":0,"id":"x"}))],
    )
    .unwrap();
    assert_eq!(g.cells["r"]["b"], "10");
    apply(
        &mut g,
        vec![
            operation(json!({"op":"delete_row","id":"s"})),
            operation(json!({"op":"insert_row","index":2,"id":"s"})),
        ],
    )
    .unwrap();
    assert_eq!(g.cells["r"]["b"], "#REF!");
}
fn paste(values: serde_json::Value) -> Op {
    operation(json!({"op":"paste","row_id":"r","column_id":"a","values":values}))
}
#[test]
fn cycle_and_downstream_errors() {
    let mut g = grid();
    apply(
        &mut g,
        vec![paste(
            json!([[{"formula":"=B1"},{"formula":"=A1"}],[{"formula":"=A1+2"},{"formula":"=1/0"}]]),
        )],
    )
    .unwrap();
    for (r, c) in [("r", "a"), ("r", "b"), ("s", "a")] {
        assert_eq!(g.cells[r][c], "#CYCLE!");
    }
    assert_eq!(g.cells["s"]["b"], "#DIV/0!");
}
#[test]
fn invalid_formulas_rejected() {
    for formula in [
        "=eval(1)",
        "=MAX(A1)",
        "=1;2",
        "=1e999",
        "=Z99",
        &format!("={}1{}", "(".repeat(100), ")".repeat(100)),
    ] {
        assert!(
            apply(&mut grid(), vec![paste(json!([[{"formula":formula}]]))]).is_err(),
            "{formula}"
        );
    }
}
#[test]
fn columns_rebind_and_reopen_without_trusting_display() {
    let mut g = grid();
    apply(
        &mut g,
        vec![
            paste(json!([[{"number":"4"},{"formula":"=(A1+1)*2"}],["=1+2","text"]])),
            operation(json!({"op":"set_style","row_id":"r","column_id":"a","style":{"bold":true}})),
            operation(json!({"op":"insert_column","index":0,"id":"x"})),
        ],
    )
    .unwrap();
    assert_eq!(g.cells["r"]["b"], "10");
    assert!(g.styles["r"]["a"].bold);
    assert_eq!(g.cells["s"]["a"], "=1+2");
    assert_eq!(
        serde_json::to_value(&g.sources["r"]["b"]).unwrap(),
        json!({"formula":"=(B1+1)*2"})
    );
    let mut reopened: Grid = serde_json::from_value(serde_json::to_value(g).unwrap()).unwrap();
    reopened
        .cells
        .get_mut("r")
        .unwrap()
        .insert("b".into(), "forged".into());
    apply(&mut reopened, vec![]).unwrap();
    assert_eq!(reopened.cells["r"]["b"], "10");
    apply(
        &mut reopened,
        vec![
            operation(json!({"op":"delete_column","id":"a"})),
            operation(json!({"op":"insert_column","index":1,"id":"a"})),
            paste(json!([[{"number":"8"}]])),
        ],
    )
    .unwrap();
    assert_eq!(reopened.cells["r"]["b"], "#REF!");
    assert!(reopened.styles.is_empty());
}
#[test]
fn deep_dependency_chains_are_iterative_and_work_is_bounded() {
    let mut g = grid();
    g.rows = (0..2048).map(|i| format!("r{i}")).collect();
    let mut values = vec![vec![json!({"number":"1"})]];
    for i in 1..2048 {
        values.push(vec![json!({"formula":format!("=A{i}+1")})]);
    }
    apply(
        &mut g,
        vec![operation(
            json!({"op":"paste","row_id":"r0","column_id":"a","values":values}),
        )],
    )
    .unwrap();
    assert_eq!(g.cells["r2047"]["a"], "2048");
    for (formula, count) in [("=SUM(A1:A1025)", 1), ("=SUM(A1:A1024)", 65)] {
        let values = vec![vec![json!({"formula":formula})]; count];
        assert!(apply(
            &mut g,
            vec![operation(
                json!({"op":"paste","row_id":"r0","column_id":"b","values":values})
            )]
        )
        .is_err());
    }
}
#[test]
fn nonfinite_and_unknown_values() {
    for n in ["NaN", "-inf", "1e999"] {
        assert!(apply(&mut grid(), vec![paste(json!([[{"number":n}]]))]).is_err());
    }
    let mut g = grid();
    apply(
        &mut g,
        vec![paste(
            json!([[{"formula":"=1e308*10"},{"formula":"=A1+1"}]]),
        )],
    )
    .unwrap();
    assert_eq!(g.cells["r"]["b"], "#NUM!");
    assert!(serde_json::from_value::<Op>(json!({"op":"paste","row_id":"r","column_id":"a","values":[[{"formula":"=1","result":"2"}]]})).is_err());
}
#[test]
fn deleting_one_target_preserves_the_rest_of_the_formula() {
    let mut g = grid();
    apply(
        &mut g,
        vec![
            paste(json!([[{"number":"3"},{"formula":"=SUM(A1:A2)*A1+1"}],[{"number":"4"}]])),
            operation(json!({"op":"delete_row","id":"s"})),
        ],
    )
    .unwrap();
    assert_eq!(
        serde_json::to_value(&g.sources["r"]["b"]).unwrap(),
        json!({"formula":"=#REF!*A1+1"})
    );
}

#[test]
fn new_sheet_still_limits_axes() {
    let mut long = grid();
    long.rows[0] = "x".repeat(129);
    assert!(apply(&mut long, vec![]).is_err());
    let mut tall = grid();
    tall.rows = (0..4097).map(|i| i.to_string()).collect();
    assert!(apply(&mut tall, vec![]).is_err());
    assert!(apply(
        &mut grid(),
        vec![Op::InsertRow {
            id: "z".repeat(129),
            index: 0
        }]
    )
    .is_err());
}

#[test]
fn restore_range_after_interior_axis_undo_and_redo() {
    for row in [true, false] {
        let mut g = grid();
        let (formula, expanded, cells, insert, delete) = if row {
            (
                "=SUM(A1:A2)*2",
                "=SUM(A1:A3)*2",
                json!([[{"number":"2"}],[{"number":"3"}]]),
                Op::InsertRow {
                    index: 1,
                    id: "x".into(),
                },
                Op::DeleteRow { id: "x".into() },
            )
        } else {
            (
                "=SUM(A1:B1)*2",
                "=SUM(A1:C1)*2",
                json!([[{"number":"2"},{"number":"3"}]]),
                Op::InsertColumn {
                    index: 1,
                    id: "x".into(),
                },
                Op::DeleteColumn { id: "x".into() },
            )
        };
        let restore = operation(
            json!({"op":"paste","row_id":"s","column_id":"b","values":[[{"formula":formula}]]}),
        );
        apply(&mut g, vec![paste(cells), restore.clone()]).unwrap();
        let original = g.clone();
        for _ in 0..2 {
            apply(&mut g, vec![insert.clone()]).unwrap();
            assert_eq!(g.cells["s"]["b"], "10");
            assert_eq!(
                g.sources["s"]["b"],
                CellValue::Formula {
                    formula: expanded.into()
                }
            );
            apply(&mut g, vec![delete.clone(), restore.clone()]).unwrap();
            g = serde_json::from_slice(&serde_json::to_vec(&g).unwrap()).unwrap();
            assert_eq!(g, original);
        }
    }
}

#[test]
fn restructure_preserves_unmoved_reference_spelling() {
    let mut g = grid();
    let formula = "=a1 + sUm ( a01 : a2 ) + a2";
    apply(
        &mut g,
        vec![paste(
            json!([[{"number":"2"},{"formula":"=a1"}],[{"number":"3"},{"formula":formula}]]),
        )],
    )
    .unwrap();
    let original = g.clone();
    for axis in ["row", "column"] {
        apply(
            &mut g,
            vec![operation(
                json!({"op":format!("insert_{axis}"),"index":2,"id":"x"}),
            )],
        )
        .unwrap();
        assert_eq!(g.sources, original.sources);
        apply(
            &mut g,
            vec![operation(json!({"op":format!("delete_{axis}"),"id":"x"}))],
        )
        .unwrap();
        assert_eq!(g, original);
    }
    apply(
        &mut g,
        vec![Op::InsertRow {
            index: 1,
            id: "x".into(),
        }],
    )
    .unwrap();
    assert_eq!(
        serde_json::to_value(&g.sources["s"]["b"]).unwrap(),
        json!({"formula":"=a1 + sUm ( a01 : A3 ) + A3"})
    );
    assert_eq!(g.cells["s"]["b"], "10");
    apply(
        &mut g,
        vec![
            Op::DeleteRow { id: "x".into() },
            Op::InsertRow {
                index: 1,
                id: "x".into(),
            },
        ],
    )
    .unwrap();
    assert_eq!(
        serde_json::to_value(&g.sources["s"]["b"]).unwrap(),
        json!({"formula":"=a1 + #REF! + A3"})
    );
    assert_eq!(g.cells["s"]["b"], "#REF!");
}

#[test]
fn copied_formula_and_style_follow_only_new_axes() {
    let mut source = grid();
    apply(
        &mut source,
        vec![
            paste(json!([[{"number":"2"},{"formula":"=SUM(A1:A2)*2"}],[{"number":"3"}]])),
            operation(json!({"op":"set_style","row_id":"r","column_id":"b","style":{"bold":true}})),
        ],
    )
    .unwrap();
    let mut copy = copy_grid(&source).unwrap();
    let row = copy.rows[0].clone();
    let column = copy.columns[1].clone();
    assert!(copy.styles[&row][&column].bold);
    assert_eq!(copy.cells[&row][&column], "10");
    let cell = Op::Paste {
        row_id: row.clone(),
        column_id: copy.columns[0].clone(),
        values: vec![vec![CellValue::Number { number: "7".into() }]],
    };
    apply(
        &mut copy,
        vec![
            cell,
            Op::InsertRow {
                index: 0,
                id: "extra".into(),
            },
        ],
    )
    .unwrap();
    assert_eq!(copy.cells[&row][&column], "20");
    assert_eq!(source.cells["r"]["b"], "10");
    source.sources.get_mut("r").unwrap().insert(
        "b".into(),
        CellValue::Formula {
            formula: "=Other!A1".into(),
        },
    );
    assert!(copy_grid(&source).is_err());
}
