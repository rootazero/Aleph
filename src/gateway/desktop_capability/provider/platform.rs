use aleph_desktop::{
    computer_use_ipc::{OperationResult, ProviderOperation, ProviderRequest, TargetPoint},
    permission_types::PermissionInfo,
    screen_types::{ScreenRecordConfig, ScreenRecordResult},
    system_types::{AppInfo, ClipboardContent, DesktopProcessIdentity, SystemInfo},
    traits::ax::AxSubmissionGuard,
    AccessibilityCapability, AutomationCapability, DesktopError, DesktopPlatform, DisplayInfo,
    EscapeAbort, MediaCapability, MouseButton, OcrResult, PermissionCapability, PimCapability,
    PressAction, Result, ScreenCapability, ScreenRegion, Screenshot, SystemCapability, WindowInfo,
    WindowShot,
};
use aleph_protocol::desktop_bridge::methods::{ax::*, perm};
use async_trait::async_trait;
use base64::{engine::general_purpose::STANDARD, Engine as _};

use crate::capability::computer_use::{current_call, submission_guard, SubmissionClaim};

/// The provider owns all native state. This adapter only translates the tool's
/// existing platform contracts into requests for its admitted generation.
pub struct ComputerUsePlatform;

impl ComputerUsePlatform {
    async fn invoke(
        operation: ProviderOperation,
        guard: Option<AxSubmissionGuard>,
        commit: Option<SubmissionClaim>,
    ) -> Result<OperationResult> {
        let call = current_call().ok_or_else(|| {
            DesktopError::NotAvailable("Computer Use call is not admitted".into())
        })?;
        let authorize = operation
            .requires_commit()
            .then(|| submission_guard(guard, commit))
            .flatten();
        let request = ProviderRequest {
            call_id: 0,
            generation: call.generation(),
            session: crate::builtin_tools::desktop::computer_use_session(),
            operation,
        };
        call.runtime()
            .invoke(request, authorize)
            .await
            .map_err(|error| DesktopError::BridgeFailed(error.to_string()))?
    }

    pub(crate) async fn act(
        request: AxReferenceAction,
        target: Option<DesktopProcessIdentity>,
        guard: Option<AxSubmissionGuard>,
        commit: Option<SubmissionClaim>,
    ) -> Result<AxActionResult> {
        match Self::invoke(
            ProviderOperation::ActOnReference { request, target },
            guard,
            commit,
        )
        .await?
        {
            OperationResult::Action(result) => Ok(result),
            _ => Err(response_mismatch()),
        }
    }
}

fn response_mismatch() -> DesktopError {
    DesktopError::BridgeFailed("Unexpected Computer Use response type".into())
}

macro_rules! operation {
    ($operation:expr, $variant:ident) => {
        match Self::invoke($operation, None, None).await? {
            OperationResult::$variant(value) => Ok(value),
            _ => Err(response_mismatch()),
        }
    };
    ($operation:expr) => {
        match Self::invoke($operation, None, None).await? {
            OperationResult::Unit => Ok(()),
            _ => Err(response_mismatch()),
        }
    };
}

impl DesktopPlatform for ComputerUsePlatform {
    fn platform_name(&self) -> &str {
        match std::env::consts::OS {
            "macos" => "macOS",
            "windows" => "Windows",
            "linux" => "Linux",
            name => name,
        }
    }
    fn screen(&self) -> Option<&dyn ScreenCapability> {
        current_call()
            .filter(|call| call.runtime().capabilities().screen)
            .map(|_| self as _)
    }
    fn system(&self) -> Option<&dyn SystemCapability> {
        current_call()
            .filter(|call| call.runtime().capabilities().system)
            .map(|_| self as _)
    }
    fn permission(&self) -> Option<&dyn PermissionCapability> {
        current_call()
            .filter(|call| call.runtime().capabilities().permissions)
            .map(|_| self as _)
    }
    fn ax(&self) -> Option<&dyn AccessibilityCapability> {
        current_call()
            .filter(|call| call.runtime().capabilities().accessibility)
            .map(|_| self as _)
    }
    fn escape_listener(&self) -> Option<&dyn EscapeAbort> {
        current_call()
            .and_then(|call| call.runtime().escape_sequence())
            .map(|_| self as _)
    }
    fn pim(&self) -> Option<&dyn PimCapability> {
        None
    }
    fn automation(&self) -> Option<&dyn AutomationCapability> {
        None
    }
    fn media(&self) -> Option<&dyn MediaCapability> {
        None
    }
}

impl EscapeAbort for ComputerUsePlatform {
    fn start(&self) -> Result<()> {
        Ok(())
    }
    fn stop(&self) {}
    fn is_aborted(&self) -> bool {
        current_call().is_some_and(|call| call.escape_changed())
    }
    fn reset(&self) {
        if let Some(call) = current_call() {
            call.reset_escape();
        }
    }
    fn abort_generation(&self) -> Option<u64> {
        current_call()?.runtime().escape_sequence()
    }
}

#[async_trait]
impl ScreenCapability for ComputerUsePlatform {
    async fn screenshot(&self, region: Option<ScreenRegion>) -> Result<Screenshot> {
        operation!(ProviderOperation::Screenshot(region), Screenshot)
    }
    async fn screenshot_display(
        &self,
        display_id: u32,
        region: Option<ScreenRegion>,
    ) -> Result<Screenshot> {
        operation!(
            ProviderOperation::ScreenshotDisplay { display_id, region },
            Screenshot
        )
    }
    async fn screenshot_window(&self, window_id: u64, show_cursor: bool) -> Result<WindowShot> {
        operation!(
            ProviderOperation::ScreenshotWindow {
                window_id,
                show_cursor
            },
            WindowShot
        )
    }
    async fn screenshot_owned_window(&self, window_id: u64, pid: i32) -> Result<WindowShot> {
        operation!(
            ProviderOperation::ScreenshotOwnedWindow { window_id, pid },
            WindowShot
        )
    }
    async fn ocr(&self, image_png: Option<&[u8]>) -> Result<OcrResult> {
        operation!(
            ProviderOperation::Ocr {
                image_base64: image_png.map(|image| STANDARD.encode(image))
            },
            Ocr
        )
    }
    async fn window_list(&self) -> Result<Vec<WindowInfo>> {
        operation!(ProviderOperation::WindowList, Windows)
    }
    async fn display_list(&self) -> Result<Vec<DisplayInfo>> {
        operation!(ProviderOperation::DisplayList, Displays)
    }
    async fn cursor_position(&self) -> Result<(f64, f64)> {
        operation!(ProviderOperation::CursorPosition, CursorPosition)
    }
    async fn focus_window(&self, window_id: u64) -> Result<()> {
        operation!(ProviderOperation::FocusWindow(window_id))
    }
    async fn move_window(&self, window_id: u64, x: i32, y: i32) -> Result<()> {
        operation!(ProviderOperation::MoveWindow { window_id, x, y })
    }
    async fn resize_window(&self, window_id: u64, width: u32, height: u32) -> Result<()> {
        operation!(ProviderOperation::ResizeWindow {
            window_id,
            width,
            height
        })
    }
    async fn launch_app(&self, app_name: &str) -> Result<()> {
        operation!(ProviderOperation::LaunchApp(app_name.into()))
    }
    async fn quit_app(&self, app_name: &str) -> Result<()> {
        operation!(ProviderOperation::QuitApp(app_name.into()))
    }
    async fn screen_record(&self, config: ScreenRecordConfig) -> Result<ScreenRecordResult> {
        operation!(ProviderOperation::ScreenRecord(config), ScreenRecording)
    }
    async fn clipboard_read(&self) -> Result<String> {
        operation!(ProviderOperation::ScreenClipboardRead, ClipboardText)
    }
    async fn clipboard_write(&self, text: &str) -> Result<()> {
        operation!(ProviderOperation::ScreenClipboardWrite(text.into()))
    }
    fn supports_targeted_input(&self) -> bool {
        current_call().is_some_and(|call| call.runtime().capabilities().targeted_input)
    }
    async fn click(&self, x: f64, y: f64, button: MouseButton) -> Result<()> {
        operation!(ProviderOperation::Click {
            pid: None,
            x,
            y,
            button,
            double: false
        })
    }
    async fn double_click(&self, x: f64, y: f64, button: MouseButton) -> Result<()> {
        operation!(ProviderOperation::Click {
            pid: None,
            x,
            y,
            button,
            double: true
        })
    }
    async fn click_targeted(&self, pid: i32, x: f64, y: f64, button: MouseButton) -> Result<()> {
        operation!(ProviderOperation::Click {
            pid: Some(pid),
            x,
            y,
            button,
            double: false
        })
    }
    async fn double_click_targeted(
        &self,
        pid: i32,
        x: f64,
        y: f64,
        button: MouseButton,
    ) -> Result<()> {
        operation!(ProviderOperation::Click {
            pid: Some(pid),
            x,
            y,
            button,
            double: true
        })
    }
    async fn hover(&self, x: f64, y: f64) -> Result<()> {
        operation!(ProviderOperation::Hover { pid: None, x, y })
    }
    async fn hover_targeted(&self, pid: i32, x: f64, y: f64) -> Result<()> {
        operation!(ProviderOperation::Hover {
            pid: Some(pid),
            x,
            y
        })
    }
    async fn drag(
        &self,
        start_x: f64,
        start_y: f64,
        end_x: f64,
        end_y: f64,
        duration_ms: Option<u64>,
    ) -> Result<()> {
        operation!(ProviderOperation::Drag {
            pid: None,
            start_x,
            start_y,
            end_x,
            end_y,
            duration_ms
        })
    }
    async fn drag_targeted(
        &self,
        pid: i32,
        start_x: f64,
        start_y: f64,
        end_x: f64,
        end_y: f64,
        duration_ms: Option<u64>,
    ) -> Result<()> {
        operation!(ProviderOperation::Drag {
            pid: Some(pid),
            start_x,
            start_y,
            end_x,
            end_y,
            duration_ms
        })
    }
    async fn scroll(&self, direction: &str, amount: i32) -> Result<()> {
        operation!(ProviderOperation::Scroll {
            point: None,
            direction: direction.into(),
            amount
        })
    }
    async fn scroll_targeted(
        &self,
        pid: i32,
        x: f64,
        y: f64,
        direction: &str,
        amount: i32,
    ) -> Result<()> {
        operation!(ProviderOperation::Scroll {
            point: Some(TargetPoint { pid, x, y }),
            direction: direction.into(),
            amount
        })
    }
    async fn type_text(&self, text: &str) -> Result<()> {
        operation!(ProviderOperation::TypeText {
            pid: None,
            text: text.into()
        })
    }
    async fn type_text_targeted(&self, pid: i32, text: &str) -> Result<()> {
        operation!(ProviderOperation::TypeText {
            pid: Some(pid),
            text: text.into()
        })
    }
    async fn key_combo(&self, modifiers: &[String], key: &str) -> Result<()> {
        operation!(ProviderOperation::KeyCombo {
            pid: None,
            modifiers: modifiers.to_vec(),
            key: key.into()
        })
    }
    async fn key_combo_targeted(&self, pid: i32, modifiers: &[String], key: &str) -> Result<()> {
        operation!(ProviderOperation::KeyCombo {
            pid: Some(pid),
            modifiers: modifiers.to_vec(),
            key: key.into()
        })
    }
    async fn key_button(&self, keys: &[String], action: PressAction) -> Result<()> {
        operation!(ProviderOperation::KeyButton {
            pid: None,
            keys: keys.to_vec(),
            action
        })
    }
    async fn key_button_targeted(
        &self,
        pid: i32,
        keys: &[String],
        action: PressAction,
    ) -> Result<()> {
        operation!(ProviderOperation::KeyButton {
            pid: Some(pid),
            keys: keys.to_vec(),
            action
        })
    }
    async fn mouse_button(
        &self,
        x: f64,
        y: f64,
        button: MouseButton,
        action: PressAction,
    ) -> Result<()> {
        operation!(ProviderOperation::MouseButton {
            pid: None,
            x,
            y,
            button,
            action
        })
    }
    async fn mouse_button_targeted(
        &self,
        pid: i32,
        x: f64,
        y: f64,
        button: MouseButton,
        action: PressAction,
    ) -> Result<()> {
        operation!(ProviderOperation::MouseButton {
            pid: Some(pid),
            x,
            y,
            button,
            action
        })
    }
}

#[async_trait]
impl SystemCapability for ComputerUsePlatform {
    async fn launch_app(&self, app_name: &str) -> Result<()> {
        ScreenCapability::launch_app(self, app_name).await
    }
    async fn quit_app(&self, app_name: &str) -> Result<()> {
        ScreenCapability::quit_app(self, app_name).await
    }
    async fn restart_app(&self, app_name: &str) -> Result<()> {
        operation!(ProviderOperation::RestartApp(app_name.into()))
    }
    async fn open_path(&self, target: &str) -> Result<()> {
        operation!(ProviderOperation::OpenPath(target.into()))
    }
    async fn list_running_apps(&self) -> Result<Vec<AppInfo>> {
        operation!(ProviderOperation::ListRunningApps, RunningApps)
    }
    async fn desktop_process_identity(&self, pid: i32) -> Result<Option<DesktopProcessIdentity>> {
        operation!(ProviderOperation::ProcessIdentity(pid), ProcessIdentity)
    }
    async fn clipboard_read(&self) -> Result<ClipboardContent> {
        operation!(ProviderOperation::SystemClipboardRead, Clipboard)
    }
    async fn clipboard_write(&self, text: &str) -> Result<()> {
        ScreenCapability::clipboard_write(self, text).await
    }
    async fn send_notification(&self, _title: &str, _body: &str) -> Result<()> {
        Err(DesktopError::NotImplemented(
            "Computer Use notification".into(),
        ))
    }
    async fn system_info(&self) -> Result<SystemInfo> {
        Err(DesktopError::NotImplemented(
            "Computer Use system info".into(),
        ))
    }
}

#[async_trait]
impl PermissionCapability for ComputerUsePlatform {
    async fn check(&self, _permission: perm::PermissionKind) -> Result<PermissionInfo> {
        Err(DesktopError::NotImplemented(
            "Computer Use native permission check".into(),
        ))
    }
    async fn check_all(&self) -> Result<Vec<PermissionInfo>> {
        Err(DesktopError::NotImplemented(
            "Computer Use permission enumeration".into(),
        ))
    }
    async fn request(&self, _permission: perm::PermissionKind) -> Result<PermissionInfo> {
        Err(DesktopError::NotImplemented(
            "Computer Use permission request".into(),
        ))
    }
    async fn check_permission(&self, kind: perm::PermissionKind) -> Result<perm::PermissionStatus> {
        operation!(ProviderOperation::CheckPermission(kind), Permission)
    }
    async fn guide_permission(&self, _kind: perm::PermissionKind) -> Result<perm::PermissionGuide> {
        Err(DesktopError::NotImplemented(
            "Computer Use permission guide".into(),
        ))
    }
    async fn open_settings(&self, _kind: perm::PermissionKind) -> Result<bool> {
        Err(DesktopError::NotImplemented(
            "Computer Use permission settings".into(),
        ))
    }
}

#[async_trait]
impl AccessibilityCapability for ComputerUsePlatform {
    async fn query_focused(&self, params: QueryFocusedParams) -> Result<Option<AxElement>> {
        operation!(ProviderOperation::QueryFocused(params), Focused)
    }
    async fn query_tree(&self, params: QueryTreeParams) -> Result<QueryResult> {
        operation!(ProviderOperation::QueryTree(params), Tree)
    }
    async fn query_by_role(&self, params: QueryByRoleParams) -> Result<QueryListResult> {
        operation!(ProviderOperation::QueryByRole(params), ByRole)
    }
    async fn query_window_observation(
        &self,
        pid: i32,
        window_id: u64,
        limits: QueryTreeParams,
    ) -> Result<AxWindowObservation> {
        operation!(
            ProviderOperation::QueryWindow {
                pid,
                window_id,
                limits
            },
            WindowObservation
        )
    }
    async fn snapshot_references(&self, params: AxSnapshotRequest) -> Result<AxReferenceSnapshot> {
        operation!(ProviderOperation::SnapshotReferences(params), References)
    }
    async fn act_on_reference(&self, request: AxReferenceAction) -> Result<AxActionResult> {
        Self::act(request, None, None, None).await
    }
    async fn act_on_reference_guarded(
        &self,
        request: AxReferenceAction,
        guard: AxSubmissionGuard,
    ) -> Result<AxActionResult> {
        Self::act(request, None, Some(guard), None).await
    }
    async fn set_value(&self, params: SetValueParams) -> Result<AxActionResult> {
        operation!(ProviderOperation::SetValue(params), Action)
    }
    async fn perform_action(&self, params: PerformActionParams) -> Result<AxActionResult> {
        operation!(ProviderOperation::PerformAction(params), Action)
    }
}
