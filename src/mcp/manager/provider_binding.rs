//! Typed operations on an exact outbound MCP connection generation.

use std::{collections::HashMap, time::Duration};

use aleph_mcp_provider_ipc::{
    CatalogSnapshot, ConnectionKey, Diagnosis, Request, Response, WireFailure,
};
use serde_json::Value;
use tokio::time::Instant;

use super::{provider_catalog::BindingCatalog, provider_resources::item_id};
use crate::{
    extension::{plugin_target::PluginAccess, visibility::ScopeKey},
    gateway::mcp_provider::ProviderSession,
    mcp::{
        prompts::{McpPrompt, PromptResult},
        resources::ResourceContent,
        types::{McpResource, McpResourceTemplate, McpTool, McpToolResult},
    },
    sync_primitives::Arc,
};

/// Remote operations are bound to an exact Core admission and provider session.
/// Keeping a binding across a catalog update or server stop does not grant
/// access to anything removed from the live directory or its scope.
#[derive(Clone)]
pub struct McpBinding {
    pub(super) catalog: Arc<BindingCatalog>,
    pub(super) session: ProviderSession,
    pub(super) scope: ScopeKey,
    pub(super) timeout: Duration,
}

impl McpBinding {
    pub fn key(&self) -> &ConnectionKey {
        self.catalog.key()
    }

    pub fn is_retired(&self) -> bool {
        self.session.is_closed() || self.catalog.is_retired()
    }

    pub(crate) fn timeout_seconds(&self) -> u64 {
        self.timeout.as_secs()
    }

    pub(crate) fn is_ready(&self) -> bool {
        !self.is_retired() && self.catalog.ready().is_some()
    }

    pub(crate) fn allows(&self, access: &PluginAccess) -> bool {
        access.allows(&self.scope) && !self.is_retired()
    }

    pub fn list_tools(&self) -> Vec<McpTool> {
        self.catalog
            .ready()
            .map_or_else(Vec::new, |snapshot| snapshot.tools.clone())
    }

    pub fn list_resources(&self) -> Vec<McpResource> {
        self.catalog
            .ready()
            .map_or_else(Vec::new, |snapshot| snapshot.resources.clone())
    }

    pub fn list_resource_templates(&self) -> Vec<McpResourceTemplate> {
        self.catalog
            .ready()
            .map_or_else(Vec::new, |snapshot| snapshot.resource_templates.clone())
    }

    pub fn list_prompts(&self) -> Vec<McpPrompt> {
        self.catalog
            .ready()
            .map_or_else(Vec::new, |snapshot| snapshot.prompts.clone())
    }

    pub(crate) async fn call_tool(
        &self,
        access: &PluginAccess,
        name: &str,
        arguments: Value,
    ) -> Result<McpToolResult, WireFailure> {
        let snapshot = self
            .catalog
            .ready()
            .filter(|_| self.allows(access))
            .ok_or(unavailable())?;
        let tool = snapshot
            .tools
            .iter()
            .find(|tool| tool.name == name || self.without_server_prefix(&tool.name) == name)
            .ok_or(unavailable())?;
        match self
            .request(
                &snapshot,
                Request::CallTool {
                    key: self.key().clone(),
                    name: tool.name.clone(),
                    arguments,
                },
            )
            .await?
        {
            Response::CallTool { content } => Ok(McpToolResult::success(content)),
            _ => Err(unexpected_response()),
        }
    }

    pub(crate) async fn read_resource(
        &self,
        access: &PluginAccess,
        uri: &str,
    ) -> Result<ResourceContent, WireFailure> {
        let snapshot = self
            .catalog
            .ready()
            .filter(|_| self.allows(access))
            .ok_or(unavailable())?;
        let item = |namespace: &str, name: &str| {
            self.catalog
                .resource(&item_id(&self.key().server_id, namespace, name))
        };
        // The provider strips one prefix on dispatch. Only concrete catalog keys
        // carry that prefix. Templates describe the URI the server receives.
        let stripped = self.without_server_prefix(uri);
        let server = &self.key().server_id;
        let concrete = |key: &str| {
            snapshot
                .resources
                .iter()
                .any(|resource| resource.uri == key)
        };
        // The public tool has already removed its routing prefix. An unqualified
        // template itself may start with that prefix. Preserve its literal text
        // unless this is an exact concrete key, even if that key was revoked.
        let raw_template = stripped != uri
            && !concrete(uri)
            && snapshot
                .resource_templates
                .iter()
                .any(|template| matches_template_literals(&template.uri_template, uri));
        let transport_uri = if raw_template { uri } else { stripped };
        let catalog_uri = format!("{server}:{transport_uri}");
        let _admission = if concrete(&catalog_uri) {
            item("mcp.resource", &catalog_uri)
        } else {
            snapshot
                .resource_templates
                .iter()
                .filter(|template| matches_template_literals(&template.uri_template, transport_uri))
                .find_map(|template| item("mcp.resource-template", &template.uri_template))
        }
        .ok_or(unavailable())?;
        match self
            .request(
                &snapshot,
                Request::ReadResource {
                    key: self.key().clone(),
                    uri: if raw_template {
                        catalog_uri
                    } else {
                        uri.to_owned()
                    },
                },
            )
            .await?
        {
            Response::ReadResource { content } => Ok(content),
            _ => Err(unexpected_response()),
        }
    }

    pub(crate) async fn get_prompt(
        &self,
        access: &PluginAccess,
        name: &str,
        arguments: Option<HashMap<String, Value>>,
    ) -> Result<PromptResult, WireFailure> {
        let snapshot = self
            .catalog
            .ready()
            .filter(|_| self.allows(access))
            .ok_or(unavailable())?;
        let catalog_name = format!(
            "{}:{}",
            self.key().server_id,
            self.without_server_prefix(name)
        );
        let prompt = snapshot
            .prompts
            .iter()
            .find(|prompt| prompt.name == catalog_name)
            .ok_or(unavailable())?;
        let _admission = self
            .catalog
            .resource(&item_id(&self.key().server_id, "mcp.prompt", &prompt.name))
            .ok_or(unavailable())?;
        match self
            .request(
                &snapshot,
                Request::GetPrompt {
                    key: self.key().clone(),
                    name: catalog_name,
                    arguments,
                },
            )
            .await?
        {
            Response::GetPrompt { result } => Ok(result),
            _ => Err(unexpected_response()),
        }
    }

    fn without_server_prefix<'a>(&self, value: &'a str) -> &'a str {
        value
            .strip_prefix(&self.key().server_id)
            .and_then(|suffix| suffix.strip_prefix(':'))
            .unwrap_or(value)
    }

    async fn request(
        &self,
        expected: &Arc<CatalogSnapshot>,
        request: Request,
    ) -> Result<Response, WireFailure> {
        // The transport owns the dispatch boundary. Once submission starts,
        // cancelling on retirement cannot establish whether a tool executed.
        if !self
            .catalog
            .ready()
            .is_some_and(|snapshot| Arc::ptr_eq(&snapshot, expected))
        {
            return Err(unavailable());
        }
        tokio::select! {
            biased;
            () = self.catalog.retired() => Err(WireFailure::OutcomeUnknown {
                diagnosis: Diagnosis::Cancelled,
            }),
            reply = self.session.request(request, Instant::now() + self.timeout) => reply,
        }
    }
}

// Check URI syntax before choosing the live template registration. The provider
// still owns variable values. An expansion cannot cross an operator's delimiters.
fn matches_template_literals(mut template: &str, uri: &str) -> bool {
    const UNIT: &str = r"(?:[A-Za-z0-9._~-]|%[0-9A-Fa-f]{2})";
    const RESERVED: &str = r"(?:[A-Za-z0-9._~:/?#\[\]@!$&'()*+,;=-]|%[0-9A-Fa-f]{2})";
    fn parse_spec(spec: &str) -> Option<(&str, Option<usize>)> {
        let Some((name, length)) = spec.split_once(':') else {
            return Some((spec.strip_suffix('*').unwrap_or(spec), None));
        };
        if length.starts_with('0')
            || length.len() > 4
            || !length.bytes().all(|c| c.is_ascii_digit())
        {
            return None;
        }
        Some((name, Some(length.parse().ok()?)))
    }
    // A prefix modifier requires a scalar everywhere the variable occurs.
    let scalars: std::collections::HashSet<_> = template
        .split('{')
        .skip(1)
        .filter_map(|s| s.split_once('}'))
        .flat_map(|(expr, _)| {
            expr.strip_prefix(['+', '#', '.', '/', ';', '?', '&'])
                .unwrap_or(expr)
                .split(',')
        })
        .filter_map(|s| s.split_once(':').map(|(name, _)| name))
        .collect();
    let mut pattern = String::from(r"\A");
    let mut fields = Vec::new();
    let mut groups = Vec::new();
    static NAME: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(
            r"\A(?:[A-Za-z0-9_]|%[0-9a-fA-F]{2})+(?:\.(?:[A-Za-z0-9_]|%[0-9a-fA-F]{2})+)*\z",
        )
        .unwrap()
    });
    while let Some((literal, tail)) = template.split_once('{') {
        let Some((mut expression, rest)) = tail.split_once('}') else {
            return false;
        };
        if literal.contains('}') {
            return false;
        }
        template = rest;
        pattern.push_str(&regex::escape(literal));
        let operator = expression.chars().next().filter(|c| "+#./;?&".contains(*c));
        if operator.is_some() {
            expression = &expression[1..];
        }
        let (prefix, separator) = match operator {
            Some('?') => (r"\?", "&"),
            Some('&') => ("&", "&"),
            Some(';') => (";", ";"),
            Some('/') => ("/", "/"),
            Some('.') => (r"\.", r"\."),
            Some('#') => ("#", ","),
            _ => ("", ","),
        };
        let mut choices = Vec::new();
        let unit = if matches!(operator, Some('+' | '#')) {
            RESERVED
        } else {
            UNIT
        };
        let base = fields.len();
        for spec in expression.split(',') {
            let Some((name, mut limit)) = parse_spec(spec) else {
                return false;
            };
            let explode = spec.ends_with('*') && !scalars.contains(name);
            if !NAME.is_match(name) {
                return false;
            }
            let named = matches!(operator, Some('?' | '&' | ';'));
            // Adjacent uses of one variable have no delimiter. Capture the run
            // once and reconstruct its boundaries from the prefix lengths.
            let mut run = Vec::new();
            if matches!(operator, None | Some('+')) && !expression.contains(',') && !explode {
                let open = if operator.is_some() { "{+" } else { "{" };
                while let Some((next, tail)) =
                    template.strip_prefix(open).and_then(|s| s.split_once('}'))
                {
                    if next.contains(',') {
                        break;
                    }
                    let Some((other, bound)) = parse_spec(next) else {
                        return false;
                    };
                    if other != name || next.ends_with('*') {
                        break;
                    }
                    if run.is_empty() {
                        run.push(limit.unwrap_or(usize::MAX));
                    }
                    run.push(bound.unwrap_or(usize::MAX));
                    limit = limit.zip(bound).map(|(a, b)| a.max(b));
                    template = tail;
                }
            }
            fields.push((name, limit, named && !explode, operator, explode, run));
            let value = if scalars.contains(name) {
                format!("{unit}*")
            } else {
                format!("{unit}*(?:,{unit}*)*")
            };
            let part = if named {
                let key = if explode {
                    format!("{UNIT}+")
                } else {
                    regex::escape(name)
                };
                if operator == Some(';') {
                    format!("{key}(?:={value})?")
                } else {
                    format!("{key}={value}")
                }
            } else if explode {
                format!("{unit}*(?:={unit}*)?")
            } else {
                value
            };
            choices.push(if explode {
                format!("{part}(?:{separator}{part})*")
            } else {
                part
            });
        }
        // Variables may be omitted, but the remaining ones retain declaration order.
        pattern.push_str(&format!("(?:{prefix}(?:"));
        for (i, first) in choices.iter().enumerate() {
            if i > 0 {
                pattern.push('|');
            }
            pattern.push_str(&format!("({first})"));
            // Each variable has one capture per possible first defined variable.
            groups.extend(base + i..fields.len());
            for other in &choices[i + 1..] {
                pattern.push_str(&format!("(?:{separator}({other}))?"));
                if pattern.len() > 1 << 20 {
                    return false;
                }
            }
        }
        pattern.push_str("))?");
    }
    if template.contains('}') {
        return false;
    }
    pattern.push_str(&regex::escape(template));
    pattern.push_str(r"\z");
    let Ok(matcher) = regex::Regex::new(&pattern) else {
        return false;
    };
    let Some(found) = matcher.captures(uri) else {
        return false;
    };
    let mut values = vec![None; fields.len()];
    let mut encoded = std::collections::HashMap::new();
    for (index, matched) in groups.into_iter().zip(found.iter().skip(1)) {
        let Some(raw) = matched else { continue };
        let value = if fields[index].2 {
            raw.as_str().split_once('=').map_or("", |(_, value)| value)
        } else {
            raw.as_str()
        };
        let (name, limit, _, operator, explode, ref run) = fields[index];
        let Some(piece) = repeated_value(value, run) else {
            return false;
        };
        // The same operator and variable spec must produce identical bytes.
        if encoded
            .insert((operator, name, limit, explode), piece)
            .is_some_and(|prior| prior != piece)
        {
            return false;
        }
        let Ok(decoded) = percent_encoding::percent_decode_str(piece).decode_utf8() else {
            return false;
        };
        values[index] = Some(decoded);
    }
    // Repeated variables share a value. The longest expansion must reproduce
    // every shorter prefix, measured in Unicode characters after decoding.
    let mut longest = std::collections::HashMap::new();
    for ((name, ..), value) in fields.iter().zip(&values) {
        let witness = longest.entry(name).or_insert(value.as_deref());
        if value.as_deref().map(str::len) > witness.map(str::len) {
            *witness = value.as_deref();
        }
    }
    fields
        .iter()
        .zip(&values)
        .all(|((name, limit, ..), value)| {
            let expected = longest[name].map(|s| match limit {
                Some(n) => &s[..s.char_indices().nth(*n).map_or(s.len(), |(i, _)| i)],
                None => s,
            });
            value.as_deref() == expected
        })
}

// Each adjacent expansion uses min(n, limit) Unicode characters. Their
// total increases strictly up to the longest prefix, so one split is possible.
fn repeated_value<'a>(encoded: &'a str, limits: &[usize]) -> Option<&'a str> {
    if limits.is_empty() {
        return Some(encoded);
    }
    let decoded = percent_encoding::percent_decode_str(encoded)
        .decode_utf8()
        .ok()?;
    let count = decoded.chars().count();
    let mut low = 0;
    let mut high = count;
    while low < high {
        let mid = (low + high) / 2;
        let length = limits.iter().map(|&cap| cap.min(mid)).sum::<usize>();
        if length < count {
            low = mid + 1;
        } else {
            high = mid;
        }
    }
    let mut chars = decoded.chars();
    let mut offset = 0;
    let mut longest = "";
    for &cap in limits {
        let start = offset;
        for _ in 0..cap.min(low) {
            for _ in 0..chars.next()?.len_utf8() {
                offset += if encoded.as_bytes().get(offset)? == &b'%' {
                    3
                } else {
                    1
                };
            }
        }
        let piece = encoded.get(start..offset)?;
        if piece.len() > longest.len() {
            if !piece.starts_with(longest) {
                return None;
            }
            longest = piece;
        } else if !longest.starts_with(piece) {
            return None;
        }
    }
    (offset == encoded.len()).then_some(longest)
}

#[test]
fn template_operators_cannot_claim_other_paths() {
    for (expr, path, allowed) in [
        ("{?q}", "private/item", false),
        ("{?q}", "?q=a%20b", true),
        ("{?q}", "?other=1", false),
        ("{?q}", "?q=x/secret", false),
        ("{+path}", "private/item", true),
        ("{path}", "private/item", false),
        ("{path}", "private%2Fitem", true),
        ("{/path}", "/one", true),
        ("{/path*}", "/one/two", true),
        ("{/path}", "/one/two", false),
        ("{#frag}", "#intro", true),
        ("{#frag}", "intro", false),
        ("{?q,page}", "?page=42", true),
        ("{?q,page}", "?q=test&page=42", true),
        ("{?q,page}", "?q=1&q=2", false),
        ("{?q,page}", "?page=42&q=test", false),
        ("{?q**}", "?q=test", false),
        ("{?q..x}", "?q..x=test", false),
        ("{?q%xx}", "?q%xx=test", false),
        ("{?q%20x}", "?q%20x=test", true),
        ("{;x,y}", ";x=1;y", true),
        ("{?x*}", "?x=1&x=2", true),
        ("{.ext}", ".txt", true),
        ("{path:2}", "toolong", false),
        ("{path:2}", "ab", true),
        ("a{b}c{d}", "abcde", true),
        ("{x}", "%XX", false),
        ("{x", "", false),
        ("{q:0}", "", false),
        ("{!q}", "", false),
        ("{x}{?y:1,z}", "a?y=b&z=c", true),
        ("{x:1}{x}", "aabc", true),
        ("{x:1}{x}", "abbb", false),
        ("{x:1}/{x}", "a/a,b", false),
        ("{x:1}/{x}", "a/a%2Cb", true),
        ("{x}{x:1}", "abca", true),
        ("{x:4}{x}", "abcabc", true),
        ("{x:2}{x:1}{x}", "abaabc", true),
        ("{x:1}{x}", "%C3%A9%C3%A9x", true),
        ("{x:1}{x}", "%C3%A9%C3%A8x", false),
        ("{x}{x}", "aa", true),
        ("{x}{x}", "ab", false),
        ("{x}{x}{x}", "%C3%A9%C3%A9%C3%A9", true),
        ("{x}/{x}", "a,b/a%2Cb", false),
        ("{x}/{x}", "a/b", false),
        ("{x}/{x}", "a/a", true),
        ("{x}/{x}", "a/", false),
        ("{x:1}", "%C3%A9", true),
        ("{x:1}", "%C3%A9x", false),
        ("{x:1}", "%C3", false),
        ("{x:1}/{x}", "%C3%A9/%C3%A9x", true),
        ("{x:1}/{x}", "a/bc", false),
        ("{x}{?x}", "a?x=b", false),
        ("{x}{?x}", "a?x=a", true),
        ("{?x,y}{&x}", "?y=b&x=a", false),
        ("{?x,y}{&x}", "?x=a&y=b&x=a", true),
    ] {
        assert_eq!(
            matches_template_literals(&format!("docs:///{expr}"), &format!("docs:///{path}")),
            allowed,
            "{expr} {path}"
        );
    }
}

fn unavailable() -> WireFailure {
    WireFailure::NotDispatched {
        diagnosis: Diagnosis::ConnectionUnavailable,
    }
}

fn unexpected_response() -> WireFailure {
    WireFailure::OutcomeUnknown {
        diagnosis: Diagnosis::ProtocolError,
    }
}
