//! Standalone probe. Run `cargo test --release --locked --manifest-path
//! qa/research_invalidation/Cargo.toml --lib research_invalidation_bench --
//! --ignored --nocapture --test-threads=1` on Linux for timing and peak RSS.

#![cfg(test)]

mod bench;
#[path = "../../../src/research/evidence.rs"]
mod evidence;
mod variants;

use std::collections::{BTreeMap, BTreeSet};

type Edges = BTreeMap<String, Vec<String>>;
type Ids = BTreeSet<String>;
type Outcome = Result<Ids, String>;
type Variant = fn(&Edges, &Ids) -> Outcome;

const VARIANTS: [(&str, Variant); 5] = [
    ("rescan", variants::rescan),
    ("rounds", variants::rounds),
    ("transient", evidence::affected),
    ("maintained", variants::maintained),
    ("sqlite", variants::sqlite),
];

const SHAPES: [&str; 5] = ["chain", "fan", "diamond", "versions", "isolated"];

fn fixture(shape: &str, n: usize) -> (Edges, Ids) {
    let mut seed = 0x51a7_2026u32;
    let mut ids: Vec<_> = (0..n).map(|i| format!("finding-{i:04}")).collect();
    for i in (1..n).rev() {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        ids.swap(i, seed as usize % (i + 1));
    }
    let mut edges = Edges::new();
    for (i, id) in ids.iter().enumerate() {
        let deps = match (shape, i) {
            (_, 0) => vec!["source@1".into()],
            ("chain", _) => vec![ids[i - 1].clone()],
            ("fan", _) => vec![ids[0].clone()],
            ("diamond", _) if i % 3 == 0 => vec![ids[i - 1].clone(), ids[i - 2].clone()],
            ("diamond", _) => vec![ids[i - (i - 1) % 3 - 1].clone()],
            ("versions", _) => vec![format!("source@{}", i % 4), format!("question-{}", i / 4)],
            ("isolated", _) => vec![],
            _ => unreachable!(),
        };
        edges.insert(id.clone(), deps);
    }
    (edges, Ids::from(["source@1".into()]))
}

#[test]
fn variants_match_for_edits_and_disconnected_cycles() {
    for shape in SHAPES {
        let (mut edges, source) = fixture(shape, 32);
        for edits in [
            source,
            Ids::new(),
            Ids::from(["question-2".into(), "finding-0010".into()]),
        ] {
            let expected = variants::rescan(&edges, &edits).unwrap();
            for (name, run) in VARIANTS {
                assert_eq!(run(&edges, &edits).unwrap(), expected, "{shape} {name}");
            }
        }
        edges.insert("a".into(), vec!["b".into()]);
        edges.insert("b".into(), vec!["a".into()]);
        for (name, run) in VARIANTS {
            assert!(run(&edges, &Ids::new()).is_err(), "{shape} {name}");
        }
    }
}
