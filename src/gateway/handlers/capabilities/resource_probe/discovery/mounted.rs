use super::*;
use crate::gateway::{caller_identity::CALLER_ROLE, voice::provider::VoiceProviderSupervisor};

use crate::capability::{
    browser_source::BrowserCapabilitySource, events::InMemoryEventStream, policy::PolicyEngine,
};
use crate::gateway::browser_provider::{BrowserProviderDesired, BrowserProviderRuntime};
use crate::memory::runtime::{MemoryRuntime, MemoryRuntimeConfig};
use crate::sandbox::provider::SandboxProvider;

use crate::tools::registry::ToolHandlerRegistry;

const BROWSER: &str = "aleph/resources/browser.runtime";
const VOICE: &str = "voice/conversation";
const SANDBOX: &str = "aleph/resources/sandbox";

type Fixture = (
    Arc<ProjectionHost>,
    Arc<VoiceProviderSupervisor>,
    Arc<MemoryRuntime>,
    tempfile::TempDir,
);

pub(super) async fn fixture() -> Fixture {
    with_registry(Default::default()).await
}

async fn with_registry(registry: ToolHandlerRegistry) -> Fixture {
    let root = tempfile::tempdir().unwrap();
    let tree = Arc::new(OwnershipTree::new());
    let memory = MemoryRuntime::new(
        MemoryRuntimeConfig {
            metadata_path: root.path().join("metadata.db"),
            note_memory_dir: root.path().join("notes"),
            retrieval_tuning: Default::default(),
        },
        tree.clone(),
    );
    memory.start().await.unwrap();
    let browser = BrowserCapabilitySource::new(BrowserProviderRuntime::new(
        root.path().join("aleph-server"),
        root.path().join("browser"),
        BrowserProviderDesired::from_config(&crate::config::Config::default()),
    ));
    let voice = Arc::new(VoiceProviderSupervisor::new(false));
    let host = ProjectionHost::mount_with_runtime_sources(
        registry,
        tree.clone(),
        memory.clone(),
        Default::default(),
        Arc::new(PolicyEngine::with_shared_tree(tree, Default::default()).unwrap()),
        Arc::new(InMemoryEventStream::new(16).unwrap()),
        false,
        Some(&browser),
        Some(&voice),
        Some(SandboxProvider::new(Default::default())),
    );
    assert!(host.wait_until_ready().await);
    (host, voice, memory, root)
}

async fn ids(host: &ProjectionHost, scope: Scope) -> Vec<String> {
    let result = describe_mounted(None, scope, host).await.result.unwrap();
    result["capabilities"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| {
            let d = &row["descriptor"];
            let id = d["id"].as_str().unwrap();
            if matches!(id, BROWSER | VOICE | SANDBOX) {
                assert!(d["provider_status"].is_object());
                assert_eq!(d["facets"]["provider_lifecycle"], true);
            }
            id.to_owned()
        })
        .collect()
}

#[tokio::test]
async fn browser_scope_and_caller_isolation() {
    let empty = ProjectionHost::mount(Default::default(), Arc::new(OwnershipTree::new()));
    let scope = Scope {
        namespace: Some("aleph/resources".into()),
        ..Default::default()
    };
    let count = |rows: Vec<String>| rows.iter().filter(|id| *id == BROWSER).count();
    let absent = count(ids(&empty, scope.clone()).await);
    empty.close_and_await().await;
    let registry = ToolHandlerRegistry::default();
    let (host, _voice, memory, _root) = with_registry(registry.clone()).await;
    let visible = count(ids(&host, scope.clone()).await);
    let wrong_scope = count(
        ids(
            &host,
            Scope {
                namespace: Some("voice".into()),
                ..Default::default()
            },
        )
        .await,
    );
    let wrong_facet = Scope {
        facet: Some(CapabilityFacet::Callable),
        ..scope.clone()
    };
    assert_eq!(count(ids(&host, wrong_facet).await), 0);
    let member = count(
        CALLER_ROLE
            .scope(Some("member".into()), ids(&host, scope.clone()))
            .await,
    );
    registry.close();
    let closed = count(ids(&host, scope).await);
    memory.stop().await.unwrap();
    host.close_and_await().await;
    assert_eq!(
        (absent, visible, wrong_scope, member, closed),
        (0, 1, 0, 0, 0)
    );
}

#[tokio::test]
async fn expired_voice_preserves_other_sources() {
    let (host, voice, memory, _root) = fixture().await;
    let mut before = ids(&host, Scope::default()).await;
    assert!(before.windows(2).any(|rows| rows == [BROWSER, SANDBOX]));
    for enabled in [true, false] {
        voice.set_enabled(enabled).unwrap();
        let result = describe_mounted(
            None,
            Scope {
                namespace: Some("voice".into()),
                ..Default::default()
            },
            &host,
        )
        .await
        .result
        .unwrap();
        assert_eq!(
            result["capabilities"][0]["descriptor"]["provider_status"]["enabled"],
            enabled
        );
    }
    drop(voice);
    let after = ids(&host, Scope::default()).await;
    let count = |rows: &[String]| rows.iter().filter(|id| *id == VOICE).count();
    assert_eq!((count(&before), count(&after)), (1, 0));
    before.retain(|id| id != VOICE);
    assert!(before.iter().any(|id| id == BROWSER));
    assert_eq!(after, before);
    memory.stop().await.unwrap();
    host.close_and_await().await;
}

const PROVIDERS: [&str; 4] = [
    VOICE,
    "aleph/resources/memory.graph.recompute",
    BROWSER,
    SANDBOX,
];

pub(super) fn owned_rows(rows: &[Value]) -> &[Value] {
    let (providers, owned) = rows.split_at(PROVIDERS.len());
    for (row, expected) in providers.iter().zip(PROVIDERS) {
        assert_eq!(row["descriptor"]["id"], expected);
        assert!(row["descriptor"]["provider_status"].is_object());
    }
    owned
}

#[tokio::test]
#[ignore = "explicit discovery measurement with runtime sources"]
async fn mounted_contention() {
    let (host, _voice, memory, _root) = fixture().await;
    run_catalog(&host, PROVIDERS.len()).await;
    memory.stop().await.unwrap();
    host.close_and_await().await;
}
