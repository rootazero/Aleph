use super::affected;
use std::collections::{BTreeMap, BTreeSet};

fn ids<const N: usize>(values: [&str; N]) -> BTreeSet<String> {
    values.map(str::to_owned).into()
}

fn graph(rows: &[(&str, &[&str])]) -> BTreeMap<String, Vec<String>> {
    rows.iter()
        .map(|(id, deps)| (id.to_string(), deps.iter().map(|s| s.to_string()).collect()))
        .collect()
}

#[test]
fn shared_source_keeps_other_question() {
    let edges = graph(&[
        ("f1", &["q1", "source@1"]),
        ("f2", &["q2", "source@1"]),
        ("f3", &["q2", "source@2"]),
        ("synthesis", &["f1", "f2"]),
        ("isolated", &[]),
    ]);
    assert_eq!(
        affected(&edges, &ids(["q1"])).unwrap(),
        ids(["f1", "synthesis"])
    );
    assert_eq!(
        affected(&edges, &ids(["source@1"])).unwrap(),
        ids(["f1", "f2", "synthesis"])
    );
    assert_eq!(affected(&edges, &ids(["source@2"])).unwrap(), ids(["f3"]));
    assert_eq!(affected(&edges, &ids(["f1"])).unwrap(), ids(["synthesis"]));
    assert_eq!(affected(&edges, &ids([])).unwrap(), ids([]));
}

#[test]
fn multiple_edits_merge_at_a_diamond() {
    let edges = graph(&[
        ("a", &["b", "c", "c"]),
        ("b", &["d", "q"]),
        ("c", &["d"]),
        ("d", &["s"]),
    ]);
    assert_eq!(
        affected(&edges, &ids(["s", "q"])).unwrap(),
        ids(["a", "b", "c", "d"])
    );
}

#[test]
fn cycles_are_rejected_even_outside_the_edit() {
    for edges in [
        graph(&[("a", &["a"])]),
        graph(&[("a", &["b"]), ("b", &["c"]), ("c", &["a"]), ("ok", &["q"])]),
    ] {
        assert!(affected(&edges, &ids([])).is_err());
        assert!(affected(&edges, &ids(["q"])).is_err());
    }
}

#[test]
fn deep_chain_uses_no_recursion() {
    let edges = (1..=20_000)
        .map(|i| (format!("f{i}"), vec![format!("f{}", i - 1)]))
        .collect();
    assert_eq!(affected(&edges, &ids(["f0"])).unwrap().len(), 20_000);
}
