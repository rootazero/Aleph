use super::*;
use crate::sandbox::{
    NetworkPolicy, SandboxCapabilities, SandboxCommand, SandboxConfig, SandboxError,
};
use aleph_slot_api::sandbox::{CoreFrame, Mode, PolicyFeature, RejectionReason};
use tokio::time::{sleep, timeout, Duration, Instant};
use tokio_util::sync::CancellationToken;

pub(in crate::sandbox::community) fn peer_binary() -> &'static Path {
    static PEER: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    PEER.get_or_init(|| {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let path = fixture_build_dir()
            .join("community_process")
            .with_extension(std::env::consts::EXE_EXTENSION);
        compile_fixture(&root.join("qa/sandbox/community_process.rs"), &path);
        path
    })
}

#[cfg(all(windows, target_arch = "x86_64", target_env = "msvc"))]
fn windows_qa_peer() -> Fixture {
    use std::os::windows::process::CommandExt;
    use std::process::Command;

    fn compile() -> PathBuf {
        let build = fixture_build_dir();
        let source =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("qa/sandbox/community_process_windows.c");
        // A plain Cargo shell need not have MSVC on PATH. Set up only the child process.
        let mut command = Command::new("cmd.exe");
        command.args(["/d", "/c"]);
        if std::env::var_os("INCLUDE").is_none() || std::env::var_os("LIB").is_none() {
            let setup = std::env::var_os("ALEPH_QA_VSDEVCMD")
                .map(PathBuf::from)
                .unwrap_or_else(|| {
                    let vswhere = PathBuf::from(std::env::var_os("ProgramFiles(x86)").unwrap())
                        .join("Microsoft Visual Studio/Installer/vswhere.exe");
                    let output = Command::new(vswhere)
                        .args([
                            "-latest",
                            "-products",
                            "*",
                            "-requires",
                            "Microsoft.VisualStudio.Component.VC.Tools.x86.x64",
                            "-property",
                            "installationPath",
                            "-utf8",
                        ])
                        .output()
                        .unwrap();
                    let installation = String::from_utf8(output.stdout).unwrap();
                    assert!(output.status.success() && !installation.trim().is_empty());
                    Path::new(installation.trim()).join("Common7/Tools/VsDevCmd.bat")
                });
            command
                .env("QA_VS_SETUP", setup)
                .raw_arg(r#"call "%QA_VS_SETUP%" -no_logo -arch=x64 &&"#);
        }
        let status = command
            .current_dir(build)
            .env("QA_PEER_SOURCE", source)
            .raw_arg(r#"cl.exe /nologo /W4 /WX /O2 /Fopeer.obj /Fepeer.exe "%QA_PEER_SOURCE%""#)
            .raw_arg("/link /nodefaultlib /entry:mainCRTStartup /subsystem:console")
            .raw_arg("kernel32.lib libcmt.lib")
            .status()
            .unwrap();
        assert!(status.success());
        build.join("peer.exe")
    }

    static PEER: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    peer_with_binary("ok", PEER.get_or_init(compile))
}

#[cfg(all(windows, target_arch = "x86_64", target_env = "msvc"))]
#[test]
fn windows_registration_rejects_unverified_pe_import() {
    let f = windows_qa_peer();
    let entry = f.package.join("program.exe");
    let mut bytes = fs::read(&entry).unwrap();
    super::super::executable::validate(&bytes).unwrap();
    let name = b"kernel32.dll\0";
    let offset = bytes
        .windows(name.len())
        .position(|s| s.eq_ignore_ascii_case(name))
        .unwrap();
    bytes[offset..offset + name.len()].copy_from_slice(b"unknown1.dll\0");
    fs::write(entry, bytes).unwrap();
    let error = f
        .store
        .register(&f.package.join("adapter.json"))
        .unwrap_err();
    assert_eq!(error.to_string(), "unverified PE import");
    assert!(f.store.status().unwrap().audit.is_empty());
    assert!(!f._temp.path().join("pid").exists());
}

fn peer(case: &str) -> Fixture {
    peer_with_binary(case, peer_binary())
}

fn peer_with_binary(case: &str, binary: &Path) -> Fixture {
    let f = Fixture::new();
    fs::copy(binary, f.package.join("program.exe")).unwrap();
    fs::write(
        f.package.join("control"),
        format!("{case}\n{}", f._temp.path().display()),
    )
    .unwrap();
    let manifest = Manifest {
        id: "demo".into(),
        protocol: aleph_slot_api::sandbox::PROTOCOL.into(),
        entry: "program.exe".into(),
        modes: vec![Mode::Bash, Mode::CodeExec],
        policy_features: vec![
            PolicyFeature::Filesystem,
            PolicyFeature::ProtectedPaths,
            PolicyFeature::Subprocess,
            PolicyFeature::ResourceLimits,
            PolicyFeature::Environment,
            PolicyFeature::Stdin,
            PolicyFeature::NetworkNone,
            PolicyFeature::NetworkAllowHosts,
            PolicyFeature::NetworkAllowAll,
            PolicyFeature::NetworkLoopbackPorts,
            PolicyFeature::LocalBinding,
        ],
    };
    fs::write(
        f.package.join("adapter.json"),
        serde_json::to_vec(&manifest).unwrap(),
    )
    .unwrap();
    f
}

fn request(f: &Fixture) -> CommunityRequest {
    CommunityRequest {
        mode: Mode::Bash,
        command: SandboxCommand {
            session_id: crate::routing::session_key::SessionKey::ephemeral("never-export"),
            tool_name: "bash".into(),
            program: "fixture-only".into(),
            args: vec!["a b".into(), "$(false)".into()],
            env: Default::default(),
            stdin: None,
            cwd: None,
            capabilities: SandboxCapabilities::session_baseline(),
            timeout: None,
        },
        cwd: f.workspace.clone(),
        policy_root: f.workspace.clone(),
        config: SandboxConfig {
            max_output_bytes: 8,
            ..Default::default()
        },
        deadline: Instant::now() + Duration::from_secs(10),
    }
}

async fn run(f: &Fixture, request: CommunityRequest) -> Result<CommunityReceipt, CommunityError> {
    f.store
        .execute(
            &f.select(),
            request,
            CancellationToken::new(),
            CancellationToken::new(),
        )
        .await
}

async fn wait_for(f: &Fixture, ready: impl Fn() -> bool) {
    timeout(Duration::from_secs(8), async {
        while !ready() {
            sleep(Duration::from_millis(15)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("peer timeout: {:?}", f.store.status()));
}

fn reaped(f: &Fixture, blocked: bool) {
    let status = f.store.status().unwrap();
    assert!(status.running.is_empty());
    assert_eq!(status.cleanup_unconfirmed.contains("demo"), blocked);
    let pid = fs::read_to_string(f._temp.path().join("pid"))
        .unwrap()
        .parse::<u32>()
        .unwrap();
    #[cfg(windows)]
    super::super::windows::tests::assert_reaped(pid);
    #[cfg(unix)]
    {
        // Signal zero checks existence without sending a signal.
        assert_eq!(unsafe { libc::kill(pid as i32, 0) }, -1);
        assert_eq!(
            std::io::Error::last_os_error().raw_os_error(),
            Some(libc::ESRCH)
        );
    }
}

#[cfg(any(unix, windows))]
#[tokio::test]
async fn community_process_preserves_subdirectory_and_drains_truncated_output() {
    let f = peer("ok");
    f.register();
    let mut req = request(&f);
    let sub = f.workspace.join("sub");
    fs::create_dir(&sub).unwrap();
    req.cwd = sub.clone();
    req.policy_root = sub;
    req.command.cwd = Some(req.cwd.clone());
    req.command.stdin = Some(vec![0, 255]);
    req.config.deny_read_globs.push("**/.env".into());
    let receipt = run(&f, req).await.unwrap();
    let CoreFrame::Execute(sent) =
        serde_json::from_slice(&fs::read(f._temp.path().join("request")).unwrap()).unwrap()
    else {
        panic!()
    };
    assert_eq!(sent.execution_id, receipt.execution_id.to_string());
    assert_eq!(receipt.adapter_id, "demo");
    assert!(sent.remaining_ms.get() < 10_000);
    assert_eq!(sent.program, "fixture-only");
    assert_eq!(sent.args, ["a b", "$(false)"]);
    assert_eq!(sent.cwd, "sub");
    assert_eq!(sent.filesystem.read, ["sub"]);
    assert_eq!(sent.filesystem.write, ["sub"]);
    assert_eq!(
        sent.filesystem.protected_write_paths,
        ["sub/.git", "sub/.aleph", "sub/.codex", "sub/.agents"]
    );
    assert_eq!(sent.filesystem.deny_read_globs, ["**/.env"]);
    assert!(sent.env.is_empty());
    assert_eq!(sent.stdin_base64.as_deref(), Some("AP8="));
    let out = receipt.output;
    assert_eq!(out.exit_code, Some(0));
    assert_eq!(out.stdout, b"abcd");
    assert_eq!(out.stderr, [0, 255]);
    assert_eq!(out.stdout_truncated_bytes, 766);
    assert!(out.truncated);
    assert!(out.denial_hint.is_none());
    reaped(&f, false);
}

#[cfg(any(unix, windows))]
#[tokio::test]
async fn community_process_rejection_and_bad_handshake_never_leave_jobs() {
    for case in ["reject", "mismatch"] {
        let f = peer(case);
        f.register();
        let error = run(&f, request(&f)).await.unwrap_err();
        if case == "reject" {
            assert!(matches!(
                error,
                CommunityError::Rejected(RejectionReason::UnsupportedPolicy)
            ));
        } else {
            assert!(!f._temp.path().join("request").exists());
        }
        reaped(&f, false);
    }
}

#[cfg(any(unix, windows))]
#[tokio::test]
async fn community_process_invalid_frames_or_uncertain_completion_block_until_ack() {
    for case in [
        "wrong",
        "order",
        "duplicate",
        "disconnect",
        "oversize",
        "chunk",
        "trailing",
        "unconfirmed",
        "hang",
    ] {
        let f = peer(case);
        f.register();
        let result = timeout(Duration::from_secs(6), run(&f, request(&f)))
            .await
            .expect(case);
        assert!(result.is_err(), "{case}");
        reaped(&f, true);
        assert!(f.store.resolve(&f.workspace).is_err());
        f.store
            .ack_cleanup("demo", f.store.status().unwrap().revision)
            .unwrap();
        assert!(f.store.resolve(&f.workspace).unwrap().is_some());
    }
}

#[cfg(any(unix, windows))]
#[tokio::test]
async fn community_process_cancel_drop_shutdown_revoke_timeout_and_unresponsive_peer() {
    for case in [
        "cancel",
        "drop",
        "shutdown",
        "revoke",
        "timeout",
        "ignore",
        "handshake",
    ] {
        let f = peer(match case {
            "ignore" | "handshake" => case,
            _ => "wait",
        });
        f.register();
        let mut req = request(&f);
        let ticket = f.select();
        let registry = f.store.clone();
        let cancel = CancellationToken::new();
        let shutdown = CancellationToken::new();
        let tokens = (cancel.clone(), shutdown.clone());
        if matches!(case, "timeout" | "handshake") {
            req.deadline = Instant::now() + Duration::from_secs(2);
        }
        let call =
            tokio::spawn(async move { registry.execute(&ticket, req, tokens.0, tokens.1).await });
        let marker = if case == "handshake" {
            "pid"
        } else {
            "request"
        };
        wait_for(&f, || f._temp.path().join(marker).exists()).await;
        match case {
            "shutdown" => shutdown.cancel(),
            "drop" => call.abort(),
            "revoke" => f.store.revoke("demo").unwrap(),
            "timeout" | "handshake" => (),
            _ => cancel.cancel(),
        }
        let result = timeout(Duration::from_secs(7), call).await.expect(case);
        if case == "drop" {
            assert!(result.unwrap_err().is_cancelled());
        } else {
            let error = result.unwrap().unwrap_err();
            match case {
                "handshake" | "timeout" => assert!(matches!(
                    error,
                    CommunityError::Sandbox(SandboxError::Timeout { .. })
                )),
                "ignore" => assert!(matches!(error, CommunityError::CleanupUnconfirmed)),
                "revoke" => assert!(matches!(error, CommunityError::Unavailable)),
                _ => assert!(matches!(error, CommunityError::Cancelled)),
            }
        }
        wait_for(&f, || f.store.status().unwrap().running.is_empty()).await;
        assert_eq!(
            f._temp.path().join("cancelled").exists(),
            case != "handshake",
            "{case}"
        );
        reaped(&f, case == "ignore");
    }
}

#[cfg(any(unix, windows))]
#[tokio::test]
async fn community_process_denies_lossy_requests_before_launch_and_requires_each_feature() {
    let f = peer("ok");
    f.register();
    let selection = f.select();
    selection.validate_request(&request(&f)).unwrap();
    for case in [
        "secret", "proxy", "host", "native", "cwd", "socket", "frame", "disabled", "tool",
    ] {
        let mut req = request(&f);
        match case {
            "secret" => {
                req.command.env.insert("TOKEN".into(), "secret".into());
            }
            "proxy" => {
                req.command
                    .env
                    .insert("HTTP_PROXY".into(), "localhost".into());
            }
            "host" => req.command.capabilities.fs_read.push(f.package.clone()),
            "native" => req.config.linux.require_landlock = true,
            "cwd" => req.cwd = f.package.clone(),
            "socket" => req.config.dangerously_allow_all_unix_sockets = true,
            "frame" => req.command.args.push("x".repeat(1024 * 1024)),
            "disabled" => req.config.enabled = false,
            _ => req.command.tool_name = "code_check".into(),
        }
        assert!(
            f.store
                .execute(
                    &selection,
                    req,
                    CancellationToken::new(),
                    CancellationToken::new()
                )
                .await
                .is_err(),
            "{case}"
        );
    }
    assert!(!f._temp.path().join("pid").exists());
    for feature in &selection.manifest().policy_features {
        let mut req = request(&f);
        req.command.stdin = Some(vec![]);
        req.command
            .env
            .insert("ALEPH_TOOL_NAME".into(), "bash".into());
        req.config.allow_local_binding = true;
        req.command.capabilities.network = match feature {
            PolicyFeature::NetworkAllowAll => NetworkPolicy::AllowAll,
            PolicyFeature::NetworkAllowHosts => NetworkPolicy::AllowHosts {
                hosts: vec!["example.test".into()],
            },
            PolicyFeature::NetworkLoopbackPorts => {
                NetworkPolicy::LoopbackPorts { ports: vec![8080] }
            }
            _ => NetworkPolicy::None,
        };
        selection.validate_request(&req).unwrap();
        let mut manifest = selection.manifest().clone();
        manifest.policy_features.retain(|x| x != feature);
        fs::write(
            f.package.join("adapter.json"),
            serde_json::to_vec(&manifest).unwrap(),
        )
        .unwrap();
        f.register();
        let limited = f.select();
        assert!(
            matches!(
                limited.validate_request(&req),
                Err(SandboxError::UnsupportedPolicy { .. })
            ),
            "{feature:?}"
        );
    }
}

#[cfg(unix)]
#[tokio::test]
async fn community_process_code_exec_inherits_only_standard_descriptors() {
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    let null = fs::File::open("/dev/null").unwrap();
    // F_DUPFD deliberately clears CLOEXEC for this harmless descriptor.
    let raw = unsafe { libc::fcntl(null.as_raw_fd(), libc::F_DUPFD, 64) };
    assert!(raw >= 64);
    let _fd = unsafe { OwnedFd::from_raw_fd(raw) };
    let f = peer(&format!("fd-{raw}"));
    f.register();
    let mut req = request(&f);
    req.mode = Mode::CodeExec;
    req.command.tool_name = "code_exec:python".into();
    req.command
        .env
        .insert("ALEPH_TOOL_NAME".into(), req.command.tool_name.clone());
    run(&f, req).await.unwrap();
    reaped(&f, false);
}

#[cfg(unix)]
#[tokio::test]
async fn community_process_plugin_disable_and_uninstall_cancel_the_original_peer() {
    use crate::extension::{
        default_plugins_dir, marketplace::installer::install_plugin_from_git_or_local,
        plugin_state::PluginsConfig,
    };
    for uninstall in [false, true] {
        let f = peer("wait");
        let home = f.workspace.with_file_name("home");
        fs::create_dir(&home).unwrap();
        let _home = crate::runtimes::post_install::HomeEnvGuards::acquire_and_set(&home, &home);
        let root = default_plugins_dir();
        fs::write(
            f.package.join("aleph.plugin.toml"),
            "sandbox_adapter='adapter.json'\n[plugin]\nid='demo'\nname='demo'\nversion='1.0.0'\n",
        )
        .unwrap();
        install_plugin_from_git_or_local(f.package.to_str().unwrap(), &root).unwrap();
        let f = Fixture {
            store: CommunityRegistry::open().unwrap(),
            ..f
        };
        let store = f.store.clone();
        let ticket = f.select();
        let req = request(&f);
        let call = tokio::spawn(async move {
            store
                .execute(
                    &ticket,
                    req,
                    CancellationToken::new(),
                    CancellationToken::new(),
                )
                .await
        });
        wait_for(&f, || f._temp.path().join("request").exists()).await;
        if uninstall {
            fs::remove_dir_all(root.join("demo")).unwrap();
            crate::extension::plugin_state::forget_plugin_sidecars("demo").await;
        } else {
            let mut cfg = PluginsConfig::default();
            cfg.set_enabled("demo", false);
            cfg.save(&PluginsConfig::default_path().unwrap())
                .await
                .unwrap();
        }
        assert!(matches!(
            timeout(Duration::from_secs(6), call)
                .await
                .unwrap()
                .unwrap(),
            Err(CommunityError::Unavailable)
        ));
        assert!(f._temp.path().join("cancelled").exists());
        reaped(&f, false);
    }
}

#[cfg(unix)]
#[derive(Clone, Copy)]
enum FirstWriteOrder {
    ExitAfterPathError,
    ExitAfterTimeout,
    ExitBeforeWrite,
}

#[cfg(unix)]
thread_local! {
    static FIRST_WRITE_ORDER: std::cell::Cell<Option<FirstWriteOrder>> = const { std::cell::Cell::new(None) };
}

#[cfg(unix)]
pub(in crate::sandbox::community) async fn order_first_write<F, T>(
    child: &mut tokio::process::Child,
    send: F,
) -> futures::future::Either<F, std::future::Ready<Result<T, CommunityError>>>
where
    F: std::future::Future<Output = Result<T, CommunityError>>,
{
    use futures::future::Either;
    use std::future::ready;
    let Some(order) = FIRST_WRITE_ORDER.take() else {
        return Either::Left(send);
    };
    let pending = match order {
        FirstWriteOrder::ExitAfterPathError | FirstWriteOrder::ExitAfterTimeout => {
            // Preserve the actual send result while the peer sees EOF on stdin.
            let result = send.await;
            assert!(matches!(
                (order, &result),
                (
                    FirstWriteOrder::ExitAfterPathError,
                    Err(CommunityError::Unavailable)
                ) | (
                    FirstWriteOrder::ExitAfterTimeout,
                    Err(CommunityError::TimedOut)
                )
            ));
            Either::Right(ready(result))
        }
        FirstWriteOrder::ExitBeforeWrite => {
            child.start_kill().unwrap();
            Either::Left(send)
        }
    };
    // Tokio caches the exit status, so the biased select polls a ready exit first.
    let status = timeout(Duration::from_secs(5), child.wait())
        .await
        .expect("peer did not exit before first-write selection")
        .unwrap();
    assert!(!status.success());
    pending
}

#[cfg(unix)]
mod contention {
    use super::*;
    use std::sync::mpsc;

    // A separate thread guarantees even a broken current-thread executor can
    // recover and report the failing assertion instead of hanging the suite.
    fn hold(f: &Fixture) -> mpsc::Sender<()> {
        let lock = f.store.lock().unwrap();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = rx.recv_timeout(Duration::from_secs(6));
            drop(lock);
        });
        tx
    }

    async fn wait_before_first_write(
        f: &Fixture,
        req: CommunityRequest,
        delay: Duration,
        while_locked: impl FnOnce(),
    ) -> (Result<CommunityReceipt, CommunityError>, Instant) {
        use tokio::sync::oneshot;
        let (arrive, reached) = oneshot::channel();
        let (resume, resumed) = oneshot::channel();
        AFTER_CHECK.set(Some((arrive, resumed)));
        let interrupt = async {
            timeout(Duration::from_secs(5), reached)
                .await
                .unwrap()
                .unwrap();
            let lock = hold(f);
            resume.send(()).unwrap();
            sleep(delay).await;
            assert!(!f._temp.path().join("request").exists());
            while_locked();
            let released = Instant::now();
            lock.send(()).unwrap();
            released
        };
        tokio::join!(run(f, req), interrupt)
    }

    #[tokio::test]
    async fn first_write_rechecks_working_directory_and_policy_root_after_contention() {
        check_replaced_directories(None).await;
    }

    #[tokio::test]
    async fn first_write_path_error_survives_peer_exit_after_stdin_eof() {
        check_replaced_directories(Some(FirstWriteOrder::ExitAfterPathError)).await;
    }

    #[tokio::test]
    async fn first_write_timeout_survives_peer_exit_after_stdin_eof() {
        check_timeout(false).await;
        check_timeout(true).await;
    }

    async fn check_timeout(exit_before_mapping: bool) {
        let f = peer("ok");
        f.register();
        let mut req = request(&f);
        // The public execute() clock starts after f.select(). Use its own
        // relative budget so selecting the fixture cannot shorten this wait.
        req.command.timeout = Some(Duration::from_secs(2));
        if exit_before_mapping {
            EXIT_BEFORE_ERROR.set(true);
        } else {
            FIRST_WRITE_ORDER.set(Some(FirstWriteOrder::ExitAfterTimeout));
        }
        let (result, _) =
            wait_before_first_write(&f, req, Duration::from_millis(2200), || {}).await;
        assert!(FIRST_WRITE_ORDER.take().is_none());
        assert!(!EXIT_BEFORE_ERROR.take());
        assert!(
            matches!(result, Err(CommunityError::Sandbox(
            SandboxError::Timeout { elapsed_ms, .. }
        )) if elapsed_ms >= 2000),
            "{result:?}"
        );
        assert!(!f._temp.path().join("request").exists());
        reaped(&f, false);
        assert!(f.store.resolve(&f.workspace).unwrap().is_some());
    }

    #[tokio::test]
    async fn first_write_peer_exit_before_send_is_protocol_error() {
        let f = peer("ok");
        f.register();
        FIRST_WRITE_ORDER.set(Some(FirstWriteOrder::ExitBeforeWrite));
        let result = run(&f, request(&f)).await;
        assert!(FIRST_WRITE_ORDER.take().is_none());
        assert!(!f._temp.path().join("request").exists());
        assert!(
            matches!(result, Err(CommunityError::Protocol)),
            "{result:?}"
        );
        reaped(&f, false);
    }

    async fn check_replaced_directories(order: Option<FirstWriteOrder>) {
        for replace_policy_root in [false, true] {
            let f = peer("ok");
            f.register();
            let root = f.workspace.join("policy");
            let cwd = root.join("cwd");
            let moved = f.workspace.join("moved");
            fs::create_dir_all(&cwd).unwrap();
            let mut req = request(&f);
            req.policy_root = root.clone();
            req.cwd = cwd.clone();
            FIRST_WRITE_ORDER.set(order);
            let (result, _) = wait_before_first_write(&f, req, Duration::from_millis(120), || {
                if replace_policy_root {
                    // Move the original cwd back so only the policy root changes.
                    fs::rename(&root, &moved).unwrap();
                    fs::create_dir(&root).unwrap();
                    fs::rename(moved.join("cwd"), &cwd).unwrap();
                } else {
                    fs::rename(&cwd, &moved).unwrap();
                    fs::create_dir(&cwd).unwrap();
                }
            })
            .await;
            assert!(FIRST_WRITE_ORDER.take().is_none());
            assert!(
                !f._temp.path().join("request").exists(),
                "execution after directory replacement"
            );
            assert!(
                matches!(result, Err(CommunityError::Unavailable)),
                "replace_policy_root={replace_policy_root}, result={result:?}"
            );
            reaped(&f, false);
            assert!(f.store.resolve(&f.workspace).unwrap().is_some());
        }
    }

    #[tokio::test]
    async fn first_write_deducts_registry_wait_from_remaining_ms() {
        let f = peer("ok");
        f.register();
        let req = request(&f);
        let deadline = req.deadline;
        let (result, released) =
            wait_before_first_write(&f, req, Duration::from_millis(500), || {}).await;
        result.unwrap();
        let CoreFrame::Execute(sent) =
            serde_json::from_slice(&fs::read(f._temp.path().join("request")).unwrap()).unwrap()
        else {
            panic!("expected execution");
        };
        let remaining = deadline.saturating_duration_since(released).as_millis();
        assert!(
            u128::from(sent.remaining_ms.get()) <= remaining,
            "sent {} ms but only {remaining} ms remained before lock release",
            sent.remaining_ms
        );
        reaped(&f, false);
    }

    fn start(
        f: &Fixture,
        cancel: &CancellationToken,
        budget: Duration,
    ) -> tokio::task::JoinHandle<Result<CommunityReceipt, CommunityError>> {
        let mut req = request(f);
        let ticket = f.select();
        let store = f.store.clone();
        let token = cancel.clone();
        req.deadline = Instant::now() + budget;
        tokio::spawn(async move {
            store
                .execute(&ticket, req, token, CancellationToken::new())
                .await
        })
    }

    async fn wait_reaped(f: &Fixture) {
        let pid = fs::read_to_string(f._temp.path().join("pid"))
            .unwrap()
            .parse::<i32>()
            .unwrap();
        let start = Instant::now();
        loop {
            assert!(
                start.elapsed() < Duration::from_secs(2),
                "registry lock delayed child reaping"
            );
            // Signal zero checks existence without sending a signal.
            if unsafe { libc::kill(pid, 0) } == -1 {
                assert_eq!(
                    std::io::Error::last_os_error().raw_os_error(),
                    Some(libc::ESRCH)
                );
                return;
            }
            sleep(Duration::from_millis(15)).await;
        }
    }

    #[tokio::test]
    async fn begin_under_lock_is_interruptible_and_never_launches_later() {
        for timeout_only in [false, true] {
            let f = peer("ok");
            f.register();
            let cancel = CancellationToken::new();
            let call = start(&f, &cancel, Duration::from_millis(500));
            let lock = hold(&f);
            sleep(Duration::from_millis(100)).await;
            if !timeout_only {
                cancel.cancel();
            }
            let error = timeout(Duration::from_secs(2), call)
                .await
                .unwrap()
                .unwrap()
                .unwrap_err();
            if timeout_only {
                assert!(matches!(
                    error,
                    CommunityError::Sandbox(SandboxError::Timeout { .. })
                ));
            } else {
                assert!(matches!(error, CommunityError::Cancelled));
            }
            drop(lock);
            sleep(Duration::from_millis(100)).await;
            assert!(!f._temp.path().join("pid").exists());
            let status = f.store.status().unwrap();
            assert!(status.running.is_empty() && status.cleanup_unconfirmed.is_empty());
            assert!(!status.audit.iter().any(|event| event.action == "begin"));
        }
    }

    #[tokio::test]
    async fn cancel_after_ready_while_rechecking_never_sends_or_blocks_source() {
        let f = peer("before-send");
        f.register();
        let cancel = CancellationToken::new();
        let call = start(&f, &cancel, Duration::from_secs(15));
        wait_for(&f, || f._temp.path().join("hello").exists()).await;
        let lock = hold(&f);
        fs::write(f._temp.path().join("continue"), "").unwrap();
        wait_for(&f, || f._temp.path().join("ready").exists()).await;
        sleep(Duration::from_millis(150)).await;
        cancel.cancel();
        wait_reaped(&f).await;
        lock.send(()).unwrap();
        assert!(matches!(
            call.await.unwrap(),
            Err(CommunityError::Cancelled)
        ));
        assert!(!f._temp.path().join("request").exists());
        reaped(&f, false);
        assert!(f.store.resolve(&f.workspace).unwrap().is_some());
    }

    #[tokio::test]
    async fn registry_contention_during_revocation_poll_does_not_delay_cancel_or_timeout() {
        for timeout_only in [false, true] {
            let f = peer("wait");
            f.register();
            let cancel = CancellationToken::new();
            let call = start(
                &f,
                &cancel,
                Duration::from_secs(if timeout_only { 1 } else { 15 }),
            );
            wait_for(&f, || f._temp.path().join("request").exists()).await;
            let lock = hold(&f);
            sleep(Duration::from_millis(200)).await;
            if !timeout_only {
                cancel.cancel();
            }
            wait_reaped(&f).await;
            assert!(f._temp.path().join("cancelled").exists());
            lock.send(()).unwrap();
            let error = call.await.unwrap().unwrap_err();
            if timeout_only {
                assert!(matches!(
                    error,
                    CommunityError::Sandbox(SandboxError::Timeout { .. })
                ));
            } else {
                assert!(matches!(error, CommunityError::Cancelled));
            }
            reaped(&f, false);
        }
    }

    #[tokio::test]
    async fn persistent_finish_contention_leaves_only_a_recoverable_lost_job() {
        let f = peer("wait");
        f.register();
        let cancel = CancellationToken::new();
        let call = start(&f, &cancel, Duration::from_secs(15));
        wait_for(&f, || f._temp.path().join("request").exists()).await;
        let lock = hold(&f);
        cancel.cancel();
        wait_reaped(&f).await;
        let result = timeout(Duration::from_secs(4), call)
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(result, Err(CommunityError::CleanupUnconfirmed)));
        lock.send(()).unwrap();
        reaped(&f, true);
        assert!(f.store.resolve(&f.workspace).is_err());
        f.store
            .ack_cleanup("demo", f.store.status().unwrap().revision)
            .unwrap();
        assert!(f.store.resolve(&f.workspace).unwrap().is_some());
    }
}

#[cfg(unix)]
#[test]
fn pending_revocation_poll_does_not_hold_the_registry_lock_on_tokio() {
    use fs2::FileExt;
    use std::{
        future::Future,
        task::{Context, Waker},
    };
    let f = peer("wait");
    f.register();
    let job = f.store.begin(&f.select()).unwrap();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .max_blocking_threads(1)
        .build()
        .unwrap();
    runtime.block_on(async {
        let mut revoked = std::pin::pin!(job.revoked());
        assert!(revoked
            .as_mut()
            .poll(&mut Context::from_waker(Waker::noop()))
            .is_pending());
        // A barrier on the same single worker ensures the first read is done.
        // Leave its result unpolled, as when a synchronous plugin save runs.
        tokio::task::spawn_blocking(|| ()).await.unwrap();
        let lock = fs::File::options()
            .read(true)
            .write(true)
            .open(f.store.root.join("registry.lock"))
            .unwrap();
        FileExt::try_lock_exclusive(&lock).expect("pending read held the registry lock");
    });
    job.finish(Cleanup::Confirmed).unwrap();
}

// The current-thread test and its spawned owner share this single-use gate.
#[cfg(any(unix, windows))]
type CheckGate = (
    tokio::sync::oneshot::Sender<()>,
    tokio::sync::oneshot::Receiver<()>,
);

#[cfg(any(unix, windows))]
thread_local! {
    static AFTER_CHECK: std::cell::Cell<Option<CheckGate>> = const { std::cell::Cell::new(None) };
    pub(in crate::sandbox::community) static EXIT_BEFORE_ERROR: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[cfg(any(unix, windows))]
pub(in crate::sandbox::community) async fn pause_after_check() {
    if let Some((arrived, resume)) = AFTER_CHECK.take() {
        arrived.send(()).unwrap();
        resume.await.unwrap();
    }
}

#[cfg(any(unix, windows))]
#[tokio::test]
async fn revoke_before_consuming_the_ready_check_prevents_execution() {
    use tokio::sync::oneshot;
    for (cancel_before_send, exit_first) in [(false, false), (true, false), (false, true)] {
        EXIT_BEFORE_ERROR.set(exit_first);
        let f = peer("wait");
        f.register();
        let (arrive, reached) = oneshot::channel();
        let (resume, resumed) = oneshot::channel();
        AFTER_CHECK.set(Some((arrive, resumed)));
        let ticket = f.select();
        let cancel = CancellationToken::new();
        let execution = f.store.execute(
            &ticket,
            request(&f),
            cancel.clone(),
            CancellationToken::new(),
        );
        let interrupt = async {
            timeout(Duration::from_secs(5), reached)
                .await
                .unwrap()
                .unwrap();
            assert!(!f._temp.path().join("request").exists());
            if cancel_before_send {
                cancel.cancel();
            } else {
                f.store.revoke("demo").unwrap();
            }
            resume.send(()).unwrap();
        };
        let (result, ()) = tokio::join!(execution, interrupt);
        assert!(
            !f._temp.path().join("request").exists(),
            "execution after withdrawal"
        );
        if cancel_before_send {
            assert!(matches!(result, Err(CommunityError::Cancelled)));
        } else {
            assert!(
                matches!(result, Err(CommunityError::Unavailable)),
                "{result:?}"
            );
        }
        assert!(!EXIT_BEFORE_ERROR.take());
        reaped(&f, false);
    }
}

#[cfg(any(unix, windows))]
#[tokio::test]
async fn large_execute_continues_after_the_exact_written_prefix() {
    use base64::{engine::general_purpose::STANDARD, Engine};
    let f = peer("ok");
    f.register();
    let mut req = request(&f);
    let bytes = vec![0x5a; 512 * 1024];
    let expected = STANDARD.encode(&bytes);
    req.command.stdin = Some(bytes);
    run(&f, req).await.unwrap();
    let CoreFrame::Execute(sent) =
        serde_json::from_slice(&fs::read(f._temp.path().join("request")).unwrap()).unwrap()
    else {
        panic!("expected one complete execution")
    };
    assert_eq!(sent.stdin_base64.as_deref(), Some(expected.as_str()));
    reaped(&f, false);
}

#[cfg(any(unix, windows))]
#[tokio::test]
async fn pending_execute_suffix_releases_the_registry_and_retains_uncertain_cleanup() {
    use fs2::FileExt;
    for drop_caller in [false, true] {
        let f = peer("pause-after-prefix");
        f.register();
        let mut req = request(&f);
        req.command.stdin = Some(vec![0; 512 * 1024]);
        let ticket = f.select();
        let store = f.store.clone();
        let call = tokio::spawn(async move {
            store
                .execute(
                    &ticket,
                    req,
                    CancellationToken::new(),
                    CancellationToken::new(),
                )
                .await
        });
        wait_for(&f, || f._temp.path().join("prefix").exists()).await;
        let lock = fs::File::options()
            .read(true)
            .write(true)
            .open(f.store.root.join("registry.lock"))
            .unwrap();
        timeout(Duration::from_secs(1), async {
            loop {
                match FileExt::try_lock_exclusive(&lock) {
                    Ok(()) => break,
                    Err(error)
                        if error.raw_os_error() == fs2::lock_contended_error().raw_os_error() =>
                    {
                        sleep(Duration::from_millis(10)).await
                    }
                    Err(error) => panic!("{error}"),
                }
            }
        })
        .await
        .expect("registry held during blocked suffix");
        FileExt::unlock(&lock).unwrap();
        if drop_caller {
            call.abort();
            assert!(call.await.unwrap_err().is_cancelled());
        } else {
            f.store.revoke("demo").unwrap();
            assert!(matches!(
                timeout(Duration::from_secs(3), call)
                    .await
                    .unwrap()
                    .unwrap(),
                Err(CommunityError::Unavailable)
            ));
        }
        wait_for(&f, || f.store.status().unwrap().running.is_empty()).await;
        reaped(&f, true);
    }
}

mod workspace_dispatch;
