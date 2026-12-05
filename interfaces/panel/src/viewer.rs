//! NSH bindings for the read-only Viewer session. The Web host owns browser I/O.

use aleph_protocol::browser_live::{
    ConsumeFragmentNonceResponse, ExchangeViewerGrantResponse, ViewerWsFrame,
};
use base64::{engine::general_purpose::STANDARD, Engine};
use nsh_core::{prelude::*, JsonValue};
use serde_json::json;
use shared_ui_logic::browser_viewer::{
    session::{CloseReason, SessionPhase, ViewerSession, AUTH_TIMEOUT_MS},
    transport::{
        classify_status, classify_text, decode_response, jpeg_data_url, StepError, StepOutcome,
        TextAction, BINARY_MESSAGE_MAX_BYTES, REQUEST_TIMEOUT_MS, RESPONSE_MAX_BYTES,
        TEXT_MESSAGE_MAX_BYTES,
    },
};

#[class]
pub struct ViewerModel {
    session: Option<ViewerSession>,
}

#[class]
impl ViewerModel {
    pub fn new() -> Self {
        Self { session: None }
    }

    pub fn begin(&mut self, origin: String, fragment: String) -> JsonValue {
        self.session = ViewerSession::from_location(&origin, &fragment).ok();
        let Some(session) = &mut self.session else {
            return json!({"state": "invalid"});
        };
        match session.begin_consume() {
            Ok(body) => json!({
                "url": session.endpoints().consume_url(), "body": body,
                "timeout": REQUEST_TIMEOUT_MS, "limit": RESPONSE_MAX_BYTES,
            }),
            Err(_) => self.finish("invalid"),
        }
    }

    pub fn consumed(&mut self, status: u16, body: String) -> JsonValue {
        let response = classify_status(status)
            .and_then(|()| decode_response::<ConsumeFragmentNonceResponse>(&body));
        let response = match response {
            Ok(response) => response,
            Err(error) => return self.step_error(error),
        };
        let Some(session) = &mut self.session else {
            return self.finish("failed");
        };
        match session.accept_consume_response(response) {
            Ok(body) => json!({
                "url": session.endpoints().exchange_url(), "body": body,
                "timeout": REQUEST_TIMEOUT_MS, "limit": RESPONSE_MAX_BYTES,
            }),
            Err(_) => self.finish("invalid"),
        }
    }

    pub fn exchanged(&mut self, status: u16, body: String) -> JsonValue {
        let response = classify_status(status)
            .and_then(|()| decode_response::<ExchangeViewerGrantResponse>(&body));
        let response = match response {
            Ok(response) => response,
            Err(error) => return self.step_error(error),
        };
        let Some(session) = &mut self.session else {
            return self.finish("failed");
        };
        if session.accept_exchange_response(response).is_err() {
            return self.finish("invalid");
        }
        match session.take_auth_hello() {
            Ok(hello) => json!({
                "url": session.endpoints().ws_url(), "hello": hello.as_str(),
                "timeout": AUTH_TIMEOUT_MS, "binaryLimit": BINARY_MESSAGE_MAX_BYTES,
                "textLimit": TEXT_MESSAGE_MAX_BYTES,
            }),
            Err(_) => self.finish("failed"),
        }
    }

    pub fn text(&mut self, text: String) -> JsonValue {
        let Some(session) = &mut self.session else {
            return JsonValue::Null;
        };
        if session.phase() == SessionPhase::Exchanged {
            return match session.accept_auth_text(&text) {
                Ok(()) => json!({"state": "live"}),
                Err(_) => self.finish("failed"),
            };
        }
        match classify_text(&text) {
            TextAction::Closed => self.finish("closed"),
            TextAction::Failed => self.finish("failed"),
            TextAction::Ignore => JsonValue::Null,
        }
    }

    pub fn frame(&mut self, encoded: String) -> JsonValue {
        let Some(session) = &mut self.session else {
            return JsonValue::Null;
        };
        if encoded.len() > BINARY_MESSAGE_MAX_BYTES.div_ceil(3) * 4 {
            return JsonValue::Null;
        }
        let Ok(bytes) = STANDARD.decode(encoded) else {
            return JsonValue::Null;
        };
        if bytes.len() > BINARY_MESSAGE_MAX_BYTES || session.accept_binary_frame(&bytes).is_err() {
            return JsonValue::Null;
        }
        session.frame().map_or(
            JsonValue::Null,
            |frame| json!({"src": jpeg_data_url(frame.jpeg())}),
        )
    }

    /// Decode the same framed image over the authenticated Desktop RPC.
    pub fn selection_frame(&self, encoded: String) -> JsonValue {
        if encoded.len() > BINARY_MESSAGE_MAX_BYTES.div_ceil(3) * 4 {
            return JsonValue::Null;
        }
        let Ok(bytes) = STANDARD.decode(encoded) else {
            return JsonValue::Null;
        };
        let Ok(frame) = ViewerWsFrame::decode(&bytes) else {
            return JsonValue::Null;
        };
        json!({
            "src": jpeg_data_url(&frame.jpeg_payload),
            "resource_id": frame.header.resource_id,
            "viewport": frame.header.viewport_css_px,
            "frame": frame.header.frame_ref(),
        })
    }

    pub fn end(&mut self) -> JsonValue {
        let state = match self.session.as_ref().map(ViewerSession::phase) {
            Some(SessionPhase::Authenticated) => "closed",
            _ => "failed",
        };
        self.finish(state)
    }
}

impl ViewerModel {
    fn finish(&mut self, state: &'static str) -> JsonValue {
        if let Some(mut session) = self.session.take() {
            session.close(CloseReason::Local);
        }
        json!({"state": state})
    }

    fn step_error(&mut self, error: StepError) -> JsonValue {
        self.finish(match error.outcome() {
            StepOutcome::InvalidLink => "invalid",
            StepOutcome::Failed => "failed",
        })
    }
}
