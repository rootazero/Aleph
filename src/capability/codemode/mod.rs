mod dispatch;
mod runtime;

pub(crate) use dispatch::{
    current_invocation, with_invocation, CodeModeRequest, CodeModeTool, Invocation, NAME,
};

pub(crate) fn is_code_only_tool(name: &str) -> bool {
    name == NAME || super::code_workers::NAMES.contains(&name)
}
