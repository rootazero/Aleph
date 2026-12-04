use std::{hint::black_box, time::Instant};

use aleph_mcp_provider_ipc::{
    prompts::McpPrompt,
    types::{McpResource, McpResourceTemplate},
};

use super::{server_config, BindingFixture, ManagerFixture};
use crate::capability::{
    descriptor::{CapabilityId, CapabilityKind},
    facade::{Reference, ResolveError, Scope, Zahir},
    zahir_facade::ZahirFacade,
};
use crate::tools::registry::ToolHandlerRegistry;

const WARMUP: u64 = 16;
const SAMPLES: u64 = 101;

fn prepared(
    binding: &BindingFixture,
    count: usize,
    revision: u64,
) -> aleph_mcp_provider_ipc::CatalogSnapshot {
    let mut snapshot = binding.empty_snapshot(revision);
    for i in 0..count {
        match i % 3 {
            0 => snapshot.resources.push(McpResource {
                uri: format!("file:///fixture:{i:04}"),
                name: format!("Resource {i}"),
                description: Some(format!("Description for entry {i}")),
                mime_type: Some("text/plain".into()),
            }),
            1 => snapshot.resource_templates.push(McpResourceTemplate {
                uri_template: format!("file:///fixture:{i:04}/{{path}}"),
                name: format!("Template {i}"),
                description: Some(format!("Description for entry {i}")),
                mime_type: Some("text/plain".into()),
            }),
            _ => snapshot.prompts.push(McpPrompt {
                name: format!("fixture:{i:04}"),
                description: Some(format!("Description for entry {i}")),
                arguments: Vec::new(),
            }),
        }
    }
    snapshot
}

#[cfg(target_os = "macos")]
fn allocated_bytes() -> usize {
    #[repr(C)]
    #[derive(Default)]
    struct Statistics {
        blocks_in_use: u32,
        size_in_use: usize,
        max_size_in_use: usize,
        size_allocated: usize,
    }

    unsafe extern "C" {
        fn malloc_zone_statistics(zone: *mut std::ffi::c_void, stats: *mut Statistics);
    }
    let mut stats = Statistics::default();
    // A null zone requests Darwin's totals across all registered malloc zones.
    unsafe { malloc_zone_statistics(std::ptr::null_mut(), &mut stats) };
    stats.size_in_use
}

fn report(label: &str, entries: usize, servers: usize, batch: u32, mut samples: Vec<u128>) {
    samples.sort_unstable();
    let p50 = samples[50] as f64 / f64::from(batch);
    let p95 = samples[95] as f64 / f64::from(batch);
    let operations = u128::from(batch) * samples.len() as u128;
    println!("CATALOG {servers} {entries} {label} {batch} {p50:.1} {p95:.1} {operations}");
}

fn measure(entries: usize, servers: usize, label: &str, mut operation: impl FnMut()) {
    let batch = if entries < 100 { 16 } else { 1 };
    let mut samples = Vec::with_capacity(SAMPLES as usize);
    for iteration in 0..WARMUP + SAMPLES {
        let start = Instant::now();
        for _ in 0..batch {
            operation();
        }
        let elapsed = start.elapsed().as_nanos();
        if iteration >= WARMUP {
            samples.push(elapsed);
        }
    }
    report(label, entries, servers, batch, samples);
}

#[ignore = "paired wall-clock benchmark"]
#[tokio::test]
async fn zahir_mcp_catalog_paired_probe() {
    for (servers, entries) in [(1, 0), (1, 10), (1, 100), (1, 1000), (4, 1000)] {
        let ids: Vec<_> = (0..servers).map(|i| format!("bench:{i}")).collect();
        let fixture = ManagerFixture::new(ids.iter().map(|id| server_config(id)));
        let bindings: Vec<_> = ids
            .iter()
            .map(|id| fixture.connect(id, std::time::Duration::from_secs(30)))
            .collect();
        let facade = ZahirFacade::new(ToolHandlerRegistry::new(), fixture.ownership.clone());
        assert!(facade.register_mcp_source(fixture.handle.clone()).is_ok());
        let scope = Scope {
            kind: Some(CapabilityKind::Resource),
            ..Scope::default()
        };
        let point = |name| Reference {
            id: CapabilityId {
                namespace: "mcp.resource".into(),
                name,
            },
            visibility: Default::default(),
        };
        let hit = point(format!("{}:file:///fixture:0000", ids[servers - 1]));
        let miss = point(format!("{}:file:///missing", ids[servers - 1]));
        let empty = facade.describe(scope.clone()).capabilities.len();
        assert_eq!(empty, 0);
        #[cfg(target_os = "macos")]
        let bytes_before = allocated_bytes();
        for binding in &bindings {
            binding.commit(prepared(binding, entries / servers, 1));
        }
        #[cfg(target_os = "macos")]
        println!(
            "CATALOG {servers} {entries} retained {}",
            allocated_bytes() as i64 - bytes_before as i64
        );
        let stale = (entries > 0).then(|| facade.resolve(hit.clone()).unwrap());
        let mut samples = Vec::with_capacity(SAMPLES as usize);
        for iteration in 0..WARMUP + SAMPLES {
            let snapshots: Vec<_> = bindings
                .iter()
                .map(|binding| prepared(binding, entries / servers, iteration + 2))
                .collect();
            let start = Instant::now();
            for (binding, snapshot) in bindings.iter().zip(snapshots) {
                binding.commit(snapshot);
            }
            let elapsed = start.elapsed().as_nanos();
            if iteration >= WARMUP {
                samples.push(elapsed);
            }
        }
        report("publish", entries, servers, 1, samples);
        measure(entries, servers, "describe", || {
            assert_eq!(
                black_box(facade.describe(scope.clone())).capabilities.len(),
                entries
            );
        });
        measure(entries, servers, "resolve-miss", || {
            assert!(matches!(
                black_box(facade.resolve(miss.clone())),
                Err(ResolveError::Unknown)
            ));
        });
        if let Some(stale) = stale {
            let lease = facade.resolve(hit.clone()).unwrap();
            measure(entries, servers, "resolve-hit", || {
                assert_eq!(black_box(facade.resolve(hit.clone())).unwrap(), lease);
            });
            measure(entries, servers, "validate-live", || {
                black_box(facade.validate_lease(&lease)).unwrap();
            });
            measure(entries, servers, "validate-stale", || {
                assert!(matches!(
                    black_box(facade.validate_lease(&stale)),
                    Err(ResolveError::StaleOwner)
                ));
            });
        }
    }
}
