use std::{future::Future, sync::Arc};

use aleph_desktop::computer_use_ipc::{OperationResult, ProviderOperation, ProviderResponse};
use aleph_desktop::traits::ax::AxSubmissionGuard;
use aleph_desktop::{DesktopError, DesktopPlatform, ScreenCapability};
use base64::{engine::general_purpose::STANDARD, Engine};

use crate::held_inputs::HeldInputs;

pub async fn run<F: Future<Output = bool> + Send + 'static>(
    platform: &Arc<dyn DesktopPlatform>,
    held: &HeldInputs,
    session: Option<String>,
    operation: ProviderOperation,
    authorize: impl FnOnce() -> F + Send + 'static,
) -> ProviderResponse {
    use ProviderOperation::*;

    if let ActOnReference { request, target } = operation {
        let ax = platform.ax().ok_or_else(|| unavailable("accessibility"))?;
        let target_platform = Arc::clone(platform);
        return ax
            .act_on_reference_guarded(
                request,
                AxSubmissionGuard::new(move || async move {
                    if let Some(target) = target {
                        let Ok(system) = system(target_platform.as_ref()) else {
                            return false;
                        };
                        if !system
                            .desktop_process_identity(target.pid)
                            .await
                            .is_ok_and(|identity| identity.as_ref() == Some(&target))
                        {
                            return false;
                        }
                    }
                    authorize().await
                }),
            )
            .await
            .map(OperationResult::Action);
    }
    let platform = platform.as_ref();
    if operation.requires_commit() && !authorize().await {
        return Err(DesktopError::NotAvailable(
            "Computer Use submission was refused".into(),
        ));
    }
    match operation {
        ListRunningApps => system(platform)?
            .list_running_apps()
            .await
            .map(OperationResult::RunningApps),
        ProcessIdentity(pid) => system(platform)?
            .desktop_process_identity(pid)
            .await
            .map(OperationResult::ProcessIdentity),
        RestartApp(app) => system(platform)?
            .restart_app(&app)
            .await
            .map(|()| OperationResult::Unit),
        OpenPath(path) => system(platform)?
            .open_path(&path)
            .await
            .map(|()| OperationResult::Unit),
        SystemClipboardRead => system(platform)?
            .clipboard_read()
            .await
            .map(OperationResult::Clipboard),
        CheckPermission(kind) => platform
            .permission()
            .ok_or_else(|| unavailable("permissions"))?
            .check_permission(kind)
            .await
            .map(OperationResult::Permission),
        QueryFocused(params) => ax(platform)?
            .query_focused(params)
            .await
            .map(OperationResult::Focused),
        QueryTree(params) => ax(platform)?
            .query_tree(params)
            .await
            .map(OperationResult::Tree),
        QueryByRole(params) => ax(platform)?
            .query_by_role(params)
            .await
            .map(OperationResult::ByRole),
        QueryWindow {
            pid,
            window_id,
            limits,
        } => ax(platform)?
            .query_window_observation(pid, window_id, limits)
            .await
            .map(OperationResult::WindowObservation),
        SnapshotReferences(request) => ax(platform)?
            .snapshot_references(request)
            .await
            .map(OperationResult::References),
        SetValue(params) => ax(platform)?
            .set_value(params)
            .await
            .map(OperationResult::Action),
        PerformAction(params) => ax(platform)?
            .perform_action(params)
            .await
            .map(OperationResult::Action),
        ReleaseInputs { session } => held
            .release(platform, session.as_deref())
            .await
            .map(|()| OperationResult::Unit),
        KeyButton { pid, keys, action } => held
            .key_button(platform, session, pid, keys, action)
            .await
            .map(|()| OperationResult::Unit),
        MouseButton {
            pid,
            x,
            y,
            button,
            action,
        } => held
            .mouse_button(platform, session, pid, x, y, button, action)
            .await
            .map(|()| OperationResult::Unit),
        ActOnReference { .. } => unreachable!("handled before generic submission"),
        operation => screen_operation(screen(platform)?, operation).await,
    }
}

async fn screen_operation(
    screen: &dyn ScreenCapability,
    operation: ProviderOperation,
) -> ProviderResponse {
    use ProviderOperation::*;

    let result = match operation {
        Screenshot(region) => {
            return screen
                .screenshot(region)
                .await
                .map(OperationResult::Screenshot)
        }
        ScreenshotDisplay { display_id, region } => {
            return screen
                .screenshot_display(display_id, region)
                .await
                .map(OperationResult::Screenshot)
        }
        ScreenshotWindow {
            window_id,
            show_cursor,
        } => {
            return screen
                .screenshot_window(window_id, show_cursor)
                .await
                .map(OperationResult::WindowShot)
        }
        ScreenshotOwnedWindow { window_id, pid } => {
            return screen
                .screenshot_owned_window(window_id, pid)
                .await
                .map(OperationResult::WindowShot)
        }
        Ocr { image_base64 } => {
            let bytes = image_base64
                .map(|image| STANDARD.decode(image))
                .transpose()
                .map_err(|_| DesktopError::OcrFailed("invalid image encoding".into()))?;
            return screen.ocr(bytes.as_deref()).await.map(OperationResult::Ocr);
        }
        WindowList => return screen.window_list().await.map(OperationResult::Windows),
        DisplayList => return screen.display_list().await.map(OperationResult::Displays),
        CursorPosition => {
            return screen
                .cursor_position()
                .await
                .map(OperationResult::CursorPosition)
        }
        ScreenRecord(config) => {
            return screen
                .screen_record(config)
                .await
                .map(OperationResult::ScreenRecording)
        }
        ScreenClipboardRead => {
            return screen
                .clipboard_read()
                .await
                .map(OperationResult::ClipboardText)
        }
        ScreenClipboardWrite(text) => screen.clipboard_write(&text).await,
        FocusWindow(id) => screen.focus_window(id).await,
        MoveWindow { window_id, x, y } => screen.move_window(window_id, x, y).await,
        ResizeWindow {
            window_id,
            width,
            height,
        } => screen.resize_window(window_id, width, height).await,
        LaunchApp(app) => screen.launch_app(&app).await,
        QuitApp(app) => screen.quit_app(&app).await,
        Click {
            pid,
            x,
            y,
            button,
            double,
        } => match (pid, double) {
            (Some(pid), true) => screen.double_click_targeted(pid, x, y, button).await,
            (Some(pid), false) => screen.click_targeted(pid, x, y, button).await,
            (None, true) => screen.double_click(x, y, button).await,
            (None, false) => screen.click(x, y, button).await,
        },
        Hover {
            pid: Some(pid),
            x,
            y,
        } => screen.hover_targeted(pid, x, y).await,
        Hover { pid: None, x, y } => screen.hover(x, y).await,
        Drag {
            pid: Some(pid),
            start_x,
            start_y,
            end_x,
            end_y,
            duration_ms,
        } => {
            screen
                .drag_targeted(pid, start_x, start_y, end_x, end_y, duration_ms)
                .await
        }
        Drag {
            pid: None,
            start_x,
            start_y,
            end_x,
            end_y,
            duration_ms,
        } => {
            screen
                .drag(start_x, start_y, end_x, end_y, duration_ms)
                .await
        }
        Scroll {
            point: Some(point),
            direction,
            amount,
        } => {
            screen
                .scroll_targeted(point.pid, point.x, point.y, &direction, amount)
                .await
        }
        Scroll {
            point: None,
            direction,
            amount,
        } => screen.scroll(&direction, amount).await,
        TypeText {
            pid: Some(pid),
            text,
        } => screen.type_text_targeted(pid, &text).await,
        TypeText { pid: None, text } => screen.type_text(&text).await,
        KeyCombo {
            pid: Some(pid),
            modifiers,
            key,
        } => screen.key_combo_targeted(pid, &modifiers, &key).await,
        KeyCombo {
            pid: None,
            modifiers,
            key,
        } => screen.key_combo(&modifiers, &key).await,
        _ => {
            return Err(DesktopError::NotAvailable(
                "invalid screen operation".into(),
            ))
        }
    };
    result.map(|()| OperationResult::Unit)
}

pub fn screen(platform: &dyn DesktopPlatform) -> aleph_desktop::Result<&dyn ScreenCapability> {
    platform.screen().ok_or_else(|| unavailable("screen"))
}

fn ax(
    platform: &dyn DesktopPlatform,
) -> aleph_desktop::Result<&dyn aleph_desktop::traits::AccessibilityCapability> {
    platform.ax().ok_or_else(|| unavailable("accessibility"))
}

fn system(
    platform: &dyn DesktopPlatform,
) -> aleph_desktop::Result<&dyn aleph_desktop::traits::SystemCapability> {
    platform.system().ok_or_else(|| unavailable("system"))
}

fn unavailable(capability: &str) -> DesktopError {
    DesktopError::NotAvailable(format!(
        "Computer Use platform has no {capability} capability"
    ))
}
