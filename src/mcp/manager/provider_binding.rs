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

/// The directory used to build a handler is also its dispatch authority.
#[derive(Clone)]
pub(crate) struct McpToolCatalog {
    pub(crate) binding: McpBinding,
    snapshot: Option<Arc<CatalogSnapshot>>,
}

impl From<McpBinding> for McpToolCatalog {
    fn from(binding: McpBinding) -> Self {
        let snapshot = binding.catalog.ready();
        Self { binding, snapshot }
    }
}

impl McpToolCatalog {
    pub(crate) fn matches_connection(&self, binding: &McpBinding) -> bool {
        Arc::ptr_eq(&self.binding.catalog, &binding.catalog)
    }

    pub(crate) fn revision(&self) -> Option<u64> {
        self.snapshot.as_ref().map(|snapshot| snapshot.revision)
    }

    pub(crate) fn tools(&self) -> &[McpTool] {
        self.snapshot
            .as_ref()
            .map_or(&[], |snapshot| &snapshot.tools)
    }

    pub(crate) async fn call_tool(
        &self,
        access: &PluginAccess,
        name: &str,
        arguments: Value,
    ) -> Result<McpToolResult, WireFailure> {
        let snapshot = self
            .snapshot
            .as_ref()
            .filter(|_| self.binding.allows(access))
            .ok_or(unavailable())?;
        let tool = snapshot
            .tools
            .iter()
            .find(|tool| tool.name == name)
            .or_else(|| {
                snapshot
                    .tools
                    .iter()
                    .find(|tool| self.binding.without_server_prefix(&tool.name) == name)
            })
            .ok_or(unavailable())?;
        match self
            .binding
            .request(
                snapshot,
                Request::CallTool {
                    key: self.binding.key().clone(),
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
}

pub(crate) struct ToolSubmission<'a> {
    binding: &'a McpBinding,
    deadline: Instant,
}

impl<'a> ToolSubmission<'a> {
    pub(crate) fn enqueue(
        self,
        current: &McpBinding,
        name: String,
        arguments: Value,
    ) -> Result<impl std::future::Future<Output = Result<Value, WireFailure>> + 'a, WireFailure>
    {
        let binding = self.binding;
        if !Arc::ptr_eq(&binding.catalog, &current.catalog) {
            return Err(unavailable());
        }
        let reply = binding.session.enqueue(
            Request::CallTool {
                key: binding.key().clone(),
                name,
                arguments,
            },
            self.deadline,
        )?;
        Ok(async move {
            match binding.await_reply(reply).await? {
                Response::CallTool { content } => Ok(content),
                _ => Err(unexpected_response()),
            }
        })
    }
}

impl McpBinding {
    pub(crate) async fn reserve_tool(
        &self,
        revision: u64,
    ) -> Result<ToolSubmission<'_>, WireFailure> {
        let deadline = Instant::now() + self.timeout;
        let allowed = tokio::time::timeout_at(deadline, self.catalog.dispatch_allowed.read())
            .await
            .map_err(|_| unavailable())?;
        if !*allowed
            || !self
                .catalog
                .ready()
                .is_some_and(|snapshot| snapshot.revision == revision)
        {
            return Err(unavailable());
        }
        // Permit::dispatch pins the live catalog via with_ready. Release this
        // waiter's guard first so a pending publisher cannot block a nested read.
        drop(allowed);
        Ok(ToolSubmission {
            binding: self,
            deadline,
        })
    }

    pub fn key(&self) -> &ConnectionKey {
        self.catalog.key()
    }

    pub fn is_retired(&self) -> bool {
        self.session.is_closed() || self.catalog.is_retired()
    }

    pub(crate) fn timeout_seconds(&self) -> u64 {
        self.timeout.as_secs()
    }

    pub(crate) async fn wait_for_catalog_refresh(&self) -> bool {
        tokio::select! {
            () = self.session.wait_closed() => false,
            () = self.catalog.retired() => false,
            ready = self.catalog.wait_for_refresh() => ready,
        }
    }

    /// Pin this exact publication until synchronous admission has finished.
    pub(crate) fn with_ready_catalog<T>(
        &self,
        enqueue: impl FnOnce(&Arc<CatalogSnapshot>) -> T,
    ) -> Option<T> {
        self.catalog.with_ready(enqueue)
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
        McpToolCatalog::from(self.clone())
            .call_tool(access, name, arguments)
            .await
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
        // Snapshot exchanges and dispatch share a FIFO pipe. Release the read guard
        // at submission so a slow call cannot delay the next catalog update.
        let deadline = Instant::now() + self.timeout;
        let allowed = tokio::time::timeout_at(deadline, self.catalog.dispatch_allowed.read())
            .await
            .map_err(|_| unavailable())?;
        if !*allowed
            || !self
                .catalog
                .ready()
                .is_some_and(|snapshot| Arc::ptr_eq(&snapshot, expected))
        {
            return Err(unavailable());
        }
        let reply = self.session.enqueue(request, deadline)?;
        drop(allowed);
        self.await_reply(reply).await
    }

    async fn await_reply(
        &self,
        reply: impl std::future::Future<Output = Result<Response, WireFailure>>,
    ) -> Result<Response, WireFailure> {
        tokio::select! {
            biased;
            () = self.catalog.retired() => Err(WireFailure::OutcomeUnknown {
                diagnosis: Diagnosis::Cancelled,
            }),
            reply = reply => reply,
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
    struct Field<'a> {
        literal: Option<&'a str>,
        prefix: &'static str,
        separator: &'static str,
        name: &'a str,
        limit: Option<usize>,
        named: bool,
        operator: Option<char>,
        explode: bool,
        pattern: regex::Regex,
    }
    let mut fields = Vec::new();
    let mut pattern_budget = 1usize << 20;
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
        let operator = expression.chars().next().filter(|c| "+#./;?&".contains(*c));
        if operator.is_some() {
            expression = &expression[1..];
        }
        let (prefix, separator) = match operator {
            Some('?') => ("?", "&"),
            Some('&') => ("&", "&"),
            Some(';') => (";", ";"),
            Some('/') => ("/", "/"),
            Some('.') => (".", "."),
            Some('#') => ("#", ","),
            _ => ("", ","),
        };
        let unit = if matches!(operator, Some('+' | '#')) {
            RESERVED
        } else {
            UNIT
        };
        for (index, spec) in expression.split(',').enumerate() {
            let Some((name, limit)) = parse_spec(spec) else {
                return false;
            };
            let explode = spec.ends_with('*') && !scalars.contains(name);
            if !NAME.is_match(name) {
                return false;
            }
            let named = matches!(operator, Some('?' | '&' | ';'));
            let value = if explode || scalars.contains(name) {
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
            let pattern = if explode {
                let sep = regex::escape(separator);
                format!("{part}(?:{sep}{part})*")
            } else {
                part
            };
            let Some(remaining) = pattern_budget.checked_sub(pattern.len()) else {
                return false;
            };
            pattern_budget = remaining;
            let Ok(pattern) = regex::Regex::new(&format!(r"\A{pattern}")) else {
                return false;
            };
            fields.push(Field {
                literal: (index == 0).then_some(literal),
                prefix,
                separator,
                name,
                limit,
                named,
                operator,
                explode,
                pattern,
            });
        }
    }
    if template.contains('}') {
        return false;
    }
    let Some(uri) = uri.strip_suffix(template) else {
        return false;
    };

    // An expression may omit variables. A comma can separate both variables
    // and list items, and a reserved expansion can consume the next delimiter.
    // Try shorter legal spans when a later occurrence contradicts a capture.
    struct Frame<'a> {
        rest: &'a str,
        emitted: bool,
        max_len: Option<usize>,
    }
    fn prefix(value: &str, limit: Option<usize>) -> &str {
        limit
            .and_then(|n| value.char_indices().nth(n))
            .map_or(value, |(i, _)| &value[..i])
    }
    // Identical trailing expressions must either all be absent or expand
    // to equal-length spans. Derive their boundary without trying each byte.
    let mut repeat_start = fields.len().saturating_sub(1);
    if let Some(last) = fields.last() {
        while repeat_start > 0 && fields[repeat_start].literal.is_some() {
            let prev = &fields[repeat_start - 1];
            if (prev.name, prev.operator, prev.limit, prev.explode)
                != (last.name, last.operator, last.limit, last.explode)
            {
                break;
            }
            repeat_start -= 1;
        }
    }
    let mut stack = vec![Some(Frame {
        rest: uri,
        emitted: false,
        max_len: Some(uri.len()),
    })];
    // Exploded named fields can encode a list (x=a&x=b) or a map
    // (key=a). Keep both interpretations until another occurrence resolves
    // them. Split before decoding so %2C never becomes a list boundary.
    use std::borrow::Cow;
    fn flattened<'a>(field: &Field<'_>, raw: &'a str, map: bool) -> Option<Cow<'a, str>> {
        if !field.explode {
            return Some(Cow::Borrowed(if field.named {
                raw.split_once('=').map_or("", |(_, value)| value)
            } else {
                raw
            }));
        }
        // A dot may be literal data or a label separator. Resolve that
        // ambiguity by rendering the other occurrence as a label.
        if !map && field.operator == Some('.') {
            return (!raw.contains('=')).then_some(Cow::Borrowed(raw));
        }
        let mut flat = String::with_capacity(raw.len());
        for (i, part) in raw.split(field.separator).enumerate() {
            if i != 0 {
                flat.push(',');
            }
            if map || field.named {
                let (key, value) = match part.split_once('=') {
                    Some(pair) => pair,
                    None if field.operator == Some(';') => (part, ""),
                    None => return None,
                };
                if map {
                    flat.push_str(key);
                    flat.push(',');
                } else if key != field.name {
                    return None;
                }
                flat.push_str(value);
            } else {
                if part.contains('=') && !matches!(field.operator, Some('+' | '#')) {
                    return None;
                }
                flat.push_str(part);
            }
        }
        Some(Cow::Owned(flat))
    }
    // A raw separator in the non-reserved expansion requires a raw
    // separator in the reserved one. An escaped comma can only be data.
    fn reserved_matches(mut reserved: &str, plain: &str, label: bool) -> bool {
        for (i, part) in plain.split(if label { '.' } else { ',' }).enumerate() {
            if i != 0 {
                let Some(rest) = reserved.strip_prefix(|c| c == ',' || (label && c == '.')) else {
                    return false;
                };
                reserved = rest;
            }
            for byte in percent_encoding::percent_decode_str(part) {
                // The field regex permits only ASCII and complete percent triplets.
                let n = if reserved.starts_with('%') { 3 } else { 1 };
                let Some(token) = reserved.get(..n) else {
                    return false;
                };
                if percent_encoding::percent_decode_str(token).next() != Some(byte) {
                    return false;
                }
                reserved = &reserved[n..];
            }
        }
        reserved.is_empty()
    }
    struct Binding<'a> {
        raw: &'a str,
        forms: [Option<Cow<'a, str>>; 2],
    }
    let mut bindings: Vec<Option<Binding<'_>>> = Vec::new();
    // Bound work on ambiguous untrusted templates without recursive calls.
    let mut budget = 1usize << 22;
    'search: while let Some(state) = stack.pop() {
        let Some(mut frame) = state else { continue };
        let mut retry = None;
        let index = stack.len();
        bindings.truncate(index);
        if index == fields.len() {
            if frame.rest.is_empty() {
                return true;
            }
            continue;
        }
        let Some(left) = budget.checked_sub(1 + index) else {
            return false;
        };
        budget = left;
        let field = &fields[index];
        let mut rest = frame.rest;
        let mut emitted = frame.emitted;
        if let Some(literal) = field.literal {
            let Some(tail) = rest.strip_prefix(literal) else {
                continue;
            };
            rest = tail;
            emitted = false;
        }
        let delimiter = if emitted {
            field.separator
        } else {
            field.prefix
        };
        let mut binding = None;
        if let (Some(max), Some(input)) = (frame.max_len, rest.strip_prefix(delimiter)) {
            let exact = index >= repeat_start && index + 1 < fields.len();
            let mut end = if exact {
                let overhead: usize = fields[index + 1..]
                    .iter()
                    .map(|f| f.literal.unwrap_or_default().len() + f.prefix.len())
                    .sum();
                input.len().saturating_sub(overhead) / (fields.len() - index)
            } else {
                max.min(input.len())
            };
            while !input.is_char_boundary(end) {
                end -= 1;
            }
            let Some(left) = budget.checked_sub(end) else {
                return false;
            };
            budget = left;
            if let Some(m) = field.pattern.find(&input[..end]) {
                let raw = m.as_str();
                if index + 1 == fields.len() && raw.len() != input.len() {
                    continue;
                }
                frame.max_len = if index >= repeat_start {
                    None
                } else {
                    raw.len().checked_sub(1)
                };
                retry = Some(frame);
                let piece = if field.named && !field.explode {
                    raw.split_once('=').map_or("", |(_, v)| v)
                } else {
                    raw
                };
                let Ok(decoded) = percent_encoding::percent_decode_str(piece).decode_utf8() else {
                    stack.push(retry);
                    continue;
                };
                if field.limit.is_some_and(|n| decoded.chars().count() > n) {
                    stack.push(retry);
                    continue;
                }
                let forms = [false, true].map(|map| flattened(field, raw, map));
                if forms.iter().all(Option::is_none) {
                    stack.push(retry);
                    continue;
                }
                binding = Some(Binding { raw, forms });
                rest = &input[raw.len()..];
                emitted = true;
            }
        }
        stack.push(retry);
        for (other, prior) in fields.iter().zip(&bindings) {
            if other.name != field.name {
                continue;
            }
            match (&mut binding, prior) {
                (None, None) => (),
                (Some(current), Some(previous)) => {
                    if (field.operator, field.explode, field.limit)
                        == (other.operator, other.explode, other.limit)
                        && current.raw != previous.raw
                    {
                        continue 'search;
                    }
                    let reserved = |op| matches!(op, Some('+' | '#'));
                    let consistent = |value: &str, old: &str, map: bool| {
                        let label = |f: &Field<'_>| !map && f.explode && f.operator == Some('.');
                        if field.limit == other.limit
                            && reserved(field.operator) != reserved(other.operator)
                        {
                            return if reserved(field.operator) {
                                reserved_matches(value, old, label(other))
                            } else {
                                reserved_matches(old, value, label(field))
                            };
                        }
                        if label(field) {
                            return value == old.replace(',', ".");
                        }
                        if label(other) {
                            return old == value.replace(',', ".");
                        }
                        if field.limit == other.limit {
                            return value == old;
                        }
                        let (Ok(value), Ok(old)) = (
                            percent_encoding::percent_decode_str(value).decode_utf8(),
                            percent_encoding::percent_decode_str(old).decode_utf8(),
                        ) else {
                            return false;
                        };
                        let longest = if value.len() >= old.len() {
                            &value
                        } else {
                            &old
                        };
                        prefix(longest, field.limit) == value && prefix(longest, other.limit) == old
                    };
                    for (index, (form, old)) in
                        current.forms.iter_mut().zip(&previous.forms).enumerate()
                    {
                        if !form
                            .as_ref()
                            .zip(old.as_ref())
                            .is_some_and(|(a, b)| consistent(a, b, index == 1))
                        {
                            *form = None;
                        }
                    }
                    if current.forms.iter().all(Option::is_none) {
                        continue 'search;
                    }
                }
                _ => continue 'search,
            }
        }
        bindings.push(binding);
        stack.push(Some(Frame {
            rest,
            emitted,
            max_len: Some(rest.len()),
        }));
    }
    false
}

#[test]
fn template_operators_cannot_claim_other_paths() {
    assert!(matches_template_literals("{x}{x}", &"a".repeat(4096)));
    for (expr, path, allowed) in [
        ("{?q}", "private/item", false),
        ("{?q}", "?q=a%20b", true),
        ("{?q}", "?other=1", false),
        ("{?q}", "?q=x/secret", false),
        ("{+path}", "private/item", true),
        ("{+path}{?path}", "abc?path=abc", true),
        ("{+path}{?path}", "abc?path=def", false),
        ("{x,y}/{x}", "a,b/a", true),
        ("{x,y}{?x}", "a,b,c?x=a%2Cb", false),
        ("{x,y}{?x}", "a,b,c?x=a,b", true),
        ("{x,y}{?x}", "a%2Cb,c?x=a%2Cb", true),
        ("{+x}{?x}", "a,b?x=a%2Cb", true),
        ("{x,y}/{x}", "a,b/b", false),
        ("{x,y}/{x}", "a,b,c/a,b", true),
        ("{x,y}/{x}", "a,b/a,b", true),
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
        ("{/x}{?x*}", "/a?x=a", true),
        ("{/x}{?x*}", "/a?x=b", false),
        ("{/x*}{?x*}", "/a/b?x=a&x=b", true),
        ("{/x*}{?x*}", "/a/b?x=b&x=a", false),
        ("{/x*}{?x*}", "/a/b?other=a&x=b", false),
        ("{/x*}{?x*}", "/a%2Cb?x=a&x=b", false),
        ("{/x}{?x*}", "/a,b?x=a&x=b", true),
        ("{/x*}{?x*}", "/a%2Fb/c?x=a%2Fb&x=c", true),
        ("{/x*}{?x*}", "/x=a?x=a", true),
        ("{/x*}{?x*}", "/key=a?key=a", true),
        ("{/x*}{?x*}", "/key=a?other=a", false),
        ("{/x*}{?x*}", "/a?x=a,b", false),
        ("{/x*}{;x*}", "/a/?ignore", false),
        ("{/x*}{;x*}", "/a/;x=a;x", true),
        ("{/x*}{?x*}{&x*}", "/a?x=a&x=b", false),
        ("{.ext}", ".txt", true),
        ("{.x*}{?x*}", ".a.b?x=a.b", true),
        ("{.x*}{?x*}", ".a.b?x=a&x=b", true),
        ("{.x*}{?x*}", ".a.b?x=a%2Cb", false),
        ("{+x}{?x*}", "a%2Cb?x=a&x=b", false),
        ("{+x}{?x*}", "a,b?x=a&x=b", true),
        ("{+x}/tag{.x*}", "a/b/tag.a%2Fb", true),
        ("{+x}/tag{.x*}", "a%2Cb/tag.a.b", false),
        ("{+x}/tag{.x*}", "a,b/tag.a.b", true),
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
