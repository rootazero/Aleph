use super::*;
use crate::capability::{
    events::InMemoryEventStream,
    facade::{Reference, Scope, Zahir},
    owned_resource::{ResourceAudience, ResourceSource},
    ownership::OwnershipTree,
    policy::PolicyEngine,
    projection_host::ProjectionHost,
    provider::ProviderState,
};
use crate::memory::runtime::{MemoryRuntime, MemoryRuntimeConfig};
use crate::runtimes::post_install::HomeEnvGuards;
use serde_json::Value;

fn mount(f: &Fixture, provider: Arc<SandboxProvider>) -> Arc<ProjectionHost> {
    let tree = Arc::new(OwnershipTree::new());
    let memory = MemoryRuntime::new(
        MemoryRuntimeConfig {
            metadata_path: f._temp.path().join("metadata.db"),
            note_memory_dir: f._temp.path().join("notes"),
            retrieval_tuning: Default::default(),
        },
        tree.clone(),
    );
    ProjectionHost::mount_with_runtime_and_events(
        Default::default(),
        tree.clone(),
        memory,
        Default::default(),
        Arc::new(PolicyEngine::with_shared_tree(tree, Default::default()).unwrap()),
        Arc::new(InMemoryEventStream::new(16).unwrap()),
        true,
        Some(provider),
    )
}

fn reference() -> Reference {
    let mut id = crate::sandbox::provider::capability_id();
    id.name = "sandbox.demo".into();
    Reference {
        id,
        visibility: Default::default(),
    }
}

async fn read(host: &ProjectionHost, audience: ResourceAudience) -> Value {
    let rows = host
        .describe_owned_resources(&Scope::default(), audience)
        .await;
    let mut matching = rows
        .iter()
        .filter(|row| row.descriptor.id == reference().id);
    let Some(row) = matching.next() else {
        return Value::Null;
    };
    assert!(matching.next().is_none());
    assert_eq!(row.descriptor.schema.version, 1);
    let ResourceSource::Status(status) = &row.source else {
        panic!("missing live status")
    };
    (**status).clone()
}

async fn status(host: &ProjectionHost) -> Value {
    read(host, ResourceAudience::Operator).await
}

#[tokio::test]
async fn catalog_external_changes_are_passive_and_scoped() {
    let mut f = peer("ok");
    let home = f._temp.path().join("home");
    fs::create_dir(&home).unwrap();
    let _home = HomeEnvGuards::acquire_and_set(&home, &home);
    f.store = CommunityRegistry::open().unwrap();
    let provider = SandboxProvider::new(Default::default());
    let projection = mount(&f, provider.clone());
    assert!(projection.wait_until_ready().await);
    let facade = projection.facade();
    assert!(status(&projection).await.is_null());
    assert!(!f.store.root.exists());
    f.register();
    let before = facade.provider_revision_for_test();
    assert!(read(&projection, ResourceAudience::Member).await.is_null());
    assert_eq!(before, facade.provider_revision_for_test());
    let (a, b) = tokio::join!(status(&projection), status(&projection));
    assert_eq!(a["declared"], true);
    assert_eq!(a["authorized"], false);
    assert_eq!(a, b);
    assert_eq!(before + 1, facade.provider_revision_for_test());
    let ticket = f.select();
    let row = status(&projection).await;
    assert_eq!(row["selected"], true);
    assert_eq!(row["authorized"], true);
    assert_eq!(row["available"], false);
    assert!(!row.to_string().contains("workspace"));
    assert!(facade.resolve(reference()).is_err());
    provider.apply_selection(false, None).await.unwrap();
    let row = status(&projection).await;
    assert_eq!(row["enabled"], false);
    assert_eq!(row["authorized"], true);
    provider.apply_selection(true, None).await.unwrap();
    assert_eq!(status(&projection).await["enabled"], true);
    let running = f.store.begin(&ticket).unwrap();
    assert_eq!(status(&projection).await["available"], false);
    drop(running);
    let bytes = fs::read(f.store.root.join("registry.json")).unwrap();
    assert_eq!(status(&projection).await["cleanup_unconfirmed"], true);
    assert_eq!(fs::read(f.store.root.join("registry.json")).unwrap(), bytes);
    let revision = f.store.status().unwrap().revision;
    f.store.ack_cleanup("demo", revision).unwrap();
    register_other(&f);
    let review = f.store.inspect("other", &f.workspace).unwrap();
    f.store
        .select("other", &f.workspace, &review.digest, review.revision)
        .unwrap();
    assert_eq!(status(&projection).await["selected"], false);
    f.select();
    for _ in 0..65 {
        f.store.revoke("demo").unwrap();
    }
    for entry in fs::read_dir(&f.store.root).unwrap().flatten() {
        if entry.file_name().to_string_lossy().starts_with("audit-") {
            fs::remove_file(entry.path()).unwrap();
        }
    }
    assert!(f.store.status().is_err());
    let row = status(&projection).await;
    assert_eq!(row["authorized"], false);
    assert_eq!(row["selected"], true);
    assert!(!f._temp.path().join("pid").exists());
    assert!(provider.status().active_revision.is_none());
    projection.close_and_await().await;
}

#[tokio::test]
async fn catalog_live_lease_and_close_follow_process_owner() {
    let mut f = peer("wait");
    let home = f._temp.path().join("home");
    fs::create_dir(&home).unwrap();
    let _home = HomeEnvGuards::acquire_and_set(&home, &home);
    f.store = CommunityRegistry::open().unwrap();
    f.register();
    f.select();
    let provider = SandboxProvider::new(Default::default());
    let projection = mount(&f, provider.clone());
    assert!(projection.wait_until_ready().await);
    let facade = projection.facade();
    let sandbox = host(&f, Default::default(), Some(provider.clone()), None);
    let mut call = Box::pin(bash(&f, sandbox.clone(), json!({"cmd":"echo sample"})));
    tokio::select! {
        out = &mut call => panic!("unexpected completion: {out:?}"),
        _ = wait_for(&f, || f._temp.path().join("request").exists()) => {}
    }
    assert_eq!(status(&projection).await["available"], true);
    let lease = facade.resolve(reference()).unwrap();
    let revision = facade.provider_revision_for_test();
    register_other(&f);
    assert_eq!(status(&projection).await["available"], true);
    assert_eq!(revision + 1, facade.provider_revision_for_test());
    facade.validate_lease(&lease).unwrap();
    fs::remove_file(f._temp.path().join("request")).unwrap();
    let mut other = Box::pin(bash(&f, sandbox, json!({"cmd":"echo sample"})));
    tokio::select! {
        out = &mut other => panic!("unexpected completion: {out:?}"),
        _ = wait_for(&f, || f._temp.path().join("request").exists()) => {}
    }
    facade.validate_lease(&lease).unwrap();
    drop(call);
    assert!(facade.validate_lease(&lease).is_err());
    wait_for(&f, || f.store.status().unwrap().running.len() == 1).await;
    let replacement = facade.resolve(reference()).unwrap();
    assert!(facade.validate_lease(&lease).is_err());
    assert_eq!(revision + 1, facade.provider_revision_for_test());
    drop(other);
    assert!(facade.validate_lease(&replacement).is_err());
    provider.close().await.unwrap();
    assert!(f._temp.path().join("cancelled").exists());
    reaped(&f, false);
    assert_eq!(status(&projection).await["available"], false);
    projection.close_and_await().await;
}

#[tokio::test]
async fn catalog_plugin_disable_reinstall_and_uninstall_keep_selection() {
    use crate::extension::{
        default_plugins_dir, marketplace::installer::*, plugin_state::PluginsConfig,
    };
    let mut f = peer("ok");
    let home = f._temp.path().join("home");
    fs::create_dir(&home).unwrap();
    let _home = HomeEnvGuards::acquire_and_set(&home, &home);
    f.store = CommunityRegistry::open().unwrap();
    let provider = SandboxProvider::new(Default::default());
    let projection = mount(&f, provider.clone());
    assert!(projection.wait_until_ready().await);
    let root = default_plugins_dir();
    fs::write(
        f.package.join("aleph.plugin.toml"),
        "sandbox_adapter='adapter.json'\n[plugin]\nid='demo'\nname='demo'\nversion='1.0.0'\n",
    )
    .unwrap();
    install_plugin_from_git_or_local(f.package.to_str().unwrap(), &root).unwrap();
    assert_eq!(status(&projection).await["plugin"], true);
    f.select();
    assert_eq!(status(&projection).await["authorized"], true);
    let mut config = PluginsConfig::default();
    let path = PluginsConfig::default_path().unwrap();
    config.set_enabled("demo", false);
    config.save(&path).await.unwrap();
    assert_eq!(status(&projection).await["enabled"], false);
    config.set_enabled("demo", true);
    config.save(&path).await.unwrap();
    assert_eq!(status(&projection).await["authorized"], false);
    f.select();
    let revision = projection.facade().provider_revision_for_test();
    update_plugin_from_cache(&f.package, &root, "demo").unwrap();
    assert_eq!(status(&projection).await["authorized"], false);
    assert_eq!(
        projection.facade().provider_revision_for_test(),
        revision + 1
    );
    fs::remove_dir_all(root.join("demo")).unwrap();
    crate::extension::plugin_state::forget_plugin_sidecars("demo").await;
    let row = status(&projection).await;
    assert_eq!(row["selected"], true);
    assert_eq!(row["declared"], false);
    assert_eq!(row["available"], false);
    f.store
        .reset(&f.workspace, f.store.status().unwrap().revision)
        .unwrap();
    assert!(status(&projection).await.is_null());
    projection.close_and_await().await;
}

#[tokio::test]
async fn catalog_handshake_failure_and_revocation_retire_leases() {
    let mut f = peer("before-send");
    let home = f._temp.path().join("home");
    fs::create_dir(&home).unwrap();
    let _home = HomeEnvGuards::acquire_and_set(&home, &home);
    f.store = CommunityRegistry::open().unwrap();
    f.register();
    f.select();
    let provider = SandboxProvider::new(Default::default());
    let projection = mount(&f, provider.clone());
    assert!(projection.wait_until_ready().await);
    let facade = projection.facade();
    let sandbox = host(&f, Default::default(), Some(provider.clone()), None);
    let (out, ()) = tokio::join!(
        bash(&f, sandbox.clone(), json!({"cmd":"echo sample"})),
        async {
            wait_for(&f, || f._temp.path().join("hello").exists()).await;
            assert_eq!(status(&projection).await["starting"], true);
            assert!(facade.resolve(reference()).is_err());
            fs::write(f._temp.path().join("continue"), "").unwrap();
        }
    );
    assert!(out.success, "{out:?}");
    assert_eq!(status(&projection).await["failed"], false);
    fs::remove_file(f._temp.path().join("request")).unwrap();
    for case in ["wait", "mismatch", "duplicate"] {
        fs::write(
            f.package.join("control"),
            format!("{case}\n{}", f._temp.path().display()),
        )
        .unwrap();
        f.register();
        f.select();
        let (out, ()) = tokio::join!(
            bash(&f, sandbox.clone(), json!({"cmd":"echo sample"})),
            async {
                if case == "wait" {
                    wait_for(&f, || f._temp.path().join("request").exists()).await;
                    assert_eq!(status(&projection).await["available"], true);
                    let lease = facade.resolve(reference()).unwrap();
                    f.store.revoke("demo").unwrap();
                    assert!(facade.validate_lease(&lease).is_err());
                    assert!(facade.resolve(reference()).is_err());
                }
            }
        );
        assert!(!out.success);
        let row = status(&projection).await;
        assert_eq!(row["available"], false);
        assert_eq!(row["failed"], case != "wait");
        let owner = &provider.community.sample(&f.store, true).unwrap()[0].0;
        let expected = if case == "wait" {
            ProviderState::Stopped
        } else {
            ProviderState::Failed
        };
        assert_eq!(owner.handle.state(), expected, "{case}");
        assert_eq!(row["cleanup_unconfirmed"], case == "duplicate");
    }
    projection.close_and_await().await;
}

fn register_other(f: &Fixture) {
    f.store
        .register(&{
            let other = f.workspace.with_file_name("other");
            fs::create_dir(&other).unwrap();
            fs::copy(f.package.join("program.exe"), other.join("program.exe")).unwrap();
            let path = other.join("adapter.json");
            fs::write(
                &path,
                fs::read_to_string(f.package.join("adapter.json"))
                    .unwrap()
                    .replace("demo", "other"),
            )
            .unwrap();
            path
        })
        .unwrap();
}

#[tokio::test]
async fn catalog_shutdown_drains_an_unresponsive_peer_within_the_cleanup_budget() {
    let f = peer("ignore");
    f.register();
    f.select();
    let provider = SandboxProvider::new(Default::default());
    let sandbox = host(&f, Default::default(), Some(provider.clone()), None);
    let mut call = Box::pin(bash(&f, sandbox, json!({"cmd":"echo sample"})));
    tokio::select! {
        out = &mut call => panic!("unexpected completion: {out:?}"),
        _ = wait_for(&f, || f._temp.path().join("request").exists()) => {}
    }
    // Keep the caller parked. The service must join the independent owner.
    timeout(Duration::from_secs(7), provider.close())
        .await
        .unwrap()
        .unwrap();
    assert!(f._temp.path().join("cancelled").exists());
    reaped(&f, true);
    assert!(!call.await.success);
}

#[tokio::test]
async fn catalog_retires_exited_peer_while_descendant_holds_stdout() {
    let mut f = peer("exit-with-open-pipe");
    let home = f._temp.path().join("home");
    fs::create_dir(&home).unwrap();
    let _home = HomeEnvGuards::acquire_and_set(&home, &home);
    f.store = CommunityRegistry::open().unwrap();
    f.register();
    f.select();
    let provider = SandboxProvider::new(Default::default());
    let projection = mount(&f, provider.clone());
    assert!(projection.wait_until_ready().await);
    let facade = projection.facade();
    let sandbox = host(&f, Default::default(), Some(provider.clone()), None);
    let mut call = Box::pin(bash(&f, sandbox, json!({"cmd":"echo sample"})));
    tokio::select! {
        out = &mut call => panic!("unexpected completion: {out:?}"),
        _ = wait_for(&f, || f._temp.path().join("request").exists()) => {}
    }
    assert_eq!(status(&projection).await["available"], true);
    let lease = facade.resolve(reference()).unwrap();
    fs::write(f._temp.path().join("exit-now"), "").unwrap();
    wait_for(&f, || f._temp.path().join("holding-stdout").exists()).await;
    let retired = timeout(Duration::from_secs(2), async {
        while facade.validate_lease(&lease).is_ok() {
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    let row = status(&projection).await;
    let resolved = facade.resolve(reference());
    fs::write(f._temp.path().join("release-stdout"), "").unwrap();
    assert!(!call.await.success);
    reaped(&f, true);
    assert!(
        retired.is_ok(),
        "exited peer retained its lease with stdout open"
    );
    assert_eq!(row["available"], false);
    assert!(resolved.is_err());
    assert_eq!(status(&projection).await["failed"], true);
    projection.close_and_await().await;
}

#[tokio::test]
async fn catalog_concurrent_confirmed_finish_preserves_live_lease() {
    use crate::sandbox::community::catalog::FINISH_BEFORE_PROBE;
    let mut f = peer("wait");
    let home = f._temp.path().join("home");
    fs::create_dir(&home).unwrap();
    let _home = HomeEnvGuards::acquire_and_set(&home, &home);
    f.store = CommunityRegistry::open().unwrap();
    f.register();
    let ticket = f.select();
    let provider = SandboxProvider::new(Default::default());
    let projection = mount(&f, provider.clone());
    assert!(projection.wait_until_ready().await);
    let facade = projection.facade();
    let sandbox = host(&f, Default::default(), Some(provider.clone()), None);
    let mut call = Box::pin(bash(&f, sandbox, json!({"cmd":"echo sample"})));
    tokio::select! {
        out = &mut call => panic!("unexpected completion: {out:?}"),
        _ = wait_for(&f, || f._temp.path().join("request").exists()) => {}
    }
    let before = status(&projection).await;
    let lease = facade.resolve(reference()).unwrap();
    *FINISH_BEFORE_PROBE.lock().unwrap() = Some(f.store.begin(&ticket).unwrap());
    let row = status(&projection).await;
    assert!(FINISH_BEFORE_PROBE.lock().unwrap().is_none());
    *FINISH_BEFORE_PROBE.lock().unwrap() = Some(f.store.begin(&ticket).unwrap());
    let validation = facade.validate_lease(&lease);
    assert!(FINISH_BEFORE_PROBE.lock().unwrap().is_none());
    drop(call);
    provider.close().await.unwrap();
    reaped(&f, false);
    assert_eq!(
        row, before,
        "a confirmed sibling was mistaken for a lost job"
    );
    validation.unwrap();
    projection.close_and_await().await;
}

#[tokio::test]
async fn catalog_nonzero_user_exit_is_not_an_adapter_failure() {
    let mut f = peer("nonzero");
    let home = f._temp.path().join("home");
    fs::create_dir(&home).unwrap();
    let _home = HomeEnvGuards::acquire_and_set(&home, &home);
    f.store = CommunityRegistry::open().unwrap();
    f.register();
    f.select();
    let provider = SandboxProvider::new(Default::default());
    let projection = mount(&f, provider.clone());
    assert!(projection.wait_until_ready().await);
    let sandbox = host(&f, Default::default(), Some(provider.clone()), None);
    let output = bash(&f, sandbox, json!({"cmd":"echo sample"})).await;
    assert_eq!(output.exit_code, 23, "{output:?}");
    assert!(!output.success);
    let row = status(&projection).await;
    assert_eq!(row["failed"], false);
    assert_eq!(row["cleanup_unconfirmed"], false);
    assert_eq!(row["available"], false);
    let owner = &provider.community.sample(&f.store, true).unwrap()[0].0;
    assert_eq!(owner.handle.state(), ProviderState::Stopped);
    reaped(&f, false);
    projection.close_and_await().await;
}
