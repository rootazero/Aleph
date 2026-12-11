//! Measure discovery and initial scoped delivery through the production APIs.

use alephcore::capability::descriptor::{CapabilityFacet, CapabilityId};
use alephcore::capability::facade::{Reference, Scope, Zahir};
use alephcore::capability::ownership::{OwnershipTree, VisibilityScope};
use alephcore::capability::projection_host::{ProjectionEvent, ProjectionHost};
use alephcore::capability::zahir_facade::ZahirFacade;
use alephcore::session::events::ToolOutput;
use alephcore::tools::descriptor::{
    ImplementationContract, ReplayPolicy, ToolCapabilityDescriptor,
};
use alephcore::tools::handlers::ToolHandler;
use alephcore::tools::{ToolDefinition, ToolError, ToolHandlerRegistry, ToolSource};
use async_trait::async_trait;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{hint::black_box, sync::Arc, time::Instant};

const WARMUP: usize = 15;
const SAMPLES: usize = 75;

struct ProbeTool(ToolDefinition);

#[async_trait]
impl ToolHandler for ProbeTool {
    fn definition(&self) -> ToolDefinition {
        self.0.clone()
    }

    async fn invoke(&self, _input: Value) -> Result<ToolOutput, ToolError> {
        unreachable!("the discovery probe never invokes tools")
    }
}

fn probe_tool(
    name: &str,
    schema: &Value,
    replay: ReplayPolicy,
) -> (ToolCapabilityDescriptor, Arc<ProbeTool>) {
    let definition = ToolDefinition {
        description: name.into(),
        name: name.into(),
        input_schema: schema.clone(),
        source: ToolSource::Builtin,
        metadata: Default::default(),
    };
    let mut descriptor = ToolCapabilityDescriptor::from_definition(&definition, 0);
    if replay == ReplayPolicy::Safe {
        descriptor.replay_policy = replay;
        descriptor.implementation_contract = Some(ImplementationContract {
            id: "example.probe".into(),
            version: "1".into(),
        });
    }
    (descriptor, Arc::new(ProbeTool(definition)))
}

fn registry(count: usize, schema: &Value) -> ToolHandlerRegistry {
    let registry = ToolHandlerRegistry::new();
    for index in 0..count {
        let replay = if index % 10 == 0 {
            ReplayPolicy::Unsafe
        } else {
            ReplayPolicy::Safe
        };
        let (descriptor, handler) = probe_tool(&format!("probe_{index:04}"), schema, replay);
        registry
            .register(descriptor, handler)
            .expect("register probe tool");
    }
    registry
}

fn report(
    path: &str,
    count: usize,
    schema: &str,
    scope: &str,
    results: usize,
    mut samples: Vec<u128>,
) {
    assert_eq!(samples.len(), SAMPLES);
    samples.sort_unstable();
    let p50 = samples[(SAMPLES * 50).div_ceil(100) - 1];
    let p95 = samples[(SAMPLES * 95).div_ceil(100) - 1];
    println!("{path},{count},{schema},{scope},{results},{WARMUP},{SAMPLES},{p50},{p95}");
}

fn measure_publication_and_lease(schema_name: &str, schema: &Value) {
    let mut publication = Vec::with_capacity(SAMPLES);
    let mut first_read = Vec::with_capacity(SAMPLES);
    let mut repeated_lease = Vec::with_capacity(SAMPLES);
    let reference = Reference {
        id: CapabilityId {
            namespace: "aleph/tools".into(),
            name: "probe".into(),
        },
        visibility: VisibilityScope::default(),
    };
    let mut evidence = Sha256::new();
    for sample in 0..WARMUP + SAMPLES {
        let (descriptor, handler) = probe_tool("probe", schema, ReplayPolicy::Unsafe);
        let registry = ToolHandlerRegistry::new();
        let facade = ZahirFacade::new(registry.clone(), Arc::new(OwnershipTree::new()));
        let start = Instant::now();
        let registration = registry
            .register(descriptor, handler)
            .expect("publish a tool");
        let publish_ns = start.elapsed().as_nanos();

        let start = Instant::now();
        let initial = facade
            .lookup_descriptor(&reference)
            .expect("read published tool");
        let read_ns = start.elapsed().as_nanos();
        assert_eq!(initial.revision.0, registration.revision());

        let start = Instant::now();
        let lease = facade
            .resolve(reference.clone())
            .expect("resolve the published tool");
        facade
            .validate_lease(&lease)
            .expect("validate the published tool");
        let lease_ns = start.elapsed().as_nanos();
        assert_eq!(lease.descriptor, initial);
        evidence.update(serde_json::to_vec(&initial).expect("encode the tool descriptor"));
        assert!(registration.dispose());
        assert!(facade.validate_lease(&lease).is_err());
        if sample >= WARMUP {
            publication.push(publish_ns);
            first_read.push(read_ns);
            repeated_lease.push(lease_ns);
        }
    }
    eprintln!(
        "publication-and-lease {schema_name} {:x}",
        evidence.finalize()
    );
    for (path, samples) in [
        ("publish", publication),
        ("first_read", first_read),
        ("warm_lease", repeated_lease),
    ] {
        report(path, 1, schema_name, "full", 1, samples);
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let schemas = [
        ("small", json!({"type": "object", "properties": {}})),
        (
            "nested",
            json!({
                "type": "object",
                "properties": {
                    "filters": {
                        "type": "array",
                        "items": {"type": "object", "properties": {
                            "key": {"type": "string", "enum": ["owner", "state", "name"]},
                            "operator": {"type": "string", "enum": ["is", "contains"]},
                            "value": {"oneOf": [{"type": "string"}, {"type": "number"}]}
                        }, "required": ["key", "operator", "value"]}
                    },
                    "options": {"type": "object", "properties": {
                        "sort": {"type": "array", "items": {"type": "string"}},
                        "limit": {"type": "integer", "minimum": 1, "maximum": 1000}
                    }}
                }
            }),
        ),
    ];
    println!("path,tools,schema,scope,results,warmup,samples,p50_ns,p95_ns");
    for (schema_name, schema) in &schemas {
        measure_publication_and_lease(schema_name, schema);
    }
    for count in [100, 1_000] {
        for (schema_name, schema) in &schemas {
            let registry = registry(count, schema);
            let revision = registry.canonical_publication().revision();
            let tree = Arc::new(OwnershipTree::new());
            let facade = ZahirFacade::new(registry.clone(), tree.clone());
            let host = ProjectionHost::mount(registry, tree);
            assert!(host.wait_until_ready().await);

            let cases = [
                ("full", None, count),
                ("sparse", Some(CapabilityFacet::ExternalEffect), count / 10),
                ("empty", Some(CapabilityFacet::EventSource), 0),
            ];
            for (scope_name, facet, expected) in cases {
                let scope = Scope {
                    facet,
                    kind: None,
                    namespace: None,
                    visibility: VisibilityScope::default(),
                };
                let mut handle = host.attach(scope.clone());
                let Some(ProjectionEvent::Snapshot(snapshot)) = handle.recv().await else {
                    panic!("attached subscriber has no initial snapshot");
                };
                handle.close().await;
                let described = facade.describe(scope.clone());
                assert_eq!(snapshot.registry_cursor.0, revision);
                assert_eq!(described.committed_cursor.0, revision);
                assert_eq!(snapshot.entries.len(), expected);
                assert_eq!(snapshot.owner_generations.len(), expected);
                assert_eq!(described.capabilities.len(), expected);
                assert!(described.capabilities.iter().all(|descriptor| {
                    snapshot.entries.contains_key(&descriptor.id.name)
                        && snapshot.owner_generations.contains_key(&descriptor.id)
                }));

                let mut describe = Vec::with_capacity(SAMPLES);
                let mut attach = Vec::with_capacity(SAMPLES);
                for sample in 0..WARMUP + SAMPLES {
                    let start = Instant::now();
                    let output = facade.describe(scope.clone());
                    let describe_time = start.elapsed();
                    black_box(&output);
                    drop(output);

                    let start = Instant::now();
                    let handle = host.attach(scope.clone());
                    let attach_time = start.elapsed();
                    black_box(&handle);
                    handle.close().await;

                    if sample >= WARMUP {
                        describe.push(describe_time.as_nanos());
                        attach.push(attach_time.as_nanos());
                    }
                }
                for (path, samples) in [("describe", describe), ("attach", attach)] {
                    report(path, count, schema_name, scope_name, expected, samples);
                }
            }
            let outcome = host.close_and_await().await;
            assert!(outcome.source_joined && outcome.applier_joined);
        }
    }
}

#[cfg(test)]
#[path = "zahir_projection_probe/checks.rs"]
mod checks;
