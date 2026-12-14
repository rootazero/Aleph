//! Direct client commands and the per-window appearance subscription.
use super::{
    appearance_scope::AppearanceScope,
    console_font::{ConsoleFont, FontOutcome},
    terminal_font::{self, Host},
    theme, AlephClient, AppState,
};
use shared_ui_logic::prefs::{
    config::{parse_config, ConfigCommand, Edit, Surface},
    store::{AppearanceStore, Change, Snapshot, Subscription},
};
use std::{collections::VecDeque, future::Future, pin::Pin};
use tokio::sync::mpsc;

type Reply = Result<(Surface, String, Snapshot, bool, bool), String>;
type Pending<'a> = Pin<Box<dyn Future<Output = Reply> + Send + 'a>>;

/// Poll only the first job. Other terminal and Gateway events remain responsive.
#[derive(Default)]
pub(super) struct Commands<'a>(VecDeque<Pending<'a>>);

impl<'a> Commands<'a> {
    pub(super) fn submit(
        &mut self,
        client: &'a AlephClient,
        session: &str,
        input: &str,
        console: bool,
    ) -> Result<(), String> {
        if self.0.len() >= 8 {
            return Err("Appearance commands busy, try again shortly".into());
        }
        use ConfigCommand::{Edit as ChangeCommand, List, Query};
        let cmd = parse_config(input)
            .ok_or("Expected a single-line /config command")?
            .map_err(|e| e.to_string())?;
        let target = match cmd {
            Query { target, .. } | ChangeCommand { target, .. } => target,
            _ => Surface::Tui,
        };
        // Pin the submitting connection before the queue can yield to a reconnect.
        let verify = (target == Surface::Desktop || matches!(cmd, List))
            .then(|| AppearanceScope::verify_desktop(client));
        let edit_font = matches!(
            cmd,
            ChangeCommand {
                edit: Edit::Family(_) | Edit::Size(_) | Edit::ResetFont,
                ..
            }
        );
        let host = terminal_font::for_session(session);
        self.0.push_back(Box::pin(async move {
            let scope = match verify {
                Some(check) => check.await,
                None => AppearanceScope::default(),
            };
            let (message, value, explicit) = tokio::task::spawn_blocking(move || {
                let store = AppearanceStore::local().map_err(|e| e.to_string())?;
                execute_local(&store, &host, &scope, target, cmd, console)
            })
            .await
            .map_err(|e| e.to_string())??;
            Ok((target, message, value, explicit, edit_font))
        }));
        Ok(())
    }
    pub(super) async fn next(&mut self) -> Reply {
        let Some(job) = self.0.front_mut() else {
            return std::future::pending().await;
        };
        let result = job.await;
        self.0.pop_front();
        result
    }
}

pub(super) struct Appearance {
    console: ConsoleFont,
    last_font: (Option<String>, Option<u8>),
    font_status: String,
    revision: u64,
    theme_revision: u64,
    _watch: Option<Subscription>,
    tx: mpsc::Sender<()>,
    pub(super) rx: mpsc::Receiver<()>,
}
impl Appearance {
    pub(super) fn start(state: &mut AppState) -> Self {
        let (tx, rx) = mpsc::channel(1);
        let wake = tx.clone();
        let watch = AppearanceStore::local().and_then(|store| {
            store.watch(Surface::Tui, move |_| {
                let _ = wake.try_send(());
            })
        });
        if let Err(error) = &watch {
            state.add_system_message(format!("Live appearance updates unavailable: {error}"));
        }
        let this = Self {
            console: ConsoleFont::capture(),
            last_font: (None, None),
            font_status: String::new(),
            revision: 0,
            theme_revision: theme::boot_revision(),
            _watch: watch.ok(),
            tx,
            rx,
        };
        this.refresh();
        this
    }
    pub(super) fn direct_console(&self) -> bool {
        self.console.available()
    }
    pub(super) fn refresh(&self) {
        let _ = self.tx.try_send(());
    }
    pub(super) async fn reconcile(&mut self, state: &mut AppState) {
        let result =
            tokio::task::spawn_blocking(|| AppearanceStore::local()?.read(Surface::Tui)).await;
        match result {
            Ok(Ok(snapshot)) => self.apply(state, &snapshot, false, false),
            Ok(Err(error)) => state.add_system_message(format!("Appearance unchanged: {error}")),
            Err(error) => state.add_system_message(error.to_string()),
        }
    }
    fn apply(&mut self, state: &mut AppState, value: &Snapshot, explicit: bool, edit_font: bool) {
        if value.revision < self.revision {
            return;
        }
        self.revision = value.revision;
        let font = (value.family().map(str::to_owned), value.points());
        if cfg!(windows) && (edit_font || self.last_font != font) {
            self.last_font = font;
            self.font_status = match self.console.apply_points(value.family(), value.points()) {
                FontOutcome::Applied(actual) => format!("Console applied: {actual} px"),
                FontOutcome::Unsupported(hint) => hint.into(),
                FontOutcome::Substituted(actual) => {
                    format!("Console substituted {actual} px; restored previous font")
                }
                FontOutcome::Failed(error) => format!("Console font error: {error}"),
                FontOutcome::Unchanged => String::new(),
            };
            if !edit_font && !self.font_status.is_empty() {
                state.add_system_message(self.font_status.clone());
            }
        }
        if !explicit && value.theme_revision <= self.theme_revision {
            return;
        }
        if let Some(name) = &value.theme {
            match theme::select_theme(name) {
                Ok(()) => {
                    self.theme_revision = value.theme_revision;
                    state.invalidate_rendered_lines();
                }
                Err(error) => state.add_system_message(format!("Saved theme unavailable: {error}")),
            }
        }
    }
    pub(super) fn finish(&mut self, state: &mut AppState, reply: Reply) {
        let message = match reply {
            Ok((Surface::Tui, mut message, value, explicit, edit_font)) => {
                self.apply(state, &value, explicit, edit_font);
                if !self.font_status.is_empty() {
                    message.push_str(" · ");
                    message.push_str(&self.font_status);
                }
                format!("{message} · active theme {}", theme::current_theme_name())
            }
            Ok((Surface::Desktop, message, ..)) => message,
            Err(e) => format!("/config: {e}"),
        };
        state.add_system_message(message);
    }
}

fn execute_local(
    store: &AppearanceStore,
    host: &Host,
    scope: &AppearanceScope,
    target: Surface,
    cmd: ConfigCommand,
    console: bool,
) -> Result<(String, Snapshot, bool), String> {
    let allowed = || target == Surface::Tui || scope.allows_desktop();
    let denied = "Desktop settings require a verified local Gateway and Desktop IPC";
    if !allowed() {
        return Err(denied.into());
    }
    let explicit = matches!(
        cmd,
        ConfigCommand::Edit {
            edit: Edit::TuiTheme(_) | Edit::ResetTheme,
            ..
        }
    );
    let snapshot = match &cmd {
        ConfigCommand::Edit { edit, .. } => {
            store.update(target, Change::Edit(edit.clone()), allowed)
        }
        _ => store.read(target),
    }
    .map_err(|e| e.to_string())?;
    if !allowed() {
        return Err(denied.into());
    }
    let family = snapshot.family().unwrap_or("system");
    let message = if target == Surface::Desktop {
        let a = snapshot.desktop();
        format!("Desktop saved · font {family} {:?} · theme {:?} ({:?}/{:?}) · check Desktop for applied values",a.text_size(),a.scheme,a.light,a.dark)
    } else {
        let plan = terminal_font::plan_font(host, snapshot.family(), snapshot.points());
        if matches!(cmd, ConfigCommand::ReopenTui) {
            plan.reopen().map_err(|e| e.to_string())?;
            "Requested a new foot window. This session remains open.".into()
        } else {
            let help = if matches!(cmd, ConfigCommand::List) {
                if scope.allows_desktop() {
                    "/config font|theme tui|desktop · "
                } else {
                    "/config font|theme tui · "
                }
            } else {
                ""
            };
            let status = if plan.can_reopen() {
                " · /config font tui reopen"
            } else {
                ""
            };
            let size = snapshot
                .points()
                .map_or_else(|| "system".to_owned(), |n| format!("{n} pt"));
            let theme = snapshot.theme.as_deref().unwrap_or("amber");
            if console {
                format!("{help}TUI saved · font {family} · {size} · theme {theme}")
            } else {
                format!("{help}TUI saved · font {family} ({:?}) · {size} ({:?}) · theme {theme}{status} {}", plan.family, plan.size, plan.reason.unwrap_or_default())
            }
        }
    };
    Ok((message, snapshot, explicit))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn appearance_command_survives_an_interleaved_terminal_event() {
        let mut queue = Commands::default();
        let (tx, rx) = tokio::sync::oneshot::channel();
        queue
            .0
            .push_back(Box::pin(async move { Err(rx.await.unwrap()) }));
        queue.0.push_back(Box::pin(async { Err("second".into()) }));
        tokio::select! {
            biased;
            _ = queue.next() => panic!("pending command must not bypass the first job"),
            _ = tokio::task::yield_now() => (),
        }
        tx.send("first".into()).unwrap();
        assert_eq!(queue.next().await.unwrap_err(), "first");
        assert_eq!(queue.next().await.unwrap_err(), "second");
    }

    #[test]
    fn appearance_config_is_local_and_denies_a_peer_without_proof() {
        let home = tempfile::tempdir().unwrap();
        let store = AppearanceStore::new(home.path().into());
        let host = terminal_font::for_session("test");
        let scope = AppearanceScope::default();
        let run = |target, input| {
            execute_local(
                &store,
                &host,
                &scope,
                target,
                parse_config(input).unwrap().unwrap(),
                false,
            )
        };
        assert!(run(Surface::Desktop, "/config theme desktop dark").is_err());
        assert_eq!(store.read(Surface::Desktop).unwrap().revision, 0);
        let (_, theme, explicit) = run(Surface::Tui, "/config theme tui jade").unwrap();
        assert!(explicit);
        let (notice, font, explicit) = run(Surface::Tui, "/config font tui size 14").unwrap();
        assert!(!explicit);
        assert!(notice.contains("14 pt"));
        assert_eq!(theme.theme_revision, font.theme_revision);
        assert_eq!(font.theme.as_deref(), Some("jade"));
    }
}
