//! `SandboxHooks` — admission hooks for sandbox-backed tool execution.
//!
//! Before-hooks fire ahead of sandboxed execution, enabling per-tool
//! capability checks, rate limiting, and load-aware admission without
//! coupling to the Sandbox implementation.

use async_trait::async_trait;
use std::sync::Arc;

use crate::sandbox::command::SandboxCommand;

/// Result type for `SandboxHook` operations.
#[derive(Debug)]
pub enum SandboxHookResult {
    /// Allow execution to proceed.
    Allow,
    /// Continue other checks, then obtain approval for this execution.
    Confirm { reason: String },
    /// Veto execution with a reason message.
    Deny { reason: String },
}

/// Context passed to sandbox hooks.
///
/// Deliberately carries *only* the command. This type used to have a
/// `tool_name: &'a str` of its own, and both production call sites filled it
/// with `command.program` — so every hook that logged or bucketed on it was
/// reading the OS binary under a name that promised the tool. The lie was
/// invisible to the suite because every fixture passed a literal (`"bash_exec"`,
/// `"test_tool"`) that no producer ever sends. The identity now lives on
/// [`SandboxCommand::tool_name`], where the producer is forced to supply it,
/// and there is nowhere left for a second answer to sit.
#[derive(Debug)]
pub struct SandboxHookContext<'a> {
    /// The sandbox command that would be executed. Hooks that need the calling
    /// tool read `command.tool_name`; `command.program` is the OS binary.
    pub command: &'a SandboxCommand,
}

impl<'a> SandboxHookContext<'a> {
    #[must_use]
    pub const fn new(command: &'a SandboxCommand) -> Self {
        Self { command }
    }
}

/// Hook executed before sandboxed tool execution.
/// Returns an admission decision. Denials take precedence over confirmation.
#[async_trait]
pub trait SandboxBeforeHook: Send + Sync + 'static {
    /// Called before sandboxed execution proceeds.
    async fn before(&self, ctx: SandboxHookContext<'_>) -> SandboxHookResult;
}

/// Compose before-hooks for use in the sandbox execution path.
#[derive(Default)]
pub struct SandboxHooks {
    pub before: Vec<Arc<dyn SandboxBeforeHook>>,
}

impl SandboxHooks {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_before(mut self, hook: Arc<dyn SandboxBeforeHook>) -> Self {
        self.before.push(hook);
        self
    }

    /// Continue past confirmations so a later denial can still veto execution.
    pub async fn run_before(&self, ctx: &SandboxHookContext<'_>) -> SandboxHookResult {
        let mut reasons = Vec::new();
        for hook in &self.before {
            match hook.before(SandboxHookContext::new(ctx.command)).await {
                SandboxHookResult::Allow => {}
                SandboxHookResult::Confirm { reason } => reasons.push(reason),
                denied @ SandboxHookResult::Deny { .. } => return denied,
            }
        }
        if reasons.is_empty() {
            SandboxHookResult::Allow
        } else {
            SandboxHookResult::Confirm {
                reason: reasons.join(". "),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sandbox::capabilities::SandboxCapabilities;
    use crate::sandbox::command::SandboxCommand;

    struct TestBeforeHook(bool);
    #[async_trait]
    impl SandboxBeforeHook for TestBeforeHook {
        async fn before(&self, _: SandboxHookContext<'_>) -> SandboxHookResult {
            if self.0 {
                SandboxHookResult::Allow
            } else {
                SandboxHookResult::Deny {
                    reason: "test deny".to_string(),
                }
            }
        }
    }

    #[tokio::test]
    async fn test_before_hook_allows() {
        use crate::routing::session_key::SessionKey;
        let hooks = SandboxHooks::new().with_before(Arc::new(TestBeforeHook(true)));
        let cmd = SandboxCommand {
            session_id: SessionKey::ephemeral("test"),
            tool_name: "bash".into(),
            program: "echo".into(),
            args: vec!["hello".into()],
            env: std::collections::HashMap::new(),
            stdin: None,
            cwd: None,
            capabilities: SandboxCapabilities::default(),
            timeout: None,
        };
        let ctx = SandboxHookContext::new(&cmd);
        assert!(matches!(
            hooks.run_before(&ctx).await,
            SandboxHookResult::Allow
        ));
    }

    #[tokio::test]
    async fn test_before_hook_denies() {
        use crate::routing::session_key::SessionKey;
        let hooks = SandboxHooks::new().with_before(Arc::new(TestBeforeHook(false)));
        let cmd = SandboxCommand {
            session_id: SessionKey::ephemeral("test"),
            tool_name: "bash".into(),
            program: "echo".into(),
            args: vec!["hello".into()],
            env: std::collections::HashMap::new(),
            stdin: None,
            cwd: None,
            capabilities: SandboxCapabilities::default(),
            timeout: None,
        };
        let ctx = SandboxHookContext::new(&cmd);
        let result = hooks.run_before(&ctx).await;
        assert!(matches!(result, SandboxHookResult::Deny { .. }));
    }

    #[tokio::test]
    async fn test_before_hook_stops_at_first_deny() {
        use crate::routing::session_key::SessionKey;
        use std::sync::atomic::{AtomicBool, Ordering};

        let second_ran = Arc::new(AtomicBool::new(false));
        let second_ran_clone = second_ran.clone();

        struct SecondBeforeHook {
            flag: Arc<AtomicBool>,
        }
        #[async_trait]
        impl SandboxBeforeHook for SecondBeforeHook {
            async fn before(&self, _: SandboxHookContext<'_>) -> SandboxHookResult {
                self.flag.store(true, Ordering::SeqCst);
                SandboxHookResult::Allow
            }
        }

        let hooks = SandboxHooks::new()
            .with_before(Arc::new(TestBeforeHook(false))) // denies
            .with_before(Arc::new(SecondBeforeHook {
                flag: second_ran_clone,
            })); // would set flag if called

        let cmd = SandboxCommand {
            session_id: SessionKey::ephemeral("test"),
            tool_name: "bash".into(),
            program: "echo".into(),
            args: vec!["hello".into()],
            env: std::collections::HashMap::new(),
            stdin: None,
            cwd: None,
            capabilities: SandboxCapabilities::default(),
            timeout: None,
        };
        let ctx = SandboxHookContext::new(&cmd);
        let result = hooks.run_before(&ctx).await;
        assert!(matches!(result, SandboxHookResult::Deny { .. }));
        assert!(
            !second_ran.load(Ordering::SeqCst),
            "second hook should not have run after first hook denied"
        );
    }
}
