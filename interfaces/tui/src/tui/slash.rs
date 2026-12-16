// Local slash command parser
//
// Parses user input beginning with "/" into LocalCommand variants for commands
// that are handled by the TUI (some call Gateway RPCs directly).
// All other slash commands are sent to the Gateway as regular messages.

use std::fmt;

/// Tool execution progress display mode (client-side filter).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ToolProgressMode {
    /// Suppress all ToolStart/ToolUpdate/ToolEnd display.
    Off,
    /// Show `ToolStart` + `ToolEnd` only; drop mid-execution `ToolUpdate` noise.
    New,
    /// Show `ToolStart` + `ToolEnd` + `ToolUpdate` (default — preserves the
    /// pre-`/tools` TUI behaviour and matches hermes-agent's default).
    #[default]
    All,
    /// Show everything plus raw tool params + result outputs.
    Verbose,
}

impl fmt::Display for ToolProgressMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Off => "off",
            Self::New => "new",
            Self::All => "all",
            Self::Verbose => "verbose",
        })
    }
}

impl ToolProgressMode {
    /// Single-character glyph for the status bar.
    pub const fn glyph(self) -> char {
        match self {
            Self::Off => '-',
            Self::New => 'n',
            Self::All => 'a',
            Self::Verbose => 'v',
        }
    }
}

/// Slash commands handled by the TUI, including direct Gateway RPCs.
/// All other slash commands are forwarded to Gateway as chat messages.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LocalCommand {
    /// Clear the chat screen without replacing the server session.
    Clear,
    /// Inspect or change the Core session's working directory.
    Cwd(String),
    /// Close the current session with an optional topic and start a new epoch.
    New {
        topic: Option<String>,
    },
    /// Explain /new without changing the session.
    NewHelp,
    /// Quit the application
    Quit,
    /// Set the device-local Step detail level (None prints usage).
    Detail {
        name: Option<String>,
    },
    Diff {
        mode: String,
    },
    /// Toggle verbose/debug output
    Verbose,
    /// Show help text
    Help,
    /// List recent persisted trace replays
    ReplayList,
    /// Load a persisted trace replay by task ID
    ReplayShow {
        task_id: String,
    },
    /// Show session token usage + cost estimate
    Usage,
    /// Summarize this conversation's older turns and drop them from the live
    /// context. `instructions` is the optional trailing free text steering what
    /// the summary must preserve (codex / pi / kimi-cli `/compact [instructions]`).
    Compress {
        instructions: String,
    },
    /// Abort the currently active run, if any
    Stop,
    /// Truncate the last user+assistant turn from history
    Undo,
    /// Replay with the original receipt, or undo and resend legacy chat.
    Retry,
    /// Switch tool-progress display mode (None prints the current mode)
    Tools {
        mode: Option<ToolProgressMode>,
    },
    /// Set one of this conversation's persisted knobs (`None` value prints
    /// usage). The value `default` clears the override back to "follow global".
    ///
    /// One variant for the family rather than one per knob: they share a write
    /// path (`sessions.patch` into `identity_meta.custom`), a read-back path
    /// (the attach snapshot) and a status-bar cell, and the three knobs that
    /// existed before this were unequal only because two of them had no command
    /// at all.
    Knob {
        knob: SessionKnob,
        value: Option<String>,
    },
    /// Browse and switch to another session (opens the session picker)
    Sessions,
    /// Browse providers and their models (opens the provider picker).
    /// `query` pre-filters both levels through the shared ranker.
    Providers {
        query: String,
    },
    /// Pick a usable chat model without admin access.
    PickModel {
        query: String,
    },
    /// Browse this session's background sub-agents (opens the agents overlay;
    /// Enter opens one agent's run view).
    Agents,
    /// Toggle the pinned tasks (execution list) panel.
    Todo,
    TodoExpand(bool),
    TodoScroll(isize),
    TodoRetry,
    TodoHelp,
    /// Show the measured layout of the last prompt this session sent
    /// (`context.breakdown`, reconciled against the live gauge).
    Context,
    /// Original single-line input for the shared appearance parser.
    Config(String),
    /// Switch the colour preset. `None` prints the current one plus the
    /// choices — the `/tools` convention, and the reason an unknown name is
    /// carried through as `Some` rather than silently becoming the default:
    /// the handler has to be able to say "there is no theme called that".
    Theme {
        name: Option<String>,
    },
    /// Open a Gateway-published browser resource in the viewer.
    ///
    /// `resource_id` is the exact (parser-trimmed, otherwise untouched) id the
    /// user typed; empty means "no argument" and the handler prints usage. The
    /// handler only honours ids present in the live `BrowserResourceCatalog` -
    /// this command never derives an id from a URL, tab, or profile.
    Browser {
        resource_id: String,
    },
    /// Jump the chat viewport back to your most recent message — the
    /// mouseless form of the sticky bar's `[click to jump]` (spec §6.1).
    JumpUser,
    /// Reopen a dismissed pending question or approval.
    Requests,
    /// Inspect masked, paginated output for one tool call.
    ToolOutput {
        tool_call_id: String,
    },
}

/// A per-conversation knob reachable from a slash command.
///
/// Deliberately excludes the model pin. A pin's authoritative writer is
/// `select_model` (the tool), which updates the process-global map the run
/// builder reads *and* writes through to the session row; a slash command
/// patching the row alone would be honored after a restart and silently
/// ignored before one — a second writer that wins by accident. Changing the
/// model stays conversational (R8), and the status bar shows the result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionKnob {
    /// Tool-approval gate: `ask` | `auto` | `full`.
    ExecTier,
    /// Tool-presentation register from the Core command catalog.
    Mode,
    /// Reasoning depth: `off` | `minimal` | `low` | `medium` | `high` | `xhigh`.
    Think,
    /// Memory injection: `on` | `off`.
    ///
    /// Spelled `/memory-mode`, not `/memory`: the gateway already owns a
    /// `/memory <verb>` namespace (`memory_search`, `memory_browse`,
    /// `memory_explore`, …), and a local command that claimed the bare word
    /// would swallow every one of those — the TUI resolves local commands
    /// first, so the shadowing is total and silent.
    Memory,
}

impl SessionKnob {
    /// The `identity_meta.custom` key this knob is stored under — the same
    /// string the server's `sessions.patch` validator and the attach snapshot
    /// use. Wire names, so a rename on the server is a single visible mismatch
    /// rather than four scattered literals.
    pub const fn metadata_key(self) -> &'static str {
        match self {
            Self::ExecTier => "exec_tier",
            Self::Mode => "session_mode",
            Self::Think => "think_level",
            Self::Memory => "memory_mode",
        }
    }

    /// The command word, without the leading slash.
    pub const fn command(self) -> &'static str {
        match self {
            Self::ExecTier => "tier",
            Self::Mode => "mode",
            Self::Think => "think",
            Self::Memory => "memory-mode",
        }
    }

    /// Accepted values, for the usage line. Not a validator — the server
    /// re-checks every value on `sessions.patch`, and a client-side list that
    /// drifted would refuse a value the server accepts.
    pub const fn choices(self) -> &'static str {
        match self {
            Self::ExecTier => "plan|ask|auto|full",
            Self::Mode => "<mode>",
            Self::Think => "off|minimal|low|medium|high|xhigh",
            Self::Memory => "on|off",
        }
    }

    /// One-line explanation for `/help` and the usage message.
    pub const fn purpose(self) -> &'static str {
        match self {
            Self::ExecTier => "tool-approval prompts",
            Self::Mode => "which tools this conversation gets",
            Self::Think => "reasoning depth (bills at the output rate)",
            Self::Memory => "inject curated memory + notes + recall",
        }
    }

    /// Every knob, for the catalog and the status bar.
    pub const ALL: [Self; 4] = [Self::ExecTier, Self::Mode, Self::Think, Self::Memory];
}

/// Local command catalog: (name, description) pairs.
const LOCAL_COMMAND_CATALOG: &[(&str, &str)] = &[
    ("/clear", "Restore the startup view (keeps server history)"),
    (
        "/new",
        "Start a new session (/new [closing topic]; --help for usage)",
    ),
    ("/detail", "Step detail level: brief|full"),
    (
        "/cwd",
        "Core directory / 工作目录 · [path | --reset | --create | --cancel]",
    ),
    ("/diff", "Diff layout: auto|unified|split"),
    ("/verbose", "Toggle verbose/debug output"),
    (
        "/usage",
        "Show token usage + cost estimate for this session",
    ),
    (
        "/compress",
        "Summarize older turns and drop them from context (/compress [instructions])",
    ),
    ("/stop", "Abort the currently active run"),
    ("/undo", "Remove the last user+assistant turn from history"),
    (
        "/retry",
        "Replay the last message (legacy chat undoes it first)",
    ),
    ("/tools", "Tool progress mode: off|new|all|verbose"),
    (
        "/tier",
        "Set exec tier (tool-approval prompts): plan|ask|auto|full|default",
    ),
    (
        "/mode",
        "Show session mode or set it with /mode <id|default>",
    ),
    (
        "/think",
        "Set reasoning depth: off|minimal|low|medium|high|xhigh|default",
    ),
    (
        "/memory-mode",
        "Inject curated memory + notes + recall: on|off|default",
    ),
    ("/sessions", "Browse & switch session (alias: /resume)"),
    (
        "/providers",
        "Browse and refresh provider catalogs (admin: /providers [query])",
    ),
    ("/pick-model", "Choose a chat model (/pick-model [query])"),
    (
        "/agents",
        "Browse this session's sub-agents; Enter opens an agent's run view",
    ),
    ("/todo", "Toggle tasks or expand|collapse|next|prev|retry"),
    (
        "/context",
        "Break down what is filling the context window right now",
    ),
    (
        "/requests",
        "Reopen a dismissed pending question or approval",
    ),
    (
        "/tool-output",
        "Inspect tool output (/tool-output <tool_call_id>)",
    ),
    ("/config", "Show or change local font and theme settings"),
    (
        "/theme",
        "Themes: amber|tide|jade|iris|paper; list, reload, or a community name",
    ),
    (
        "/browser",
        "List browser resource IDs (/browser), or open one in the viewer (/browser <resource_id>)",
    ),
    (
        "/jump-user",
        "Jump the chat view back to your most recent message",
    ),
    ("/replays", "List recent persisted trace replays"),
    ("/replay", "Load a persisted trace replay by task ID"),
    ("/help", "Show available commands"),
    ("/quit", "Exit the application (aliases: /q, /exit)"),
];

/// Result of parsing a slash command input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParsedInput {
    /// A local-only command to handle in the TUI
    Local(LocalCommand),
    /// A gateway command — send as chat message with / prefix
    Gateway(String),
    /// Not a slash command (no leading /)
    NotSlashCommand,
}

/// Parse user input into a `ParsedInput`.
///
/// - If input doesn't start with "/", returns `NotSlashCommand`.
/// - If input matches a local command, returns Local(...).
/// - Otherwise, returns Gateway(text) — the full original input to send as a chat message.
pub fn parse_input(input: &str) -> ParsedInput {
    let trimmed = input.trim();
    if !trimmed.starts_with('/') {
        return ParsedInput::NotSlashCommand;
    }

    // Split into command and argument parts
    let (cmd, args) = match trimmed.split_once(char::is_whitespace) {
        Some((cmd, args)) => (cmd, args.trim()),
        None => (trimmed, ""),
    };

    // Match the shared parser's exact word before case folding. Check the
    // original text so a leading or trailing line break cannot turn a paste
    // into a settings change.
    if cmd == "/config" && !input.contains(['\r', '\n', '\u{85}', '\u{2028}', '\u{2029}']) {
        return ParsedInput::Local(LocalCommand::Config(input.to_owned()));
    }

    // Normalize command to lowercase
    let cmd_lower = cmd.to_lowercase();

    match cmd_lower.as_str() {
        "/cwd" => ParsedInput::Local(LocalCommand::Cwd(args.to_owned())),
        "/clear" => ParsedInput::Local(LocalCommand::Clear),
        "/new" if matches!(args, "--help" | "-h") => ParsedInput::Local(LocalCommand::NewHelp),
        "/new" => ParsedInput::Local(LocalCommand::New {
            topic: (!args.is_empty()).then(|| args.to_string()),
        }),
        "/detail" => ParsedInput::Local(LocalCommand::Detail {
            name: (!args.is_empty()).then(|| args.to_ascii_lowercase()),
        }),
        "/diff" => ParsedInput::Local(LocalCommand::Diff {
            mode: args.to_ascii_lowercase(),
        }),
        "/verbose" => ParsedInput::Local(LocalCommand::Verbose),
        "/usage" => ParsedInput::Local(LocalCommand::Usage),
        "/compress" | "/compact" => ParsedInput::Local(LocalCommand::Compress {
            instructions: args.to_string(),
        }),
        "/stop" | "/abort" => ParsedInput::Local(LocalCommand::Stop),
        "/undo" => ParsedInput::Local(LocalCommand::Undo),
        "/retry" => ParsedInput::Local(LocalCommand::Retry),
        "/tools" => {
            // No arg or unrecognised arg → mode=None (handler prints current mode + hint).
            // Recognised arg → mode=Some(...).
            let mode = match args.to_lowercase().as_str() {
                "off" => Some(ToolProgressMode::Off),
                "new" => Some(ToolProgressMode::New),
                "all" => Some(ToolProgressMode::All),
                "verbose" => Some(ToolProgressMode::Verbose),
                _ => None,
            };
            ParsedInput::Local(LocalCommand::Tools { mode })
        }
        "/tier" | "/mode" | "/think" | "/memory-mode" => {
            let knob = match cmd_lower.as_str() {
                "/tier" => SessionKnob::ExecTier,
                "/mode" => SessionKnob::Mode,
                "/think" => SessionKnob::Think,
                _ => SessionKnob::Memory,
            };
            let value = (!args.is_empty()).then(|| {
                if knob == SessionKnob::Mode {
                    args.to_owned()
                } else {
                    args.to_lowercase()
                }
            });
            ParsedInput::Local(LocalCommand::Knob { knob, value })
        }
        "/sessions" | "/resume" => ParsedInput::Local(LocalCommand::Sessions),
        // Deliberately no `/models` alias: gateway commands come from the live
        // tool catalog, which grows with every installed skill / MCP server, and
        // a local word that matches one makes it UNREACHABLE rather than merely
        // shadowed. Keep the admin and member commands explicit.
        "/providers" => ParsedInput::Local(LocalCommand::Providers {
            // Forwarded verbatim (lowercased by the ranker, not here): the query
            // may name a model id, and model ids are case-sensitive on the wire
            // even though matching is not.
            query: args.to_string(),
        }),
        "/pick-model" => ParsedInput::Local(LocalCommand::PickModel {
            query: args.to_string(),
        }),
        // Singular gateway namespaces (`agent_*` → `/agent …`, `task_*` →
        // `/task …`) leave both plural words free; the startup shadow log line
        // (`shadowed_gateway_commands`) is the guard if that ever changes.
        "/agents" => ParsedInput::Local(LocalCommand::Agents),
        "/todo" => ParsedInput::Local(match args.to_ascii_lowercase().as_str() {
            "" => LocalCommand::Todo,
            "expand" => LocalCommand::TodoExpand(true),
            "collapse" => LocalCommand::TodoExpand(false),
            "next" => LocalCommand::TodoScroll(1),
            "prev" => LocalCommand::TodoScroll(-1),
            "retry" => LocalCommand::TodoRetry,
            _ => LocalCommand::TodoHelp,
        }),
        // No `/compact` collision: that word is already an alias of
        // `/compress` above, and this one only reports.
        "/context" => ParsedInput::Local(LocalCommand::Context),
        "/theme" => ParsedInput::Local(LocalCommand::Theme {
            name: (!args.is_empty()).then(|| args.to_lowercase()),
        }),
        // The id is carried verbatim (the parser already trimmed the line): it is
        // an opaque handle the Gateway published, so no case-folding or other
        // normalisation - the handler does an exact catalog lookup. A blank arg
        // stays LOCAL (usage text) rather than falling through to the Gateway as
        // chat.
        "/browser" => ParsedInput::Local(LocalCommand::Browser {
            resource_id: args.to_string(),
        }),
        "/jump-user" => ParsedInput::Local(LocalCommand::JumpUser),
        "/requests" => ParsedInput::Local(LocalCommand::Requests),
        "/tool-output" => ParsedInput::Local(LocalCommand::ToolOutput {
            tool_call_id: args.to_owned(),
        }),
        "/replays" => ParsedInput::Local(LocalCommand::ReplayList),
        "/replay" => {
            if args.is_empty() {
                ParsedInput::Local(LocalCommand::ReplayList)
            } else {
                ParsedInput::Local(LocalCommand::ReplayShow {
                    task_id: args.to_string(),
                })
            }
        }
        "/help" => ParsedInput::Local(LocalCommand::Help),
        "/quit" | "/q" | "/exit" => ParsedInput::Local(LocalCommand::Quit),
        _ => ParsedInput::Gateway(input.to_owned()),
    }
}

/// Return (name, description) pairs for local commands only.
pub fn local_commands() -> &'static [(&'static str, &'static str)] {
    LOCAL_COMMAND_CATALOG
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workflow_command_roundtrip() {
        for text in [
            "/workflow",
            " /WoRkFloW\t run  MixedCase {\"input\":\"原文\"}\n  ",
            "/workflow run",
            "/workflow 分两组检查\n  保留输出  ",
            "/workflow --bad",
        ] {
            assert_eq!(parse_input(text), ParsedInput::Gateway(text.to_owned()));
        }
        for text in [
            "Track three tasks",
            "Send three subagents in parallel",
            "Explain /workflow",
        ] {
            assert_eq!(parse_input(text), ParsedInput::NotSlashCommand);
        }
        assert!(!local_commands()
            .iter()
            .any(|(name, _)| name.trim_start_matches('/') == "workflow"));
    }

    #[test]
    fn appearance_config_only_matches_the_complete_single_line_word() {
        for input in ["/config", "  /config bogus  ", "/config\tfont tui"] {
            assert_eq!(
                parse_input(input),
                ParsedInput::Local(LocalCommand::Config(input.into()))
            );
        }
        for input in [
            "/configuration",
            "/config-ops",
            "/CONFIG",
            "explain /config",
            "```\n/config\n```",
            "\r/config",
            "/config\n",
            "/config theme tui\njade",
            "/config\u{85}font tui",
            "/config\u{2028}font tui",
            "/config\u{2029}font tui",
        ] {
            assert!(
                !matches!(parse_input(input), ParsedInput::Local(_)),
                "{input:?}"
            );
        }
    }

    #[test]
    fn cwd_command_never_falls_through_to_chat() {
        for input in [
            "/cwd",
            "/CWD --reset",
            "/cwd \"/work/中文 A\"",
            "/cwd --create",
            "/cwd relative",
        ] {
            assert!(
                matches!(parse_input(input), ParsedInput::Local(_)),
                "{input}"
            );
        }
        assert!(matches!(parse_input("/cwd-extra"), ParsedInput::Gateway(_)));
        assert_eq!(parse_input("explain /cwd"), ParsedInput::NotSlashCommand);
    }

    #[test]
    fn diff_mode_is_a_local_command() {
        for (input, mode) in [
            ("/diff", ""),
            ("/DIFF SPLIT", "split"),
            ("/diff unified", "unified"),
            ("/diff unknown", "unknown"),
        ] {
            assert_eq!(
                parse_input(input),
                ParsedInput::Local(LocalCommand::Diff { mode: mode.into() })
            );
        }
    }

    #[test]
    fn parse_local_commands() {
        assert_eq!(
            parse_input("/clear"),
            ParsedInput::Local(LocalCommand::Clear)
        );
        assert_eq!(
            parse_input("/verbose"),
            ParsedInput::Local(LocalCommand::Verbose)
        );
        assert_eq!(parse_input("/help"), ParsedInput::Local(LocalCommand::Help));
        assert_eq!(parse_input("/quit"), ParsedInput::Local(LocalCommand::Quit));
        assert_eq!(parse_input("/q"), ParsedInput::Local(LocalCommand::Quit));
        assert_eq!(parse_input("/exit"), ParsedInput::Local(LocalCommand::Quit));
    }

    #[test]
    fn parse_jump_user() {
        assert_eq!(
            parse_input("/jump-user"),
            ParsedInput::Local(LocalCommand::JumpUser)
        );
        assert_eq!(
            parse_input("/JUMP-USER"),
            ParsedInput::Local(LocalCommand::JumpUser)
        );
        // An argument is meaningless to a navigation command; the word alone
        // is the command, like /clear.
        assert_eq!(
            parse_input("/jump-user now"),
            ParsedInput::Local(LocalCommand::JumpUser)
        );
    }

    #[test]
    fn new_preserves_topics_and_help_instead_of_clearing() {
        for input in ["/new", "/NEW", " /new\t "] {
            assert_eq!(
                parse_input(input),
                ParsedInput::Local(LocalCommand::New { topic: None })
            );
        }
        for topic in ["a closing topic", "--help is my topic", "主题  保留空格"] {
            assert_eq!(
                parse_input(&format!("/new {topic}")),
                ParsedInput::Local(LocalCommand::New {
                    topic: Some(topic.into())
                })
            );
        }
        for input in ["/new --help", "/NEW -h"] {
            assert_eq!(
                parse_input(input),
                ParsedInput::Local(LocalCommand::NewHelp)
            );
        }
    }

    #[test]
    fn parse_local_case_insensitive() {
        assert_eq!(parse_input("/HELP"), ParsedInput::Local(LocalCommand::Help));
        assert_eq!(
            parse_input("/Clear"),
            ParsedInput::Local(LocalCommand::Clear)
        );
    }

    #[test]
    fn parse_control_panel_commands() {
        assert_eq!(
            parse_input("/usage"),
            ParsedInput::Local(LocalCommand::Usage)
        );
        assert_eq!(
            parse_input("/compress"),
            ParsedInput::Local(LocalCommand::Compress {
                instructions: String::new()
            })
        );
        // /compact is an accepted alias for hermes parity
        assert_eq!(
            parse_input("/compact"),
            ParsedInput::Local(LocalCommand::Compress {
                instructions: String::new()
            })
        );
        // Trailing free text becomes the summary directive (codex / pi /
        // kimi-cli `/compact [instructions]`), not a chat message.
        assert_eq!(
            parse_input("/compact keep the API decisions"),
            ParsedInput::Local(LocalCommand::Compress {
                instructions: "keep the API decisions".to_string()
            })
        );
        assert_eq!(parse_input("/stop"), ParsedInput::Local(LocalCommand::Stop));
        assert_eq!(
            parse_input("/abort"),
            ParsedInput::Local(LocalCommand::Stop)
        );
        assert_eq!(parse_input("/undo"), ParsedInput::Local(LocalCommand::Undo));
        assert_eq!(
            parse_input("/retry"),
            ParsedInput::Local(LocalCommand::Retry)
        );
    }

    #[test]
    fn parse_session_picker_commands() {
        assert_eq!(
            parse_input("/sessions"),
            ParsedInput::Local(LocalCommand::Sessions)
        );
        // /resume is an accepted alias.
        assert_eq!(
            parse_input("/resume"),
            ParsedInput::Local(LocalCommand::Sessions)
        );
        assert_eq!(
            parse_input("/RESUME"),
            ParsedInput::Local(LocalCommand::Sessions)
        );
    }

    #[test]
    fn parse_tools_modes() {
        assert_eq!(
            parse_input("/tools"),
            ParsedInput::Local(LocalCommand::Tools { mode: None })
        );
        assert_eq!(
            parse_input("/tools off"),
            ParsedInput::Local(LocalCommand::Tools {
                mode: Some(ToolProgressMode::Off)
            })
        );
        assert_eq!(
            parse_input("/tools NEW"),
            ParsedInput::Local(LocalCommand::Tools {
                mode: Some(ToolProgressMode::New)
            })
        );
        assert_eq!(
            parse_input("/tools verbose"),
            ParsedInput::Local(LocalCommand::Tools {
                mode: Some(ToolProgressMode::Verbose)
            })
        );
        // Invalid arg falls through to "print hint" — handler differentiates.
        assert_eq!(
            parse_input("/tools nonsense"),
            ParsedInput::Local(LocalCommand::Tools { mode: None })
        );
    }

    #[test]
    fn parse_gateway_commands() {
        assert!(matches!(parse_input("/replays"), ParsedInput::Local(_)));
        assert!(matches!(
            parse_input("/replay task-1"),
            ParsedInput::Local(_)
        ));
        assert_eq!(
            parse_input("/new my-session"),
            ParsedInput::Local(LocalCommand::New {
                topic: Some("my-session".into()),
            })
        );
        assert_eq!(
            parse_input("/model claude-3-opus"),
            ParsedInput::Gateway("/model claude-3-opus".to_string())
        );
        // `/think` moved to the local knob family (2026-08-11), and `/agents`
        // to the local agents overlay (agents-viz round) — before that the word
        // simply fell through to the model as chat text; the visual overlay is
        // what the word means in a terminal now, and the model path keeps its
        // real `/agent …` namespace. The agent-panel sidebar toggle lives on
        // `/agentpanel` so the two features don't share one word.
        assert_eq!(
            parse_input("/agents"),
            ParsedInput::Local(LocalCommand::Agents)
        );
        // `/skills` is a command this crate does not claim: it falls through
        // to the gateway.
        assert_eq!(
            parse_input("/skills"),
            ParsedInput::Gateway("/skills".to_string())
        );
        assert_eq!(parse_input("/todo"), ParsedInput::Local(LocalCommand::Todo));
        for (arg, command) in [
            ("expand", LocalCommand::TodoExpand(true)),
            ("collapse", LocalCommand::TodoExpand(false)),
            ("next", LocalCommand::TodoScroll(1)),
            ("prev", LocalCommand::TodoScroll(-1)),
            ("retry", LocalCommand::TodoRetry),
            ("other", LocalCommand::TodoHelp),
        ] {
            assert_eq!(
                parse_input(&format!("/todo {arg}")),
                ParsedInput::Local(command)
            );
        }
        assert_eq!(
            parse_input("/status"),
            ParsedInput::Gateway("/status".to_string())
        );
        assert_eq!(
            parse_input("/memory search for facts"),
            ParsedInput::Gateway("/memory search for facts".to_string())
        );
    }

    #[test]
    fn parse_not_slash_command() {
        assert_eq!(parse_input("hello world"), ParsedInput::NotSlashCommand);
        assert_eq!(parse_input(""), ParsedInput::NotSlashCommand);
        assert_eq!(parse_input("  no slash"), ParsedInput::NotSlashCommand);
    }

    #[test]
    fn parse_unknown_commands_go_to_gateway() {
        // Unknown commands go to Gateway (not rejected locally)
        assert_eq!(
            parse_input("/foobar"),
            ParsedInput::Gateway("/foobar".to_string())
        );
    }

    #[test]
    fn mode_aliases_are_resolved_by_the_gateway_catalog() {
        for alias in ["/AUTO", "/CHAT", "/WORK", "/CODE", "/DESIGN", "/RESEARCH"] {
            assert_eq!(parse_input(alias), ParsedInput::Gateway(alias.into()));
            let with_args = format!("{alias} on the release notes");
            assert_eq!(parse_input(&with_args), ParsedInput::Gateway(with_args));
        }
        for mode in ["auto", "design", "research"] {
            assert_eq!(
                parse_input(&format!("/mode {mode}")),
                ParsedInput::Local(LocalCommand::Knob {
                    knob: SessionKnob::Mode,
                    value: Some(mode.into()),
                })
            );
        }
    }

    #[test]
    fn parse_knob_commands() {
        // Bare command → no value: the handler prints the current setting plus
        // usage, mirroring the `/tools` convention.
        for (input, knob) in [
            ("/tier", SessionKnob::ExecTier),
            ("/mode", SessionKnob::Mode),
            ("/think", SessionKnob::Think),
            ("/memory-mode", SessionKnob::Memory),
        ] {
            assert_eq!(
                parse_input(input),
                ParsedInput::Local(LocalCommand::Knob { knob, value: None }),
                "{input} with no argument must ask, not guess"
            );
        }

        assert_eq!(
            parse_input("/tier ask"),
            ParsedInput::Local(LocalCommand::Knob {
                knob: SessionKnob::ExecTier,
                value: Some("ask".to_string())
            })
        );
        assert_eq!(
            parse_input("/memory-mode off"),
            ParsedInput::Local(LocalCommand::Knob {
                knob: SessionKnob::Memory,
                value: Some("off".to_string())
            })
        );
        // Case-insensitive, like the other arms.
        assert_eq!(
            parse_input("/tier FULL"),
            ParsedInput::Local(LocalCommand::Knob {
                knob: SessionKnob::ExecTier,
                value: Some("full".to_string())
            })
        );
        assert_eq!(
            parse_input("/mode default"),
            ParsedInput::Local(LocalCommand::Knob {
                knob: SessionKnob::Mode,
                value: Some("default".to_string())
            })
        );
    }

    #[test]
    fn mode_command_matches_exact_word_and_keeps_argument_boundaries() {
        assert_eq!(parse_input("/modeX"), ParsedInput::Gateway("/modeX".into()));
        assert_eq!(
            parse_input("/mode"),
            ParsedInput::Local(LocalCommand::Knob {
                knob: SessionKnob::Mode,
                value: None,
            })
        );
        assert_eq!(
            parse_input("/mode code"),
            ParsedInput::Local(LocalCommand::Knob {
                knob: SessionKnob::Mode,
                value: Some("code".into()),
            })
        );
        assert_eq!(
            parse_input("/MODE Design"),
            ParsedInput::Local(LocalCommand::Knob {
                knob: SessionKnob::Mode,
                value: Some("Design".into()),
            })
        );
        assert_eq!(
            parse_input("/mode code extra"),
            ParsedInput::Local(LocalCommand::Knob {
                knob: SessionKnob::Mode,
                value: Some("code extra".into()),
            })
        );
        assert_eq!(
            parse_input("/mode default"),
            ParsedInput::Local(LocalCommand::Knob {
                knob: SessionKnob::Mode,
                value: Some("default".into()),
            })
        );
    }

    /// An unrecognised value is FORWARDED, not swallowed.
    ///
    /// `/tier` used to map anything it did not recognise to "no argument",
    /// which printed usage — indistinguishable from typing `/tier` alone, and a
    /// client-side allowlist that would refuse any id the server learned about
    /// after this binary was built. The server validates; a typo now comes back
    /// as the server's own refusal, naming the value.
    #[test]
    fn an_unknown_knob_value_is_forwarded_for_the_server_to_refuse() {
        assert_eq!(
            parse_input("/tier bogus"),
            ParsedInput::Local(LocalCommand::Knob {
                knob: SessionKnob::ExecTier,
                value: Some("bogus".to_string())
            })
        );
    }

    /// Every knob the parser accepts must be reachable by its own command word,
    /// and the two must agree — a knob whose `command()` does not parse back to
    /// it is a setting the help text advertises and the parser cannot reach.
    #[test]
    fn every_knob_round_trips_through_its_command_word() {
        for knob in SessionKnob::ALL {
            let typed = format!("/{}", knob.command());
            assert_eq!(
                parse_input(&typed),
                ParsedInput::Local(LocalCommand::Knob { knob, value: None }),
                "{typed} does not parse back to the knob that names it"
            );
            assert!(
                local_commands().iter().any(|(name, _)| *name == typed),
                "{typed} is parseable but missing from the catalog, so it is undiscoverable"
            );
        }
    }

    /// `/providers` takes an optional query, and it has to survive the trip.
    ///
    /// The palette is the only route to a slash command from an empty composer,
    /// and it runs the entry's `full_command` plus `PaletteState.args` — so a
    /// command whose parser drops its tail is a command that can only ever be
    /// invoked bare. Four session knobs shipped in exactly that state.
    #[test]
    fn parse_providers_carries_its_query() {
        assert_eq!(
            parse_input("/providers"),
            ParsedInput::Local(LocalCommand::Providers {
                query: String::new()
            })
        );
        assert_eq!(
            parse_input("/providers gpt-5.6"),
            ParsedInput::Local(LocalCommand::Providers {
                query: "gpt-5.6".to_string()
            })
        );
        // Case is preserved: the ranker lowercases both sides, but the query may
        // name a model id and the picker shows it back to the user.
        assert_eq!(
            parse_input("/PROVIDERS Claude"),
            ParsedInput::Local(LocalCommand::Providers {
                query: "Claude".to_string()
            })
        );
    }

    /// `/browser <resource_id>` carries the id verbatim; a bare `/browser` is
    /// still a LOCAL command (usage), never a Gateway chat message.
    #[test]
    fn parse_browser_carries_the_resource_id_verbatim() {
        assert_eq!(
            parse_input("/browser"),
            ParsedInput::Local(LocalCommand::Browser {
                resource_id: String::new()
            })
        );
        assert_eq!(
            parse_input("/browser   "),
            ParsedInput::Local(LocalCommand::Browser {
                resource_id: String::new()
            })
        );
        // Case is preserved: the id is an opaque Gateway-issued handle.
        assert_eq!(
            parse_input("/browser Res-ABC_1"),
            ParsedInput::Local(LocalCommand::Browser {
                resource_id: "Res-ABC_1".to_string()
            })
        );
        assert_eq!(
            parse_input("/BROWSER res-1"),
            ParsedInput::Local(LocalCommand::Browser {
                resource_id: "res-1".to_string()
            })
        );
        assert!(local_commands().iter().any(|(name, _)| *name == "/browser"));
    }

    #[test]
    fn local_commands_returns_catalog() {
        let cmds = local_commands();
        // Every advertised word must actually route to a local command. The
        // assertion this replaces was `cmds.len() == 22` — a number that had
        // to be hand-bumped with every entry and could only ever catch the
        // author forgetting to bump it, never a word the parser does not
        // know (判据 §1: the catalog and the parser are the same fact, and a
        // count is not the wire between them).
        for (name, description) in cmds {
            assert!(
                matches!(parse_input(name), ParsedInput::Local(_)),
                "{name} is advertised but not parsed as a local command"
            );
            assert!(!description.is_empty(), "{name} has no description");
        }
        assert!(cmds.iter().any(|(name, _)| *name == "/context"));
        assert!(cmds.iter().any(|(name, _)| *name == "/theme"));
        assert!(cmds.iter().any(|(name, _)| *name == "/providers"));
        assert!(cmds.iter().any(|(name, _)| *name == "/pick-model"));
        assert_eq!(
            parse_input("/pick-model org/model"),
            ParsedInput::Local(LocalCommand::PickModel {
                query: "org/model".into()
            })
        );
        assert!(cmds.iter().any(|(name, _)| *name == "/agents"));
        assert!(cmds.iter().any(|(name, _)| *name == "/todo"));
        assert!(cmds.iter().any(|(name, _)| *name == "/clear"));
        assert!(cmds.iter().any(|(name, _)| *name == "/tier"));
        assert!(cmds.iter().any(|(name, _)| *name == "/sessions"));
        assert!(cmds.iter().any(|(name, _)| *name == "/quit"));
        assert!(cmds.iter().any(|(name, _)| *name == "/usage"));
        assert!(cmds.iter().any(|(name, _)| *name == "/compress"));
        assert!(cmds.iter().any(|(name, _)| *name == "/stop"));
        assert!(cmds.iter().any(|(name, _)| *name == "/undo"));
        assert!(cmds.iter().any(|(name, _)| *name == "/retry"));
        assert!(cmds.iter().any(|(name, _)| *name == "/tools"));
        assert!(cmds.iter().any(|(name, _)| *name == "/replays"));
        assert!(cmds.iter().any(|(name, _)| *name == "/replay"));
        assert!(cmds.iter().any(|(name, _)| *name == "/agents"));
    }

    /// Every advertised command is reachable.
    ///
    /// The catalog is what the palette and `/help` show, so an entry
    /// `parse_input` does not claim is advertised-but-dead: the user types it,
    /// it falls through to `ParsedInput::Gateway`, and the gateway answers
    /// "unknown command" for something the client itself offered. That is the
    /// expensive direction and it is fully derivable — this walks
    /// `LOCAL_COMMAND_CATALOG` rather than restating a list, so a row added
    /// without a parse arm goes red by name.
    ///
    /// The opposite direction (parses, not advertised) cannot be enumerated
    /// from here: `parse_input` is a `match` over literals with no list to
    /// iterate. Each command still pins that half by hand, as `/agents` does
    /// below — which is why the previous round's note saying no generic test
    /// existed was only half right, and is now half-closed rather than
    /// re-stated for every new command.
    #[test]
    fn every_advertised_local_command_parses_as_local() {
        for (name, _) in local_commands() {
            let parsed = parse_input(name);
            assert!(
                matches!(parsed, ParsedInput::Local(_)),
                "{name} is in the catalog but does not parse as a local command: {parsed:?}"
            );
        }
    }

    /// `/agents` must both parse to the toggle AND appear in the palette
    /// catalog — R8-8: "a command that parses but is absent from the
    /// palette is invisible". Pins the direction
    /// [`every_advertised_local_command_parses_as_local`] cannot derive.
    #[test]
    fn parse_agents_toggle_and_its_catalog_row_agree() {
        assert_eq!(
            parse_input("/agents"),
            ParsedInput::Local(LocalCommand::Agents)
        );
        assert_eq!(
            parse_input("/AGENTS"),
            ParsedInput::Local(LocalCommand::Agents)
        );
        assert!(local_commands().iter().any(|(name, _)| *name == "/agents"));
    }

    #[test]
    fn tool_progress_mode_glyphs() {
        assert_eq!(ToolProgressMode::Off.glyph(), '-');
        assert_eq!(ToolProgressMode::New.glyph(), 'n');
        assert_eq!(ToolProgressMode::All.glyph(), 'a');
        assert_eq!(ToolProgressMode::Verbose.glyph(), 'v');
        assert_eq!(ToolProgressMode::default(), ToolProgressMode::All);
    }
}
