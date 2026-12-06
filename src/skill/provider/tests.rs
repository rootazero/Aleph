use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::time::Duration;

use aleph_skills_provider_ipc::{manifest_digest, PROTOCOL_VERSION};

use super::*;
use crate::capability::ownership::{OwnershipTree, VisibilityScope};
use crate::tools::ToolHandlerRegistry;

const CHILD: &str = r#"
import json, os, struct, sys, time
from pathlib import Path

revision = Path(__file__).parent
with (revision / 'launches').open('a') as launches:
    print(os.getpid(), file=launches)

input = sys.stdin.buffer
output = sys.stdout.buffer

def send(value):
    data = json.dumps(value).encode()
    output.write(struct.pack('<I', len(data)))
    output.write(data)
    output.flush()

while True:
    prefix = input.read(4)
    if not prefix:
        break
    (size,) = struct.unpack('<I', prefix)
    request = json.loads(input.read(size))
    if request == 'shutdown':
        send('shutdown')
        break
    if 'hello' in request:
        version = request['hello']['protocol_version']
        if revision.name == 'invalid':
            version += 1
        send({'hello': {'protocol_version': version, 'provider': 'aleph-skills-provider'}})
    elif 'catalog' in request:
        with (revision / 'catalogs').open('a') as catalogs:
            print('catalog', file=catalogs)
        if revision.name == 'stall':
            time.sleep(120)
        document_path = revision / 'document.json'
        entries = []
        if document_path.exists():
            document = json.loads(document_path.read_text())
            document['ticket']['key'] = request['catalog']['key']
            entries.append({'metadata': document['manifest']['metadata'],
                            'ticket': document['ticket'], 'unique_source': True})
        send({'catalog': {'key': request['catalog']['key'],
                          'complete': not (revision / 'incomplete').exists(),
                          'entries': entries, 'issues': []}})
    elif 'read' in request:
        if document['ticket'] == request['read']['ticket']:
            send({'read': document})
        else:
            send({'error': 'stale_ticket'})
"#;

struct Fixture {
    temp: tempfile::TempDir,
    server: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let server = temp.path().join("aleph-server");
        fs::write(&server, b"fixture anchor").unwrap();
        Self { temp, server }
    }

    fn revision(&self, name: &str) -> PathBuf {
        self.temp.path().join("aleph-providers/skills").join(name)
    }

    fn install(&self, name: &str) {
        let directory = self.revision(name);
        fs::create_dir_all(&directory).unwrap();
        let script = format!("#!/usr/bin/python3\n{CHILD}");
        let executable = directory.join("aleph-skills-provider");
        fs::write(&executable, &script).unwrap();
        fs::set_permissions(executable, fs::Permissions::from_mode(0o755)).unwrap();
        let manifest = serde_json::json!({
            "revision": name,
            "platform": format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH),
            "protocol": PROTOCOL_VERSION,
            "sha256": hex::encode(manifest_digest(script.as_bytes())),
        });
        fs::write(directory.join("manifest.json"), manifest.to_string()).unwrap();
    }

    async fn boot(&self, revision: &str) -> Arc<SkillsProvider> {
        let skills =
            SkillsProvider::boot_with_server(enabled(revision), Some(self.server.clone()), None)
                .await;
        skills
            .mount(ZahirFacade::new(
                ToolHandlerRegistry::new(),
                Arc::new(OwnershipTree::new()),
            ))
            .unwrap();
        skills
    }

    fn launches(&self, name: &str) -> Vec<u32> {
        fs::read_to_string(self.revision(name).join("launches"))
            .unwrap_or_default()
            .lines()
            .map(|pid| pid.parse().unwrap())
            .collect()
    }

    fn catalog_count(&self, name: &str) -> usize {
        fs::read_to_string(self.revision(name).join("catalogs"))
            .unwrap_or_default()
            .lines()
            .count()
    }
}

fn enabled(revision: &str) -> SkillsProviderConfig {
    SkillsProviderConfig {
        enabled: true,
        provider_revision: revision.into(),
    }
}

fn context() -> SkillContext {
    SkillContext::new(
        VisibilityScope {
            principal: Some("test".into()),
            ..Default::default()
        },
        vec![],
    )
}

async fn wait_for(mut predicate: impl FnMut() -> bool) {
    tokio::time::timeout(Duration::from_secs(5), async {
        while !predicate() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("fixture progress");
}

fn reaped(pid: u32) -> bool {
    !Path::new("/proc").join(pid.to_string()).exists()
}

#[tokio::test]
async fn cold_probes_remain_dormant() {
    let fixture = Fixture::new();
    fixture.install("healthy");
    let skills = fixture.boot("healthy").await;
    assert_eq!(skills.status().state, ProviderState::Cold);
    assert_eq!(
        skills.subscribe().borrow().selected_revision.as_deref(),
        Some("healthy")
    );
    assert!(matches!(
        skills.catalog(&context(), SkillAccess::Passive).await,
        Err(SkillProviderError::Dormant)
    ));
    let management = crate::skill::management::Management::scoped(&skills, context());
    assert!(matches!(
        management.observe_status(SkillAccess::ObserveRunning).await,
        Err(crate::skill::management::ManagementError::Provider(
            SkillProviderError::Dormant
        ))
    ));
    assert!(fixture.launches("healthy").is_empty());
    let (_, initial_revision) = management
        .observe_status(SkillAccess::Explicit)
        .await
        .unwrap();
    assert_eq!(fixture.catalog_count("healthy"), 1);
    skills.invalidate(SkillCatalogChange::All);
    let (_, revision) = management
        .observe_status(SkillAccess::ObserveRunning)
        .await
        .unwrap();
    assert!(revision > initial_revision);
    let (_, cached_revision) = management
        .observe_status(SkillAccess::ObserveRunning)
        .await
        .unwrap();
    assert_eq!(revision, cached_revision);
    assert_eq!(fixture.catalog_count("healthy"), 2);
    assert_eq!(fixture.launches("healthy").len(), 1);

    skills.invalidate(SkillCatalogChange::All);
    let invalidated = skills.status().catalog_revision;
    fs::write(fixture.revision("healthy").join("incomplete"), b"").unwrap();
    for _ in 0..2 {
        assert!(matches!(
            management.observe_status(SkillAccess::ObserveRunning).await,
            Err(crate::skill::management::ManagementError::Provider(
                SkillProviderError::Incomplete
            ))
        ));
    }
    assert_eq!(skills.status().catalog_revision, invalidated);
    assert_eq!(fixture.launches("healthy").len(), 1);
    skills.stop().await.unwrap();
}

#[tokio::test]
async fn activation_settings_recover_a_cold_or_invalidated_skill_catalog() {
    let fixture = Fixture::new();
    fixture.install("healthy");
    let skills = fixture.boot("healthy").await;
    let management = crate::skill::management::Management::scoped(&skills, context());
    assert_eq!(skills.status().state, ProviderState::Cold);
    assert!(management.activation_entries().await.unwrap().is_empty());
    assert_eq!(fixture.catalog_count("healthy"), 1);

    skills.invalidate(SkillCatalogChange::All);
    assert!(management.activation_entries().await.unwrap().is_empty());
    assert_eq!(fixture.catalog_count("healthy"), 2);
    assert_eq!(fixture.launches("healthy").len(), 1);
    skills.stop().await.unwrap();
}

#[tokio::test]
async fn replacing_plugin_roots_rejects_an_existing_turn_context() {
    let fixture = Fixture::new();
    fixture.install("healthy");
    let skills = fixture.boot("healthy").await;
    let mut scope = context();
    scope.plugin_revision = Some(skills.plugin_revision());
    skills.catalog(&scope, SkillAccess::Explicit).await.unwrap();
    skills.replace_plugin_roots(|| {});
    assert!(matches!(
        skills.catalog(&scope, SkillAccess::Explicit).await,
        Err(SkillProviderError::Stale)
    ));
    assert_eq!(fixture.catalog_count("healthy"), 1);
    scope.plugin_revision = Some(skills.plugin_revision());
    skills.catalog(&scope, SkillAccess::Explicit).await.unwrap();
    assert_eq!(fixture.catalog_count("healthy"), 2);
    skills.stop().await.unwrap();
}

#[tokio::test]
async fn one_child_for_concurrent_demand() {
    let fixture = Fixture::new();
    fixture.install("healthy");
    let skills = fixture.boot("healthy").await;
    let scope = context();
    let (first, second) = tokio::join!(
        skills.catalog(&scope, SkillAccess::ForegroundTurn),
        skills.catalog(&scope, SkillAccess::Explicit),
    );
    assert!(Arc::ptr_eq(&first.unwrap(), &second.unwrap()));
    let launches = fixture.launches("healthy");
    assert_eq!(launches.len(), 1);
    assert_eq!(fixture.catalog_count("healthy"), 1);
    skills.stop().await.unwrap();
    assert!(reaped(launches[0]));
}

#[tokio::test]
async fn retiring_generation_is_reaped_after_waiter_cancellation() {
    let fixture = Fixture::new();
    fixture.install("stall");
    let skills = fixture.boot("stall").await;
    let demand = tokio::spawn({
        let skills = skills.clone();
        async move { skills.catalog(&context(), SkillAccess::Explicit).await }
    });
    wait_for(|| fixture.catalog_count("stall") == 1).await;
    let pid = fixture.launches("stall")[0];
    let stop = tokio::spawn({
        let skills = skills.clone();
        async move {
            skills
                .reconcile(SkillsProviderConfig {
                    enabled: false,
                    ..enabled("stall")
                })
                .await
        }
    });
    assert!(matches!(
        demand.await.unwrap(),
        Err(SkillProviderError::Interrupted)
    ));
    stop.abort();
    wait_for(|| skills.status().state == ProviderState::Disabled).await;
    assert!(reaped(pid));
    assert!(matches!(
        skills.catalog(&context(), SkillAccess::Explicit).await,
        Err(SkillProviderError::Disabled)
    ));
    skills.stop().await.unwrap();
}

#[tokio::test]
async fn withdrawn_slash_pregrant_restores_the_tool_approval_gate() {
    use crate::config::types::policies::{ExecTier, ToolPermissionsConfig};
    use crate::domain::skill::{SkillManifest, SkillSource};
    use crate::extension::PermissionAction;
    use crate::tools::runtime::{LoopTool, LoopToolRegistry, ToolResult};
    use crate::tools::service::ToolService;
    use crate::tools::ScopedToolService;
    use aleph_skills_provider_ipc::{RootLayout, RootSpec, SkillTicket};
    use serde_json::{json, Value};
    use tokio_util::sync::CancellationToken;

    struct FixtureTool;

    #[async_trait::async_trait]
    impl LoopTool for FixtureTool {
        fn name(&self) -> &str {
            "fixture_write"
        }
        fn description(&self) -> &str {
            "Fixture mutating tool"
        }
        fn schema(&self) -> Value {
            json!({"type": "object"})
        }
        fn is_idempotent(&self) -> bool {
            false
        }
        async fn execute(&self, _input: Value, _cancel: CancellationToken) -> ToolResult {
            ToolResult::Success {
                output: json!({"executed": true}),
            }
        }
    }

    let fixture = Fixture::new();
    fixture.install("healthy");
    let source_text =
        "---\nname: grant-fixture\ndescription: Fixture for a withdrawn lease\n---\nBody\n";
    let document = SkillDocument {
        ticket: SkillTicket {
            key: ObservationKey {
                scope: String::new(),
                input_revision: 0,
            },
            root_id: "native".into(),
            relative_manifest_path: PathBuf::from("grant-fixture/SKILL.md").into(),
            digest: manifest_digest(source_text.as_bytes()),
        },
        manifest: SkillManifest::new(
            "grant-fixture",
            "grant-fixture",
            "Fixture for a withdrawn lease",
            "Body",
            SkillSource::Global,
        ),
        source_text: source_text.into(),
        resources: Vec::new(),
    };
    fs::write(
        fixture.revision("healthy").join("document.json"),
        serde_json::to_vec(&document).unwrap(),
    )
    .unwrap();
    let skills = fixture.boot("healthy").await;
    let scope = SkillContext::new(
        context().visibility,
        vec![RootSpec {
            id: "native".into(),
            path: fixture.temp.path().to_path_buf().into(),
            layout: RootLayout::Directory,
            source: SkillSource::Global,
            optional: false,
        }],
    );
    let entry = skills
        .catalog(&scope, SkillAccess::Explicit)
        .await
        .unwrap()
        .entries[0]
        .clone();
    let grant = Arc::new(SkillPregrant {
        provider: skills.clone(),
        context: scope,
        entry,
    });
    assert!(grant.revalidate().await);
    let baseline = ToolPermissionsConfig::default();
    let mut folded = baseline.clone();
    folded
        .overrides
        .insert("fixture_write".into(), PermissionAction::Allow);
    let mut registry = LoopToolRegistry::new();
    registry.register(Box::new(FixtureTool));
    let tool_service = ScopedToolService::new(Arc::new(registry), Default::default())
        .with_exec_tier(ExecTier::Ask)
        .with_tool_permissions(folded)
        .with_pregranted(["fixture_write".to_owned()].into())
        .with_skill_pregrant(grant.clone(), baseline);
    assert!(tool_service
        .execute("fixture_write", json!({}))
        .await
        .is_ok());
    skills.invalidate(SkillCatalogChange::All);
    assert!(!grant.is_current());
    assert!(tool_service
        .execute("fixture_write", json!({}))
        .await
        .is_err());
    skills.stop().await.unwrap();
}

#[tokio::test]
async fn bad_replacement_preserves_incumbent() {
    let fixture = Fixture::new();
    fixture.install("healthy");
    fixture.install("invalid");
    let skills = fixture.boot("healthy").await;
    let scope = context();
    let catalog = skills.catalog(&scope, SkillAccess::Explicit).await.unwrap();
    let incumbent = fixture.launches("healthy")[0];
    assert!(matches!(
        skills.reconcile(enabled("invalid")).await,
        Err(SkillProviderError::Protocol)
    ));
    assert_eq!(
        skills.status().selected_revision.as_deref(),
        Some("healthy")
    );
    assert_eq!(skills.status().desired_revision, "invalid");
    assert!(reaped(fixture.launches("invalid")[0]));
    assert!(!reaped(incumbent));
    assert!(Arc::ptr_eq(
        &catalog,
        &skills.catalog(&scope, SkillAccess::Explicit).await.unwrap()
    ));
    skills.stop().await.unwrap();
    assert!(reaped(incumbent));
}
