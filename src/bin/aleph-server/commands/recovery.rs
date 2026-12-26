//! Offline adapter. CLI selectors never supply identity or unlock material.
use crate::cli::RecoveryAction;
use alephcore::session::continuity::inspect::{query_local, Action, Filter};
use std::io::{self, Write};

pub fn run(action: RecoveryAction) -> Result<(), Box<dyn std::error::Error>> {
    let (action, args) = match action {
        RecoveryAction::List(args) => (Action::List, args),
        RecoveryAction::Inspect(args) => (Action::Inspect, args),
        RecoveryAction::Export(args) => (Action::Export, args),
    };
    let filter = Filter {
        id: args.id.as_deref(),
        workspace: args.workspace.as_deref(),
        keyword: args.keyword.as_deref(),
    };
    let evidence = query_local(&args.root, action, filter)?;
    let mut stdout = io::stdout().lock();
    serde_json::to_writer(&mut stdout, &evidence)?;
    writeln!(stdout)?;
    Ok(())
}
