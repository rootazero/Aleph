//! System tool — app management, clipboard, notifications, system info.
//!
//! Delegates to `DesktopPlatform::system()` (`SystemCapability`).
//! When the capability is absent, all operations return a friendly message.

use crate::sync_primitives::Arc;

use async_trait::async_trait;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::approval::{ActionRequest, ActionType, ApprovalDecision, ApprovalPolicy};
use crate::error::Result;
use crate::tools::AlephTool;

/// System tool — gives the AI agent access to system-level operations.
#[derive(Clone)]
pub struct SystemTool {
    platform: Arc<dyn aleph_desktop::DesktopPlatform>,
    computer_use: Option<Arc<dyn aleph_desktop::DesktopPlatform>>,
    approval_policy: Option<Arc<dyn ApprovalPolicy>>,
    clipboard_enabled: bool,
}

impl SystemTool {
    pub fn new(platform: Arc<dyn aleph_desktop::DesktopPlatform>) -> Self {
        Self {
            platform,
            computer_use: None,
            approval_policy: None,
            clipboard_enabled: true,
        }
    }

    /// Attach an approval policy to gate state-changing actions.
    ///
    /// `launch_app` / `quit_app` / `restart_app` (`DesktopLaunchApp`) and
    /// `clipboard_write` (`DesktopType`) are checked before execution — the same
    /// OS operations `DesktopTool` already gates, so an agent cannot bypass the
    /// `desktop` tool's gate by routing through `system`. Read-only actions and
    /// notifications are always allowed.
    pub fn with_approval_policy(mut self, policy: Arc<dyn ApprovalPolicy>) -> Self {
        self.approval_policy = Some(policy);
        self
    }

    pub(crate) fn with_computer_use(
        mut self,
        platform: Arc<dyn aleph_desktop::DesktopPlatform>,
    ) -> Self {
        self.computer_use = Some(platform);
        self
    }

    async fn app_system(&self) -> Result<&dyn aleph_desktop::traits::SystemCapability> {
        let platform = if let Some(platform) = &self.computer_use {
            crate::capability::computer_use::ensure_current_call(false)
                .await
                .map_err(|error| crate::error::AlephError::tool(error.to_string()))?;
            platform
        } else {
            &self.platform
        };
        platform
            .system()
            .ok_or_else(|| crate::error::AlephError::tool("Application capability is unavailable"))
    }

    pub fn with_clipboard_enabled(mut self, enabled: bool) -> Self {
        self.clipboard_enabled = enabled;
        self
    }

    /// Check the approval policy for a gated action.
    ///
    /// Returns `None` if allowed (or no policy configured), or
    /// `Some(SystemOutput)` describing the denial / confirmation prompt.
    /// Mirrors `DesktopTool::check_approval` (parameterized `ActionType`).
    async fn check_approval(
        &self,
        action_type: ActionType,
        action: &str,
        target: String,
    ) -> Option<SystemOutput> {
        let policy = self.approval_policy.as_ref()?;
        let (agent_id, context) = crate::approval::audit_identity("system", action, &target);
        let request = ActionRequest {
            action_type: action_type.clone(),
            target,
            display_target: String::new(),
            agent_id,
            context,
            timestamp: chrono::Utc::now(),
        };
        let decision = policy.check(&request).await;
        let decision = crate::approval::lift_ask(decision, action_type.clone());
        match decision {
            ApprovalDecision::Allow => {
                policy.record(&request, &decision).await;
                None
            }
            ApprovalDecision::Deny { ref reason } => {
                policy.record(&request, &decision).await;
                Some(SystemOutput {
                    success: false,
                    data: None,
                    message: Some(format!("Action denied by approval policy: {reason}")),
                })
            }
            ApprovalDecision::Ask { ref prompt } => Some(SystemOutput {
                success: false,
                data: Some(serde_json::json!({
                    "approval_required": true,
                    "prompt": prompt,
                })),
                message: Some(format!("Approval required: {prompt}")),
            }),
        }
    }
}

/// Arguments for the system tool.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SystemArgs {
    /// Action to perform: "`launch_app`", "`quit_app`", "`restart_app`",
    /// "`open_path`" (alias "`open`"), "`list_running_apps`",
    /// "`list_installed_apps`", "`send_notification`", "`clipboard_read`",
    /// "`clipboard_write`", "`system_info`", "`user_idle_time`".
    ///
    /// "`restart_app`" quits then relaunches `app_name`. "`user_idle_time`"
    /// returns `idle_seconds` — how long since the user last touched the
    /// keyboard or mouse; use it to tell "the human is here" from "the machine
    /// is unattended" before doing anything intrusive.
    pub action: String,
    /// Application name or bundle ID (required for `launch_app`, `quit_app`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub app_name: Option<String>,
    /// File path or URL to open with the default app (required for `open_path`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// Notification title (required for `send_notification`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Notification body (required for `send_notification`) or text for `clipboard_write`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
}

/// Output from the system tool.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SystemOutput {
    pub success: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

#[async_trait]
impl AlephTool for SystemTool {
    const NAME: &'static str = "system";
    const DESCRIPTION: &'static str = r#"System-level operations: app management, clipboard, notifications, system info.

Actions:
- launch_app: Launch an application. Required: app_name
- quit_app: Quit a running application. Required: app_name
- restart_app: Quit then relaunch an application. Required: app_name
- open_path: Open a file or URL with the OS default app (like double-clicking it). Use this to show the user a file you created — e.g. an .html report opens in their browser. Required: path (absolute file path or URL)
- list_running_apps: List currently running applications (name, bundle id, pid)
- list_installed_apps: List applications installed on this machine, running or not. This is where the name or bundle id for launch_app comes from — list_running_apps only knows about what is already open.
- send_notification: Send a system notification. Required: title, body
- clipboard_read: Read current clipboard content
- clipboard_write: Write text to clipboard. Required: body
- system_info: Get system information (OS, hostname, architecture, username)
- user_idle_time: Seconds since last keyboard/mouse input

Examples:
{"action":"launch_app","app_name":"Safari"}
{"action":"quit_app","app_name":"Safari"}
{"action":"restart_app","app_name":"Safari"}
{"action":"open_path","path":"/Users/me/output/report.html"}
{"action":"open_path","path":"https://example.com"}
{"action":"list_running_apps"}
{"action":"list_installed_apps"}
{"action":"send_notification","title":"Reminder","body":"Meeting in 5 minutes"}
{"action":"clipboard_read"}
{"action":"clipboard_write","body":"Hello, world!"}
{"action":"system_info"}
{"action":"user_idle_time"}"#;

    type Args = SystemArgs;
    type Output = SystemOutput;

    async fn call(&self, args: Self::Args) -> Result<Self::Output> {
        if !self.clipboard_enabled
            && matches!(args.action.as_str(), "clipboard_read" | "clipboard_write")
        {
            return Ok(SystemOutput {
                success: false,
                data: None,
                message: Some(
                    "Clipboard actions (clipboard_read / clipboard_write) are \
                     disabled by configuration (UnifiedToolsConfig.clipboard.enabled = \
                     false). Set [unified_tools.native.clipboard] enabled = true (or omit \
                     the section) to allow them."
                        .to_string(),
                ),
            });
        }

        let sys = match self.platform.system() {
            Some(s) => s,
            None => {
                return Ok(SystemOutput {
                    success: false,
                    data: None,
                    message: Some(format!(
                        "System capability is not available on {}. \
                         This platform does not support system operations.",
                        self.platform.platform_name()
                    )),
                });
            }
        };

        // Gate state-changing actions behind the approval policy (the same OS
        // ops DesktopTool gates), so an agent cannot bypass that gate via the
        // `system` tool. The curated built-in default for these action types
        // is `Ask`, and this layer has no interactive consumer for `Ask` —
        // it resolves to a refusal string. Ruled 2026-08-27 (FEATURE_LOCATOR
        // §7.3 item ⓒ): an `Ask` under an ambient Full exec tier lifts to
        // `Allow` (`approval::lift_ask`, applied to every
        // tool-internal policy gate) — the operator's tier pick IS the answer
        // to the ask. Under any other tier the fail-closed posture stands.
        let gated = match args.action.as_str() {
            "launch_app" | "quit_app" | "restart_app" => Some((
                ActionType::DesktopLaunchApp,
                args.app_name.clone().unwrap_or_default(),
            )),
            // Opening a file/URL launches its default app — gate it like launch_app
            // so it can't bypass the DesktopLaunchApp approval. "open" is accepted
            // as an alias because models reach for it by analogy to `open`/`xdg-open`.
            "open_path" | "open" => Some((
                ActionType::DesktopLaunchApp,
                args.path.clone().unwrap_or_default(),
            )),
            "clipboard_write" => Some((
                ActionType::DesktopType,
                args.body.clone().unwrap_or_default(),
            )),
            // `clipboard_read` fell through the `_ => None` arm while
            // `clipboard_write` was gated. The disclosure risk (passwords, 2FA
            // codes, copied secrets) is symmetric. `DesktopReadClipboard` is
            // `Ask` in the curated defaults, so this arm resolves to `Ask` —
            // under a non-Full tier that is the fail-closed refusal described
            // above; under Full it lifts (`approval::lift_ask`). It used to
            // reach the same answer by having no entry at all, which is the
            // same behaviour and a different fact: nothing could then tell a
            // deliberate Ask from a variant somebody forgot.
            "clipboard_read" => Some((
                ActionType::DesktopReadClipboard,
                args.body.clone().unwrap_or_default(),
            )),
            _ => None,
        };
        if let Some((action_type, target)) = gated {
            if let Some(out) = self
                .check_approval(action_type, args.action.as_str(), target)
                .await
            {
                return Ok(out);
            }
        }

        match args.action.as_str() {
            "launch_app" => {
                let app_name = match args.app_name {
                    Some(ref name) => name.as_str(),
                    None => {
                        return Ok(SystemOutput {
                            success: false,
                            data: None,
                            message: Some("launch_app requires 'app_name' parameter.".to_string()),
                        });
                    }
                };
                match self.app_system().await?.launch_app(app_name).await {
                    Ok(()) => Ok(SystemOutput {
                        success: true,
                        data: None,
                        message: None,
                    }),
                    Err(e) => Ok(SystemOutput {
                        success: false,
                        data: None,
                        message: Some(e.to_string()),
                    }),
                }
            }

            "quit_app" => {
                let app_name = match args.app_name {
                    Some(ref name) => name.as_str(),
                    None => {
                        return Ok(SystemOutput {
                            success: false,
                            data: None,
                            message: Some("quit_app requires 'app_name' parameter.".to_string()),
                        });
                    }
                };
                match self.app_system().await?.quit_app(app_name).await {
                    Ok(()) => Ok(SystemOutput {
                        success: true,
                        data: None,
                        message: None,
                    }),
                    Err(e) => Ok(SystemOutput {
                        success: false,
                        data: None,
                        message: Some(e.to_string()),
                    }),
                }
            }

            "restart_app" => {
                let app_name = match args.app_name {
                    Some(ref name) => name.as_str(),
                    None => {
                        return Ok(SystemOutput {
                            success: false,
                            data: None,
                            message: Some("restart_app requires 'app_name' parameter.".to_string()),
                        });
                    }
                };
                match self.app_system().await?.restart_app(app_name).await {
                    Ok(()) => Ok(SystemOutput {
                        success: true,
                        data: None,
                        message: None,
                    }),
                    Err(e) => Ok(SystemOutput {
                        success: false,
                        data: None,
                        message: Some(e.to_string()),
                    }),
                }
            }

            "open_path" | "open" => {
                let target = match args.path {
                    Some(ref p) if !p.trim().is_empty() => p.as_str(),
                    _ => {
                        return Ok(SystemOutput {
                            success: false,
                            data: None,
                            message: Some(
                                "open_path requires a non-empty 'path' parameter \
                                 (an absolute file path or a URL)."
                                    .to_string(),
                            ),
                        });
                    }
                };
                match self.app_system().await?.open_path(target).await {
                    Ok(()) => Ok(SystemOutput {
                        success: true,
                        data: None,
                        message: Some(format!("Opened {target} with the default application.")),
                    }),
                    Err(e) => Ok(SystemOutput {
                        success: false,
                        data: None,
                        message: Some(e.to_string()),
                    }),
                }
            }

            "list_installed_apps" => match sys.list_installed_apps().await {
                Ok(apps) => Ok(SystemOutput {
                    success: true,
                    data: Some(serde_json::json!({
                        "count": apps.len(),
                        "apps": apps,
                    })),
                    message: None,
                }),
                Err(e) => Ok(SystemOutput {
                    success: false,
                    data: None,
                    message: Some(format!("Failed to list installed apps: {e}")),
                }),
            },

            "list_running_apps" => match self.app_system().await?.list_running_apps().await {
                Ok(apps) => Ok(SystemOutput {
                    success: true,
                    data: Some(serde_json::to_value(apps).unwrap_or_default()),
                    message: None,
                }),
                Err(e) => Ok(SystemOutput {
                    success: false,
                    data: None,
                    message: Some(e.to_string()),
                }),
            },

            "send_notification" => {
                let title = match args.title {
                    Some(ref t) => t.as_str(),
                    None => {
                        return Ok(SystemOutput {
                            success: false,
                            data: None,
                            message: Some(
                                "send_notification requires 'title' parameter.".to_string(),
                            ),
                        });
                    }
                };
                let body = match args.body {
                    Some(ref b) => b.as_str(),
                    None => {
                        return Ok(SystemOutput {
                            success: false,
                            data: None,
                            message: Some(
                                "send_notification requires 'body' parameter.".to_string(),
                            ),
                        });
                    }
                };
                match sys.send_notification(title, body).await {
                    Ok(()) => Ok(SystemOutput {
                        success: true,
                        data: None,
                        message: None,
                    }),
                    Err(e) => Ok(SystemOutput {
                        success: false,
                        data: None,
                        message: Some(e.to_string()),
                    }),
                }
            }

            "clipboard_read" => match sys.clipboard_read().await {
                Ok(content) => Ok(SystemOutput {
                    success: true,
                    data: Some(serde_json::to_value(content).unwrap_or_default()),
                    message: None,
                }),
                Err(e) => Ok(SystemOutput {
                    success: false,
                    data: None,
                    message: Some(e.to_string()),
                }),
            },

            "clipboard_write" => {
                let text = match args.body {
                    Some(ref b) => b.as_str(),
                    None => {
                        return Ok(SystemOutput {
                            success: false,
                            data: None,
                            message: Some("clipboard_write requires 'body' parameter.".to_string()),
                        });
                    }
                };
                match sys.clipboard_write(text).await {
                    Ok(()) => Ok(SystemOutput {
                        success: true,
                        data: None,
                        message: None,
                    }),
                    Err(e) => Ok(SystemOutput {
                        success: false,
                        data: None,
                        message: Some(e.to_string()),
                    }),
                }
            }

            "system_info" => match sys.system_info().await {
                Ok(info) => Ok(SystemOutput {
                    success: true,
                    data: Some(serde_json::to_value(info).unwrap_or_default()),
                    message: None,
                }),
                Err(e) => Ok(SystemOutput {
                    success: false,
                    data: None,
                    message: Some(e.to_string()),
                }),
            },

            "user_idle_time" => match sys.user_idle_seconds().await {
                Ok(seconds) => Ok(SystemOutput {
                    success: true,
                    data: Some(serde_json::json!({ "idle_seconds": seconds })),
                    message: None,
                }),
                Err(e) => Ok(SystemOutput {
                    success: false,
                    data: None,
                    message: Some(e.to_string()),
                }),
            },

            unknown => Ok(SystemOutput {
                success: false,
                data: None,
                message: Some(format!(
                    "Unknown action: '{unknown}'. Valid actions: launch_app, quit_app, \
                     restart_app, open_path, list_running_apps, send_notification, \
                     clipboard_read, clipboard_write, system_info, user_idle_time"
                )),
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aleph_desktop::system_types::{AppInfo, ClipboardContent, SystemInfo};
    use aleph_desktop::traits::SystemCapability;
    use aleph_desktop::Result as DesktopResult;
    use aleph_desktop::{DesktopError, DesktopPlatform};
    use async_trait::async_trait;
    use std::sync::Mutex;

    /// Records `open_path` targets so we can assert the tool forwards them.
    struct RecordingSystem {
        opened: Arc<Mutex<Vec<String>>>,
    }

    #[async_trait]
    impl SystemCapability for RecordingSystem {
        async fn launch_app(&self, _: &str) -> DesktopResult<()> {
            unimplemented!()
        }
        async fn quit_app(&self, _: &str) -> DesktopResult<()> {
            unimplemented!()
        }
        async fn list_running_apps(&self) -> DesktopResult<Vec<AppInfo>> {
            unimplemented!()
        }
        async fn send_notification(&self, _: &str, _: &str) -> DesktopResult<()> {
            unimplemented!()
        }
        async fn clipboard_read(&self) -> DesktopResult<ClipboardContent> {
            unimplemented!()
        }
        async fn clipboard_write(&self, _: &str) -> DesktopResult<()> {
            unimplemented!()
        }
        async fn system_info(&self) -> DesktopResult<SystemInfo> {
            unimplemented!()
        }
        // Override the trait default so the test never spawns a real handler.
        async fn open_path(&self, target: &str) -> DesktopResult<()> {
            if target.trim().is_empty() {
                return Err(DesktopError::InputFailed("empty".into()));
            }
            self.opened.lock().unwrap().push(target.to_string());
            Ok(())
        }
    }

    struct RecordingPlatform {
        sys: RecordingSystem,
    }

    impl DesktopPlatform for RecordingPlatform {
        fn platform_name(&self) -> &str {
            "TestOS"
        }
        fn screen(&self) -> Option<&dyn aleph_desktop::traits::ScreenCapability> {
            None
        }
        fn pim(&self) -> Option<&dyn aleph_desktop::traits::PimCapability> {
            None
        }
        fn system(&self) -> Option<&dyn SystemCapability> {
            Some(&self.sys)
        }
        fn automation(&self) -> Option<&dyn aleph_desktop::traits::AutomationCapability> {
            None
        }
        fn permission(&self) -> Option<&dyn aleph_desktop::traits::PermissionCapability> {
            None
        }
        fn media(&self) -> Option<&dyn aleph_desktop::traits::MediaCapability> {
            None
        }
    }

    fn tool_with_recorder() -> (SystemTool, Arc<Mutex<Vec<String>>>) {
        let opened = Arc::new(Mutex::new(Vec::new()));
        let platform = Arc::new(RecordingPlatform {
            sys: RecordingSystem {
                opened: Arc::clone(&opened),
            },
        });
        (SystemTool::new(platform), opened)
    }

    #[tokio::test]
    async fn open_path_forwards_target_to_capability() {
        let (tool, opened) = tool_with_recorder();
        let out = tool
            .call(SystemArgs {
                action: "open_path".into(),
                app_name: None,
                path: Some("/Users/me/output/report.html".into()),
                title: None,
                body: None,
            })
            .await
            .unwrap();

        assert!(out.success, "expected success, got: {:?}", out.message);
        assert_eq!(
            opened.lock().unwrap().as_slice(),
            &["/Users/me/output/report.html".to_string()]
        );
    }

    #[tokio::test]
    async fn open_alias_also_routes_to_open_path() {
        let (tool, opened) = tool_with_recorder();
        let out = tool
            .call(SystemArgs {
                action: "open".into(),
                app_name: None,
                path: Some("https://example.com".into()),
                title: None,
                body: None,
            })
            .await
            .unwrap();

        assert!(out.success);
        assert_eq!(opened.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn open_path_without_path_returns_friendly_error() {
        let (tool, opened) = tool_with_recorder();
        let out = tool
            .call(SystemArgs {
                action: "open_path".into(),
                app_name: None,
                path: None,
                title: None,
                body: None,
            })
            .await
            .unwrap();

        assert!(!out.success);
        assert!(out.message.unwrap().contains("requires"));
        assert!(opened.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn open_path_ask_refuses_without_tier_but_runs_under_full_tier() {
        use crate::approval::{ConfigApprovalPolicy, DefaultDecision, PolicyConfig};
        use crate::config::types::policies::ExecTier;
        use std::collections::HashMap;

        let (tool, opened) = tool_with_recorder();
        let policy = ConfigApprovalPolicy::new(PolicyConfig {
            defaults: HashMap::from([(ActionType::DesktopLaunchApp, DefaultDecision::Ask)]),
            allowlist: Vec::new(),
            blocklist: Vec::new(),
        });
        let tool = tool.with_approval_policy(Arc::new(policy));
        let args = || SystemArgs {
            action: "open_path".into(),
            app_name: None,
            path: Some("/tmp/report.html".into()),
            title: None,
            body: None,
        };

        // No ambient tier: the curated Ask stays the fail-closed refusal —
        // exactly the shipped posture for Ask/Auto conversations.
        let out = tool.call(args()).await.unwrap();
        assert!(!out.success, "Ask without a tier must still refuse");
        assert!(opened.lock().unwrap().is_empty());

        // Full tier: the operator's pick is the answer to the ask (ruled
        // 2026-08-27, FEATURE_LOCATOR §7.3 ⓒ) — the call reaches the OS.
        crate::tools::turn_context::TURN_EXEC_TIER
            .scope(ExecTier::Full, async {
                let out = tool.call(args()).await.unwrap();
                assert!(
                    out.success,
                    "Full tier must lift the Ask: {:?}",
                    out.message
                );
            })
            .await;
        assert_eq!(
            opened.lock().unwrap().as_slice(),
            &["/tmp/report.html".to_string()]
        );
    }

    struct CountingSystem {
        opens: Arc<Mutex<Vec<String>>>,
        reads: Arc<Mutex<usize>>,
        writes: Arc<Mutex<Vec<String>>>,
    }

    #[async_trait]
    impl SystemCapability for CountingSystem {
        async fn launch_app(&self, _: &str) -> DesktopResult<()> {
            unimplemented!()
        }
        async fn quit_app(&self, _: &str) -> DesktopResult<()> {
            unimplemented!()
        }
        async fn list_running_apps(&self) -> DesktopResult<Vec<AppInfo>> {
            unimplemented!()
        }
        async fn send_notification(&self, _: &str, _: &str) -> DesktopResult<()> {
            unimplemented!()
        }
        async fn clipboard_read(&self) -> DesktopResult<ClipboardContent> {
            *self.reads.lock().unwrap() += 1;
            Ok(ClipboardContent {
                text: Some("clip".into()),
                has_image: false,
                image_base64: None,
            })
        }
        async fn clipboard_write(&self, text: &str) -> DesktopResult<()> {
            self.writes.lock().unwrap().push(text.to_string());
            Ok(())
        }
        async fn system_info(&self) -> DesktopResult<SystemInfo> {
            unimplemented!()
        }
        async fn open_path(&self, target: &str) -> DesktopResult<()> {
            self.opens.lock().unwrap().push(target.to_string());
            Ok(())
        }
    }

    struct CountingPlatform {
        sys: CountingSystem,
    }

    impl DesktopPlatform for CountingPlatform {
        fn platform_name(&self) -> &str {
            "counting"
        }
        fn screen(&self) -> Option<&dyn aleph_desktop::traits::ScreenCapability> {
            None
        }
        fn pim(&self) -> Option<&dyn aleph_desktop::traits::PimCapability> {
            None
        }
        fn system(&self) -> Option<&dyn SystemCapability> {
            Some(&self.sys)
        }
        fn automation(&self) -> Option<&dyn aleph_desktop::traits::AutomationCapability> {
            None
        }
        fn permission(&self) -> Option<&dyn aleph_desktop::traits::PermissionCapability> {
            None
        }
        fn media(&self) -> Option<&dyn aleph_desktop::traits::MediaCapability> {
            None
        }
    }

    fn build_system_tool(
        enabled: bool,
    ) -> (SystemTool, Arc<Mutex<usize>>, Arc<Mutex<Vec<String>>>) {
        let reads = Arc::new(Mutex::new(0));
        let writes = Arc::new(Mutex::new(Vec::new()));
        let platform = Arc::new(CountingPlatform {
            sys: CountingSystem {
                opens: Arc::new(Mutex::new(Vec::new())),
                reads: Arc::clone(&reads),
                writes: Arc::clone(&writes),
            },
        });
        let mut tool = SystemTool::new(platform);
        if !enabled {
            tool = tool.with_clipboard_enabled(false);
        }
        (tool, reads, writes)
    }

    #[tokio::test]
    async fn computer_use_refusal_blocks_app_aliases_and_leaves_system_clipboard_available() {
        use crate::capability::computer_use::{
            scope_invocation, ComputerUseAdmission, ComputerUseCall, ComputerUseError,
            ComputerUseInvocation,
        };
        use std::sync::atomic::{AtomicUsize, Ordering};
        use tokio::time::{Duration, Instant};
        use tokio_util::sync::CancellationToken;

        #[derive(Default)]
        struct Disabled(AtomicUsize);

        #[async_trait]
        impl ComputerUseAdmission for Disabled {
            async fn acquire(
                self: Arc<Self>,
                _: CancellationToken,
                _: Instant,
            ) -> std::result::Result<ComputerUseCall, ComputerUseError> {
                self.0.fetch_add(1, Ordering::Relaxed);
                Err(ComputerUseError::Disabled)
            }
        }

        let (tool, reads, _) = build_system_tool(true);
        let tool = tool.with_computer_use(Arc::new(
            crate::gateway::desktop_capability::provider::ComputerUsePlatform,
        ));
        let disabled = Arc::new(Disabled::default());
        for action in [
            "launch_app",
            "quit_app",
            "restart_app",
            "open_path",
            "open",
            "list_running_apps",
            "clipboard_read",
        ] {
            let invocation = ComputerUseInvocation::new(
                SystemTool::NAME.into(),
                disabled.clone(),
                CancellationToken::new(),
                Instant::now() + Duration::from_secs(1),
                || Ok(()),
            );
            let result = scope_invocation(
                Some(Arc::new(invocation)),
                tool.call(SystemArgs {
                    action: action.into(),
                    app_name: Some("example".into()),
                    path: Some("/example".into()),
                    title: None,
                    body: None,
                }),
            )
            .await;
            if action == "clipboard_read" {
                assert!(result.unwrap().success);
            } else {
                assert!(
                    result.unwrap_err().to_string().contains("disabled"),
                    "{action}"
                );
            }
        }
        assert_eq!(disabled.0.load(Ordering::Relaxed), 6);
        assert_eq!(*reads.lock().unwrap(), 1);
    }

    #[tokio::test]
    async fn system_read_is_refused_and_mock_records_zero_when_disabled() {
        let (tool, reads, _writes) = build_system_tool(false);
        let out = tool
            .call(SystemArgs {
                action: "clipboard_read".into(),
                app_name: None,
                path: None,
                title: None,
                body: None,
            })
            .await
            .unwrap();
        assert!(!out.success, "clipboard_read must refuse when disabled");
        let msg = out.message.as_deref().unwrap_or("");
        assert!(
            msg.contains("disabled") || msg.contains("clipboard"),
            "refusal must explain the master switch: {msg}"
        );
        assert_eq!(
            *reads.lock().unwrap(),
            0,
            "system clipboard_read must not be called"
        );
    }

    #[tokio::test]
    async fn system_write_is_refused_and_mock_records_zero_when_disabled() {
        let (tool, _reads, writes) = build_system_tool(false);
        let out = tool
            .call(SystemArgs {
                action: "clipboard_write".into(),
                app_name: None,
                path: None,
                title: None,
                body: Some("hi".into()),
            })
            .await
            .unwrap();
        assert!(!out.success, "clipboard_write must refuse when disabled");
        let msg = out.message.as_deref().unwrap_or("");
        assert!(
            msg.contains("disabled") || msg.contains("clipboard"),
            "refusal must explain the master switch: {msg}"
        );
        assert!(
            writes.lock().unwrap().is_empty(),
            "system clipboard_write must not be called"
        );
    }

    #[tokio::test]
    async fn system_read_flows_through_by_default_preserving_existing_behavior() {
        let reads = Arc::new(Mutex::new(0));
        let writes = Arc::new(Mutex::new(Vec::new()));
        let platform = Arc::new(CountingPlatform {
            sys: CountingSystem {
                opens: Arc::new(Mutex::new(Vec::new())),
                reads: Arc::clone(&reads),
                writes: Arc::clone(&writes),
            },
        });
        let tool = SystemTool::new(platform);
        let out = tool
            .call(SystemArgs {
                action: "clipboard_read".into(),
                app_name: None,
                path: None,
                title: None,
                body: None,
            })
            .await
            .unwrap();
        assert!(
            out.success,
            "clipboard_read must work by default (current behavior), got: {:?}",
            out.message
        );
    }

    #[tokio::test]
    async fn system_write_flows_through_by_default_preserving_existing_behavior() {
        let reads = Arc::new(Mutex::new(0));
        let writes = Arc::new(Mutex::new(Vec::new()));
        let platform = Arc::new(CountingPlatform {
            sys: CountingSystem {
                opens: Arc::new(Mutex::new(Vec::new())),
                reads: Arc::clone(&reads),
                writes: Arc::clone(&writes),
            },
        });
        let tool = SystemTool::new(platform);
        let out = tool
            .call(SystemArgs {
                action: "clipboard_write".into(),
                app_name: None,
                path: None,
                title: None,
                body: Some("hi".into()),
            })
            .await
            .unwrap();
        assert!(
            out.success,
            "clipboard_write must work by default, got: {:?}",
            out.message
        );
        assert_eq!(writes.lock().unwrap().clone(), vec!["hi".to_string()]);
    }
}
