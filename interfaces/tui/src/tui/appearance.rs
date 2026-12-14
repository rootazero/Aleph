//! Direct client commands and the per-window appearance subscription.
use super::{
    appearance_scope::AppearanceScope,
    terminal_font::{self, Host},
    theme, AlephClient, AppState,
};
use shared_ui_logic::prefs::{
    config::{parse_config, ConfigCommand, Edit, Surface},
    store::{AppearanceStore, Change, Snapshot, Subscription},
};
use std::{collections::VecDeque, future::Future, pin::Pin};
use tokio::sync::mpsc;

type Reply = Result<(Surface, String, Snapshot, bool), String>;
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
    ) -> Result<(), String> {
        if self.0.len() >= 8 {
            return Err("Appearance commands busy, try again shortly".into());
        }
        use ConfigCommand::*;
        let cmd = parse_config(input)
            .ok_or("Expected a single-line /config command")?
            .map_err(|e| e.to_string())?;
        let target = match cmd {
            Query { target, .. } | Edit { target, .. } => target,
            _ => Surface::Tui,
        };
        // Pin the submitting connection before the queue can yield to a reconnect.
        let verify = (target == Surface::Desktop || matches!(cmd, List))
            .then(|| AppearanceScope::verify_desktop(client));
        let host = terminal_font::for_session(session);
        self.0.push_back(Box::pin(async move {
            let scope = match verify {
                Some(check) => check.await,
                None => AppearanceScope::default(),
            };
            let (message, value, explicit) = tokio::task::spawn_blocking(move || {
                let store = AppearanceStore::local().map_err(|e| e.to_string())?;
                execute_local(&store, &host, &scope, target, cmd)
            })
            .await
            .map_err(|e| e.to_string())??;
            Ok((target, message, value, explicit))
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
            revision: 0,
            theme_revision: theme::boot_revision(),
            _watch: watch.ok(),
            tx,
            rx,
        };
        this.refresh();
        this
    }
    pub(super) fn refresh(&self) {
        let _ = self.tx.try_send(());
    }
    pub(super) async fn reconcile(&mut self, state: &mut AppState) {
        let result =
            tokio::task::spawn_blocking(|| AppearanceStore::local()?.read(Surface::Tui)).await;
        match result {
            Ok(Ok(snapshot)) => self.apply(state, &snapshot, false),
            Ok(Err(error)) => state.add_system_message(format!("Appearance unchanged: {error}")),
            Err(error) => state.add_system_message(error.to_string()),
        }
    }
    fn apply(&mut self, state: &mut AppState, value: &Snapshot, explicit: bool) {
        if value.revision < self.revision {
            return;
        }
        self.revision = value.revision;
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
            Ok((Surface::Tui, message, value, explicit)) => {
                self.apply(state, &value, explicit);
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
            format!(
                "{help}TUI saved · font {family} ({:?}) · {size} ({:?}) · theme {}{status} {}",
                plan.family,
                plan.size,
                snapshot.theme.as_deref().unwrap_or("amber"),
                plan.reason.unwrap_or_default()
            )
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
