use aleph_protocol::workbench::{ResourceKind, Revision};
use nsh_core::{prelude::*, JsonValue};
use shared_ui_logic::panel::workbench::{WorkbenchModel as State, WorkspaceEffect, WorkspaceEvent};

fn decimal_revision(resource: &JsonValue) -> bool {
    matches!(
        resource.pointer("/key/kind").and_then(JsonValue::as_str),
        Some("research" | "sheet" | "document" | "surface" | "simulation" | "application")
    )
}

fn decode_event(mut event: JsonValue, decimal: bool) -> Option<WorkspaceEvent> {
    let application = event.pointer("/key/kind").and_then(JsonValue::as_str) == Some("application");
    if decimal {
        for path in ["/result/revision", "/revision"] {
            if let Some(value) = event.pointer_mut(path) {
                if application {
                    let Revision(n) = serde_json::from_value(value.take()).ok()?;
                    if n == 0 {
                        return None;
                    }
                    *value = JsonValue::from(n);
                } else if let Some(n) = value.as_str().and_then(|s| s.parse::<u64>().ok()) {
                    *value = JsonValue::from(n);
                }
            }
        }
    }
    let event = serde_json::from_value(event).ok()?;
    // Serde also accepts positional keys and externally tagged unit variants.
    match &event {
        WorkspaceEvent::Open { key, .. }
        | WorkspaceEvent::Offer { key, .. }
        | WorkspaceEvent::Resolve { key, .. }
        | WorkspaceEvent::Save { key, .. }
        | WorkspaceEvent::RevokeResource { key, .. }
            if key.kind == ResourceKind::Application && !application =>
        {
            None
        }
        _ => Some(event),
    }
}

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
    pub fn dispatch(&mut self, event: JsonValue) -> JsonValue {
        // Legacy positional keys and map variants expect numeric revisions in replies.
        let decimal = decimal_revision(&event);
        let effect = match decode_event(event, decimal) {
            Some(event) => self.state.reduce(event),
            None => WorkspaceEffect::Explain {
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
            if decimal_revision(item) {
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

    #[test]
    fn application_dispatch_preserves_only_canonical_positive_decimal_revisions() {
        let mut model = WorkbenchModel::new();
        let scope = json!({"endpoint":"ipc","subject":"me","connection":"1","project":"p","project_generation":1,"session":"s","run":"r","generation":1});
        let key = json!({"session":"s","kind":"application","id":"app"});
        model.dispatch(json!({"type":"switch","scope":scope,"workspace":[{"id":"catalog","status":"enabled","documentKind":"surface","accepts":["surface"]}]}));
        let open = json!({"type":"open","scope":scope,"key":key});
        let resolve = |request: &JsonValue, revision: JsonValue| json!({"type":"resolve","scope":scope,"key":key,"request":request,"result":{"status":"granted","revision":revision},"activity":idle()});
        let large = "9007199254740993";
        let offer = model.dispatch(json!({"type":"offer","scope":scope,"key":key}));
        let mut busy = resolve(&offer["request"], json!(large));
        busy["activity"]["editing"] = json!(true);
        let hint = model.dispatch(busy);
        assert_eq!(hint["effect"], "hint");
        assert_eq!(hint["resource"]["revision"], large);
        assert_eq!(hint["proposals"][0]["revision"], large);
        let request = model.dispatch(open.clone());
        for invalid in [
            json!(0),
            json!(1),
            json!(9007199254740992u64),
            json!("0"),
            json!("01"),
            json!("+1"),
            json!(" 1"),
            json!("1.0"),
            json!("18446744073709551616"),
        ] {
            assert_eq!(
                model.dispatch(resolve(&request["request"], invalid.clone()))["reason"],
                "invalid_event",
                "{invalid}"
            );
        }
        let show = model.dispatch(resolve(&request["request"], json!(large)));
        assert_eq!(show["resource"]["revision"], large);
        assert_eq!(show["resource"]["view"], "catalog");
        let mut save = json!({"type":"save","scope":scope,"key":key,"revision":large,"viewport":{"draft":"mine","zoom":1.0,"scroll":1}});
        assert_eq!(model.dispatch(save.clone())["effect"], "keep");
        save["revision"] = json!(9007199254740993u64);
        assert_eq!(model.dispatch(save)["reason"], "invalid_event");
        for revision in ["18446744073709551615", "1"] {
            let request = model.dispatch(open.clone());
            let show = model.dispatch(resolve(&request["request"], json!(revision)));
            assert_eq!(show["resource"]["revision"], revision);
            assert_eq!(show["viewport"]["base_revision"], large);
        }
    }

    #[test]
    fn application_dispatch_rejects_alternate_keys_before_consuming_requests() {
        let scope = json!({"endpoint":"ipc","subject":"me","connection":"1","project":"p","project_generation":1,"session":"s","run":"r","generation":1});
        let key = json!({"session":"s","kind":"application","id":"app"});
        for alternate in [
            json!(["s", "application", "app"]),
            json!({"session":"s","kind":{"application":null},"id":"app"}),
        ] {
            let mut model = WorkbenchModel::new();
            model.dispatch(json!({"type":"switch","scope":scope,"workspace":[{"id":"catalog","status":"enabled","documentKind":"surface","accepts":["surface"]}]}));
            let open = json!({"type":"open","scope":scope,"key":key});
            let pending = model.dispatch(open);
            let resolve = |request: &JsonValue| json!({"type":"resolve","scope":scope,"key":key,"request":request,"result":{"status":"granted","revision":"1"},"activity":idle()});
            let mut invalid = resolve(&pending["request"]);
            invalid["key"] = alternate.clone();
            invalid["result"]["revision"] = json!(1);
            for event in [
                invalid,
                json!({"type":"offer","scope":scope,"key":alternate}),
                json!({"type":"open","scope":scope,"key":alternate}),
                json!({"type":"revoke_resource","scope":scope,"key":alternate}),
            ] {
                assert_eq!(
                    model.dispatch(event.clone())["reason"],
                    "invalid_event",
                    "{event}"
                );
            }
            let show = model.dispatch(resolve(&pending["request"]));
            assert_eq!(show["resource"]["revision"], "1");
            let save = json!({"type":"save","scope":scope,"key":alternate,"revision":1,"viewport":{"scroll":7,"zoom":1.0}});
            assert_eq!(model.dispatch(save)["reason"], "invalid_event");
        }
    }

    #[test]
    fn workbench_dispatch_retains_legacy_document_key_forms() {
        let mut model = WorkbenchModel::new();
        let scope = json!({"endpoint":"ipc","subject":"me","connection":"1","project":"p","project_generation":1,"session":"s","run":"r","generation":1});
        model.dispatch(json!({"type":"switch","scope":scope,"workspace":[{"id":"canvas","status":"enabled","documentKind":"canvas","accepts":[]}]}));
        let pending =
            model.dispatch(json!({"type":"open","scope":scope,"key":["s","canvas","doc"]}));
        let show = model.dispatch(json!({"type":"resolve","scope":scope,"key":{"session":"s","kind":{"canvas":null},"id":"doc"},"request":pending["request"],"result":{"status":"granted","revision":1},"activity":idle()}));
        assert_eq!(show["resource"]["revision"], 1);
    }

    #[test]
    fn workbench_dispatch_preserves_revision_types_across_save_and_reopen() {
        let scope = json!({"endpoint":"ipc","subject":"me","connection":"1","project":"p","project_generation":1,"session":"s","run":"r","generation":1});
        for kind in [
            "canvas",
            "document",
            "sheet",
            "surface",
            "research",
            "simulation",
        ] {
            let canonical = if kind == "canvas" {
                json!(17)
            } else {
                json!("17")
            };
            for (key, expected) in [
                (json!(["s", kind, "doc"]), json!(17)),
                (
                    json!({"session":"s","kind":{(kind):null},"id":"doc"}),
                    json!(17),
                ),
                (json!({"session":"s","kind":kind,"id":"doc"}), canonical),
            ] {
                let mut model = WorkbenchModel::new();
                model.dispatch(json!({"type":"switch","scope":scope,"workspace":[{"id":"canvas","status":"enabled","documentKind":kind,"accepts":[]}]}));
                let open = |model: &mut WorkbenchModel| {
                    let pending = model.dispatch(json!({"type":"open","scope":scope,"key":key}));
                    model.dispatch(json!({
                        "type":"resolve", "scope":scope, "key":key, "request":pending["request"],
                        "result":{"status":"granted","revision":17}, "activity":idle()
                    }))
                };
                let first = open(&mut model);
                let saved = model.dispatch(json!({
                    "type":"save", "scope":scope, "key":key, "revision":17,
                    "viewport":{"draft":"mine","scroll":5,"zoom":1.0}
                }));
                assert_eq!(saved["effect"], "keep", "{key}");
                let reopened = open(&mut model);
                assert_eq!(reopened["viewport"]["draft"], "mine", "{key}");
                assert_eq!(
                    [
                        &first["resource"]["revision"],
                        &reopened["resource"]["revision"],
                        &reopened["viewport"]["base_revision"]
                    ],
                    [&expected; 3],
                    "{key}"
                );
            }
        }
    }

    fn idle() -> serde_json::Value {
        json!({"editing":false,"composing":false,"dirty":false,"opening":false,"fullscreen":false,"team":false,"background":false})
    }
}
