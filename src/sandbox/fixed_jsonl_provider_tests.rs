use std::os::unix::ffi::OsStrExt;
use std::sync::Arc;

use super::shell_input::{JSONL_ARGS, JSONL_PROGRAM};
use super::{provider::SandboxProvider, shell_lifecycle::ShellLifecycle};
use crate::gateway::router::SessionKey;
use crate::sandbox::build_sandbox;
use crate::sandbox::context::{with_exec_workspace, LIVE_TAIL, SESSION_ID};
use crate::sandbox::exec_approval::gate::ApprovalGate;
use crate::sandbox::shell_input::{
    JsonlFrame, ShellEffectDenied, ShellEffectResult, ShellInputAction, ShellPipeAttempt,
};
use crate::sandbox::shell_workspace::ShellWorkspace;
use crate::sandbox::{LiveTail, SandboxCapabilities, SandboxCommand, SandboxConfig, SandboxError};
use std::{fs, path::Path, time::Duration};
use tokio::time::Instant;

#[tokio::test]
#[ignore = "requires a delegated Linux supervisor subgroup and an installed verified Sandbox provider"]
async fn fixed_jsonl_real_workspace_process() {
    let root = tempfile::tempdir().unwrap();
    let workspace = root.path().join("workspace");
    fs::create_dir(&workspace).unwrap();
    let witness = ShellWorkspace::pin(&workspace).unwrap();
    let mut config = SandboxConfig {
        enabled: true,
        workspace_root: root.path().join("sessions"),
        ..Default::default()
    };
    config.linux.cpu_quota_percent = Some(50);
    config.linux.max_pids = Some(16);
    let provider = SandboxProvider::new(config.clone());
    let sandbox = build_sandbox(
        &config,
        provider.clone(),
        Arc::new(ApprovalGate::new(None)),
        Default::default(),
        &crate::config::types::ShellSecurityConfig::default(),
    );
    let supervisor = fs::read_to_string("/proc/self/cgroup").unwrap();
    let supervisor =
        aleph_sandbox_provider_ipc::linux_preflight::parse_proc_self_cgroup_path(&supervisor)
            .unwrap();
    let delegated_root =
        Path::new("/sys/fs/cgroup").join(supervisor.strip_prefix("/").unwrap().parent().unwrap());

    for finish in ["eof", "stop", "timeout", "shutdown"] {
        let session = SessionKey::main("fixed-jsonl-proof");
        let launch = SandboxCommand {
            session_id: session.clone(),
            tool_name: "bash".into(),
            program: JSONL_PROGRAM.into(),
            args: JSONL_ARGS.into_iter().map(str::to_owned).collect(),
            env: Default::default(),
            stdin: None,
            cwd: Some(witness.path().to_path_buf()),
            capabilities: SandboxCapabilities {
                max_memory_mb: Some(256),
                ..Default::default()
            },
            timeout: Some(Duration::from_secs(10)),
        };
        let expired_control = ShellLifecycle::default();
        let expired = with_exec_workspace(
            Some(workspace.clone()),
            sandbox.execute_fixed_jsonl(launch.clone(), &witness, &expired_control, Instant::now()),
        )
        .await;
        assert!(
            matches!(expired, Err(SandboxError::ExecutionFailed(message)) if message == "fixed JSONL startup deadline elapsed")
        );
        assert!(expired_control.input_snapshot().is_err());

        let job = Arc::new(ShellLifecycle::default());
        let live = Arc::new(LiveTail::new());
        let mut run = Box::pin(SESSION_ID.scope(
            session,
            LIVE_TAIL.scope(
                live.clone(),
                with_exec_workspace(
                    Some(workspace.clone()),
                    sandbox.execute_fixed_jsonl(
                        launch,
                        &witness,
                        &job,
                        Instant::now()
                            + if finish == "timeout" {
                                Duration::from_secs(3)
                            } else {
                                Duration::from_secs(8)
                            },
                    ),
                ),
            ),
        ));
        let deadline = Instant::now() + Duration::from_secs(5);
        tokio::select! {
            result = &mut run => panic!("fixed consumer ended before attaching: {result:?}"),
            ready = tokio::time::timeout_at(deadline, async {
                while job.input_snapshot().is_err() {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            }) => ready.expect("fixed consumer never attached"),
        }
        let group = fs::read_dir(&delegated_root)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|path| {
                path.file_name()
                    .unwrap()
                    .as_bytes()
                    .starts_with(b"aleph-jsonl-")
            })
            .expect("the real consumer has a delegated job group");
        for (control, value) in [
            ("cpu.max", "50000 100000"),
            ("memory.max", "268435456"),
            ("memory.swap.max", "0"),
            ("pids.max", "16"),
        ] {
            assert_eq!(
                fs::read_to_string(group.join(control)).unwrap().trim(),
                value
            );
        }
        let processes = fs::read_to_string(group.join("cgroup.procs")).unwrap();
        let jq = processes
            .lines()
            .find_map(|pid| {
                let process = Path::new("/proc").join(pid);
                (fs::read_to_string(process.join("comm")).ok()?.trim() == "jq").then_some(process)
            })
            .expect("jq is a member before input delivery");
        assert!(
            processes.lines().count() > 1,
            "jq and its supervisor share the group"
        );
        let status = fs::read_to_string(jq.join("status")).unwrap();
        assert!(status
            .lines()
            .any(|line| line.starts_with("NoNewPrivs:") && line.ends_with('1')));
        assert!(status
            .lines()
            .any(|line| line.starts_with("CapEff:") && line.ends_with("0000000000000000")));
        assert!(status
            .lines()
            .any(|line| line.starts_with("Seccomp:") && line.ends_with('2')));
        let frame = JsonlFrame::from_record(&serde_json::json!([1, 2])).unwrap();
        let bytes = frame.bytes().len();
        let attempt = |prefix, action| {
            ShellPipeAttempt::new_for_test(job.clone(), prefix, deadline.into_std(), action)
        };
        assert_eq!(
            attempt(0, ShellInputAction::Write(frame)).consume(),
            Ok(ShellEffectResult::Written(bytes))
        );
        tokio::select! {
            result = &mut run => panic!("fixed consumer ended before EOF: {result:?}"),
            output = tokio::time::timeout_at(deadline, async {
                loop {
                    let output = live.snapshot().stdout;
                    if output.ends_with(b"\n") {
                        break output;
                    }
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            }) => assert_eq!(output.expect("no output before EOF"), b"{\"kind\":\"array\",\"count\":2}\n"),
        }
        let registry = crate::builtin_tools::process_registry::process_registry();
        let result = match finish {
            "shutdown" => {
                let crate::builtin_tools::process_registry::RegisterOutcome::Registered(id) =
                    registry.reserve_shell("native shutdown", None, job.clone())
                else {
                    panic!("native shutdown job must be in the production registry");
                };
                let (unconfirmed, ()) = tokio::join!(
                    crate::builtin_tools::bash_exec::shutdown_background_jobs(),
                    async {
                        let result = run.await;
                        assert!(matches!(result, Err(SandboxError::ExecutionFailed(_))));
                        let outcome = crate::builtin_tools::code_exec::sandbox_result_to_output(
                            result,
                            "bash".into(),
                            8,
                        );
                        assert!(!registry.complete(id, outcome));
                        assert!(matches!(
                            registry.poll(id, None),
                            crate::builtin_tools::process_registry::PollOutcome::Killed
                        ));
                    },
                );
                assert_eq!(unconfirmed, 0);
                None
            }
            _ => {
                match finish {
                    "stop" => {
                        job.request_cancel();
                        assert_eq!(
                            attempt(bytes, ShellInputAction::Close).consume(),
                            Err(ShellEffectDenied::Stale)
                        );
                    }
                    "eof" => assert_eq!(
                        attempt(bytes, ShellInputAction::Close).consume(),
                        Ok(ShellEffectResult::Closed)
                    ),
                    "timeout" => {}
                    _ => unreachable!(),
                }
                Some(
                    tokio::time::timeout(Duration::from_secs(6), run)
                        .await
                        .expect("native group did not settle"),
                )
            }
        };
        assert!(
            job.settled(),
            "strict teardown was not acknowledged: {result:?}"
        );
        assert!(!group.exists(), "{finish} left a populated group");
        assert!(!jq.exists(), "{finish} left the consumer alive");
        match finish {
            "eof" => assert_eq!(result.unwrap().unwrap().exit_code, Some(0)),
            "timeout" => assert!(matches!(result, Some(Err(SandboxError::Timeout { .. })))),
            _ => assert!(job.stopped(), "{finish}: {result:?}"),
        }
    }
    provider.close().await.unwrap();
}
