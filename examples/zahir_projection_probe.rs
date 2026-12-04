//! Measure discovery and initial scoped delivery through the production APIs.

use alephcore::capability::descriptor::CapabilityFacet;
use alephcore::capability::facade::{Scope, Zahir};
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
                for (path, mut samples) in [("describe", describe), ("attach", attach)] {
                    samples.sort_unstable();
                    let p50 = samples[(SAMPLES * 50).div_ceil(100) - 1];
                    let p95 = samples[(SAMPLES * 95).div_ceil(100) - 1];
                    println!("{path},{count},{schema_name},{scope_name},{expected},{WARMUP},{SAMPLES},{p50},{p95}");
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
