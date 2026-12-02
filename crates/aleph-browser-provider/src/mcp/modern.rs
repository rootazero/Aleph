/// Which era a server speaks. Determined once per server and cached for the
/// life of the connection — the spec makes this a property of the server, not
/// of an individual request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum McpDialect {
    /// `2026-07-28` and later: no handshake, per-request `_meta`, no sessions.
    Modern {
        /// The revision agreed on for this connection. Normally
        /// `2026-07-28`, or a later one the server named
        /// after an `UnsupportedVersion` retry.
        version: String,
    },
    /// `2025-11-25` and earlier: an `initialize` handshake establishes a
    /// session, and the negotiated revision applies to every later request.
    Legacy {
        /// The revision the server chose during `initialize`.
        version: String,
    },
}

impl McpDialect {
    /// Whether this connection speaks the stateless per-request-metadata shape.
    #[must_use]
    pub const fn is_modern(&self) -> bool {
        matches!(self, Self::Modern { .. })
    }

    /// The protocol revision in force on this connection.
    #[must_use]
    pub fn version(&self) -> &str {
        match self {
            Self::Modern { version } | Self::Legacy { version } => version,
        }
    }
}
