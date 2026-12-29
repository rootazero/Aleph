use nsh_core::{prelude::*, JsonValue};
use shared_ui_logic::panel::workbench::{WorkbenchModel as State, WorkspaceEffect};

/// Keeps resource requests and local editor state for one mounted chat.
#[class]
pub struct WorkbenchModel {
    state: State,
}

#[class]
impl WorkbenchModel {
    /// Creates a model with no active session.
    pub fn new() -> Self {
        Self {
            state: State::default(),
        }
    }

    /// Dispatches a workspace event and returns the shared model effect.
    pub fn dispatch(&mut self, mut event: JsonValue) -> JsonValue {
        // Research, simulation and office resources send decimal strings so revisions never round through a JS number.
        let decimal = matches!(
            event.pointer("/key/kind").and_then(JsonValue::as_str),
            Some("research" | "sheet" | "document" | "surface" | "simulation")
        );
        if decimal {
            for path in ["/result/revision", "/revision"] {
                if let Some(value) = event.pointer_mut(path) {
                    if let Some(n) = value.as_str().and_then(|s| s.parse::<u64>().ok()) {
                        *value = JsonValue::from(n);
                    }
                }
            }
        }
        let effect = match serde_json::from_value(event) {
            Ok(event) => self.state.reduce(event),
            Err(_) => WorkspaceEffect::Explain {
                reason: "invalid_event",
            },
        };
        let mut response = serde_json::json!(effect);
        if decimal {
            for path in ["/resource/revision", "/viewport/base_revision"] {
                if let Some(value) = response.pointer_mut(path) {
                    *value = JsonValue::String(value.to_string());
                }
            }
        }
        response["pinned"] = JsonValue::Bool(self.state.pinned());
        let proposals = self.state.proposals();
        let mut items = serde_json::json!(proposals);
        for (item, resource) in items.as_array_mut().unwrap().iter_mut().zip(proposals) {
            if matches!(
                item["key"]["kind"].as_str(),
                Some("research" | "sheet" | "document" | "surface" | "simulation")
            ) {
                item["revision"] = JsonValue::String(resource.revision.to_string());
            }
        }
        response["proposals"] = items;
        response
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn workbench_dispatch_requires_current_read() {
        let mut model = WorkbenchModel::new();
        let key = json!({"session":"s","kind":"canvas","id":"doc"});
        let scope = json!({"endpoint":"ipc","subject":"me","connection":"1","project":"p","project_generation":1,"session":"s","run":"r","generation":1});
        let projection = crate::PanelModel::view(
            json!({"revision":0,"declarations":[]}),
            None,
            json!({"workspace_v1":false,"connected":true}),
        );
        assert_eq!(projection["workspace"].as_array().unwrap().len(), 8);
        let switch = json!({"type":"switch","scope":scope,"workspace":projection["workspace"]});
        assert_eq!(model.dispatch(switch)["effect"], "keep");
        let begin = json!({"type":"open","scope":scope,"key":key});
        let id = model.dispatch(begin)["request"].as_u64().unwrap();
        let reply = json!({"type":"resolve","scope":scope,"key":key,"request":id,"result":{"status":"granted","revision":3},"activity":idle()});
        let show = model.dispatch(reply.clone());
        assert_eq!(show["effect"], "show");
        assert_eq!(show["resource"]["key"], key);
        assert_eq!(model.dispatch(reply)["effect"], "keep");
        model.dispatch(json!({"type":"save","scope":scope,"key":key,"revision":3,"viewport":{"draft":"mine","zoom":1.0,"scroll":1}}));
        let reopen = |model: &mut WorkbenchModel| {
            let next = model.dispatch(json!({"type":"open","scope":scope,"key":key}));
            model.dispatch(json!({
                "type":"resolve", "scope":scope, "key":key, "request":next["request"],
                "result":{"status":"granted","revision":4}, "activity":idle()
            }))
        };
        let mut updated = reopen(&mut model);
        assert_eq!(updated["viewport"]["draft"], "mine");
        assert_eq!(updated["viewport"]["base_revision"], 3);
        updated["viewport"]["scroll"] = json!(42);
        let saved = model.dispatch(json!({
            "type":"save", "scope":scope, "key":key, "revision":4, "viewport":updated["viewport"]
        }));
        assert_eq!(saved["effect"], "keep");
        assert_eq!(reopen(&mut model)["viewport"], updated["viewport"]);
        assert_eq!(model.dispatch(json!({"type":"open"}))["effect"], "explain");
    }
    fn idle() -> serde_json::Value {
        json!({"editing":false,"composing":false,"dirty":false,"opening":false,"fullscreen":false,"team":false,"background":false})
    }
}
