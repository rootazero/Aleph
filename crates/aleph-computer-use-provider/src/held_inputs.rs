use aleph_desktop::system_types::DesktopProcessIdentity;
use aleph_desktop::{
    DesktopError, DesktopPlatform, MouseButton, PressAction, Result, ScreenCapability,
};
use tokio::sync::Mutex;

use crate::operations::screen;

// A failed native press can still have delivered the event. Record the cleanup
// obligation before submitting and remove it only on proven release or exit.
#[derive(Default)]
pub struct HeldInputs(Mutex<Vec<HeldInput>>);

struct HeldInput {
    session: Option<String>,
    target: Option<DesktopProcessIdentity>,
    input: Input,
}

#[derive(PartialEq)]
enum Input {
    Keys(Vec<String>),
    Mouse { x: f64, y: f64, button: MouseButton },
}

impl Input {
    fn same_button(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Mouse { button, .. }, Self::Mouse { button: other, .. }) => button == other,
            _ => self == other,
        }
    }

    async fn send(
        &self,
        screen: &dyn ScreenCapability,
        pid: Option<i32>,
        action: PressAction,
    ) -> Result<()> {
        match (self, pid) {
            (Self::Keys(keys), Some(pid)) => screen.key_button_targeted(pid, keys, action).await,
            (Self::Keys(keys), None) => screen.key_button(keys, action).await,
            (Self::Mouse { x, y, button }, Some(pid)) => {
                screen
                    .mouse_button_targeted(pid, *x, *y, *button, action)
                    .await
            }
            (Self::Mouse { x, y, button }, None) => {
                screen.mouse_button(*x, *y, *button, action).await
            }
        }
    }
}

impl HeldInputs {
    pub async fn key_button(
        &self,
        platform: &dyn DesktopPlatform,
        session: Option<String>,
        pid: Option<i32>,
        keys: Vec<String>,
        action: PressAction,
    ) -> Result<()> {
        self.send(platform, session, pid, Input::Keys(keys), action)
            .await
    }

    pub async fn mouse_button(
        &self,
        platform: &dyn DesktopPlatform,
        session: Option<String>,
        pid: Option<i32>,
        x: f64,
        y: f64,
        button: MouseButton,
        action: PressAction,
    ) -> Result<()> {
        self.send(
            platform,
            session,
            pid,
            Input::Mouse { x, y, button },
            action,
        )
        .await
    }

    async fn send(
        &self,
        platform: &dyn DesktopPlatform,
        session: Option<String>,
        pid: Option<i32>,
        input: Input,
        action: PressAction,
    ) -> Result<()> {
        let screen = screen(platform)?;
        if action == PressAction::Click {
            return input.send(screen, pid, action).await;
        }
        let mut held = self.0.lock().await;
        let already_held = held.iter().position(|item| {
            item.session == session
                && item.input.same_button(&input)
                && item.target.as_ref().map(|target| target.pid) == pid
        });
        if action == PressAction::Release {
            if let Some(index) = already_held {
                release(platform, &held[index]).await?;
                held.remove(index);
                return Ok(());
            }
            return input.send(screen, pid, action).await;
        }
        let target = match pid {
            Some(pid) => Some(identity(platform, pid).await?.ok_or_else(|| {
                DesktopError::NotAvailable("target process exited before input press".into())
            })?),
            None => None,
        };
        if let Some(index) = already_held {
            if held[index].target == target {
                return input.send(screen, pid, action).await;
            }
            held.remove(index);
        }
        if held.len() >= 256 {
            return Err(DesktopError::NotAvailable(
                "too many outstanding input holds".into(),
            ));
        }
        held.push(HeldInput {
            session,
            target,
            input,
        });
        held.last()
            .expect("new input hold")
            .input
            .send(screen, pid, action)
            .await
    }

    pub async fn release(
        &self,
        platform: &dyn DesktopPlatform,
        session: Option<&str>,
    ) -> Result<()> {
        let mut held = self.0.lock().await;
        let mut failure = None;
        for index in (0..held.len()).rev() {
            if session.is_some_and(|session| held[index].session.as_deref() != Some(session)) {
                continue;
            }
            match release(platform, &held[index]).await {
                Ok(()) => {
                    held.remove(index);
                }
                Err(error) => {
                    failure = Some(error);
                }
            }
        }
        failure.map_or(Ok(()), Err)
    }
}

async fn release(platform: &dyn DesktopPlatform, held: &HeldInput) -> Result<()> {
    let pid = match &held.target {
        Some(target) => {
            if identity(platform, target.pid).await?.as_ref() != Some(target) {
                return Ok(());
            }
            Some(target.pid)
        }
        None => None,
    };
    held.input
        .send(screen(platform)?, pid, PressAction::Release)
        .await
}

async fn identity(
    platform: &dyn DesktopPlatform,
    pid: i32,
) -> Result<Option<DesktopProcessIdentity>> {
    platform
        .system()
        .ok_or_else(|| DesktopError::NotAvailable("target identity unavailable".into()))?
        .desktop_process_identity(pid)
        .await
}
