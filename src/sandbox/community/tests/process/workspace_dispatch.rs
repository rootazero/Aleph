use super::*;
use crate::builtin_tools::{code_exec::CodeExecOutput, BashExecTool, CodeExecTool};
use crate::sandbox::{
    context::{with_exec_workspace, SESSION_ID},
    exec_approval::{
        gate::{ApprovalGate, ApprovalOutcome, ApprovalRequester},
        ApprovalAction, ApprovalResponse,
    },
    provider::SandboxProvider,
    shell_lifecycle::ShellLifecycle,
    workspace::{session_workspace_dir, WorkspaceSandbox},
    ExecutionPolicy, OsSandboxDriverTrait, Sandbox, SandboxHooks, SandboxOutput,
};
use crate::tools::AlephTool;
use serde_json::json;
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};

#[derive(Default)]
struct Native(AtomicUsize);

#[async_trait::async_trait]
impl OsSandboxDriverTrait for Native {
    fn platform(&self) -> &'static str {
        "test"
    }
    fn is_supported(&self) -> bool {
        true
    }
    async fn run(
        &self,
        _: &str,
        _: &[String],
        env: &std::collections::HashMap<String, String>,
        _: Option<&[u8]>,
        _: &Path,
        _: &ExecutionPolicy,
        _: Duration,
        _: usize,
        _: Option<&ShellLifecycle>,
    ) -> Result<SandboxOutput, SandboxError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        assert!(env.contains_key("ALEPH_SESSION_ID"));
        assert!(env.contains_key("ALEPH_SANDBOX"));
        Ok(SandboxOutput {
            exit_code: Some(0),
            stdout: b"native".to_vec(),
            ..Default::default()
        })
    }
}

fn host(
    f: &Fixture,
    native: Arc<Native>,
    provider: Option<Arc<SandboxProvider>>,
    gate: Option<Arc<dyn ApprovalRequester>>,
) -> Arc<dyn Sandbox> {
    let ws = WorkspaceSandbox::new(
        f._temp.path().join("sessions"),
        native,
        Arc::new(ApprovalGate::new(gate)),
        SandboxHooks::new(),
    )
    .with_registry(f.store.clone());
    Arc::new(match provider {
        Some(provider) => ws.with_community(SandboxConfig::default(), provider),
        None => ws,
    })
}

async fn bash(f: &Fixture, sandbox: Arc<dyn Sandbox>, args: serde_json::Value) -> CodeExecOutput {
    SESSION_ID
        .scope(
            request(f).command.session_id,
            with_exec_workspace(
                Some(f.workspace.clone()),
                BashExecTool::new()
                    .with_sandbox(sandbox)
                    .call(serde_json::from_value(args).unwrap()),
            ),
        )
        .await
        .unwrap()
}

fn server(f: &Fixture, native: Arc<Native>) -> Arc<dyn Sandbox> {
    host(
        f,
        native,
        Some(SandboxProvider::new(Default::default())),
        None,
    )
}

#[tokio::test]
async fn foreground_tools_preserve_native_defaults_and_project_only_the_selected_subdirectory() {
    let f = peer("ok");
    let native = Arc::new(Native::default());
    let sandbox = server(&f, native.clone());
    let result = bash(&f, sandbox.clone(), json!({"cmd":"echo sample"})).await;
    assert_eq!(result.stdout, "native");
    assert!(!f.store.root.exists());
    f.register();
    f.select();
    fs::create_dir(f.workspace.join("sub")).unwrap();
    let result = bash(
        &f,
        sandbox.clone(),
        json!({"cmd":"echo sample","working_dir":"sub"}),
    )
    .await;
    assert!(result.success, "{result:?}");
    let CoreFrame::Execute(sent) =
        serde_json::from_slice(&fs::read(f._temp.path().join("request")).unwrap()).unwrap()
    else {
        panic!()
    };
    assert_eq!(sent.mode, Mode::Bash);
    assert_eq!(sent.cwd, "sub");
    assert_eq!(sent.filesystem.read, ["sub"]);
    assert_eq!(sent.filesystem.write, ["sub"]);
    assert!(sent
        .filesystem
        .protected_write_paths
        .contains(&"sub/.git".to_string()));
    assert!(sent.env.is_empty());
    let note = result.advisory.unwrap();
    assert!(
        note.contains("third-party") && note.contains("demo") && note.contains(&sent.execution_id),
        "{note}"
    );
    let code = CodeExecTool::new().with_sandbox(sandbox);
    let schema = serde_json::to_value(schemars::schema_for!(
        crate::builtin_tools::code_exec::Language
    ))
    .unwrap();
    assert!(schema.to_string().contains("\"java_script\""));
    for spelling in ["javascript", "java_script"] {
        let args: crate::builtin_tools::code_exec::CodeExecArgs =
            serde_json::from_value(json!({"language":spelling,"code":"1+1"})).unwrap();
        assert_eq!(
            serde_json::to_value(&args).unwrap()["language"],
            "java_script"
        );
        let result = SESSION_ID
            .scope(
                request(&f).command.session_id,
                with_exec_workspace(Some(f.workspace.clone()), code.call(args)),
            )
            .await
            .unwrap();
        assert!(result.success, "{result:?}");
        assert_eq!(result.language, "javascript");
        let CoreFrame::Execute(sent) =
            serde_json::from_slice(&fs::read(f._temp.path().join("request")).unwrap()).unwrap()
        else {
            panic!()
        };
        assert_eq!(sent.mode, Mode::CodeExec);
        assert_eq!(sent.program, "node");
        assert!(sent.env.is_empty());
        assert!(result.advisory.unwrap().contains(&sent.execution_id));
    }
    assert_eq!(native.0.load(Ordering::SeqCst), 1);
    reaped(&f, false);
}

#[tokio::test]
async fn unavailable_disabled_unwired_and_unqualified_commands_never_fall_back() {
    let f = peer("ok");
    f.register();
    f.select();
    let native = Arc::new(Native::default());
    let sandbox = server(&f, native.clone());
    let cmd = request(&f).command;
    with_exec_workspace(Some(f.workspace.clone()), async {
        assert!(matches!(
            sandbox.execute(cmd.clone()).await,
            Err(SandboxError::UnsupportedPolicy { .. })
        ));
        assert!(matches!(
            sandbox
                .execute_controlled(cmd.clone(), &ShellLifecycle::default())
                .await,
            Err(SandboxError::UnsupportedPolicy { .. })
        ));
        assert!(matches!(
            sandbox.spawn_managed(cmd.clone()).await,
            Err(SandboxError::UnsupportedPolicy { .. })
        ));
        let git = crate::sandbox::ShellWorkspace::pin(&f.workspace).unwrap();
        assert!(matches!(
            sandbox
                .prepare_git(&git, cmd.session_id.clone(), Duration::from_secs(1))
                .await,
            Err(SandboxError::UnsupportedPolicy { .. })
        ));
    })
    .await;
    for provider in [
        None,
        Some(SandboxProvider::new(SandboxConfig {
            enabled: false,
            ..Default::default()
        })),
    ] {
        let result = bash(
            &f,
            host(&f, native.clone(), provider, None),
            json!({"cmd":"echo sample"}),
        )
        .await;
        assert!(!result.success, "{result:?}");
    }
    for args in [
        json!({"cmd":"echo sample","background":true}),
        json!({"cmd":"echo sample","yield_ms":2}),
        json!({"cmd":"echo sample","extra_writable_paths":[f.package]}),
    ] {
        let result = bash(&f, sandbox.clone(), args).await;
        assert!(
            !result.success
                && result
                    .advisory
                    .as_deref()
                    .is_some_and(|s| s.contains("sandbox.unsupported_policy")),
            "{result:?}"
        );
    }
    f.store.revoke("demo").unwrap();
    let result = bash(&f, sandbox, json!({"cmd":"echo sample"})).await;
    assert!(
        !result.success
            && result
                .advisory
                .unwrap()
                .contains("sandbox.backend_unavailable")
    );
    assert_eq!(native.0.load(Ordering::SeqCst), 0);
    assert!(!f._temp.path().join("pid").exists());
}

#[tokio::test]
async fn implicit_session_root_cannot_inherit_a_selected_workspace() {
    let mut f = peer("ok");
    f.register();
    let session = request(&f).command.session_id;
    f.workspace = session_workspace_dir(&f._temp.path().join("sessions"), &session);
    fs::create_dir_all(&f.workspace).unwrap();
    f.select();
    let native = Arc::new(Native::default());
    let tool = BashExecTool::new().with_sandbox(server(&f, native.clone()));
    let result = SESSION_ID
        .scope(
            session,
            tool.call(serde_json::from_value(json!({"cmd":"echo sample"})).unwrap()),
        )
        .await
        .unwrap();
    assert!(!result.success);
    assert_eq!(native.0.load(Ordering::SeqCst), 0);
    assert!(!f._temp.path().join("pid").exists());
}

#[derive(Default)]
struct Parked {
    requested: tokio::sync::Notify,
    resume: tokio::sync::Notify,
}
#[async_trait::async_trait]
impl ApprovalRequester for Parked {
    async fn request_approval(&self, _: &ApprovalAction) -> ApprovalResponse {
        self.requested.notify_one();
        self.resume.notified().await;
        ApprovalOutcome::Approved.into()
    }
}

#[tokio::test]
async fn approval_cannot_cross_initial_selection_or_reauthorization() {
    let f = peer("ok");
    f.register();
    let native = Arc::new(Native::default());
    let gate = Arc::new(Parked::default());
    let sandbox = host(
        &f,
        native.clone(),
        Some(SandboxProvider::new(Default::default())),
        Some(gate.clone()),
    );
    for _ in 0..2 {
        let attempt = bash(
            &f,
            sandbox.clone(),
            json!({"cmd":"echo sample","allow_network":true}),
        );
        let (out, ()) = timeout(Duration::from_secs(8), async {
            tokio::join!(attempt, async {
                gate.requested.notified().await;
                f.select();
                gate.resume.notify_one();
            })
        })
        .await
        .unwrap();
        assert!(!out.success, "{out:?}");
    }
    assert_eq!(native.0.load(Ordering::SeqCst), 0);
    assert!(!f._temp.path().join("pid").exists());
}

#[tokio::test]
async fn rejection_revocation_and_shutdown_return_third_party_diagnostics() {
    for case in ["reject", "revoke", "shutdown"] {
        let f = peer(if case == "reject" { case } else { "wait" });
        f.register();
        f.select();
        let native = Arc::new(Native::default());
        let provider = SandboxProvider::new(Default::default());
        let sandbox = host(&f, native.clone(), Some(provider.clone()), None);
        let (out, ()) = tokio::join!(bash(&f, sandbox, json!({"cmd":"echo sample"})), async {
            if case != "reject" {
                wait_for(&f, || f._temp.path().join("request").exists()).await;
                if case == "shutdown" {
                    provider.seal_admission();
                } else {
                    f.store.revoke("demo").unwrap();
                }
            }
        });
        assert!(
            !out.success
                && out
                    .advisory
                    .as_deref()
                    .is_some_and(|s| s.contains("third-party")),
            "{out:?}"
        );
        if case != "reject" {
            assert!(f._temp.path().join("cancelled").exists());
        }
        assert_eq!(native.0.load(Ordering::SeqCst), 0);
        reaped(&f, false);
    }
}

#[tokio::test]
async fn foreground_drop_cancels_and_reaps_the_adapter() {
    let f = peer("wait");
    f.register();
    f.select();
    let native = Arc::new(Native::default());
    let mut call = Box::pin(bash(
        &f,
        server(&f, native.clone()),
        json!({"cmd":"echo sample"}),
    ));
    tokio::select! {
        out = &mut call => panic!("unexpected early completion: {out:?}"),
        _ = wait_for(&f, || f._temp.path().join("request").exists()) => {}
    }
    drop(call);
    wait_for(&f, || {
        f._temp.path().join("cancelled").exists() && f.store.status().unwrap().running.is_empty()
    })
    .await;
    assert_eq!(native.0.load(Ordering::SeqCst), 0);
    reaped(&f, false);
}

#[tokio::test]
async fn pending_approval_ends_when_provider_is_reconfigured() {
    let f = peer("ok");
    f.register();
    f.select();
    let native = Arc::new(Native::default());
    let gate = Arc::new(Parked::default());
    let provider = SandboxProvider::new(Default::default());
    let sandbox = host(
        &f,
        native.clone(),
        Some(provider.clone()),
        Some(gate.clone()),
    );
    let (out, ()) = timeout(Duration::from_secs(8), async {
        tokio::join!(
            bash(
                &f,
                sandbox.clone(),
                json!({"cmd":"echo sample","allow_network":true})
            ),
            async {
                gate.requested.notified().await;
                provider.apply_selection(false, None).await.unwrap();
            }
        )
    })
    .await
    .unwrap();
    assert!(!out.success && out.stderr.contains("disabled"), "{out:?}");
    assert!(!f._temp.path().join("pid").exists());
    provider.apply_selection(true, None).await.unwrap();
    let out = bash(&f, sandbox, json!({"cmd":"echo sample"})).await;
    assert!(out.success, "{out:?}");
    assert_eq!(native.0.load(Ordering::SeqCst), 0);
    reaped(&f, false);
}

#[tokio::test]
async fn ambiguous_and_unverified_roots_and_retired_ingress_fail_closed() {
    use crate::sandbox::context::{
        with_exec_workspace_binding, ExecWorkspace, ShellSubmission, SHELL_SUBMISSION,
    };
    struct Retired;
    impl ShellSubmission for Retired {
        fn submit(&self, _: Box<dyn FnOnce() + '_>) {}
    }
    let f = peer("ok");
    f.register();
    f.select();
    let native = Arc::new(Native::default());
    let sandbox = server(&f, native.clone());
    let nested = f.workspace.join("nested");
    fs::create_dir_all(&nested).unwrap();
    for workspace in [
        ExecWorkspace::Directory(nested),
        ExecWorkspace::UnverifiedDirectory(f.workspace.clone()),
    ] {
        let tool = BashExecTool::new().with_sandbox(sandbox.clone());
        let out = SESSION_ID
            .scope(
                request(&f).command.session_id,
                with_exec_workspace_binding(
                    Some(workspace),
                    tool.call(serde_json::from_value(json!({"cmd":"echo sample"})).unwrap()),
                ),
            )
            .await
            .unwrap();
        assert!(!out.success, "{out:?}");
    }
    let out = SHELL_SUBMISSION
        .scope(
            Some(Arc::new(Retired)),
            bash(&f, sandbox, json!({"cmd":"echo sample"})),
        )
        .await;
    assert!(!out.success, "{out:?}");
    assert!(!f._temp.path().join("pid").exists());
    assert!(f.store.status().unwrap().running.is_empty());
    assert_eq!(native.0.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn selected_foreground_still_runs_command_hooks_before_launch() {
    use crate::sandbox::hooks::{SandboxBeforeHook, SandboxHookContext, SandboxHookResult};
    struct Deny;
    #[async_trait::async_trait]
    impl SandboxBeforeHook for Deny {
        async fn before(&self, ctx: SandboxHookContext<'_>) -> SandboxHookResult {
            assert_eq!(ctx.command.tool_name, "bash");
            assert!(ctx.command.env.is_empty());
            SandboxHookResult::Deny {
                reason: "blocked by tool policy".into(),
            }
        }
    }
    let f = peer("ok");
    f.register();
    f.select();
    let native = Arc::new(Native::default());
    let sandbox = WorkspaceSandbox::new(
        f._temp.path().join("sessions"),
        native.clone(),
        Arc::new(ApprovalGate::new(None)),
        SandboxHooks::new().with_before(Arc::new(Deny)),
    )
    .with_registry(f.store.clone())
    .with_community(
        SandboxConfig::default(),
        SandboxProvider::new(Default::default()),
    );
    let out = bash(&f, Arc::new(sandbox), json!({"cmd":"echo sample"})).await;
    assert!(
        !out.success && out.stderr.contains("blocked by tool policy"),
        "{out:?}"
    );
    assert!(!f._temp.path().join("pid").exists());
    assert_eq!(native.0.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn disabled_provider_does_not_initialize_an_absent_registry() {
    let f = peer("ok");
    let cfg = SandboxConfig {
        enabled: false,
        ..Default::default()
    };
    let provider = SandboxProvider::new(cfg.clone());
    let sandbox = WorkspaceSandbox::new(
        f._temp.path().join("sessions"),
        provider.clone(),
        Arc::new(ApprovalGate::new(None)),
        SandboxHooks::new(),
    )
    .with_registry(f.store.clone())
    .with_community(cfg, provider);
    let out = bash(&f, Arc::new(sandbox), json!({"cmd":"echo sample"})).await;
    assert!(!out.success, "{out:?}");
    assert!(!f.store.root.exists());
    assert!(!f._temp.path().join("pid").exists());
}

#[tokio::test]
async fn outer_native_approval_cannot_follow_a_switch_into_an_owned_tool_task() {
    use crate::sandbox::workspace::ApprovalRoute;
    let f = peer("ok");
    f.register();
    let native = Arc::new(Native::default());
    let provider = SandboxProvider::new(Default::default());
    let sandbox = host(&f, native.clone(), Some(provider.clone()), None);
    let route = outer_approval(&f, provider).await;
    f.select();
    let (out, f) = route
        .scope(async {
            tokio::spawn(ApprovalRoute::carry(CancellationToken::new(), async move {
                let out = bash(&f, sandbox, json!({"cmd":"echo sample"})).await;
                (out, f)
            }))
            .await
            .unwrap()
        })
        .await;
    assert!(
        !out.success
            && out
                .advisory
                .unwrap()
                .contains("sandbox.backend_unavailable")
    );
    assert!(!f._temp.path().join("pid").exists());
    assert_eq!(native.0.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn panel_queue_revocation_or_directory_replacement_prevents_adapter_launch() {
    use crate::sandbox::context::{ShellSubmission, SHELL_SUBMISSION};
    use tokio::sync::{Mutex, Notify};
    #[derive(Default)]
    struct Panel {
        queue: Arc<Mutex<()>>,
        queued: Notify,
        submissions: AtomicUsize,
    }
    impl ShellSubmission for Panel {
        fn submit(&self, send: Box<dyn FnOnce() + '_>) {
            self.submissions.fetch_add(1, Ordering::SeqCst);
            send();
        }
        fn panel_shell_queue(&self) -> Option<&Arc<Mutex<()>>> {
            self.queued.notify_one();
            Some(&self.queue)
        }
    }
    for revoke in [true, false] {
        let f = peer("ok");
        f.register();
        f.select();
        let sub = f.workspace.join("sub");
        fs::create_dir(&sub).unwrap();
        let panel = Arc::new(Panel::default());
        let hold = panel.queue.lock().await;
        let native = Arc::new(Native::default());
        let call = SHELL_SUBMISSION.scope(
            Some(panel.clone()),
            bash(
                &f,
                server(&f, native.clone()),
                json!({"cmd":"echo sample","working_dir":"sub"}),
            ),
        );
        let (out, ()) = timeout(Duration::from_secs(10), async {
            tokio::join!(call, async {
                panel.queued.notified().await;
                sleep(Duration::from_millis(25)).await;
                if revoke {
                    f.store.revoke("demo").unwrap();
                } else {
                    fs::rename(&sub, f.workspace.join("old")).unwrap();
                    fs::create_dir(&sub).unwrap();
                }
                drop(hold);
            })
        })
        .await
        .unwrap();
        assert!(!out.success, "{out:?}");
        assert!(!f._temp.path().join("pid").exists());
        assert_eq!(panel.submissions.load(Ordering::SeqCst), 0);
        assert_eq!(native.0.load(Ordering::SeqCst), 0);
        assert!(f.store.status().unwrap().running.is_empty());
    }
}

async fn outer_approval(
    f: &Fixture,
    provider: Arc<SandboxProvider>,
) -> crate::sandbox::workspace::ApprovalRoute {
    use crate::capability::{ownership::OwnershipTree, zahir_facade::ZahirFacade};
    use crate::sandbox::workspace::ApprovalRoute;
    let facade = ZahirFacade::new(
        crate::tools::ToolHandlerRegistry::new(),
        Arc::new(OwnershipTree::new()),
    );
    facade.mount_sandbox(provider);
    with_exec_workspace(Some(f.workspace.clone()), async {
        ApprovalRoute::capture(CancellationToken::new(), Some(&f.store), || {
            facade.sandbox_owner()
        })
        .unwrap()
    })
    .await
}

#[tokio::test]
async fn outer_approval_requires_unchanged_grant_and_provider_generation() {
    use crate::sandbox::workspace::ApprovalRoute;
    for change in [
        "unchanged",
        "reauthorize",
        "disable-enable",
        "revision",
        "owner",
    ] {
        let f = peer("ok");
        f.register();
        f.select();
        let native = Arc::new(Native::default());
        let provider = SandboxProvider::new(Default::default());
        let route = outer_approval(&f, provider.clone()).await;
        let executing = match change {
            "reauthorize" => {
                f.select();
                provider.clone()
            }
            "disable-enable" => {
                provider.apply_selection(false, None).await.unwrap();
                provider.apply_selection(true, None).await.unwrap();
                provider.clone()
            }
            "revision" => {
                provider
                    .apply_selection(true, Some("revision-2"))
                    .await
                    .unwrap();
                provider.clone()
            }
            "owner" => SandboxProvider::new(Default::default()),
            _ => provider.clone(),
        };
        assert!(executing.community_admission().is_ok());
        let sandbox = host(&f, native.clone(), Some(executing), None);
        let (out, f) = route
            .scope(async {
                tokio::spawn(ApprovalRoute::carry(CancellationToken::new(), async move {
                    let out = bash(&f, sandbox, json!({"cmd":"echo sample"})).await;
                    (out, f)
                }))
                .await
                .unwrap()
            })
            .await;
        assert_eq!(out.success, change == "unchanged", "{change}: {out:?}");
        assert_eq!(native.0.load(Ordering::SeqCst), 0);
        if change == "unchanged" {
            reaped(&f, false);
        } else {
            assert!(!f._temp.path().join("pid").exists(), "{change}");
        }
    }
}

mod catalog;

#[tokio::test]
async fn native_admission_requires_confirmed_absence_even_with_relative_home() {
    use crate::sandbox::workspace::ApprovalRoute;
    let f = Fixture::new();
    for relative in [false, true] {
        let home = f
            ._temp
            .path()
            .join(if relative { "relative" } else { "absolute" });
        let configured = if relative {
            home.strip_prefix(env!("CARGO_MANIFEST_DIR")).unwrap()
        } else {
            home.as_path()
        };
        let _guard = crate::utils::paths::AlephHomeEnvGuard::acquire_and_set(configured);
        assert_eq!(CommunityRegistry::open().is_err(), relative);
        if relative {
            assert!(CommunityRegistry::for_routing().unwrap().lock().is_err());
        }
        let native = Arc::new(Native::default());
        let sandbox = WorkspaceSandbox::new(
            f._temp.path().join("sessions"),
            native.clone(),
            Arc::new(ApprovalGate::new(None)),
            SandboxHooks::new(),
        );
        let root = home.join("data/community-sandbox");
        with_exec_workspace(Some(f.workspace.clone()), async {
            let native_command = || {
                crate::sandbox::ForegroundCommand {
                    command: request(&f).command,
                    mode: Mode::Bash,
                    pass_env: &[],
                }
                .into_native()
            };
            // An undiscoverable root must never be treated as absent. This was
            // also the old routing input for a relative ALEPH_HOME.
            assert!(ApprovalRoute::capture(CancellationToken::new(), None, || None).is_err());
            let capture = || {
                ApprovalRoute::capture(
                    CancellationToken::new(),
                    CommunityRegistry::for_routing().as_ref(),
                    || None,
                )
            };
            let route = capture().unwrap();
            route
                .scope(async { sandbox.check_native_mode("background").unwrap() })
                .await;
            sandbox.execute(native_command()).await.unwrap();
            assert!(!root.exists());
            fs::create_dir_all(&root).unwrap();
            let route = capture().unwrap();
            fs::write(root.join("registry.json"), "{").unwrap();
            assert!(capture().is_err());
            assert!(route
                .scope(sandbox.execute(native_command()))
                .await
                .is_err());
            assert!(sandbox.check_native_mode("background").is_err());
            assert!(sandbox.execute(native_command()).await.is_err());
            if relative {
                fs::write(root.join("registry.json"), r#"{"bindings":[]}"#).unwrap();
                assert!(capture().is_err());
                assert!(sandbox.check_native_mode("background").is_err());
            }
        })
        .await;
        assert_eq!(native.0.load(Ordering::SeqCst), 1);
    }
}

#[tokio::test]
async fn human_confirmation_and_elevation_pause_only_the_execution_clock() {
    use crate::sandbox::hooks::{SandboxBeforeHook, SandboxHookContext, SandboxHookResult};
    async fn delay(seconds: u64) {
        // Timing out during advance drops the hook before it resumes.
        struct Resume;
        impl Drop for Resume {
            fn drop(&mut self) {
                tokio::time::resume();
            }
        }
        tokio::time::pause();
        let _resume = Resume;
        tokio::time::advance(Duration::from_secs(seconds)).await;
    }
    struct Confirm;
    #[async_trait::async_trait]
    impl SandboxBeforeHook for Confirm {
        async fn before(&self, _: SandboxHookContext<'_>) -> SandboxHookResult {
            delay(2).await;
            SandboxHookResult::Confirm {
                reason: "confirm".into(),
            }
        }
    }
    #[derive(Default)]
    struct Delayed(AtomicUsize);
    #[async_trait::async_trait]
    impl ApprovalRequester for Delayed {
        async fn request_approval(&self, _: &ApprovalAction) -> ApprovalResponse {
            self.0.fetch_add(1, Ordering::SeqCst);
            delay(20).await;
            ApprovalOutcome::Approved.into()
        }
    }
    let f = peer("ok");
    f.register();
    f.select();
    let gate = Arc::new(Delayed::default());
    let sandbox = WorkspaceSandbox::new(
        f._temp.path().join("sessions"),
        Arc::new(Native::default()),
        Arc::new(ApprovalGate::new(Some(gate.clone()))),
        SandboxHooks::new().with_before(Arc::new(Confirm)),
    )
    .with_registry(f.store.clone())
    .with_community(
        SandboxConfig::default(),
        SandboxProvider::new(Default::default()),
    );
    let execute = |seconds| {
        let mut command = request(&f).command;
        command.timeout = Some(Duration::from_secs(seconds));
        command.capabilities.network = NetworkPolicy::AllowAll;
        with_exec_workspace(
            Some(f.workspace.clone()),
            sandbox.execute_foreground(crate::sandbox::ForegroundCommand {
                command,
                mode: Mode::Bash,
                pass_env: &[],
            }),
        )
    };
    let error = execute(1).await.output.unwrap_err();
    assert!(
        matches!(error, SandboxError::Timeout { elapsed_ms, .. } if elapsed_ms >= 2_000),
        "{error:?}"
    );
    assert_eq!(gate.0.load(Ordering::SeqCst), 0);
    assert!(!f._temp.path().join("pid").exists());
    let output = execute(10).await.output.unwrap();
    assert_eq!(gate.0.load(Ordering::SeqCst), 2);
    assert!((2_000..10_000).contains(&output.duration_ms), "{output:?}");
    let CoreFrame::Execute(sent) =
        serde_json::from_slice(&fs::read(f._temp.path().join("request")).unwrap()).unwrap()
    else {
        panic!()
    };
    assert!(sent.remaining_ms.get() <= 8_000);
}
