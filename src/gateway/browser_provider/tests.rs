use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;

use aleph_browser_provider_ipc::{AuthorizedProfile, ProfileScope, Request, PROTOCOL_VERSION};
use aleph_slot_api::browser::Engine;
use sha2::{Digest, Sha256};
use tempfile::TempDir;
use tokio::time::{sleep, timeout};

use super::*;
use crate::capability::browser_source::{browser_provider_id, BrowserCapabilitySource};
use crate::capability::facade::{BackendSourceEvidence, Reference, ResolveError, Scope, Zahir};
use crate::capability::ownership::OwnershipTree;
use crate::capability::provider_registry::ProviderRegistry;
use crate::capability::zahir_facade::ZahirFacade;
use crate::config::backup::ConfigBackup;
use crate::config::patcher::{ConfigPatcher, PatchRequest};
use crate::tools::registry::ToolHandlerRegistry;

struct Fixture {
    root: TempDir,
    install: PathBuf,
    state_dir: PathBuf,
    runtime: BrowserProviderRuntime,
}

impl Fixture {
    fn new(mode: &str) -> Self {
        let root = tempfile::tempdir().unwrap();
        let base = root.path().join("aleph-providers/browser");
        let install = base.join(env!("CARGO_PKG_VERSION"));
        fs::create_dir_all(&install).unwrap();
        let server = root.path().join("aleph-server");
        fs::write(&server, "test Core executable").unwrap();
        fs::write(base.join("default-revision"), env!("CARGO_PKG_VERSION")).unwrap();
        let executable = install.join("aleph-browser-provider");
        let script =
            include_str!("test_child.py").replace("MODE = \"normal\"", &format!("MODE = {mode:?}"));
        fs::write(&executable, &script).unwrap();
        fs::set_permissions(executable, fs::Permissions::from_mode(0o700)).unwrap();
        let manifest = serde_json::json!({
            "revision": env!("CARGO_PKG_VERSION"),
            "platform": format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH),
            "protocol": PROTOCOL_VERSION,
            "sha256": hex::encode(Sha256::digest(script.as_bytes())),
        });
        fs::write(install.join("manifest.json"), manifest.to_string()).unwrap();
        let state_dir = root.path().join("ownership");
        let mut config = crate::config::Config::default();
        config.policies.browser.enabled = true;
        let runtime = BrowserProviderRuntime::new(
            server,
            state_dir.clone(),
            BrowserProviderDesired::from_config(&config),
        );
        Self {
            root,
            install,
            state_dir,
            runtime,
        }
    }

    async fn started(&self) {
        timeout(Duration::from_secs(5), async {
            while !self.install.join("started").exists() {
                sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
    }

    async fn stopped(&self) {
        assert!(self.runtime.shutdown(STOP_BUDGET).await.applied);
        assert!(!fs::read_dir(&self.state_dir).unwrap().any(|entry| entry
            .unwrap()
            .path()
            .extension()
            .is_some_and(|ext| ext == "json")));
    }
}

#[tokio::test]
async fn browser_source_is_passive_and_concurrent_first_use_shares_ready_generation() {
    let fixture = Fixture::new("blocked");
    let runtime = &fixture.runtime;
    let source = BrowserCapabilitySource::new(runtime.clone());
    let states = source.subscribe();
    assert_eq!(source.snapshot().state, ProviderState::Cold);
    assert!(runtime.ready_lease_if_available().is_none());
    runtime.recover().await.unwrap();
    assert!(!fixture.install.join("started").exists());
    let start = |runtime: BrowserProviderRuntime| {
        tokio::spawn(async move { runtime.ensure_ready().await.unwrap() })
    };
    let first = start(runtime.clone());
    let second = start(runtime.clone());
    fixture.started().await;
    assert_eq!(states.borrow().state, ProviderState::Starting);
    assert!(runtime.ready_lease_if_available().is_none());
    first.abort();
    assert!(matches!(first.await, Err(error) if error.is_cancelled()));
    fs::write(fixture.install.join("release"), "").unwrap();
    let second = second.await.unwrap();
    let third = runtime.ensure_ready().await.unwrap();
    assert_eq!(second.generation(), third.generation());
    assert!(Arc::ptr_eq(&second.client, &third.client));
    assert_eq!(source.snapshot().state, ProviderState::Ready);
    fixture.stopped().await;
}

#[tokio::test]
async fn missing_install_is_passive_until_activation() {
    let fixture = Fixture::new("normal");
    fs::remove_file(fixture.install.join("manifest.json")).unwrap();
    let source = BrowserCapabilitySource::new(fixture.runtime.clone());
    let _registration = source.provider_registration();
    assert_eq!(source.snapshot().state, ProviderState::Cold);
    assert_eq!(source.subscribe().borrow().generation, 0);
    assert!(!fixture.state_dir.exists());
    assert!(matches!(
        fixture.runtime.ensure_ready().await,
        Err(BrowserProviderError::Installation(_))
    ));
    assert_eq!(source.snapshot().state, ProviderState::Failed);
    assert!(!fixture.install.join("started").exists());
    assert!(!fixture.state_dir.exists());
}

#[tokio::test]
async fn disable_fences_a_worker_before_ready_and_reenable_is_passive() {
    let fixture = Fixture::new("blocked");
    let runtime = fixture.runtime.clone();
    let task = tokio::spawn(async move { runtime.ensure_ready().await });
    fixture.started().await;
    let mut desired = fixture.runtime.desired();
    desired.policy.enabled = false;
    let receipt = fixture.runtime.reconcile(desired.clone()).await;
    assert!(receipt.applied);
    assert!(task.await.unwrap().is_err());
    assert_eq!(receipt.snapshot.state, ProviderState::Disabled);
    assert!(matches!(
        fixture.runtime.ensure_ready().await,
        Err(BrowserProviderError::Disabled)
    ));
    desired.policy.enabled = true;
    let receipt = fixture.runtime.reconcile(desired).await;
    assert!(receipt.applied);
    assert_eq!(receipt.snapshot.state, ProviderState::Cold);
    fixture.stopped().await;
}

#[tokio::test]
async fn worktree_preview_ownership_disable_requires_confirmed_generation_cleanup() {
    let fixture = Fixture::new("normal");
    let runtime = &fixture.runtime;
    let generation = runtime.ensure_ready().await.unwrap().generation();
    let revoke = || runtime.revoke_worktree_preview(generation, [1; 32], [2; 16]);
    let mut desired = runtime.desired();
    desired.policy.enabled = false;
    let apply = runtime.submit_reconcile(desired.clone());
    assert_eq!(runtime.snapshot().state, ProviderState::Stopping);
    assert!(!revoke().await);
    let receipt = apply.wait().await.unwrap();
    assert!(receipt.applied);
    assert_eq!(receipt.snapshot.state, ProviderState::Disabled);
    runtime.0.lock().cleanup_unconfirmed = true;
    assert!(!revoke().await);
    runtime.0.lock().cleanup_unconfirmed = false;
    assert!(revoke().await);
    assert_eq!(runtime.snapshot().state, ProviderState::Disabled);
    desired.policy.enabled = true;
    assert!(runtime.reconcile(desired).await.applied);
    let next = runtime.ensure_ready().await.unwrap();
    assert_ne!(next.generation(), generation);
    assert!(revoke().await);
    runtime.0.lock().cleanup_unconfirmed = true;
    assert!(revoke().await);
    assert!(
        !runtime
            .revoke_worktree_preview(next.generation(), [1; 32], [2; 16])
            .await
    );
    runtime.0.lock().cleanup_unconfirmed = false;
    assert_eq!(
        runtime.ready_lease_if_available().unwrap().generation(),
        next.generation()
    );
    fixture.stopped().await;
}

#[tokio::test]
async fn invalid_bulk_proof_and_lost_reply_never_publish_or_replay() {
    let invalid = Fixture::new("bad_proof");
    assert!(matches!(
        invalid.runtime.ensure_ready().await,
        Err(BrowserProviderError::Startup(_))
    ));
    assert!(invalid.runtime.ready_lease_if_available().is_none());
    invalid.stopped().await;

    let fixture = Fixture::new("no_reply");
    let lease = fixture.runtime.ensure_ready().await.unwrap();
    let request = Request::SwitchEngine {
        profile: AuthorizedProfile {
            name: "default".into(),
            scope: ProfileScope::MachineOwner,
        },
        engine: Engine::Chromium,
        migrate: false,
    };
    assert!(matches!(
        fixture.runtime.execute(&lease, request.clone()).await,
        Err(BrowserProviderError::OutcomeUnknown)
    ));
    assert!(matches!(
        fixture.runtime.execute(&lease, request).await,
        Err(BrowserProviderError::StaleLease)
    ));
    assert_eq!(fs::read(fixture.install.join("mutation")).unwrap(), b"1");
    fixture.stopped().await;
}

#[tokio::test]
async fn validated_control_events_reach_the_sink_before_broadcast_and_reply() {
    let fixture = Fixture::new("control_event");
    let runtime = &fixture.runtime;
    let lease = runtime.ensure_ready().await.unwrap();
    let mut events = lease.subscribe_control();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let sink_seen = seen.clone();
    assert!(runtime.set_event_sink(Arc::new(move |event| {
        sink_seen
            .lock()
            .unwrap()
            .push((event.generation, event.seq.get()));
    })));
    assert!(!runtime.set_event_sink(Arc::new(|_| panic!("sink was replaced"))));
    let request = Request::ListProfiles {
        scope: ProfileScope::MachineOwner,
    };
    assert!(matches!(
        runtime.execute(&lease, request.clone()).await,
        Ok(Reply::Profiles { .. })
    ));
    let first = events.try_recv().unwrap();
    assert_eq!(*seen.lock().unwrap(), vec![(lease.generation(), 1)]);
    assert_eq!(first.seq.get(), 1);
    assert!(matches!(
        runtime.execute(&lease, request).await,
        Err(BrowserProviderError::OutcomeUnknown)
    ));
    assert!(events.try_recv().is_err());
    assert_eq!(*seen.lock().unwrap(), vec![(lease.generation(), 1)]);
    fixture.stopped().await;
}

#[tokio::test]
async fn failed_persistence_preserves_the_incumbent_admission() {
    let fixture = Fixture::new("normal");
    let runtime = &fixture.runtime;
    let lease = runtime.ensure_ready().await.unwrap();
    let config_path = fixture.root.path().join("config.toml");
    let config = crate::config::Config::default();
    config.save_to_file(&config_path).unwrap();
    let stored = fs::read(&config_path).unwrap();
    let config = Arc::new(tokio::sync::RwLock::new(config));
    let patcher = ConfigPatcher::new(
        config.clone(),
        config_path.clone(),
        ConfigBackup::new(fixture.root.path().join("backups"), 10),
    )
    .with_browser_capability_source(Arc::new(BrowserCapabilitySource::new(runtime.clone())));
    patcher.record_mtime();
    let lock_path = config_path.with_extension("lock");
    fs::remove_file(&lock_path).unwrap();
    fs::create_dir(lock_path).unwrap();

    let result = patcher
        .apply(PatchRequest {
            path: "policies.browser".into(),
            patch: serde_json::json!({"enabled": false}),
            health_check: false,
            dry_run: false,
        })
        .await;
    assert!(result
        .unwrap_err()
        .to_string()
        .contains("lock config for save"));
    assert!(config.read().await.policies.browser.enabled);
    assert_eq!(fs::read(&config_path).unwrap(), stored);
    assert_eq!(runtime.snapshot().config_revision, 1);
    assert_eq!(
        runtime.ready_lease_if_available().unwrap().generation(),
        lease.generation()
    );
    fixture.stopped().await;
}

#[tokio::test]
async fn browser_config_update_reports_the_provider_policy_acknowledgement() {
    use crate::config::Config;
    use crate::gateway::event_bus::GatewayEventBus;
    use crate::gateway::handlers::browser_config;
    use crate::gateway::protocol::JsonRpcRequest;
    use crate::utils::paths::AlephHomeEnvGuard;
    use serde_json::json;
    use tokio::sync::RwLock;

    let home = tempfile::tempdir().unwrap();
    let _home_guard = AlephHomeEnvGuard::acquire_and_set(home.path());
    for mode in ["normal", "bad_ack"] {
        let fixture = Fixture::new(mode);
        let runtime = &fixture.runtime;
        let lease = runtime.ensure_ready().await.unwrap();
        let mut config = Config::default();
        config.policies.browser.enabled = true;
        let block_private = !config.general.browser.policy.block_private;
        let config = Arc::new(RwLock::new(config));
        let request = JsonRpcRequest::with_id(
            "browser_config.update",
            Some(json!({ "block_private": block_private })),
            json!(1),
        );
        let receipt = browser_config::handle_update(
            request,
            config.clone(),
            Arc::new(GatewayEventBus::new()),
            Some(runtime.clone()),
        )
        .await
        .result
        .unwrap();
        assert_eq!(
            config.read().await.general.browser.policy.block_private,
            block_private
        );
        assert_eq!(
            runtime.desired().settings.policy.block_private,
            block_private
        );
        assert_eq!(receipt["provider"]["persisted"], true);
        assert_eq!(receipt["provider"]["applied"], mode == "normal");
        if mode == "normal" {
            assert_eq!(receipt["reload_impact"]["by_field"]["ssrf_policy"], "live");
            assert_eq!(receipt["provider"]["config_revision"], 2);
            assert_eq!(
                runtime.ready_lease_if_available().unwrap().generation(),
                lease.generation()
            );
        } else {
            assert_eq!(
                receipt["reload_impact"]["by_field"]["ssrf_policy"],
                "restart"
            );
            assert!(receipt["provider"]["error"].is_string());
            assert!(runtime.ready_lease_if_available().is_none());
        }
        fixture.stopped().await;
    }
}

#[tokio::test]
async fn viewer_cleanup_can_reach_the_current_generation_while_admission_is_paused() {
    use aleph_browser_provider_ipc::ViewerAttachment;
    use aleph_protocol::browser_live::{
        BrowserTargetBinding, ConversationBinding, IssuerIdentity, ViewerBinding,
    };

    let fixture = Fixture::new("normal");
    let runtime = &fixture.runtime;
    let lease = runtime.ensure_ready().await.unwrap();
    runtime.0.lock().accepting = false;
    assert!(matches!(
        runtime.hold(&lease),
        Err(BrowserProviderError::StaleLease)
    ));
    let attachment = ViewerAttachment {
        id: std::num::NonZeroU64::MIN,
        generation: lease.generation(),
        document_epoch: 0,
        binding: ViewerBinding {
            principal: IssuerIdentity::User {
                user_id: "owner".into(),
            },
            task: ConversationBinding {
                session_key: "session".into(),
                run_id: "run".into(),
            },
            target: BrowserTargetBinding {
                profile: "default".into(),
                browser_session_id: "browser".into(),
                target_id: "tab".into(),
            },
        },
    };
    assert!(matches!(
        runtime
            .execute(&lease, Request::ReleaseViewer { attachment })
            .await
            .unwrap(),
        Reply::Acknowledged
    ));
    runtime.fence(&lease);
    assert_eq!(runtime.snapshot().state, ProviderState::Stopping);
    fixture.stopped().await;
}

#[tokio::test]
async fn owned_detached_process_is_settled_and_external_process_survives() {
    let fixture = Fixture::new("detached");
    let mut external = std::process::Command::new("sleep")
        .arg("60")
        .spawn()
        .unwrap();
    fixture.runtime.ensure_ready().await.unwrap();
    let descendant = fs::read_to_string(fixture.install.join("descendant")).unwrap();
    fixture.stopped().await;
    let alive = fs::read_to_string(format!("/proc/{descendant}/stat"))
        .ok()
        .is_some_and(|stat| {
            stat.rsplit_once(") ")
                .is_some_and(|(_, fields)| !fields.starts_with('Z'))
        });
    assert!(!alive);
    let external_alive = external.try_wait().unwrap().is_none();
    let _ = external.kill();
    let _ = external.wait();
    assert!(external_alive);
}

#[tokio::test]
async fn replacement_preflight_preserves_incumbent_and_cold_changes_fence_its_lease() {
    let fixture = Fixture::new("normal");
    let runtime = &fixture.runtime;
    let source = BrowserCapabilitySource::new(runtime.clone());
    let providers = ProviderRegistry::new();
    let tree = Arc::new(OwnershipTree::new());
    let registration = source.provider_registration();
    tree.register(
        registration.descriptor.id.clone(),
        registration.owner.clone(),
        registration.descriptor.lifetime,
        registration.visibility.clone(),
    )
    .unwrap();
    providers.register(registration).unwrap();
    let facade = ZahirFacade::new_with_providers(ToolHandlerRegistry::new(), tree, providers);
    let reference = Reference {
        id: browser_provider_id(),
        visibility: Default::default(),
    };
    let describe = || {
        let found = facade.describe(Scope::default()).capabilities;
        assert_eq!(found.len(), 1);
        found.into_iter().next().unwrap()
    };
    let descriptor = describe();
    assert_eq!(descriptor.id, reference.id);
    assert_eq!(
        facade.resolve(reference.clone()),
        Err(ResolveError::StaleProvider)
    );
    assert!(!fixture.install.join("started").exists());

    let incumbent = runtime.ensure_ready().await.unwrap();
    let incumbent_capability = facade.resolve(reference.clone()).unwrap();
    assert!(
        matches!(incumbent_capability.source, BackendSourceEvidence::Provider {
        provider_generation, ..
    } if provider_generation == incumbent.generation())
    );
    let mut desired = runtime.desired();
    desired.policy.provider_revision = Some("uninstalled".into());
    let rejected = runtime.reconcile(desired).await;
    assert!(!rejected.persisted && !rejected.applied);
    assert_eq!(
        runtime.ready_lease_if_available().unwrap().generation(),
        incumbent.generation()
    );

    let mut desired = runtime.desired();
    desired.policy.provider_revision = Some(env!("CARGO_PKG_VERSION").into());
    let accepted = runtime.reconcile(desired).await;
    assert!(accepted.persisted && accepted.applied);
    assert_eq!(accepted.snapshot.state, ProviderState::Cold);
    assert_eq!(describe(), descriptor);
    assert_eq!(
        facade.resolve(reference.clone()),
        Err(ResolveError::StaleProvider)
    );
    assert!(matches!(
        runtime.hold(&incumbent),
        Err(BrowserProviderError::StaleLease)
    ));
    let successor = runtime.ensure_ready().await.unwrap();
    assert!(successor.generation() > incumbent.generation());
    assert_eq!(
        facade.validate_lease(&incumbent_capability),
        Err(ResolveError::StaleProvider)
    );
    assert!(matches!(
        runtime.hold(&incumbent),
        Err(BrowserProviderError::StaleLease)
    ));
    let mut desired = runtime.desired();
    desired.policy.enabled = false;
    assert!(runtime.reconcile(desired).await.applied);
    assert_eq!(source.snapshot().state, ProviderState::Disabled);
    assert_eq!(describe(), descriptor);
    assert_eq!(facade.resolve(reference), Err(ResolveError::StaleProvider));
    fixture.stopped().await;
}

#[tokio::test]
async fn unconfirmed_recovery_fences_activation_until_evidence_is_settled() {
    let fixture = Fixture::new("normal");
    let runtime = &fixture.runtime;
    runtime.recover().await.unwrap();
    let invalid = fixture.state_dir.join("invalid.json");
    fs::write(&invalid, "invalid ownership evidence").unwrap();
    assert!(matches!(
        runtime.recover().await,
        Err(BrowserProviderError::Cleanup(_))
    ));
    let snapshot = runtime.snapshot();
    assert!(snapshot.cleanup_unconfirmed);
    assert!(matches!(
        runtime.ensure_ready().await,
        Err(BrowserProviderError::Cleanup(_))
    ));
    assert_eq!(runtime.snapshot().generation, snapshot.generation);
    assert!(!fixture.install.join("started").exists());

    fs::remove_file(invalid).unwrap();
    runtime.recover().await.unwrap();
    runtime.ensure_ready().await.unwrap();
    fixture.stopped().await;
}

#[tokio::test]
async fn cleanup_timeout_retains_owned_evidence_until_retry() {
    let fixture = Fixture::new("detached");
    let runtime = &fixture.runtime;
    runtime.ensure_ready().await.unwrap();
    let receipt = runtime.shutdown(Duration::ZERO).await;
    assert!(!receipt.applied);
    let mut changes = runtime.subscribe();
    timeout(
        Duration::from_secs(3),
        changes.wait_for(|state| state.cleanup_unconfirmed),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(fs::read_dir(&fixture.state_dir).unwrap().any(|entry| entry
        .unwrap()
        .path()
        .extension()
        .is_some_and(|ext| ext == "json")));
    assert!(runtime.ready_lease_if_available().is_none());
    fixture.stopped().await;
}

#[tokio::test]
async fn idle_worker_requires_no_client_or_provider_demand() {
    for mode in ["normal", "active_demand"] {
        let fixture = Fixture::new(mode);
        let runtime = &fixture.runtime;
        let lease = runtime.ensure_ready().await.unwrap();
        let demand = runtime.hold(&lease).unwrap();
        let set_idle =
            || runtime.0.lock().slot.as_mut().unwrap().last_activity = Instant::now() - IDLE_BUDGET;
        set_idle();
        sleep(Duration::from_millis(1100)).await;
        assert!(runtime.ready_lease_if_available().is_some());
        drop(demand);
        set_idle();
        let mut changes = runtime.subscribe();
        // Release the watch snapshot before shutdown writes to the same channel.
        let dormant = timeout(
            Duration::from_millis(1800),
            changes.wait_for(|state| state.state == ProviderState::Cold),
        )
        .await
        .is_ok();
        assert_eq!(dormant, mode == "normal");
        fixture.stopped().await;
    }
}

#[tokio::test]
async fn registered_artifact_spools_verify_identity_length_and_digest() {
    let fixture = Fixture::new("normal");
    let runtime = &fixture.runtime;
    let lease = runtime.ensure_ready().await.unwrap();
    let payload = vec![42; aleph_browser_provider_ipc::MAX_CHUNK_BYTES + 137];
    let byte_source = runtime.stage(&lease, &payload).await.unwrap();
    let source_path = fixture.root.path().join("source");
    fs::write(&source_path, &payload).unwrap();
    let mut input = tokio::fs::File::open(source_path).await.unwrap();
    let file_source = runtime.stage_file(&lease, &mut input).await.unwrap();
    assert_ne!(byte_source, file_source);
    for (source, corrupt) in [
        (byte_source, false),
        (file_source, false),
        (file_source, true),
    ] {
        let output = runtime.reserve_artifact(&lease).unwrap();
        let reply = runtime
            .execute(
                &lease,
                Request::RenderPdf {
                    source,
                    destination: output.id(),
                    timeout_ms: 5000,
                },
            )
            .await
            .unwrap();
        let Reply::Artifact { mut manifest, .. } = reply else {
            panic!("expected an artifact manifest")
        };
        if source == file_source {
            let destination = fixture.root.path().join("destination");
            let mut file = tokio::fs::File::create(&destination).await.unwrap();
            if corrupt {
                manifest.sha256[0] ^= 1;
                assert!(matches!(
                    output.receive_into(manifest, &mut file).await,
                    Err(BrowserProviderError::Artifact(_))
                ));
                assert!(fs::read(destination).unwrap().is_empty());
            } else {
                output.receive_into(manifest, &mut file).await.unwrap();
                tokio::io::AsyncWriteExt::flush(&mut file).await.unwrap();
                assert_eq!(fs::read(destination).unwrap(), b"verified browser artifact");
            }
        } else {
            assert_eq!(
                output.receive(manifest).await.unwrap(),
                b"verified browser artifact"
            );
        }
    }
    fixture.stopped().await;
}
