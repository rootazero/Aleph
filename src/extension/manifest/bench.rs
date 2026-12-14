use std::cell::Cell;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

use serde::Serialize;

use crate::extension::capability::CapabilityDeclaration;

use super::adapter::AdapterRegistry;

#[derive(Clone, Copy, Default, Serialize)]
pub(super) struct Counts {
    pub(super) metadata: u64,
    pub(super) canonicalizations: u64,
    pub(super) content_reads: u64,
    pub(super) content_verifications: u64,
    pub(super) directory_reads: u64,
}

thread_local! {
    static COUNTS: Cell<Option<Counts>> = const { Cell::new(None) };
}

pub(super) fn count(update: impl FnOnce(&mut Counts)) {
    COUNTS.with(|cell| {
        if let Some(mut counts) = cell.get() {
            update(&mut counts);
            cell.set(Some(counts));
        }
    });
}

pub(super) fn measure(operation: impl FnOnce()) -> serde_json::Value {
    COUNTS.set(Some(Counts::default()));
    let start = Instant::now();
    operation();
    let duration = start.elapsed().as_nanos();
    let counts = COUNTS.replace(None).unwrap();
    serde_json::json!({"elapsed_ns": duration, "operations": counts})
}

#[test]
#[ignore = "measurement; run via qa/plugins/bench_ingestion.py"]
fn measure_ingestion() {
    let root = PathBuf::from(std::env::var_os("ALEPH_PLUGIN_BENCH_ROOT").unwrap());
    let mut paths: Vec<_> = fs::read_dir(root)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    paths.sort();
    assert!(!paths.is_empty());
    let registry = AdapterRegistry::with_defaults();
    let parse = |path: &Path| {
        let output = registry.parse_declarations(path).unwrap();
        assert_eq!(
            output.plugin_id,
            path.file_name().unwrap().to_str().unwrap()
        );
        assert!(!output.capabilities.is_empty());
    };
    let cold = measure(|| paths.iter().for_each(|path| parse(path)));
    let warm = measure(|| paths.iter().for_each(|path| parse(path)));
    let changed = paths[0].join("skills/example/SKILL.md");
    let original = fs::read_to_string(&changed).unwrap();
    let marker = "Updated for reparse.";
    fs::write(&changed, format!("{original}\n{marker}\n")).unwrap();
    let fresh = measure(|| {
        let output = registry.parse_dir_fresh(&paths[0]).unwrap();
        assert!(output.capabilities.iter().any(|declaration| {
            matches!(declaration, CapabilityDeclaration::Skill(skill) if skill.content.contains(marker))
        }));
    });
    fs::write(changed, original).unwrap();
    println!(
        "\nplugin_ingestion_sample={}",
        serde_json::json!({"package_count": paths.len(), "cold": cold, "warm": warm, "fresh": fresh}),
    );
}
