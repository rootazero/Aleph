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
            recovery: Recovery::new(TabModel::default()),
            read: None,
            mutation: None,
            history: History::default(),
            history_read: None,
            appearance: None,
        }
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
            let payload = request_payload(&request);
            self.read = Some(request);
            payload
        } else {
            json!({"retry_at": self.recovery.retry_deadline(now_ms)})
        }
    }

    pub fn complete(&mut self, serial: u64, value: JsonValue, error: Option<String>, now_ms: u64) {
        let result = match error {
            Some(message) => Err(message),
            None => Ok(value),
        };
        if self
            .read
            .as_ref()
            .is_some_and(|read| read.serial() == serial)
        {
            if let Some(request) = self.read.take() {
                if request.kind == RequestKind::List && self.recovery.accepts(&request) {
                    if let Ok(value) = &result {
                        self.appearance = value
                            .get("appearance")
                            .and_then(|appearance| serde_json::from_value(appearance.clone()).ok());
                    }
                }
                self.recovery.complete(request, result, now_ms);
            }
        } else if self
            .mutation
            .as_ref()
            .is_some_and(|mutation| mutation.serial() == serial)
        {
            if let Some(request) = self.mutation.take() {
                self.recovery.complete_effect(request, result);
            }
        }
        self.invalidate_history();
    }

    pub fn select(&mut self, session_id: String) {
        self.recovery.select(&session_id);
        self.invalidate_history();
    }

    pub fn retry(&mut self) {
        self.recovery.retry();
    }

    pub fn gesture(&mut self, close: Option<String>) -> JsonValue {
        if let Some(request) = self.recovery.gesture(close) {
            let payload = request_payload(&request);
            self.mutation = Some(request);
            payload
        } else {
            JsonValue::Null
        }
    }

    pub fn event(&mut self, topic: String, data: JsonValue, now_ms: u64) {
        match topic.as_str() {
            PTY_SCREEN_TOPIC => match serde_json::from_value::<PtyScreenFrame>(data) {
                Ok(frame) => self.recovery.frame(frame, now_ms),
                Err(_) => self.recovery.loss(now_ms, "Invalid terminal frame.".into()),
            },
            PTY_EXIT_TOPIC => {
                if let Some(session_id) = data.get("session_id").and_then(JsonValue::as_str) {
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
            let params = read.request();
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

fn request_payload(request: &Request) -> JsonValue {
    if request.kind == RequestKind::Subscribe {
        // The v1 feed already has coverage for this connection. NSH attaches
        // its topic listeners before acknowledging this read barrier.
        json!({"serial": request.serial(), "observe": true})
    } else {
        let (method, params) = request.rpc();
        json!({"serial": request.serial(), "method": method, "params": params})
    }
}
