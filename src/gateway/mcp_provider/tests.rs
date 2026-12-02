use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use aleph_mcp_provider_ipc::{
    AccessHeaders, CallbackRequest, CallbackResponse, ConnectionKey, ConnectionSpec,
    ConnectionTransport, Diagnosis, Request, Response, WireFailure, PROTOCOL_VERSION,
};
use tempfile::TempDir;
use tokio::time::{sleep, timeout, Instant};

use super::*;

const FIXTURE_REVISION: &str = "fixture-1";
const REPLACEMENT: &str = "fixture-2";

struct Fixture {
    root: TempDir,
    state_dir: PathBuf,
    runtime: McpProviderRuntime,
}

impl Fixture {
    fn new(mode: &str) -> Self {
        let fixture = Self::empty(Duration::from_secs(1));
        fixture.install_script(FIXTURE_REVISION, mode);
        fixture
    }

    fn empty(budget: Duration) -> Self {
        let root = tempfile::tempdir().unwrap();
        let base = root.path().join("aleph-providers/mcp");
        fs::create_dir_all(&base).unwrap();
        let server = root.path().join("aleph-server");
        fs::write(&server, "test Core executable").unwrap();
        fs::write(base.join("default-revision"), FIXTURE_REVISION).unwrap();
        let state_dir = root.path().join("ownership");
        let runtime =
            McpProviderRuntime::with_start_budget(server, state_dir.clone(), enabled(None), budget);
        Self {
            root,
            state_dir,
            runtime,
        }
    }

    fn install_dir(&self, revision: &str) -> PathBuf {
        self.root.path().join("aleph-providers/mcp").join(revision)
    }

    fn install_script(&self, revision: &str, mode: &str) {
        let script = include_str!("test_child.py").replacen(
            "MODE = \"normal\"",
            &format!("MODE = {mode:?}"),
            1,
        );
        self.install(revision, script.as_bytes());
    }

    fn install(&self, revision: &str, program: &[u8]) {
        let install = self.install_dir(revision);
        fs::create_dir_all(&install).unwrap();
        let executable = install.join("aleph-mcp-provider");
        fs::write(&executable, program).unwrap();
        fs::set_permissions(executable, fs::Permissions::from_mode(0o700)).unwrap();
        let manifest = serde_json::json!({
            "revision": revision,
            "platform": format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH),
            "protocol": PROTOCOL_VERSION,
            "sha256": hex::encode(Sha256::digest(program)),
        });
        fs::write(install.join("manifest.json"), manifest.to_string()).unwrap();
    }

    fn starts(&self, revision: &str) -> PathBuf {
        self.install_dir(revision).join("starts")
    }

    fn pids(&self, revision: &str) -> Vec<u32> {
        fs::read_to_string(self.starts(revision))
            .unwrap()
            .lines()
            .map(|pid| pid.parse().unwrap())
            .collect()
    }
}

fn enabled(revision: Option<&str>) -> McpProviderPolicy {
    McpProviderPolicy {
        enabled: true,
        provider_revision: revision.map(str::to_owned),
    }
}

fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(5)
}

async fn wait_for_file(path: &Path) {
    timeout(Duration::from_secs(5), async {
        while !path.exists() {
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
}

fn live(pid: u32) -> bool {
    fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|line| {
        let (_, fields) = line.rsplit_once(") ").unwrap();
        !fields.starts_with("Z ")
    })
}

fn key(generation: u64) -> ConnectionKey {
    ConnectionKey {
        provider_generation: generation,
        connection_generation: 2,
        owner_token: "owner".into(),
        scope_token: "scope".into(),
        server_id: "fixture".into(),
    }
}

fn connect(key: ConnectionKey, command: String) -> Request {
    Request::Connect {
        spec: ConnectionSpec {
            key,
            transport: ConnectionTransport::Stdio {
                command,
                args: Vec::new(),
                env: Default::default(),
                cwd: None,
                requires_runtime: None,
            },
            timeout_seconds: Some(3),
            sampling_enabled: false,
        },
    }
}

#[tokio::test]
async fn retirement_submitted_during_hello_prevents_ready() {
    use std::future::{poll_fn, Future};
    use std::task::Poll;

    for (action, final_state) in [
        ("stop", ProviderState::Stopped),
        ("shutdown", ProviderState::Stopped),
        ("disable", ProviderState::Disabled),
    ] {
        let fixture = Fixture::empty(Duration::from_secs(5));
        fixture.install_script(FIXTURE_REVISION, "gated_hello");
        let runtime = &fixture.runtime;
        let mut transitions = runtime.provider_handle().subscribe_changes();
        let owner = runtime.clone();
        let start = tokio::spawn(async move { owner.ensure_ready().await });
        let install = fixture.install_dir(FIXTURE_REVISION);
        wait_for_file(&install.join("hello_received")).await;
        assert_eq!(runtime.snapshot().state, ProviderState::Starting);
        let pid = fixture.pids(FIXTURE_REVISION)[0];

        let mut retire = std::pin::pin!(async {
            match action {
                "stop" => runtime.stop().await.unwrap(),
                "shutdown" => runtime.shutdown().await.unwrap(),
                "disable" => {
                    let receipt = runtime
                        .reconcile(McpProviderPolicy {
                            enabled: false,
                            provider_revision: None,
                        })
                        .await;
                    assert!(receipt.applied);
                    assert!(!receipt.ready);
                    assert!(receipt.error.is_none());
                }
                _ => unreachable!(),
            }
        });
        // The mailbox has capacity. Polling once submits the command and then
        // waits for its receipt while Hello is still blocked in the child.
        poll_fn(|cx| {
            assert!(retire.as_mut().poll(cx).is_pending());
            Poll::Ready(())
        })
        .await;
        fs::write(install.join("release_hello"), "ready").unwrap();

        assert!(start.await.unwrap().is_err(), "{action} exposed a session");
        retire.await;
        assert_eq!(runtime.snapshot().state, final_state);
        assert!(!runtime.snapshot().accepting);
        assert!(!live(pid));
        loop {
            match transitions.try_recv() {
                Ok(transition) => assert_ne!(transition.to, ProviderState::Ready),
                Err(tokio::sync::broadcast::error::TryRecvError::Empty) => break,
                Err(error) => panic!("failed to observe startup transitions: {error}"),
            }
        }
    }
}

#[tokio::test]
async fn cold_snapshot_is_passive_and_concurrent_demand_shares_one_process() {
    let fixture = Fixture::new("normal");
    let runtime = &fixture.runtime;
    assert_eq!(runtime.snapshot().state, ProviderState::Cold);
    assert_eq!(
        runtime.provider_handle().provider_id().to_string(),
        "mcp.runtime"
    );
    let _registration = runtime.provider_registration();
    assert!(!fixture.starts(FIXTURE_REVISION).exists());

    let (left, right) = tokio::join!(runtime.ensure_ready(), runtime.ensure_ready());
    let (left, right) = (left.unwrap(), right.unwrap());
    assert_eq!(left.generation(), right.generation());
    let pids = fixture.pids(FIXTURE_REVISION);
    assert_eq!(pids.len(), 1);
    assert!(live(pids[0]));
    assert!(matches!(
        left.request(Request::List, deadline()).await.unwrap(),
        Response::List { .. }
    ));
    runtime.shutdown().await.unwrap();
    assert!(!live(pids[0]));
}

#[tokio::test]
async fn malformed_and_late_handshake_both_reap_the_launched_process() {
    for (mode, message) in [("malformed", "generation mismatch"), ("late", "timed out")] {
        let fixture = Fixture::new(mode);
        let runtime = &fixture.runtime;
        let error = runtime.ensure_ready().await.unwrap_err();
        assert!(matches!(error, ProviderError::Startup(ref text) if text.contains(message)));
        let pids = fixture.pids(FIXTURE_REVISION);
        assert_eq!(pids.len(), 1);
        assert!(!live(pids[0]));
        let snapshot = runtime.snapshot();
        assert_eq!(snapshot.state, ProviderState::Failed);
        assert!(!snapshot.accepting);
        assert!(!snapshot.cleanup_unconfirmed);
        runtime.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn exit_interrupts_requests_even_when_a_detached_descendant_inherits_stdout() {
    let fixture = Fixture::new("crash_with_open_stdout");
    let runtime = &fixture.runtime;
    let session = runtime.ensure_ready().await.unwrap();
    let descendant: u32 =
        fs::read_to_string(fixture.install_dir(FIXTURE_REVISION).join("descendant"))
            .unwrap()
            .parse()
            .unwrap();
    let pid = fixture.pids(FIXTURE_REVISION)[0];
    assert!(live(descendant));
    let result = timeout(
        Duration::from_secs(2),
        session.request(Request::List, deadline()),
    )
    .await
    .unwrap();
    assert!(matches!(result, Err(WireFailure::OutcomeUnknown { .. })));
    assert!(!runtime.snapshot().accepting);
    let mut status = runtime.subscribe();
    timeout(
        Duration::from_secs(3),
        status.wait_for(|snapshot| snapshot.state == ProviderState::Failed),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(!live(pid));
    assert!(!live(descendant));
    let replacement = runtime.ensure_ready().await.unwrap();
    assert!(replacement.generation() > session.generation());
    runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn retirement_fences_before_grace_and_outlives_cancelled_stop_caller() {
    let fixture = Fixture::new("drain");
    let runtime = &fixture.runtime;
    let session = runtime.start().await.unwrap();
    let pid = fixture.pids(FIXTURE_REVISION)[0];
    let mut status = runtime.subscribe();
    let runtime_clone = runtime.clone();
    let stop = tokio::spawn(async move { runtime_clone.stop().await });
    timeout(Duration::from_secs(3), session.wait_closed())
        .await
        .unwrap();
    assert!(!status.borrow().accepting);
    wait_for_file(&fixture.install_dir(FIXTURE_REVISION).join("draining")).await;
    assert!(live(pid));
    stop.abort();
    let _ = stop.await;
    let result = session.request(Request::List, deadline()).await;
    assert!(matches!(
        result,
        Err(WireFailure::NotDispatched {
            diagnosis: Diagnosis::TransportLost
        })
    ));
    timeout(
        Duration::from_secs(3),
        status.wait_for(|snapshot| snapshot.state == ProviderState::Stopped),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(!live(pid));
    assert!(matches!(
        runtime.ensure_ready().await,
        Err(ProviderError::Stopped)
    ));
    let new_session = runtime.start().await.unwrap();
    assert!(new_session.generation() > session.generation());
    runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn verified_replacement_retires_incumbent_only_after_preflight_and_retains_failed_target() {
    let fixture = Fixture::new("normal");
    let runtime = &fixture.runtime;
    let incumbent = runtime.ensure_ready().await.unwrap();
    let pid = fixture.pids(FIXTURE_REVISION)[0];
    fixture.install_script(REPLACEMENT, "malformed");
    let candidate = fixture.install_dir(REPLACEMENT).join("aleph-mcp-provider");
    fs::write(&candidate, "unverified code").unwrap();
    let policy = enabled(Some(REPLACEMENT));
    assert!(matches!(
        runtime.preflight(&policy).await,
        Err(ProviderError::Installation(_))
    ));
    let rejected = runtime.reconcile(policy.clone()).await;
    assert!(!rejected.applied);
    assert!(rejected.ready && live(pid));
    assert_eq!(rejected.snapshot.generation, incumbent.generation());
    assert_eq!(rejected.snapshot.provider_revision, None);
    assert!(!fixture.starts(REPLACEMENT).exists());

    fixture.install_script(REPLACEMENT, "malformed");
    assert!(runtime.preflight(&policy).await.is_ok());
    let failed = runtime.reconcile(policy).await;
    assert!(failed.applied && !failed.ready);
    assert!(matches!(failed.error, Some(ProviderError::Startup(_))));
    assert_eq!(
        failed.snapshot.provider_revision.as_deref(),
        Some(REPLACEMENT)
    );
    assert_eq!(failed.snapshot.active_revision, None);
    assert!(incumbent.is_closed() && !live(pid));
    assert!(!live(fixture.pids(REPLACEMENT)[0]));
    runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn persisted_replacement_waits_until_incumbent_process_tree_settles() {
    let fixture = Fixture::new("drain");
    let runtime = &fixture.runtime;
    let incumbent = runtime.ensure_ready().await.unwrap();
    let incumbent_pid = fixture.pids(FIXTURE_REVISION)[0];
    fixture.install_script(REPLACEMENT, "normal");
    let replacement = runtime
        .reserve_policy(enabled(Some(REPLACEMENT)))
        .await
        .unwrap()
        .submit();
    wait_for_file(&fixture.install_dir(FIXTURE_REVISION).join("draining")).await;
    assert!(incumbent.is_closed());
    assert!(!runtime.snapshot().accepting);
    assert!(live(incumbent_pid));
    assert!(!fixture.starts(REPLACEMENT).exists());
    let receipt = replacement.await.unwrap();
    assert!(receipt.applied && receipt.ready);
    assert!(!live(incumbent_pid));
    assert_eq!(
        receipt.snapshot.active_revision.as_deref(),
        Some(REPLACEMENT)
    );
    assert_eq!(fixture.pids(REPLACEMENT).len(), 1);
    runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn control_intake_carries_exact_callback_and_catalog_during_connect() {
    let fixture = Fixture::new("normal");
    let runtime = &fixture.runtime;
    let mut control = runtime.take_control().unwrap();
    assert!(runtime.take_control().is_none());
    let session = runtime.ensure_ready().await.unwrap();
    let connection = key(session.generation());
    let call = session.request(connect(connection.clone(), "fixture".into()), deadline());
    let handle_callback = async {
        let ProviderControl::Callback(callback) = control.recv().await.unwrap() else {
            panic!("callback expected")
        };
        assert_eq!(callback.key(), &connection);
        assert!(matches!(callback.request(), CallbackRequest::OAuthRefresh));
        callback
            .respond(
                Ok(CallbackResponse::OAuthRefresh {
                    headers: AccessHeaders::from(
                        [("A".into(), "test".into())]
                            .into_iter()
                            .collect::<std::collections::HashMap<_, _>>(),
                    ),
                }),
                deadline(),
            )
            .await
            .unwrap();
        let ProviderControl::CatalogChanged { key, revision } = control.recv().await.unwrap()
        else {
            panic!("catalog event expected")
        };
        assert_eq!(key, connection);
        assert_eq!(revision, 1);
    };
    let (reply, ()) = timeout(Duration::from_secs(5), async {
        tokio::join!(call, handle_callback)
    })
    .await
    .unwrap();
    assert!(matches!(reply.unwrap(), Response::Connect { binding } if binding.key == connection));
    runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn stale_callback_generation_fences_pipe_before_control_dispatch() {
    let fixture = Fixture::new("stale_callback");
    let runtime = &fixture.runtime;
    let mut control = runtime.take_control().unwrap();
    let session = runtime.ensure_ready().await.unwrap();
    let reply = session
        .request(
            connect(key(session.generation()), "fixture".into()),
            deadline(),
        )
        .await;
    assert!(matches!(
        reply,
        Err(WireFailure::OutcomeUnknown {
            diagnosis: Diagnosis::ProtocolError
        })
    ));
    assert!(matches!(
        control.try_recv(),
        Err(mpsc::error::TryRecvError::Empty)
    ));
    assert!(!runtime.snapshot().accepting);
    runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn retirement_for_unconfirmed_binding_cleanup_is_pinned_to_one_generation() {
    let fixture = Fixture::new("normal");
    let runtime = &fixture.runtime;
    let previous = runtime.ensure_ready().await.unwrap();
    let previous_pid = fixture.pids(FIXTURE_REVISION)[0];
    runtime
        .fail_generation(previous.generation())
        .await
        .unwrap();
    assert!(!live(previous_pid));
    assert!(previous.is_closed());
    let replacement = runtime.ensure_ready().await.unwrap();
    runtime
        .fail_generation(previous.generation())
        .await
        .unwrap();
    assert!(!replacement.is_closed());
    assert!(runtime.snapshot().accepting);
    runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn unconfirmed_ownership_blocks_new_process_until_recovery_settles() {
    let fixture = Fixture::new("normal");
    let runtime = &fixture.runtime;
    fs::create_dir(&fixture.state_dir).unwrap();
    fs::set_permissions(&fixture.state_dir, fs::Permissions::from_mode(0o700)).unwrap();
    let invalid = fixture.state_dir.join("invalid.json");
    fs::write(&invalid, "invalid ownership evidence").unwrap();
    assert!(matches!(
        runtime.ensure_ready().await,
        Err(ProviderError::Cleanup(_))
    ));
    assert!(runtime.snapshot().cleanup_unconfirmed);
    assert!(matches!(
        runtime.ensure_ready().await,
        Err(ProviderError::Cleanup(_))
    ));
    assert!(!fixture.starts(FIXTURE_REVISION).exists());
    fs::remove_file(invalid).unwrap();
    runtime.stop().await.unwrap();
    assert!(!runtime.snapshot().cleanup_unconfirmed);
    runtime.start().await.unwrap();
    runtime.shutdown().await.unwrap();
}

#[tokio::test]
#[ignore = "requires ALEPH_TEST_MCP_PROVIDER pointing to a built provider binary"]
async fn built_provider_stop_and_crash_reap_real_stdio_descendants() {
    let binary = std::env::var_os("ALEPH_TEST_MCP_PROVIDER").expect("built provider binary path");
    let fixture = Fixture::empty(Duration::from_secs(5));
    fixture.install(FIXTURE_REVISION, &fs::read(binary).unwrap());
    let executable = fixture
        .install_dir(FIXTURE_REVISION)
        .join("aleph-mcp-provider");
    let child = fixture.root.path().join("stdio-child");
    fs::write(&child, include_str!("test_mcp_stdio.py")).unwrap();
    fs::set_permissions(&child, fs::Permissions::from_mode(0o700)).unwrap();
    let child_pid_file = child.with_extension("pid");
    let detached_pid_file = child.with_extension("detached");
    let runtime = &fixture.runtime;
    let _control = runtime.take_control().unwrap();
    assert!(processes_for_executable(&executable).is_empty());

    for crash in [false, true] {
        let (left, right) = tokio::join!(runtime.start(), runtime.ensure_ready());
        let left = left.unwrap();
        assert_eq!(left.generation(), right.unwrap().generation());
        let pid = match processes_for_executable(&executable).as_slice() {
            [pid] => *pid,
            pids => panic!("expected one provider process, got {pids:?}"),
        };
        let request = connect(key(left.generation()), child.to_str().unwrap().into());
        let response = left.request(request, deadline()).await.unwrap();
        assert!(
            matches!(response, Response::Connect { binding } if binding.status == aleph_mcp_provider_ipc::ConnectionStatus::Ready)
        );
        wait_for_file(&child_pid_file).await;
        let child_pid: u32 = fs::read_to_string(&child_pid_file)
            .unwrap()
            .parse()
            .unwrap();
        let detached_pid: u32 = fs::read_to_string(&detached_pid_file)
            .unwrap()
            .parse()
            .unwrap();
        assert!(live(pid) && live(child_pid) && live(detached_pid));
        assert_eq!(pending_guardians(&fixture.state_dir), 1);
        if crash {
            let mut status = runtime.subscribe();
            // Only the fixture's Provider group receives SIGKILL. Its
            // independent guardian must reap the escaped session.
            assert_eq!(unsafe { libc::kill(-(pid as i32), libc::SIGKILL) }, 0);
            timeout(
                Duration::from_secs(5),
                status.wait_for(|snapshot| snapshot.state == ProviderState::Failed),
            )
            .await
            .unwrap()
            .unwrap();
        } else {
            runtime.stop().await.unwrap();
        }
        assert!(!runtime.snapshot().accepting);
        assert!(!runtime.snapshot().cleanup_unconfirmed);
        assert!(!live(pid) && !live(child_pid) && !live(detached_pid));
        assert_eq!(pending_guardians(&fixture.state_dir), 0);
        assert!(processes_for_executable(&executable).is_empty());
        fs::remove_file(&child_pid_file).unwrap();
        fs::remove_file(&detached_pid_file).unwrap();
    }
    runtime.shutdown().await.unwrap();
}

fn pending_guardians(state_dir: &Path) -> usize {
    fs::read_dir(state_dir)
        .unwrap()
        .map(Result::unwrap)
        .filter(|entry| {
            entry
                .path()
                .extension()
                .is_some_and(|suffix| suffix == "guardian")
        })
        .count()
}

fn processes_for_executable(executable: &Path) -> Vec<u32> {
    fs::read_dir("/proc")
        .unwrap()
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let pid = entry.file_name().to_str()?.parse::<u32>().ok()?;
            (fs::read_link(entry.path().join("exe")).ok()?.as_path() == executable).then_some(pid)
        })
        .collect()
}
