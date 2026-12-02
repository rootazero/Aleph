use std::task::Poll;

use crate::capability::facade::Reference;
use crate::capability::ownership::{OwnershipTree, VisibilityScope};
use crate::memory::extensions::MemoryExtensionRegistry;
use crate::memory::notes::store::NoteStore;
use crate::memory::store::markdown::MarkdownSessionStore;
use crate::resilience::database::StateDatabase;
use crate::sync_primitives::Arc;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use tokio::sync::oneshot;
use tower::ServiceExt;

use super::{resource_id, MemoryRuntime, MemoryRuntimeConfig, MemoryState};

fn runtime(root: &std::path::Path) -> Arc<MemoryRuntime> {
    MemoryRuntime::new(
        MemoryRuntimeConfig {
            metadata_path: root.join("memory/metadata.db"),
            note_memory_dir: root.join("notes"),
            retrieval_tuning: Default::default(),
        },
        Arc::new(OwnershipTree::new()),
    )
}

async fn configured_runtime(
    root: &std::path::Path,
    reconciler_enabled: bool,
) -> Arc<MemoryRuntime> {
    let mut config = crate::Config::default();
    config.memory.embedding.providers.clear();
    config.memory.dreaming.enabled = false;
    config.memory.profile.enabled = false;
    config.memory.reflection.enabled = false;
    config.memory.reconciler.enabled = reconciler_enabled;
    let raw_store = MarkdownSessionStore::new(&root.join("raw")).await.unwrap();
    MemoryRuntime::new_with_services(
        MemoryRuntimeConfig {
            metadata_path: root.join("memory/metadata.db"),
            note_memory_dir: root.join("notes"),
            retrieval_tuning: Default::default(),
        },
        Arc::new(OwnershipTree::new()),
        super::MemoryServicesConfig {
            app_config: Arc::new(tokio::sync::RwLock::new(config)),
            raw_store: Arc::new(raw_store),
            session_store: None,
            provider: None,
            provider_secrets: None,
            extensions: Arc::new(MemoryExtensionRegistry::new()),
            state_db: Some(Arc::new(StateDatabase::in_memory().unwrap())),
            default_agent_id: crate::routing::DEFAULT_AGENT_ID.into(),
            curated_root: root.join("agents"),
            snapshot_dir: root.join("snapshots"),
        },
    )
}

fn reference() -> Reference {
    Reference {
        id: resource_id(),
        visibility: VisibilityScope::default(),
    }
}

async fn pending_child(runtime: &Arc<MemoryRuntime>) -> oneshot::Sender<()> {
    let operation = runtime.capture(&reference()).unwrap().admit().unwrap();
    let (ready, started) = oneshot::channel();
    let (release, wait) = oneshot::channel();
    operation
        .spawn(async move {
            ready.send(()).unwrap();
            wait.await.unwrap();
        })
        .unwrap();
    drop(operation);
    started.await.unwrap();
    release
}

#[tokio::test]
async fn cold_off_opens_no_memory_resources() {
    let root = tempfile::tempdir().unwrap();
    let runtime = runtime(root.path());
    assert_eq!(runtime.status().state, MemoryState::Off);
    assert_eq!(runtime.status().state, MemoryState::Off);
    assert!(!runtime.config.metadata_path.exists());
    assert!(!runtime.config.note_memory_dir.exists());
    assert!(runtime.capture(&reference()).is_err());
    assert!(runtime.tasks.ids().is_empty());
    runtime.start().await.unwrap();
    let operation = runtime.capture(&reference()).unwrap().admit().unwrap();
    let backend = operation.backend().clone();
    assert!(backend.count_all_notes().await.is_err());
    assert_eq!(
        operation
            .clone()
            .scope(backend.count_all_notes())
            .await
            .unwrap(),
        0
    );
    drop(operation);
    assert_eq!(runtime.stop().await.unwrap().state, MemoryState::Off);
    assert!(backend.conn().lock().unwrap().is_none());
    assert!(
        backend.count_all_notes().await.is_err(),
        "Off must mean actual Memory connection close"
    );
}

#[tokio::test]
async fn cancelled_stop_keeps_transition_and_exact_task_ids() {
    let root = tempfile::tempdir().unwrap();
    let runtime = runtime(root.path());
    runtime.start().await.unwrap();
    let release = pending_child(&runtime).await;
    let ids = runtime.tasks.ids();
    assert_eq!(ids.len(), 1);
    let transition = runtime.inner.lock().unwrap().driver.as_ref().unwrap().id();
    let mut stop = Box::pin(runtime.stop());
    assert!(
        matches!(futures::poll!(stop.as_mut()), Poll::Pending),
        "a live child must keep stop pending"
    );
    assert_eq!(runtime.status().state, MemoryState::Draining);
    drop(stop);
    assert_eq!(
        runtime.tasks.ids(),
        ids,
        "cancellation must retain the real task"
    );
    assert_eq!(
        runtime.inner.lock().unwrap().driver.as_ref().unwrap().id(),
        transition
    );
    assert!(
        runtime.start().await.is_err(),
        "start during drain must be busy"
    );
    release.send(()).unwrap();
    assert_eq!(runtime.stop().await.unwrap().state, MemoryState::Off);
    assert!(runtime.tasks.ids().is_empty());
}

#[tokio::test]
async fn concurrent_stop_waiters_share_one_drain() {
    let root = tempfile::tempdir().unwrap();
    let runtime = runtime(root.path());
    runtime.start().await.unwrap();
    let release = pending_child(&runtime).await;
    let mut first = Box::pin(runtime.stop());
    let mut second = Box::pin(runtime.stop());
    assert!(matches!(futures::poll!(first.as_mut()), Poll::Pending));
    let ids = runtime.tasks.ids();
    assert!(matches!(futures::poll!(second.as_mut()), Poll::Pending));
    assert_eq!(runtime.tasks.ids(), ids);
    release.send(()).unwrap();
    let (a, b) = tokio::join!(first, second);
    assert_eq!(a.unwrap().state, MemoryState::Off);
    assert_eq!(b.unwrap().state, MemoryState::Off);
}

#[tokio::test]
async fn blocking_work_outlives_cancelled_request() {
    let root = tempfile::tempdir().unwrap();
    let runtime = runtime(root.path());
    runtime.start().await.unwrap();
    let operation = runtime.capture(&reference()).unwrap().admit().unwrap();
    let backend = operation.backend().clone();
    let (ready, started) = oneshot::channel();
    let (release, wait) = std::sync::mpsc::channel();
    let release = ReleaseOnDrop(Some(release));
    let mut request = Box::pin(
        operation
            .clone()
            .scope(backend.with_conn(move |connection| {
                ready.send(()).unwrap();
                wait.recv().unwrap();
                connection
                    .execute("CREATE TABLE owned_effect (value INTEGER)", [])
                    .unwrap();
                connection
                    .execute("INSERT INTO owned_effect VALUES (1)", [])
                    .unwrap();
                Ok(())
            })),
    );
    assert!(matches!(futures::poll!(request.as_mut()), Poll::Pending));
    started.await.unwrap();
    drop(request);
    drop(operation);
    let ids = runtime.tasks.ids();
    assert_eq!(
        ids.len(),
        1,
        "the source must retain the real blocking join"
    );
    let mut stop = Box::pin(runtime.stop());
    assert!(matches!(futures::poll!(stop.as_mut()), Poll::Pending));
    assert_ne!(runtime.status().state, MemoryState::Off);
    drop(stop);
    assert_eq!(runtime.tasks.ids(), ids);
    release.release();
    runtime.stop().await.unwrap();
    assert!(backend.conn().lock().unwrap().is_none());
    let connection = rusqlite::Connection::open(&runtime.config.metadata_path).unwrap();
    assert_eq!(
        connection
            .query_row("SELECT SUM(value) FROM owned_effect", [], |row| row
                .get::<_, i64>(0))
            .unwrap(),
        1
    );
}

struct ReleaseOnDrop(Option<std::sync::mpsc::Sender<()>>);

impl ReleaseOnDrop {
    fn release(mut self) {
        self.0.take().unwrap().send(()).unwrap();
    }
}

impl Drop for ReleaseOnDrop {
    fn drop(&mut self) {
        if let Some(sender) = self.0.take() {
            let _ = sender.send(());
        }
    }
}

struct BusyStatement(*mut rusqlite::ffi::sqlite3_stmt);

impl Drop for BusyStatement {
    fn drop(&mut self) {
        // The statement is local to this test and finalized before its connection drops.
        unsafe {
            rusqlite::ffi::sqlite3_finalize(self.0);
        }
    }
}

/// Prepare a statement that is never finalized, so the next
/// `Connection::close` on that backend returns `SQLITE_BUSY` — the real
/// stop failure this file exercises.
fn unfinalized_statement(
    backend: &crate::memory::store::sqlite::SqliteMemoryBackend,
) -> BusyStatement {
    let guard = backend.conn().lock().unwrap();
    let mut statement = std::ptr::null_mut();
    // A genuine unfinalized SQLite statement makes Connection::close return SQLITE_BUSY.
    let result = unsafe {
        rusqlite::ffi::sqlite3_prepare_v2(
            guard.as_ref().unwrap().handle(),
            c"SELECT 1".as_ptr(),
            -1,
            &mut statement,
            std::ptr::null_mut(),
        )
    };
    assert_eq!(result, rusqlite::ffi::SQLITE_OK);
    BusyStatement(statement)
}

#[tokio::test]
async fn stop_error_is_sticky_but_cleanup_retry_reaches_off() {
    let root = tempfile::tempdir().unwrap();
    let runtime = configured_runtime(root.path(), true).await;
    runtime.start().await.unwrap();
    assert!(runtime.current_reconciler().is_some());
    let operation = runtime.capture(&reference()).unwrap().admit().unwrap();
    let backend = operation.backend().clone();
    operation
        .scope(backend.with_conn(|connection| {
            connection
                .execute("CREATE TABLE once_only (value INTEGER)", [])
                .unwrap();
            connection
                .execute("INSERT INTO once_only VALUES (1)", [])
                .unwrap();
            Ok(())
        }))
        .await
        .unwrap();
    let statement = unfinalized_statement(&backend);
    assert!(runtime.stop().await.is_err());
    let status = runtime.status();
    assert_eq!(status.state, MemoryState::Failed);
    assert!(runtime.current_reconciler().is_none());
    assert!(status.first_error.as_ref().unwrap().contains("close"));
    assert_eq!(runtime.status(), status, "status must not retry cleanup");
    drop(statement);
    assert!(
        runtime.stop().await.is_err(),
        "cleanup must not erase the transition's first error"
    );
    let cleaned = runtime.status();
    assert_eq!(cleaned.state, MemoryState::Off);
    assert_eq!(cleaned.first_error, status.first_error);
    let connection = rusqlite::Connection::open(&runtime.config.metadata_path).unwrap();
    assert_eq!(
        connection
            .query_row("SELECT SUM(value) FROM once_only", [], |row| row
                .get::<_, i64>(0))
            .unwrap(),
        1
    );
    assert_eq!(runtime.start().await.unwrap().state, MemoryState::Running);
    assert!(runtime.stop().await.is_err());
    assert_eq!(runtime.status().state, MemoryState::Off);
}

#[tokio::test]
async fn restart_never_revives_old_handle() {
    let root = tempfile::tempdir().unwrap();
    let runtime = runtime(root.path());
    runtime.start().await.unwrap();
    let old = runtime.capture(&reference()).unwrap();
    let operation = old.admit().unwrap();
    let backend = operation.backend().clone();
    drop(operation);
    runtime.stop().await.unwrap();
    assert!(old.admit().is_err());
    runtime.start().await.unwrap();
    assert!(
        old.admit().is_err(),
        "restart must not refresh the captured Resource lease"
    );
    let new = runtime.capture(&reference()).unwrap().admit().unwrap();
    assert!(!Arc::ptr_eq(&backend, new.backend()));
    drop(new);
    runtime.stop().await.unwrap();
}

#[tokio::test]
async fn starting_factory_restores_dream_health_before_public_admission() {
    let root = tempfile::tempdir().unwrap();
    let raw = Arc::new(
        crate::memory::store::markdown::MarkdownSessionStore::new(&root.path().join("memory"))
            .await
            .unwrap(),
    );
    let seeded = crate::memory::store::sqlite::SqliteMemoryBackend::new(
        &root.path().join("memory/metadata.db"),
    )
    .unwrap();
    seeded
        .set_best_health(crate::routing::DEFAULT_AGENT_ID, 0.73)
        .unwrap();
    seeded.close().unwrap();
    let runtime = runtime(root.path());
    let mut memory = crate::config::types::memory::MemoryConfig::default();
    memory.embedding.providers.clear();
    memory.dreaming.enabled = true;
    runtime
        .configure_services(super::MemoryServicesConfig {
            app_config: Arc::new(tokio::sync::RwLock::new(crate::Config {
                memory: memory.clone(),
                ..Default::default()
            })),
            raw_store: raw,
            session_store: None,
            provider: None,
            provider_secrets: None,
            extensions: Arc::new(crate::memory::extensions::MemoryExtensionRegistry::new()),
            state_db: None,
            default_agent_id: crate::routing::DEFAULT_AGENT_ID.into(),
            curated_root: root.path().join("agents"),
            snapshot_dir: root.path().join("snapshots"),
        })
        .unwrap();
    let (release, gate) = oneshot::channel();
    *runtime.initialization_gate.lock().unwrap() = Some(gate);
    let mut start = Box::pin(runtime.start());
    assert!(matches!(futures::poll!(start.as_mut()), Poll::Pending));
    let _backend = partial_backend(&runtime).await;
    assert_eq!(runtime.status().state, MemoryState::Starting);
    assert!(runtime.capture(&reference()).is_err());
    release.send(()).unwrap();
    start.await.unwrap();
    let operation = runtime.operation().unwrap();
    let restored = operation
        .services()
        .unwrap()
        .dream
        .as_ref()
        .unwrap()
        .best_health_for_test();
    assert!(
        (restored - 0.73).abs() < 1e-9,
        "the real constructor must read persisted health during Starting, got {restored}"
    );
    let scheduling = operation
        .clone()
        .scope(async { crate::memory::dreaming::daemon_status() })
        .await;
    drop(operation);
    runtime.stop().await.unwrap();
    assert_eq!(
        scheduling.map(|status| status.enabled),
        Some(true),
        "Dream status must describe this admitted activation rather than a global slot"
    );
}

#[tokio::test]
async fn restart_reads_the_canonical_activation_snapshot() {
    use crate::config::types::memory::MemoryInjectionMode;

    let root = tempfile::tempdir().unwrap();
    let raw = Arc::new(
        crate::memory::store::markdown::MarkdownSessionStore::new(&root.path().join("memory"))
            .await
            .unwrap(),
    );
    let mut config = crate::Config::default();
    config.memory.embedding.providers.clear();
    config.memory.dreaming.enabled = false;
    config.memory.injection_mode = MemoryInjectionMode::Context;
    config.memory.curated.memory_char_limit = 123;
    let app_config = Arc::new(tokio::sync::RwLock::new(config));
    let runtime = runtime(root.path());
    runtime
        .configure_services(super::MemoryServicesConfig {
            app_config: app_config.clone(),
            raw_store: raw,
            session_store: None,
            provider: None,
            provider_secrets: None,
            extensions: Arc::new(crate::memory::extensions::MemoryExtensionRegistry::new()),
            state_db: None,
            default_agent_id: crate::routing::DEFAULT_AGENT_ID.into(),
            curated_root: root.path().join("agents"),
            snapshot_dir: root.path().join("snapshots"),
        })
        .unwrap();
    runtime.start().await.unwrap();
    let context =
        crate::thinker::memory_context_provider::RuntimeMemoryContext::new(runtime.clone());
    assert_eq!(context.injection_mode(), MemoryInjectionMode::Context);
    assert_eq!(context.curated_limit(), 123);
    let operation = runtime.operation().unwrap();
    assert_eq!(
        operation
            .services()
            .unwrap()
            .config
            .curated
            .memory_char_limit,
        123
    );
    {
        let mut config = app_config.write().await;
        config.memory.injection_mode = MemoryInjectionMode::Tools;
        config.memory.curated.memory_char_limit = 456;
    }
    assert_eq!(
        operation.services().unwrap().config.injection_mode,
        MemoryInjectionMode::Context,
        "an admitted bundle must keep its activation snapshot"
    );
    assert_eq!(context.injection_mode(), MemoryInjectionMode::Context);
    assert_eq!(context.curated_limit(), 123);
    drop(operation);
    runtime.stop().await.unwrap();
    assert_eq!(context.curated_limit(), 0);
    runtime.start().await.unwrap();
    assert_eq!(context.injection_mode(), MemoryInjectionMode::Tools);
    assert_eq!(context.curated_limit(), 456);
    let operation = runtime.operation().unwrap();
    assert_eq!(
        operation.services().unwrap().config.injection_mode,
        MemoryInjectionMode::Tools,
        "a new bundle must read the same canonical config handle again"
    );
    assert_eq!(
        operation
            .services()
            .unwrap()
            .config
            .curated
            .memory_char_limit,
        456
    );
    drop(operation);
    runtime.stop().await.unwrap();
}

async fn partial_backend(
    runtime: &Arc<MemoryRuntime>,
) -> Arc<crate::memory::store::sqlite::SqliteMemoryBackend> {
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            let changed = runtime.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            let backend = runtime
                .inner
                .lock()
                .unwrap()
                .bundle
                .as_ref()
                .map(|bundle| bundle.backend.clone());
            if let Some(backend) = backend {
                return backend;
            }
            changed.await;
        }
    })
    .await
    .expect("startup did not acquire its real backend")
}

#[tokio::test]
async fn cancelled_start_keeps_partial_resources_until_stop_finishes() {
    let root = tempfile::tempdir().unwrap();
    let runtime = runtime(root.path());
    let (release, gate) = oneshot::channel();
    *runtime.initialization_gate.lock().unwrap() = Some(gate);
    let mut start = Box::pin(runtime.start());
    assert!(matches!(futures::poll!(start.as_mut()), Poll::Pending));
    let backend = partial_backend(&runtime).await;
    assert_eq!(runtime.status().state, MemoryState::Starting);
    assert!(backend.conn().lock().unwrap().is_some());
    let transition = runtime.inner.lock().unwrap().driver.as_ref().unwrap().id();
    drop(start);
    let mut stop = Box::pin(runtime.stop());
    assert!(matches!(futures::poll!(stop.as_mut()), Poll::Pending));
    assert_eq!(runtime.status().state, MemoryState::Draining);
    drop(stop);
    assert_eq!(
        runtime.inner.lock().unwrap().driver.as_ref().unwrap().id(),
        transition
    );
    release.send(()).unwrap();
    runtime.stop().await.unwrap();
    assert_eq!(runtime.status().state, MemoryState::Off);
    assert!(backend.conn().lock().unwrap().is_none());
}

#[tokio::test]
async fn failed_initialization_closes_the_partial_backend() {
    let root = tempfile::tempdir().unwrap();
    let runtime = runtime(root.path());
    std::fs::write(&runtime.config.note_memory_dir, "blocked directory").unwrap();
    let (release, gate) = oneshot::channel();
    *runtime.initialization_gate.lock().unwrap() = Some(gate);
    let mut start = Box::pin(runtime.start());
    assert!(matches!(futures::poll!(start.as_mut()), Poll::Pending));
    let backend = partial_backend(&runtime).await;
    release.send(()).unwrap();
    assert!(start
        .await
        .unwrap_err()
        .to_string()
        .contains("notes initialization"));
    assert_eq!(runtime.status().state, MemoryState::Off);
    assert!(backend.conn().lock().unwrap().is_none());
    assert!(runtime.capture(&reference()).is_err());
    assert!(runtime.stop().await.is_err());
}

#[tokio::test]
async fn running_reaper_observes_children_and_clones_share_one_admission() {
    let root = tempfile::tempdir().unwrap();
    let runtime = runtime(root.path());
    runtime.start().await.unwrap();
    let operation = runtime.capture(&reference()).unwrap().admit().unwrap();
    let sibling = operation.clone();
    operation.spawn(async {}).unwrap();
    operation.spawn(async {}).unwrap();
    assert_eq!(runtime.inner.lock().unwrap().admitted, 1);
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            let changed = runtime.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            if runtime.tasks.ids().is_empty() {
                break;
            }
            changed.await;
        }
    })
    .await
    .expect("running owner did not reap its real children");
    assert_eq!(runtime.status().state, MemoryState::Running);
    drop(operation);
    assert_eq!(runtime.inner.lock().unwrap().admitted, 1);
    drop(sibling);
    assert_eq!(runtime.inner.lock().unwrap().admitted, 0);
    runtime.stop().await.unwrap();
}

#[tokio::test]
async fn child_panic_keeps_the_first_error_and_observes_its_sibling() {
    let root = tempfile::tempdir().unwrap();
    let runtime = runtime(root.path());
    runtime.start().await.unwrap();
    let release = pending_child(&runtime).await;
    let operation = runtime.capture(&reference()).unwrap().admit().unwrap();
    let (ready, started) = oneshot::channel();
    operation
        .spawn(async move {
            ready.send(()).unwrap();
            panic!("owned runtime panic");
        })
        .unwrap();
    drop(operation);
    started.await.unwrap();
    let mut stop = Box::pin(runtime.stop());
    assert!(matches!(futures::poll!(stop.as_mut()), Poll::Pending));
    drop(stop);
    release.send(()).unwrap();
    let error = runtime.stop().await.unwrap_err().to_string();
    assert!(error.contains("owned runtime panic"));
    assert_eq!(runtime.status().state, MemoryState::Off);
    assert!(runtime.tasks.ids().is_empty());
    assert_eq!(runtime.stop().await.unwrap_err().to_string(), error);
}

#[tokio::test]
async fn admin_reconciler_state_matrix_is_fail_closed() {
    let root = tempfile::tempdir().unwrap();
    let disabled = configured_runtime(root.path(), false).await;
    assert!(disabled.current_reconciler().is_none());
    disabled.start().await.unwrap();
    assert!(disabled.current_reconciler().is_none());
    disabled.stop().await.unwrap();

    let cold = configured_runtime(&root.path().join("cold"), true).await;
    assert!(cold.current_reconciler().is_none());
    let (release, gate) = oneshot::channel();
    *cold.initialization_gate.lock().unwrap() = Some(gate);
    let mut start = Box::pin(cold.start());
    assert!(matches!(futures::poll!(start.as_mut()), Poll::Pending));
    let _backend = partial_backend(&cold).await;
    assert_eq!(cold.status().state, MemoryState::Starting);
    assert!(cold.current_reconciler().is_none());
    release.send(()).unwrap();
    start.await.unwrap();
    assert!(cold.current_reconciler().is_some());
    let release = pending_child(&cold).await;
    let mut stop = Box::pin(cold.stop());
    assert!(matches!(futures::poll!(stop.as_mut()), Poll::Pending));
    assert_eq!(cold.status().state, MemoryState::Draining);
    assert!(cold.current_reconciler().is_none());
    release.send(()).unwrap();
    stop.await.unwrap();
    assert!(cold.current_reconciler().is_none());
}

/// The admin reconciler endpoint must answer `503` while the runtime is
/// still Starting: there is no current reconciler generation yet.
#[tokio::test]
async fn admin_reconciler_endpoint_is_unavailable_while_the_runtime_is_starting() {
    let root = tempfile::tempdir().unwrap();
    let runtime = configured_runtime(root.path(), true).await;
    let (release, gate) = oneshot::channel();
    *runtime.initialization_gate.lock().unwrap() = Some(gate);
    let mut start = Box::pin(runtime.start());
    assert!(matches!(futures::poll!(start.as_mut()), Poll::Pending));
    let _backend = partial_backend(&runtime).await;
    assert_eq!(runtime.status().state, MemoryState::Starting);

    let (state, token) = crate::gateway::admin_api::test_admin_state(Some(runtime.clone()));
    let app = crate::gateway::admin_api::router(state);
    let response = app
        .oneshot(
            Request::builder()
                .uri("/reconciler/latest")
                .header("authorization", format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        response.status(),
        StatusCode::SERVICE_UNAVAILABLE,
        "a starting runtime must not serve a reconciler report"
    );

    release.send(()).unwrap();
    start.await.unwrap();
}

/// The admin reconciler endpoint must answer `503` after a real stop
/// failure left the runtime in the Failed state.
#[tokio::test]
async fn admin_reconciler_endpoint_is_unavailable_after_a_real_stop_failure() {
    let root = tempfile::tempdir().unwrap();
    let runtime = configured_runtime(root.path(), true).await;
    runtime.start().await.unwrap();
    let operation = runtime.capture(&reference()).unwrap().admit().unwrap();
    let backend = operation.backend().clone();
    let statement = unfinalized_statement(&backend);
    drop(operation);
    assert!(runtime.stop().await.is_err());
    assert_eq!(runtime.status().state, MemoryState::Failed);

    let (state, token) = crate::gateway::admin_api::test_admin_state(Some(runtime.clone()));
    let app = crate::gateway::admin_api::router(state);
    let response = app
        .oneshot(
            Request::builder()
                .uri("/reconciler/latest")
                .header("authorization", format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        response.status(),
        StatusCode::SERVICE_UNAVAILABLE,
        "a failed runtime must not serve a reconciler report"
    );

    drop(statement);
}

#[tokio::test]
async fn admin_reconciler_resolves_current_runtime_generation_and_rejects_stale_report() {
    let root = tempfile::tempdir().unwrap();
    let runtime = configured_runtime(root.path(), true).await;
    runtime.start().await.unwrap();
    let first = runtime
        .current_reconciler()
        .expect("enabled running runtime must expose its reconciler");
    first.reconcile_once().await.unwrap();
    assert!(first.last_reconcile_report().is_some());

    runtime.stop().await.unwrap();
    runtime.start().await.unwrap();
    let second = runtime
        .current_reconciler()
        .expect("restarted enabled runtime must expose its new reconciler");
    assert!(!Arc::ptr_eq(&first, &second));
    runtime.stop().await.unwrap();
}

/// Wait until the runtime reaches `state`, using the runtime's own change
/// notification rather than a fixed sleep.
async fn wait_for_state(runtime: &Arc<MemoryRuntime>, state: MemoryState) {
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            let changed = runtime.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            if runtime.status().state == state {
                break;
            }
            changed.await;
        }
    })
    .await
    .expect("runtime did not reach the expected state");
}

/// The stop submission must close the admission fence synchronously, before
/// anybody waits for the receipt.
#[tokio::test]
async fn group_stop_submission_fences_memory_before_wait() {
    let root = tempfile::tempdir().unwrap();
    let runtime = runtime(root.path());
    runtime.start().await.unwrap();
    let receipt = runtime.submit_stop();
    assert_eq!(
        runtime.status().state,
        MemoryState::Draining,
        "the submission must close admission before the receipt is awaited"
    );
    assert!(
        runtime.capture(&reference()).is_err(),
        "a fenced runtime must refuse new work"
    );
    assert_eq!(receipt.wait().await.unwrap().state, MemoryState::Off);
}

/// A receipt reports the stop it was issued for, never a later start.
#[tokio::test]
async fn stop_receipt_is_not_misattributed_after_a_later_start() {
    let root = tempfile::tempdir().unwrap();
    let runtime = runtime(root.path());
    runtime.start().await.unwrap();
    let receipt = runtime.submit_stop();
    wait_for_state(&runtime, MemoryState::Off).await;
    runtime.start().await.unwrap();
    assert_eq!(runtime.status().state, MemoryState::Running);
    let status = receipt.wait().await.unwrap();
    assert_eq!(
        status.state,
        MemoryState::Off,
        "the receipt must settle its own stop, not the later start"
    );
    assert_eq!(runtime.status().state, MemoryState::Running);
}

/// Cancelling the wait must not cancel the stop.
#[tokio::test]
async fn cancelled_stop_receipt_keeps_the_drain_running() {
    let root = tempfile::tempdir().unwrap();
    let runtime = runtime(root.path());
    runtime.start().await.unwrap();
    let receipt = runtime.submit_stop();
    assert_eq!(runtime.status().state, MemoryState::Draining);
    drop(receipt);
    wait_for_state(&runtime, MemoryState::Off).await;
    assert_eq!(runtime.stop().await.unwrap().state, MemoryState::Off);
}

/// A failed cleanup keeps the sticky first error and is retried by the next
/// stop, exactly like the historical stop path.
#[tokio::test]
async fn stop_receipt_reports_a_failed_cleanup_and_later_stop_retries_it() {
    let root = tempfile::tempdir().unwrap();
    let runtime = configured_runtime(root.path(), true).await;
    runtime.start().await.unwrap();
    let operation = runtime.capture(&reference()).unwrap().admit().unwrap();
    let backend = operation.backend().clone();
    let statement = unfinalized_statement(&backend);
    drop(operation);
    let receipt = runtime.submit_stop();
    assert!(receipt.wait().await.is_err());
    assert_eq!(runtime.status().state, MemoryState::Failed);
    drop(statement);
    assert!(
        runtime.stop().await.is_err(),
        "the first error must stay sticky across the retry"
    );
    assert_eq!(runtime.status().state, MemoryState::Off);
}

/// A stop submitted while the runtime is still starting fences admission
/// immediately and settles once the partial startup is drained.
#[tokio::test]
async fn stop_submission_during_start_fences_admission_immediately() {
    let root = tempfile::tempdir().unwrap();
    let runtime = runtime(root.path());
    let (release, gate) = oneshot::channel();
    *runtime.initialization_gate.lock().unwrap() = Some(gate);
    let mut start = Box::pin(runtime.start());
    assert!(matches!(futures::poll!(start.as_mut()), Poll::Pending));
    let _backend = partial_backend(&runtime).await;
    assert_eq!(runtime.status().state, MemoryState::Starting);
    let receipt = runtime.submit_stop();
    assert_eq!(
        runtime.status().state,
        MemoryState::Draining,
        "a stop during start must fence without waiting"
    );
    assert!(runtime.capture(&reference()).is_err());
    release.send(()).unwrap();
    let status = receipt.wait().await.unwrap();
    assert_eq!(status.state, MemoryState::Off);
}

/// A subscriber that subscribes before the snapshot still observes every
/// later transition.
#[tokio::test]
async fn stop_status_subscription_observes_the_fence_and_the_settlement() {
    let root = tempfile::tempdir().unwrap();
    let runtime = runtime(root.path());
    let status = runtime.subscribe_status();
    assert_eq!(status.borrow().state, MemoryState::Off);
    runtime.start().await.unwrap();
    assert_eq!(status.borrow().state, MemoryState::Running);
    let receipt = runtime.submit_stop();
    assert_eq!(status.borrow().state, MemoryState::Draining);
    receipt.wait().await.unwrap();
    assert_eq!(status.borrow().state, MemoryState::Off);
}
