use super::*;

#[derive(Default)]
struct CapturingCallback {
    deltas: Vec<String>,
    tools: Vec<String>,
    completed: bool,
}

impl HarnessCallback for CapturingCallback {
    fn on_delta(&mut self, text: &str) {
        self.deltas.push(text.to_string());
    }
    fn on_tool_call_start(&mut self, _id: &str, name: &str, _args: &serde_json::Value) {
        self.tools.push(name.to_string());
    }
    fn on_complete_with_outcome(&mut self, _outcome: &FlowOutcome) {
        self.completed = true;
    }
}

#[test]
fn capturing_callback_records_lifecycle() {
    let mut cb = CapturingCallback::default();
    cb.on_delta("hello ");
    cb.on_delta("world");
    cb.on_tool_call_start("call-1", "read_file", &serde_json::Value::Null);
    cb.on_complete_with_outcome(&FlowOutcome::default());
    assert_eq!(cb.deltas, vec!["hello ".to_string(), "world".to_string()]);
    assert_eq!(cb.tools, vec!["read_file".to_string()]);
    assert!(cb.completed);
}

#[test]
fn noop_callback_ignores_all_events() {
    let mut cb = NoopHarnessCallback;
    cb.on_delta("ignored");
    cb.on_tool_call_start("call-1", "ignored_tool", &serde_json::Value::Null);
    cb.on_complete_with_outcome(&FlowOutcome::default());
    // No panic, nothing to assert — the point is absence of side effects.
}

#[test]
fn trait_is_object_safe() {
    fn _use(_: &mut dyn HarnessCallback) {}
    let mut cb = NoopHarnessCallback;
    _use(&mut cb);
}
