//! NSH bindings for the shared Terminal model. The host owns RPC and input I/O.

use aleph_protocol::pty::{
    PtyAppearance, PtyHistoryResponse, PtyScreenFrame, PTY_EXIT_TOPIC, PTY_SCREEN_TOPIC,
};
use nsh_core::{prelude::*, JsonValue};
use serde_json::json;
use shared_ui_logic::terminal::{
    history::{History, HistoryError, HistoryRead, HistoryTarget, TerminalRpcFailure},
    keymap::{encode_key, KeyAction},
    recovery::{Recovery, Request, RequestKind, TerminalConnection},
    session::encode_paste,
    tabs::TabModel,
};

#[class]
pub struct TerminalModel {
    worktree_id: Option<String>,
    exited: bool,
    recovery: Recovery,
    read: Option<Request>,
    mutation: Option<Request>,
    history: History,
    history_read: Option<HistoryRead>,
    appearance: Option<PtyAppearance>,
}

#[class]
impl TerminalModel {
    pub fn new() -> Self {
        Self {
            worktree_id: None,
            exited: false,
            recovery: Recovery::new(TabModel::default()),
            read: None,
            mutation: None,
            history: History::default(),
            history_read: None,
            appearance: None,
        }
    }

    /// Start a fresh view for one task. The host fences responses by model instance.
    pub fn bind_worktree(&mut self, id: String) {
        *self = Self::new();
        self.worktree_id = Some(id);
    }

    pub fn connect(&mut self, connected: bool, epoch: u64) {
        let connection = TerminalConnection { connected, epoch };
        if connection != self.recovery.current_connection() {
            self.read = None;
            self.appearance = None;
            self.recovery.connect(connection);
            self.invalidate_history();
        }
    }

    pub fn next(&mut self, now_ms: u64) -> JsonValue {
        if let Some(request) = self.recovery.next(now_ms) {
            let payload = request_payload(&request, self.worktree_id.as_deref());
            self.read = Some(request);
            payload
        } else {
            json!({"retry_at": self.recovery.retry_deadline(now_ms)})
        }
    }

    /// A saved selection can only be consumed after a successful list reconciliation.
    pub fn complete(
        &mut self,
        serial: u64,
        value: JsonValue,
        error: Option<String>,
        now_ms: u64,
    ) -> bool {
        let mut list_applied = false;
        let mut result = match error {
            Some(message) => Err(message),
            None => Ok(value),
        };
        if self
            .read
            .as_ref()
            .is_some_and(|read| read.serial() == serial)
        {
            if let Some(request) = self.read.take() {
                let mut exited = self.exited;
                let mut appearance = None;
                if self.recovery.accepts_current_list(&request) {
                    if let Ok(value) = &mut result {
                        if let Some(rows) =
                            value.get_mut("sessions").and_then(JsonValue::as_array_mut)
                        {
                            rows.retain(|row| {
                                row.get("worktree_id").and_then(JsonValue::as_str)
                                    == self.worktree_id.as_deref()
                            });
                            exited = self.worktree_id.is_some()
                                && rows.is_empty()
                                && value
                                    .get("exited")
                                    .and_then(JsonValue::as_bool)
                                    .unwrap_or(self.exited);
                        }
                        appearance = value
                            .get("appearance")
                            .and_then(|appearance| serde_json::from_value(appearance.clone()).ok());
                    }
                }
                list_applied = self.recovery.complete(request, result, now_ms);
                if list_applied {
                    self.exited = exited;
                    self.appearance = appearance;
                }
            }
        } else if self
            .mutation
            .as_ref()
            .is_some_and(|mutation| mutation.serial() == serial)
        {
            if let Some(request) = self.mutation.take() {
                if request.kind == RequestKind::Spawn && result.is_ok() {
                    self.exited = false;
                }
                self.recovery.complete_effect(request, result);
            }
        }
        self.invalidate_history();
        list_applied
    }

    pub fn select(&mut self, session_id: String) {
        self.recovery.select(&session_id);
        self.invalidate_history();
    }

    pub fn retry(&mut self) {
        self.recovery.retry();
    }

    pub fn mutation_settled(&mut self) {
        self.recovery.mutation_settled();
    }

    pub fn gesture(&mut self, close: Option<String>) -> JsonValue {
        if let Some(request) = self.recovery.gesture(close) {
            let payload = request_payload(&request, self.worktree_id.as_deref());
            self.mutation = Some(request);
            payload
        } else {
            JsonValue::Null
        }
    }

    pub fn event(&mut self, topic: String, data: JsonValue, now_ms: u64) {
        if matches!(topic.as_str(), PTY_SCREEN_TOPIC | PTY_EXIT_TOPIC)
            && data.get("worktree_id").and_then(JsonValue::as_str) != self.worktree_id.as_deref()
        {
            return;
        }
        match topic.as_str() {
            PTY_SCREEN_TOPIC => match serde_json::from_value::<PtyScreenFrame>(data) {
                Ok(frame) => self.recovery.frame(frame, now_ms),
                Err(_) => self.recovery.loss(now_ms, "Invalid terminal frame.".into()),
            },
            PTY_EXIT_TOPIC => {
                if let Some(session_id) = data.get("session_id").and_then(JsonValue::as_str) {
                    if self.worktree_id.is_some() && self.recovery.selected_id() == Some(session_id)
                    {
                        self.exited = true;
                    }
                    self.recovery.exited(session_id);
                }
            }
            "connection.warning" => self
                .recovery
                .loss(now_ms, "Terminal events interrupted.".into()),
            _ => {}
        }
        self.invalidate_history();
    }

    pub fn open_history(&mut self, older: bool) -> JsonValue {
        let read = if older {
            self.history.older()
        } else {
            self.history_target()
                .map(|target| self.history.open(target))
        };
        if let Some(read) = read {
            let mut params = json!(read.request());
            if let Some(id) = &self.worktree_id {
                params["worktree_id"] = json!(id);
            }
            self.history_read = Some(read);
            json!({"revision": self.history.revision(), "params": params})
        } else {
            JsonValue::Null
        }
    }

    pub fn complete_history(
        &mut self,
        revision: u64,
        value: JsonValue,
        error: Option<String>,
        code: Option<i32>,
    ) {
        if self.history.revision() != revision {
            return;
        }
        if let Some(read) = self.history_read.take() {
            let target = self.history_target();
            let result = match error {
                Some(message) => Err(TerminalRpcFailure { code, message }),
                None => serde_json::from_value::<PtyHistoryResponse>(value)
                    .map_err(|error| TerminalRpcFailure::local(error.to_string())),
            };
            self.history.finish(&read, target.as_ref(), result);
        }
    }

    pub fn close_history(&mut self) {
        self.history.close();
        self.history_read = None;
    }

    pub fn input_target(&self) -> JsonValue {
        let Some(session_id) = self.recovery.selected_id().filter(|_| self.recovery.ready) else {
            return JsonValue::Null;
        };
        let fence = self.recovery.fence();
        json!({
            "session_id": session_id,
            "epoch": fence.epoch,
            "selection_revision": fence.selection_revision,
        })
    }

    pub fn key(&self, key: String, ctrl: bool, alt: bool, shift: bool, meta: bool) -> JsonValue {
        match encode_key(&key, ctrl, alt, shift, meta) {
            KeyAction::Bytes(bytes) => json!(bytes),
            KeyAction::Browser => JsonValue::Null,
        }
    }

    pub fn paste(&self, text: String) -> JsonValue {
        let bracketed = self
            .recovery
            .screen
            .as_ref()
            .and_then(|screen| screen.bracketed_paste());
        json!(encode_paste(&text, bracketed))
    }

    pub fn view(&self) -> JsonValue {
        let tabs = self
            .recovery
            .tabs
            .tabs()
            .iter()
            .map(|tab| {
                json!({
                    "session_id": tab.session_id,
                    "title": tab.title,
                    "closed": tab.closed,
                })
            })
            .collect::<Vec<_>>();
        let screen = self
            .recovery
            .screen
            .as_ref()
            .filter(|_| self.recovery.ready)
            .map(|screen| {
                let (rows, cols) = screen.dims();
                json!({
                    "rows": (0..rows).map(|row| screen.row_runs(row)).collect::<Vec<_>>(),
                    "cols": cols,
                    "cursor": screen.cursor_visible().then(|| screen.cursor()),
                    "alt_screen": screen.alt_screen(),
                })
            });
        json!({
            "tabs": tabs,
            "appearance": self.appearance,
            "selected": self.recovery.selected_id(),
            "screen": screen,
            "connected": self.recovery.current_connection().connected,
            "covered": self.recovery.covered,
            "exited": self.exited,
            "stopped": self.recovery.stopped,
            "mutation_pending": self.recovery.effect_pending(),
            "error": self.recovery.error,
            "history": self.history.is_open().then(|| json!({
                "loading": self.history.loading,
                "page": self.history.page,
                "error": self.history.error.map(|error| match error {
                    HistoryError::Unsupported => "Terminal history is unavailable on this Gateway.",
                    HistoryError::Denied => "Terminal history access was denied.",
                    HistoryError::Failed => "Terminal history could not be loaded.",
                }),
            })),
        })
    }
}

impl TerminalModel {
    fn history_target(&self) -> Option<HistoryTarget> {
        let screen = self.recovery.screen.as_ref()?;
        if !self.recovery.ready || screen.alt_screen() {
            return None;
        }
        Some(HistoryTarget {
            session_id: self.recovery.selected_id()?.to_owned(),
            fence: self.recovery.fence(),
        })
    }

    fn invalidate_history(&mut self) {
        if self.history.is_open() && !self.history.matches_target(self.history_target().as_ref()) {
            self.close_history();
        }
    }
}

fn request_payload(request: &Request, worktree_id: Option<&str>) -> JsonValue {
    if request.kind == RequestKind::Subscribe {
        // The v1 feed already has coverage for this connection. NSH attaches
        // its topic listeners before acknowledging this read barrier.
        json!({"serial": request.serial(), "observe": true})
    } else {
        let (method, mut params) = request.rpc();
        if let Some(id) = worktree_id {
            params["worktree_id"] = json!(id);
        }
        json!({"serial": request.serial(), "method": method, "params": params})
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn worktree_pty_ownership_recovers_exit_and_refreshes_late_mutations() {
        let mut model = TerminalModel::new();
        for epoch in 1..=2 {
            model.bind_worktree("a".into());
            model.connect(true, epoch);
            let observe = model.next(0);
            model.complete(
                observe["serial"].as_u64().unwrap(),
                JsonValue::Null,
                None,
                0,
            );
            let list = model.next(0);
            model.complete(
                list["serial"].as_u64().unwrap(),
                json!({"sessions":[],"exited":true}),
                None,
                0,
            );
            assert_eq!(model.view()["exited"], true);
            assert!(model.input_target().is_null());
        }
        model.mutation_settled();
        let stale = model.next(0);
        model.mutation_settled();
        assert!(!model.complete(
            stale["serial"].as_u64().unwrap(),
            json!({"sessions":[]}),
            None,
            0,
        ));
        assert_eq!(model.view()["exited"], true);
        let refresh = model.next(0);
        assert_eq!(refresh["method"], "pty.list");
        assert!(model.complete(refresh["serial"].as_u64().unwrap(), json!({"sessions":[{
            "worktree_id":"a", "session_id":"replacement", "shell":"sh", "created_at":0,"closed":false
        }]}), None, 0));
        assert_eq!(model.view()["exited"], false);
        assert_eq!(model.view()["selected"], "replacement");

        model.mutation_settled();
        let invalid = model.next(0);
        assert_eq!(invalid["method"], "pty.list");
        assert!(!model.complete(
            invalid["serial"].as_u64().unwrap(),
            json!({"sessions":[], "exited":true, "appearance":"invalid"}),
            None,
            0,
        ));
        assert_eq!(model.view()["selected"], "replacement");
        assert_eq!(model.view()["exited"], false);
    }

    #[test]
    fn worktree_pty_ownership_scopes_panel_requests_and_events() {
        let mut model = TerminalModel::new();
        model.bind_worktree("a".into());
        model.connect(true, 1);
        let observe = model.next(0);
        model.complete(
            observe["serial"].as_u64().unwrap(),
            JsonValue::Null,
            None,
            0,
        );
        let list = model.next(0);
        assert_eq!(list["params"], json!({"worktree_id":"a"}));
        let row = |id| json!({"session_id":id, "worktree_id":id, "shell":"sh", "created_at":0, "closed":false});
        model.complete(
            list["serial"].as_u64().unwrap(),
            json!({"sessions":[row("b"), row("a")]}),
            None,
            0,
        );
        let attach = model.next(0);
        assert_eq!(
            attach["params"],
            json!({"worktree_id":"a", "session_id":"a"})
        );
        assert_eq!(model.view()["tabs"].as_array().unwrap().len(), 1);
        model.complete(
            attach["serial"].as_u64().unwrap(),
            json!({"rows":4,"cols":8,"seq":0,"patch":{},"scrollback_len":0}),
            None,
            0,
        );
        assert_eq!(model.open_history(false)["params"]["worktree_id"], "a");
        model.event(
            PTY_EXIT_TOPIC.into(),
            json!({"session_id":"a", "worktree_id":"b"}),
            0,
        );
        assert_eq!(model.input_target()["session_id"], "a");
        model.event(
            PTY_EXIT_TOPIC.into(),
            json!({"session_id":"a", "worktree_id":"a"}),
            0,
        );
        assert!(model.input_target().is_null());
        assert_eq!(model.view()["exited"], true);
        assert_eq!(model.gesture(None)["params"]["worktree_id"], "a");
    }
}
