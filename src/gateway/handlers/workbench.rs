//! Both transports and the registered tool resolve current Core authority here.
use crate::{
    capability::workbench,
    gateway::{
        caller_identity::{current_caller_role, current_caller_user},
        event_emitter::workbench::{publish_directory, DirectoryKind},
        protocol::{
            JsonRpcRequest, JsonRpcResponse, INVALID_PARAMS, REVISION_CONFLICT, SERVICE_UNAVAILABLE,
        },
        router::SessionKey,
        server::connection::dispatch::{PanelShellGuard, PanelShellOrigin},
        session_store::{SessionStore, WorkbenchSession},
        visibility,
    },
    sandbox::shell_lifecycle::ShellEffectDenied,
    session::store::HistoryPin,
    sync_primitives::Arc,
    workbench::{
        Access, Action, Command, DocumentCall, SourceAccess, Store, WorkbenchError as Error,
    },
};
use aleph_protocol::workbench::{Document, Presentation, PresentedDocument, ResourceKind};
use serde_json::{json, Value};

tokio::task_local! { pub(crate) static PANEL: (PanelShellOrigin, bool, bool, bool, bool, bool, crate::workbench::CatalogAccess); }

fn filter_panel_list(result: &mut Value, documents: bool, trade: bool, catalog: bool) {
    let keys = if result.is_array() {
        Some(&mut *result)
    } else {
        result.get_mut("keys")
    };
    if let Some(keys) = keys.and_then(Value::as_array_mut) {
        keys.retain(|key| {
            (catalog || key["kind"] != "surface")
                && (documents || key["kind"] != "document")
                && (trade || key["kind"] != "simulation")
        });
    }
    if !documents {
        if let Some(exports) = result.get_mut("exports").and_then(Value::as_array_mut) {
            exports.retain(|r| r["key"]["kind"] != "document");
        }
    }
}

#[test]
fn workbench_legacy_lists_hide_surfaces() {
    for mut result in [
        json!([{"kind":"sheet"},{"kind":"surface"}]),
        json!({"keys":[{"kind":"sheet"},{"kind":"surface"}]}),
    ] {
        filter_panel_list(&mut result, true, true, false);
        assert_eq!(
            result.get("keys").unwrap_or(&result),
            &json!([{"kind":"sheet"}])
        );
    }
}

fn command_kind(command: &Command) -> Result<Option<ResourceKind>, Error> {
    let kind = match command {
        Command::PublishApplication { key, .. } if key.kind == ResourceKind::Application => {
            return Ok(Some(ResourceKind::Application));
        }
        Command::PublishApplication { .. } => return Err(Error::Invalid),
        Command::Import { key, .. }
        | Command::Export { key, .. }
        | Command::Get { key }
        | Command::Receipt { key, .. } => Some(key.kind),
        Command::Apply { edit } => Some(edit.key.kind),
        Command::Create { document, .. } => Some(document.key.kind),
        Command::List { .. } => None,
    };
    if kind == Some(ResourceKind::Application) {
        return Err(Error::Denied);
    }
    Ok(kind)
}

fn parse(method: &str, mut params: Value) -> Result<Command, Error> {
    let action = method.strip_prefix("workbench.").ok_or(Error::Invalid)?;
    if action == "publish_application" || params.get("include_catalog").is_some() {
        return Err(Error::Invalid);
    }
    if params
        .as_object_mut()
        .ok_or(Error::Invalid)?
        .insert("action".into(), action.into())
        .is_some()
    {
        return Err(Error::Invalid);
    }
    serde_json::from_value(params).map_err(|_| Error::Invalid)
}

use crate::workbench::playback::{Clock, Playback, TradeRequest, UserCommand, ViewerLease};
use aleph_protocol::workbench::{Body, Receipt, ResourceKey};
use std::collections::HashMap;

#[derive(serde::Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
enum ViewCommand {
    Attach { view_id: String },
    Detach { view_id: String },
}
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct ViewRequest {
    key: ResourceKey,
    command: ViewCommand,
}

#[derive(Clone, Hash, PartialEq, Eq)]
struct Record {
    subject: String,
    project: Option<String>,
    instance: String,
    key: ResourceKey,
}
struct Viewers {
    lease: crate::capability::facade::BackendLease,
    playback: Playback,
    views: HashMap<(String, String), (PanelShellOrigin, ViewerLease)>,
}

#[derive(Default)]
pub(crate) struct TradeViews(HashMap<Record, Viewers>);
impl TradeViews {
    pub(crate) fn disconnect(&mut self, id: &str) {
        self.0.retain(|_, v| {
            v.views.retain(|(connection, _), _| connection != id);
            !v.views.is_empty()
        });
    }
    pub(crate) fn delete(&mut self, session: &str) {
        self.0.retain(|r, _| r.key.session != session);
    }
    fn prune(&mut self, record: &Record, lease: &workbench::Lease) {
        if let Some(v) = self.0.get_mut(record) {
            v.views
                .retain(|_, (origin, _)| !origin.trade_viewer_cancelled());
            if v.views.is_empty() || v.lease != lease.lease {
                self.0.remove(record);
            }
        }
    }
    fn update(
        &mut self,
        record: Record,
        lease: &workbench::Lease,
        origin: &PanelShellOrigin,
        command: ViewCommand,
    ) -> Result<(), Error> {
        let (attach, id) = match command {
            ViewCommand::Attach { view_id } => (true, view_id),
            ViewCommand::Detach { view_id } => (false, view_id),
        };
        if id.trim().is_empty() || id.len() > 256 {
            return Err(Error::Invalid);
        }
        self.prune(&record, lease);
        let connection = origin.connection_id().to_string();
        if attach {
            let v = self.0.entry(record.clone()).or_insert_with(|| Viewers {
                lease: lease.lease.clone(),
                playback: Playback::default(),
                views: HashMap::new(),
            });
            v.views
                .entry((connection.clone(), id))
                .or_insert_with(|| (origin.clone(), v.playback.attach(record.key, connection)));
        } else if let Some(v) = self.0.get_mut(&record) {
            v.views.remove(&(connection, id));
            if v.views.is_empty() {
                self.0.remove(&record);
            }
        }
        Ok(())
    }
}

struct TradeCall<'a> {
    lease: &'a Arc<workbench::Lease>,
    sessions: Arc<dyn SessionStore>,
    origin: Option<&'a PanelShellOrigin>,
    access: &'a Access,
    documents: &'a mut Store,
}
impl TradeCall<'_> {
    fn execute<G>(
        self,
        key: &ResourceKey,
        instance: String,
        presentation: Option<PanelRequest>,
        current: impl Fn() -> Result<G, Error>,
    ) -> Result<Value, Error> {
        let Self {
            lease,
            sessions,
            origin,
            access,
            documents,
        } = self;

        documents.retry_deletion(&access.session, Some(&instance))?;
        let record = Record {
            key: key.clone(),
            subject: access.subject.clone(),
            project: access.project.clone(),
            instance: instance.clone(),
        };
        let playback = {
            let mut views = lease.host.trade_views.lock().unwrap();
            views.prune(&record, lease);
            views.0.get(&record).map(|v| v.playback.clone())
        };
        let mut tick_position = None;
        let request = match presentation {
            Some(PanelRequest::View { command, .. }) => {
                let _authority = current()?;
                documents.get(access, key)?;
                lease.host.trade_views.lock().unwrap().update(
                    record,
                    lease,
                    origin.ok_or(Error::Denied)?,
                    command,
                )?;
                return Ok(Value::Null);
            }
            Some(PanelRequest::Trade { request, .. }) => request,
            Some(PanelRequest::Tick {
                record: expected,
                generation,
                cursor,
                ..
            }) => {
                let _authority = current()?;
                if record != expected
                    || !playback
                        .as_ref()
                        .is_some_and(|p| p.current(key, generation, cursor))
                {
                    return Err(Error::Denied);
                }
                tick_position = Some((generation, cursor));
                let doc = documents.get(access, key)?;
                let Body::Simulation(sim) = doc.body else {
                    return Err(Error::Invalid);
                };
                TradeRequest {
                    key: key.clone(),
                    base_revision: doc.revision,
                    cursor,
                    dataset_id: sim.source,
                    request_id: uuid::Uuid::new_v4().to_string(),
                    command: UserCommand::Advance {},
                }
            }
            None | Some(PanelRequest::Document(Presentation::Editor)) => {
                let _authority = current()?;
                let (mut doc, waiting_for_data) = documents.get_with_market_status(access, key)?;
                let Body::Simulation(sim) = &mut doc.body else {
                    return Err(Error::Invalid);
                };
                sim.playing = playback.and_then(|p| p.clock(key)).is_some();
                return if presentation.is_none() {
                    Ok(serde_json::to_value(doc)?)
                } else {
                    Ok(serde_json::to_value(PresentedDocument {
                        document: doc,
                        session_instance: instance,
                        can_edit: origin.is_some() && access.actions.contains(&Action::Edit),
                        preview_html: None,
                        preview_html_parts: Vec::new(),
                        waiting_for_data: Some(waiting_for_data),
                    })?)
                };
            }
            _ => return Err(Error::Invalid),
        };
        let play = matches!(request.command, UserCommand::Play {});
        let pause = matches!(request.command, UserCommand::Pause {});
        #[cfg(test)]
        crate::workbench::playback::observe_contention(documents);
        // Lock only after BEGIN IMMEDIATE and caller authorization. Keep the
        // viewer set stable through a fresh play's commit and clock start.
        // Receipt replays skip this check and never start a clock.
        let mut live_views = None;
        let has_viewer = || {
            let views = live_views.insert(lease.host.trade_views.lock().unwrap());
            views.prune(&record, lease);
            views.0.contains_key(&record)
        };
        let (commit, next) = documents.trade(access, request, has_viewer, || {
            let authority = current()?;
            if let Some((generation, cursor)) = tick_position {
                if !playback
                    .as_ref()
                    .is_some_and(|p| p.current(key, generation, cursor))
                {
                    return Err(Error::Denied);
                }
            }
            Ok(authority)
        })?;
        if let crate::workbench::Commit::Written(written) = &commit {
            if let Some(playback) = playback {
                if pause {
                    playback.pause(key)
                } else if play {
                    if let Some(clock) = next.and_then(|cursor| playback.start(key, cursor)) {
                        Ticker {
                            lease: lease.clone(),
                            sessions,
                            record,
                            playback,
                        }
                        .spawn(clock);
                    }
                } else {
                    playback.advanced(key, next)
                }
            }
            drop(live_views);
            crate::gateway::event_emitter::workbench::publish(written, None);
        }
        Ok(serde_json::to_value(commit.receipt())?)
    }
}

struct Ticker {
    lease: Arc<workbench::Lease>,
    sessions: Arc<dyn SessionStore>,
    record: Record,
    playback: Playback,
}
impl Ticker {
    fn spawn(self, clock: Clock) {
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _=clock.stop.cancelled()=>break,
                    _=tokio::time::sleep(std::time::Duration::from_secs(1))=>{}
                }
                let Some(now) = self.playback.clock(&self.record.key) else {
                    break;
                };
                if now.generation != clock.generation {
                    break;
                }
                if let Err(error) = self
                    .tick(&self.record.key, now.generation, now.cursor)
                    .await
                {
                    // A manual step may have overtaken this queued tick. Keep the same
                    // clock for the next interval, without advancing twice.
                    if self
                        .playback
                        .clock(&self.record.key)
                        .is_some_and(|c| c.generation == now.generation && c.cursor != now.cursor)
                    {
                        continue;
                    }
                    if self
                        .playback
                        .pause_generation(&self.record.key, now.generation)
                    {
                        tracing::warn!(%error,"simulation playback paused");
                    }
                    break;
                }
            }
        });
    }
    async fn tick(
        &self,
        key: &ResourceKey,
        generation: u64,
        cursor: u64,
    ) -> Result<Receipt, Error> {
        let value = execute(
            self.sessions.clone(),
            Command::Get { key: key.clone() },
            self.record.subject.clone(),
            None,
            None,
            Some(PanelRequest::Tick {
                lease: self.lease.clone(),
                record: self.record.clone(),
                generation,
                cursor,
            }),
        )
        .await?;
        Ok(serde_json::from_value(value)?)
    }
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct ReviewRequest {
    key: ResourceKey,
    revision: aleph_protocol::workbench::Revision,
    button_id: String,
    session_instance: String,
}

mod answer_sheet;
#[cfg(test)]
mod answer_sheet_authority_tests;
mod application;
#[cfg(test)]
pub(in crate::gateway) use application::publication;
mod design_review;
mod evidence;
mod query;
pub(super) mod selection;

struct AnswerSheetAuthority {
    session: WorkbenchSession,
    history: Option<(
        Arc<dyn crate::session::store::SessionEventStore>,
        HistoryPin,
    )>,
}

impl AnswerSheetAuthority {
    fn try_pin(&self, key: &SessionKey, actor: &str) -> Result<impl Sized + '_, Error> {
        let live = self.session.try_pin_for_panel(actor).ok_or(Error::Denied)?;
        // A reverse lookup without a link has no event-derived data to disclose.
        let cut = match &self.history {
            Some((events, expected)) => Some(
                events
                    .recovery_store()
                    .and_then(|db| db.try_pin_history(key, *expected))
                    .ok_or(Error::Denied)?,
            ),
            None => None,
        };
        Ok((live, cut))
    }
}

fn answer_sheet_origin(origin: PanelShellOrigin) -> Result<PanelShellOrigin, Error> {
    if !origin.source_access().sheets || !origin.admits_chat_answer() {
        return Err(Error::Denied);
    }
    // Keep the same remote workspace lifetime proof as chat.history.
    origin.into_catalog_origin().ok_or(Error::Denied)
}

enum PanelRequest {
    AnswerSheet(answer_sheet::Request),
    Application(application::Request),
    Evidence(evidence::Request),
    DesignReview {
        canvases: Arc<crate::canvas::CanvasStore>,
        request: design_review::Request,
    },
    Review(ReviewRequest),
    Trade {
        instance: String,
        request: TradeRequest,
    },
    View {
        instance: String,
        command: ViewCommand,
    },
    Tick {
        lease: Arc<workbench::Lease>,
        record: Record,
        generation: u64,
        cursor: u64,
    },
    Design {
        canvases: Arc<crate::canvas::CanvasStore>,
        link: Option<(String, String)>,
    },
    Directory,
    Document(Presentation),
    Query(query::Query),
    Write(String),
}

fn query_negotiated(params: &Value, catalog_v2: bool, sheets: bool, trade: bool) -> bool {
    catalog_v2
        && match params.pointer("/query/kind").and_then(Value::as_str) {
            Some("cells") => sheets,
            Some("risk") => trade,
            // Let strict parsing reject missing or unknown kinds.
            _ => true,
        }
}

fn has_evidence(request: &JsonRpcRequest) -> bool {
    request
        .params
        .as_ref()
        .is_some_and(|params| params.get("evidence").is_some())
}

fn is_design_review(request: &JsonRpcRequest) -> bool {
    matches!(
        request.method.as_str(),
        "workbench.list" | "workbench.create" | "workbench.get" | "workbench.apply"
    ) && request
        .params
        .as_ref()
        .and_then(|params| params.get("presentation"))
        .and_then(Value::as_str)
        == Some("design_review")
}

pub(crate) fn check_desktop_request(request: &JsonRpcRequest, text: &str) -> Result<(), Error> {
    // Decoding loses whitespace, escape spelling and extra envelope fields.
    if text.len() > aleph_protocol::framing::WEB_MAX_PAYLOAD_BYTES as usize
        && (request.method == application::METHOD
            || is_design_review(request)
            || (matches!(
                request.method.as_str(),
                "workbench.create" | "workbench.get" | "workbench.apply"
            ) && has_evidence(request)))
    {
        return Err(Error::TooLarge);
    }
    Ok(())
}

fn check_panel_request(request: &JsonRpcRequest) -> Result<(), Error> {
    if request.method == application::METHOD || has_evidence(request) || is_design_review(request) {
        crate::workbench::composition::check_wire_budget(request)?;
    }
    Ok(())
}

fn check_panel_response(response: &JsonRpcResponse, bounded: bool) -> Result<(), Error> {
    if bounded {
        crate::workbench::composition::check_wire_budget(response)?;
    }
    Ok(())
}

fn parse_panel(
    method: &str,
    mut params: Value,
    sheets: bool,
    query_allowed: bool,
) -> Result<(Command, Option<PanelRequest>), Error> {
    let fields = params.as_object_mut().ok_or(Error::Invalid)?;
    let request = match method {
        "workbench.get" => fields
            .remove("presentation")
            .map(serde_json::from_value)
            .transpose()
            .map_err(|_| Error::Invalid)?
            .map(PanelRequest::Document),
        "workbench.list"
            if sheets && fields.get("presentation").and_then(Value::as_str) == Some("editor") =>
        {
            fields.remove("presentation");
            Some(PanelRequest::Directory)
        }
        "workbench.create" | "workbench.apply" | "workbench.import" | "workbench.export" => {
            let Some(Value::String(instance)) = fields.remove("session_instance") else {
                return Err(Error::Invalid);
            };
            if instance.trim().is_empty() {
                return Err(Error::Invalid);
            }
            Some(PanelRequest::Write(instance))
        }
        _ => None,
    };
    if method == "workbench.get" && fields.contains_key("query") {
        if !query_allowed {
            return Err(Error::Denied);
        }
        if !fields.get("key").is_some_and(Value::is_object) {
            return Err(Error::Invalid);
        }
        let value = fields.remove("query").ok_or(Error::Invalid)?;
        let command = parse(method, params)?;
        if !matches!(request, Some(PanelRequest::Document(Presentation::Editor)))
            || !matches!(&command, Command::Get { key } if key.kind == ResourceKind::Surface)
        {
            return Err(Error::Invalid);
        }
        return Ok((
            command,
            Some(PanelRequest::Query(query::Query::parse(value)?)),
        ));
    }
    Ok((parse(method, params)?, request))
}

#[cfg(test)]
pub(crate) fn read_surface_editor(
    store: &Store,
    access: &Access,
    key: &ResourceKey,
    instance: &str,
) -> Result<Value, Error> {
    surface_editor(store, access, key, instance, None)
}

// Only renderable values leave the read permit. Never attach sources to a stored document.
fn surface_editor(
    store: &Store,
    access: &Access,
    key: &ResourceKey,
    instance: &str,
    query: Option<&query::Query>,
) -> Result<Value, Error> {
    let mut document = store.get(access, key)?;
    let (sources, projection) = catalog_sources(store, &mut document, access, query)?;
    let mut result =
        crate::workbench::composition::surface_editor(&document, instance, access, sources);
    if let (Some(query), Some(projection)) = (query, projection) {
        result[query.field()] = projection;
    }
    Ok(result)
}

fn catalog_sources(
    store: &Store,
    document: &mut Document,
    access: &Access,
    query: Option<&query::Query>,
) -> Result<(Vec<Value>, Option<Value>), Error> {
    let Body::Surface(surface) = &mut document.body else {
        return Err(Error::Invalid);
    };
    let target = query
        .map(|q| q.reference(surface).map(|id| (q, id.to_owned())))
        .transpose()?;
    let mut projection = None;
    let sources = store.catalog_sources(surface, access, |reference, source| {
        if let Some((query, _)) = target.as_ref().filter(|(_, id)| *id == reference.id) {
            projection = Some(query.project(&reference.id, &source.key, &source.body)?);
        }
        Ok(())
    })?;
    if query.is_some() && projection.is_none() {
        return Err(Error::Denied);
    }
    Ok((sources, projection))
}

fn preview(document: &Document) -> Result<String, Error> {
    crate::workbench::formats::render_body(
        document,
        aleph_protocol::framing::WEB_MAX_PAYLOAD_BYTES as usize,
    )
}

fn preview_parts(html: String) -> (Option<String>, Vec<String>) {
    use aleph_client::local_ipc::MAX_STRING_BYTES;
    if html.len() <= MAX_STRING_BYTES {
        return (Some(html), Vec::new());
    }
    let mut rest = html.as_str();
    let mut parts = Vec::new();
    while !rest.is_empty() {
        let (part, tail) = rest.split_at(rest.floor_char_boundary(MAX_STRING_BYTES));
        parts.push(part.to_owned());
        rest = tail;
    }
    (None, parts)
}

pub async fn handle(request: JsonRpcRequest, store: Arc<dyn SessionStore>) -> JsonRpcResponse {
    handle_directory(request, store, None).await
}

pub async fn handle_directory(
    request: JsonRpcRequest,
    store: Arc<dyn SessionStore>,
    canvases: Option<Arc<crate::canvas::CanvasStore>>,
) -> JsonRpcResponse {
    let application = request.method == application::METHOD;
    let review = is_design_review(&request);
    let budget = check_panel_request(&request);
    let id = request.id;
    let result = async {
        let (mut origin, sheets, design, documents, trade, trade_time, versions) =
            PANEL.try_with(Clone::clone).map_err(|_| Error::Denied)?;
        let catalog = versions.v1;
        if current_caller_user().as_deref() != Some(origin.user_id())
            || !matches!(
                current_caller_role().as_deref(),
                Some("operator" | "member")
            )
            || crate::tools::turn_context::current_turn_context().is_some()
        {
            return Err(Error::Denied);
        }
        budget?;
        let mut params = request.params.unwrap_or_default();
        if (application || review || params.get("evidence").is_some())
            && crate::gateway::caller_identity::current_session_control_user().as_deref()
                != Some(origin.user_id())
        {
            return Err(Error::Denied);
        }
        let (command, presentation) = if application {
            if !origin.admits_workspace_apps() {
                return Err(Error::Denied);
            }
            origin = origin.into_catalog_origin().ok_or(Error::Denied)?;
            let request = application::Request::parse(params)?;
            (
                Command::List {
                    session: request.session.clone(),
                    include_catalog: false,
                },
                Some(PanelRequest::Application(request)),
            )
        } else if review {
            if !design || !catalog || !versions.v2 {
                return Err(Error::Denied);
            }
            let request = design_review::Request::parse(
                &request.method,
                params,
                origin.admits_design_review(),
            )?;
            origin = origin.into_catalog_origin().ok_or(Error::Denied)?;
            (
                Command::List {
                    session: request.session.clone(),
                    include_catalog: false,
                },
                Some(PanelRequest::DesignReview {
                    canvases: canvases.ok_or(Error::Denied)?,
                    request,
                }),
            )
        } else if params.get("evidence").is_some() {
            if !catalog || !versions.v2 || !origin.admits_chat_answer() {
                return Err(Error::Denied);
            }
            origin = origin.into_catalog_origin().ok_or(Error::Denied)?;
            let (command, request) = evidence::Request::parse(&request.method, params)?;
            (command, Some(PanelRequest::Evidence(request)))
        } else if request.method == "workbench.review" {
            if !catalog {
                return Err(Error::Denied);
            }
            let review: ReviewRequest =
                serde_json::from_value(params).map_err(|_| Error::Invalid)?;
            if review.key.kind != ResourceKind::Surface {
                return Err(Error::Invalid);
            }
            (
                Command::Get {
                    key: review.key.clone(),
                },
                Some(PanelRequest::Review(review)),
            )
        } else if request.method == "workbench.trade" {
            if !trade {
                return Err(Error::Denied);
            }
            let Some(Value::String(instance)) = params
                .as_object_mut()
                .and_then(|p| p.remove("session_instance"))
            else {
                return Err(Error::Invalid);
            };
            let (key, operation) = if matches!(
                params["command"]["type"].as_str(),
                Some("attach" | "detach")
            ) {
                let ViewRequest { key, command } =
                    serde_json::from_value(params).map_err(|_| Error::Invalid)?;
                (key, PanelRequest::View { instance, command })
            } else {
                let request: TradeRequest =
                    serde_json::from_value(params).map_err(|_| Error::Invalid)?;
                (
                    request.key.clone(),
                    PanelRequest::Trade { instance, request },
                )
            };
            if key.kind != ResourceKind::Simulation {
                return Err(Error::Invalid);
            }
            (Command::Get { key }, Some(operation))
        } else if params.get("presentation").and_then(Value::as_str) == Some("answer_sheet") {
            if !sheets
                || !versions.v2
                || crate::gateway::caller_identity::current_session_control_user().as_deref()
                    != Some(origin.user_id())
            {
                return Err(Error::Denied);
            }
            origin = answer_sheet_origin(origin)?;
            params
                .as_object_mut()
                .ok_or(Error::Invalid)?
                .remove("presentation");
            let sheet = answer_sheet::Request::parse(&request.method, params)?;
            (
                Command::List {
                    session: sheet.session.clone(),
                    include_catalog: false,
                },
                Some(PanelRequest::AnswerSheet(sheet)),
            )
        } else if params.get("presentation").and_then(Value::as_str) == Some("design_draft") {
            if !design {
                return Err(Error::Denied);
            }
            let canvases = canvases.ok_or(Error::Denied)?;
            let fields = params.as_object_mut().ok_or(Error::Invalid)?;
            fields.remove("presentation");
            let link = match request.method.as_str() {
                "workbench.list" => None,
                "workbench.create" => {
                    let Some(Value::String(id)) = fields.remove("canvas_id") else {
                        return Err(Error::Invalid);
                    };
                    let Some(Value::String(instance)) = fields.remove("session_instance") else {
                        return Err(Error::Invalid);
                    };
                    Some((id, instance))
                }
                _ => return Err(Error::Invalid),
            };
            (
                parse("workbench.list", params)?,
                Some(PanelRequest::Design { canvases, link }),
            )
        } else {
            let surface = params
                .pointer("/edit/key/kind")
                .or_else(|| params.pointer("/document/key/kind"))
                .and_then(Value::as_str)
                == Some("surface");
            let query_allowed = query_negotiated(&params, catalog && versions.v2, sheets, trade);
            let (command, presentation) = parse_panel(
                &request.method,
                params,
                sheets
                    || documents
                    || (catalog && (surface || request.method == "workbench.list"))
                    || (trade && request.method == "workbench.list"),
                query_allowed,
            )?;
            if let Some(PanelRequest::Query(query)) = &presentation {
                let sources = origin.source_access();
                if crate::gateway::caller_identity::current_session_control_user().as_deref()
                    != Some(origin.user_id())
                    || !query.allowed(sheets && sources.sheets, trade && sources.trade)
                {
                    return Err(Error::Denied);
                }
                origin = origin.into_catalog_origin().ok_or(Error::Denied)?;
            }
            let kind = command_kind(&command)?;
            if kind == Some(ResourceKind::Surface)
                && (!catalog
                    || !matches!(
                        command,
                        Command::Get { .. }
                            | Command::Receipt { .. }
                            | Command::Apply { .. }
                            | Command::Create { .. }
                    ))
            {
                return Err(Error::Denied);
            }
            if matches!(command, Command::Import { .. } | Command::Export { .. })
                && (!matches!(presentation, Some(PanelRequest::Write(_)))
                    || kind == Some(ResourceKind::Sheet) && !sheets)
            {
                return Err(Error::Denied);
            }
            if kind == Some(ResourceKind::Simulation)
                && (!trade || !matches!(command, Command::Get { .. } | Command::Receipt { .. }))
            {
                return Err(Error::Denied);
            }
            if kind == Some(ResourceKind::Document) && !documents
                || kind == Some(ResourceKind::Sheet)
                    && !sheets
                    && documents
                    && matches!(command, Command::Apply { .. } | Command::Create { .. })
            {
                return Err(Error::Denied);
            }
            (command, presentation)
        };
        // Trade mutations also use Command::Get internally but return receipts.
        let exact_time = trade_time
            && request.method == "workbench.get"
            && matches!(&command, Command::Get { key } if key.kind == ResourceKind::Simulation);
        let bounded = application
            || review
            || matches!(&presentation, Some(PanelRequest::Query(query)) if query.is_cells())
            || matches!(&presentation, Some(PanelRequest::Evidence(_)));
        let mut result = execute(
            store,
            command,
            origin.user_id().to_owned(),
            Some(origin),
            None,
            presentation,
        )
        .await?;
        // Keep the stored document and unnegotiated V1 reads numeric.
        if exact_time {
            let path = if result.get("document").is_some() {
                "/document/body"
            } else {
                "/body"
            };
            let body = result.pointer_mut(path).ok_or(Error::Invalid)?;
            for field in ["bars", "fills"] {
                for row in body[field].as_array_mut().ok_or(Error::Invalid)? {
                    let timestamp = row["timestamp"].as_u64().ok_or(Error::Invalid)?;
                    row["timestamp"] = Value::String(timestamp.to_string());
                }
            }
        }
        if !review && request.method == "workbench.list" {
            filter_panel_list(&mut result, documents, trade, catalog);
        }
        Ok((result, bounded))
    }
    .await;
    let (id, error) = match result {
        Ok((value, bounded)) => {
            let response = JsonRpcResponse::success(id, value);
            match check_panel_response(&response, bounded) {
                Ok(()) => return response,
                Err(error) => (response.id, error),
            }
        }
        Err(error) => (id, error),
    };
    let response = match error {
        Error::Denied | Error::NotFound => visibility::not_found_response(id),
        Error::Conflict { current } => JsonRpcResponse::error_with_data(
            id,
            REVISION_CONFLICT,
            "revision conflict",
            json!({"revision":current}),
        ),
        Error::Database(_) | Error::Encoding(_) => {
            JsonRpcResponse::error(id, SERVICE_UNAVAILABLE, "workbench storage unavailable")
        }
        e @ Error::AuthorityBusy => JsonRpcResponse::error_with_data(
            id,
            SERVICE_UNAVAILABLE,
            e.to_string(),
            json!({"outcome":"not_executed"}),
        ),
        e @ Error::Unavailable(_) => JsonRpcResponse::error(id, SERVICE_UNAVAILABLE, e.to_string()),
        e => JsonRpcResponse::error(id, INVALID_PARAMS, e.to_string()),
    };
    if application && check_panel_response(&response, true).is_err() {
        return JsonRpcResponse::error(None, INVALID_PARAMS, Error::TooLarge.to_string());
    }
    response
}

pub(in crate::gateway) struct TurnCatalog {
    pub(in crate::gateway) origin: PanelShellOrigin,
    lease: crate::capability::facade::BackendLease,
    pub(in crate::gateway) instance: String,
}

pub struct CatalogWitness {
    session: String,
    run: String,
    catalog: TurnCatalog,
}

impl CatalogWitness {
    pub(super) fn bind(
        self,
        turn: &crate::workflow::admission::UserTurn,
    ) -> Option<Arc<TurnCatalog>> {
        (self.session == turn.root()
            && self.run == turn.turn_id()
            && self.catalog.origin.user_id() == turn.principal())
        .then(|| Arc::new(self.catalog))
    }
}

/// Only wrap metadata preparation or first publication. The deletion permit
/// must be released before catalog submission, routing or queue admission.
pub async fn prepare_catalog_session<T, E>(
    store: &dyn SessionStore,
    request: &crate::gateway::execution_engine::RunRequest,
    retry: Option<&str>,
    prepare: impl std::future::Future<Output = Result<T, E>>,
) -> Result<(T, Option<CatalogWitness>), E> {
    use crate::gateway::server::connection::dispatch::current_panel_shell_origin;
    let negotiated = || {
        if retry.is_some() || !request.session_key.is_interactive() {
            return None;
        }
        let origin = current_panel_shell_origin()?.into_catalog_origin()?;
        if origin.user_id() != crate::gateway::caller_identity::current_session_control_user()? {
            return None;
        }
        Some((origin, workbench::acquire().ok()?))
    };
    let Some((origin, lease)) = negotiated() else {
        return Ok((prepare.await?, None));
    };
    let _permit = lease.enter().await;
    let prepared = prepare.await?;
    let key = &request.session_key;
    let witness = async {
        let instance = store.workbench_instance(key).await.ok()?;
        drop(
            answer_guard(
                store,
                key,
                &origin,
                &lease,
                InstanceCheck::Checked(&instance),
            )
            .await
            .ok()?,
        );
        Some(CatalogWitness {
            session: key.to_key_string(),
            run: request.run_id.clone(),
            catalog: TurnCatalog {
                origin,
                lease: lease.lease,
                instance,
            },
        })
    }
    .await;
    Ok((prepared, witness))
}

const EFFECT_BACKOFF_MS: [u64; 5] = [1, 2, 4, 8, 16];

#[cfg(test)]
tokio::task_local! {
    pub(crate) static ANSWER_BUSY: std::sync::Arc<tokio::sync::Notify>;
}

enum InstanceCheck<'a> {
    Resolve,
    Verify(&'a str),
    VerifySheet(&'a str, &'a Access),
    // Preparation or try_enter just checked the instance under the same permit.
    Checked(&'a str),
}

async fn answer_guard<'a>(
    store: &dyn SessionStore,
    key: &SessionKey,
    origin: &'a PanelShellOrigin,
    lease: &workbench::Lease,
    check: InstanceCheck<'_>,
) -> Result<(String, PanelShellGuard<'a>, Option<WorkbenchSession>), Error> {
    let try_guard = || {
        lease.validate().map_err(unavailable)?;
        match origin.try_effect_guard() {
            Ok(guard) => Ok(Some(guard)),
            Err(ShellEffectDenied::Busy) => Ok(None),
            Err(_) => Err(Error::Denied),
        }
    };
    let mut instance = match check {
        InstanceCheck::Resolve => None,
        InstanceCheck::Verify(id)
        | InstanceCheck::VerifySheet(id, _)
        | InstanceCheck::Checked(id) => Some(id.to_owned()),
    };
    for delay in std::iter::once(None).chain(EFFECT_BACKOFF_MS.map(Some)) {
        if let Some(ms) = delay {
            #[cfg(test)]
            let _ = ANSWER_BUSY.try_with(|busy| busy.notify_one());
            tokio::time::sleep(std::time::Duration::from_millis(ms)).await;
        }
        if let InstanceCheck::VerifySheet(id, expected) = check {
            let session = store
                .capture_workbench_session(key, id)
                .await
                .ok_or(Error::Denied)?;
            if session.meta.key != key.to_key_string() {
                return Err(Error::Denied);
            }
            let live = authorize(
                &session.meta,
                origin.user_id().into(),
                session.meta.key.clone(),
            )?;
            if live.project != expected.project || live.subject != expected.subject {
                return Err(Error::Denied);
            }
            if let Some(guard) = try_guard()? {
                return Ok((id.to_owned(), guard, Some(session)));
            }
            continue;
        }
        // The deletion permit protects identity, but set_state can still stop a session.
        if delay.is_some() || !matches!(check, InstanceCheck::Checked(_)) {
            let meta = store
                .get_metadata(key)
                .await
                .map_err(unavailable)?
                .ok_or(Error::Denied)?;
            if meta.key != key.to_key_string()
                || matches!(
                    meta.state,
                    Some(crate::gateway::session_manager::SessionState::Stopped)
                )
            {
                return Err(Error::Denied);
            }
            authorize(&meta, origin.user_id().into(), meta.key.clone())?;
            // Only a live peer may create a missing instance. Drop its synchronous
            // guard before accessing the store, then reacquire for the effect.
            if instance.is_none() && try_guard()?.is_none() {
                continue;
            }
            let current = store.workbench_instance(key).await.map_err(unavailable)?;
            if current.trim().is_empty() || instance.as_ref().is_some_and(|id| id != &current) {
                return Err(Error::Denied);
            }
            instance = Some(current);
        }
        if let Some(guard) = try_guard()? {
            return Ok((instance.ok_or(Error::Denied)?, guard, None));
        }
    }
    Err(Error::AuthorityBusy)
}

// The instance may be created by the file store. Resolve it only under the
// deletion permit, after checking both session ownership and the live peer.
async fn answer_instance(
    store: &dyn SessionStore,
    key: &SessionKey,
    origin: &PanelShellOrigin,
    lease: &workbench::Lease,
) -> Option<String> {
    if !origin.admits_chat_answer() || !key.is_interactive() || key.is_tool_operation() {
        return None;
    }
    let _permit = lease.enter().await;
    let (instance, _guard, _) = answer_guard(store, key, origin, lease, InstanceCheck::Resolve)
        .await
        .ok()?;
    Some(instance)
}

pub(super) async fn history_answer_catalog(
    store: &dyn SessionStore,
    key: &SessionKey,
) -> Option<TurnCatalog> {
    let origin = crate::gateway::server::connection::dispatch::current_panel_shell_origin()?
        .into_catalog_origin()?;
    if origin.user_id() != crate::gateway::caller_identity::current_session_control_user()?
        || !matches!(
            current_caller_role().as_deref(),
            Some("operator" | "member")
        )
        || !origin.admits_chat_answer()
    {
        return None;
    }
    let lease = workbench::acquire().ok()?;
    let instance = answer_instance(store, key, &origin, &lease).await?;
    Some(TurnCatalog {
        origin,
        lease: lease.lease,
        instance,
    })
}

impl TurnCatalog {
    pub(super) async fn answer_current(&self, store: &dyn SessionStore, key: &SessionKey) -> bool {
        let Ok(lease) = workbench::acquire() else {
            return false;
        };
        lease.lease == self.lease
            && answer_instance(store, key, &self.origin, &lease)
                .await
                .as_ref()
                == Some(&self.instance)
    }
}

struct AnswerCommit {
    store: Arc<dyn SessionStore>,
    catalog: Arc<TurnCatalog>,
    lease: workbench::Lease,
    key: SessionKey,
    run_id: String,
}

impl crate::session::service::AnswerGuard for PanelShellGuard<'_> {}

#[async_trait::async_trait]
impl crate::session::service::AnswerAuthority for AnswerCommit {
    async fn try_enter(
        &self,
        key: &SessionKey,
        run_id: &str,
    ) -> Option<tokio::sync::OwnedRwLockReadGuard<()>> {
        if key != &self.key
            || self.run_id != run_id
            || !self.catalog.origin.admits_chat_answer()
            || !key.is_interactive()
            || key.is_tool_operation()
        {
            return None;
        }
        // A deletion may already be waiting for this actor to drain.
        let permit = self
            .lease
            .host
            .answer_commits
            .clone()
            .try_read_owned()
            .ok()?;
        let (instance, _guard, _) = answer_guard(
            self.store.as_ref(),
            key,
            &self.catalog.origin,
            &self.lease,
            InstanceCheck::Resolve,
        )
        .await
        .ok()?;
        (instance == self.catalog.instance).then_some(permit)
    }

    async fn try_guard(&self) -> Option<Box<dyn crate::session::service::AnswerGuard + '_>> {
        let (_, guard, _) = answer_guard(
            self.store.as_ref(),
            &self.key,
            &self.catalog.origin,
            &self.lease,
            InstanceCheck::Checked(&self.catalog.instance),
        )
        .await
        .ok()?;
        Some(Box::new(guard))
    }
}

pub(in crate::gateway) async fn answer_stamp(
    store: Option<&Arc<dyn SessionStore>>,
    request: &crate::gateway::execution_engine::RunRequest,
    live: Option<&crate::gateway::execution_engine::LiveUserTurn>,
) -> Option<crate::session::service::AnswerStamp> {
    use crate::gateway::execution_engine::LiveUserTurn;
    let live = live?;
    let turn = LiveUserTurn::lookup(&request.run_id, &request.session_key)?;
    let catalog = LiveUserTurn::catalog(&turn)?;
    let owner = catalog.origin.user_id();
    let answer = live
        .final_answer(request, owner, &catalog.instance)
        .ok()??;
    let lease = workbench::acquire().ok()?;
    if !answer.is_valid_for(turn.root()) || lease.lease != catalog.lease {
        return None;
    }
    let value = json!({"owner":owner,"session":turn.root(),"answer":answer});
    let authority: Box<dyn crate::session::service::AnswerAuthority> = Box::new(AnswerCommit {
        store: store?.clone(),
        catalog,
        lease,
        key: request.session_key.clone(),
        run_id: request.run_id.clone(),
    });
    drop(
        authority
            .try_enter(&request.session_key, &request.run_id)
            .await?,
    );
    Some(crate::session::service::AnswerStamp { value, authority })
}

pub(crate) async fn present_answer(
    store: Arc<dyn SessionStore>,
    block: aleph_protocol::workbench::answer::AnswerBlock,
) -> Result<Value, Error> {
    use crate::gateway::execution_engine::LiveUserTurn;
    use crate::tools::turn_context::{current_turn_context, current_user_turn};
    use aleph_protocol::workbench::answer::{AnswerError, ChatAnswer};
    let turn = current_user_turn().ok_or(Error::Denied)?;
    let context = current_turn_context().ok_or(Error::Denied)?;
    // Capture before any wait. Racing proposals must not silently rebase.
    let base = LiveUserTurn::with_answer(&turn, |a| a.revision()).ok_or(Error::Denied)?;
    let catalog = LiveUserTurn::catalog(&turn).ok_or(Error::Denied)?;
    let key = &context.session_key;
    if !catalog.origin.admits_chat_answer()
        || !key.is_interactive()
        || key.is_tool_operation()
        || turn.root() != key.to_key_string()
        || turn.turn_id() != context.run_id
        || context.run_id.trim().is_empty()
        || catalog.instance.trim().is_empty()
        || !matches!(context.caller_role.as_deref(), Some("member" | "operator"))
        || visibility::ambient_principal().as_deref() != Some(turn.principal())
        || catalog.origin.user_id() != turn.principal()
    {
        return Err(Error::Denied);
    }
    let lease = workbench::acquire().map_err(unavailable)?;
    if lease.lease != catalog.lease {
        return Err(Error::Denied);
    }
    let _permit = lease.enter().await;
    let bus = crate::gateway::event_emitter::gateway_event_bus()
        .ok_or_else(|| Error::Unavailable("event bus".into()))?;
    let (_, _effect, _) = answer_guard(
        store.as_ref(),
        key,
        &catalog.origin,
        &lease,
        InstanceCheck::Verify(&catalog.instance),
    )
    .await?;
    LiveUserTurn::with_answer(&turn, |answer| {
        let current = answer.revision();
        let revision = answer.update_block(base, block).map_err(|e| match e {
            AnswerError::StaleRevision => Error::Conflict { current },
            _ => Error::Invalid,
        })?;
        if revision != current {
            let data = ChatAnswer {
                session_key: turn.root().into(),
                answer: answer
                    .present(&catalog.instance, turn.turn_id())
                    .ok_or(Error::Invalid)?,
            };
            bus.publish_chat_answer(turn.principal(), &data);
        }
        Ok(json!({"revision":revision}))
    })
    .ok_or(Error::Denied)?
}

pub(crate) async fn agent(store: Arc<dyn SessionStore>, command: Command) -> Result<Value, Error> {
    let turn = crate::tools::turn_context::current_turn_context().ok_or(Error::Denied)?;
    if turn.session_key.to_key_string() != command.session()
        || turn.run_id.is_empty()
        || !matches!(turn.caller_role.as_deref(), Some("member" | "operator"))
    {
        return Err(Error::Denied);
    }
    let actor = visibility::ambient_principal().ok_or(Error::Denied)?;
    execute(store, command, actor, None, Some(turn.run_id), None).await
}

pub(crate) async fn link_design(
    store: Arc<dyn SessionStore>,
    canvases: Arc<crate::canvas::CanvasStore>,
    id: String,
    instance: String,
) -> Result<(), Error> {
    let turn = crate::tools::turn_context::current_turn_context().ok_or(Error::Denied)?;
    if turn.run_id.is_empty() || !matches!(turn.caller_role.as_deref(), Some("member" | "operator"))
    {
        return Err(Error::Denied);
    }
    let actor = visibility::ambient_principal().ok_or(Error::Denied)?;
    execute(
        store,
        Command::List {
            include_catalog: false,
            session: turn.session_key.to_key_string(),
        },
        actor,
        None,
        Some(turn.run_id),
        Some(PanelRequest::Design {
            canvases,
            link: Some((id, instance)),
        }),
    )
    .await
    .map(|_| ())
}

fn unavailable(e: impl std::fmt::Debug) -> Error {
    Error::Unavailable(format!("{e:?}"))
}

async fn execute(
    store: Arc<dyn SessionStore>,
    command: Command,
    actor: String,
    origin: Option<PanelShellOrigin>,
    run: Option<String>,
    presentation: Option<PanelRequest>,
) -> Result<Value, Error> {
    let kind = command_kind(&command)?;
    let lease = match &presentation {
        Some(PanelRequest::Tick { lease, .. }) => lease.clone(),
        _ => Arc::new(workbench::acquire().map_err(unavailable)?),
    };
    let key = SessionKey::from_key_string(command.session())
        .filter(|key| !key.is_tool_operation() && key.to_key_string() == command.session())
        .ok_or(Error::Denied)?;
    // Re-read session authority after waiting for any previous transaction or purge.
    let guard = lease.enter().await;
    let meta = store
        .get_metadata(&key)
        .await
        .map_err(|error| match error {
            crate::gateway::session_store::error::SessionStoreError::NotFound(_) => Error::Denied,
            _ => Error::Unavailable("session metadata".into()),
        })?
        .ok_or(Error::Denied)?;
    let access = authorize(&meta, actor.clone(), key.to_key_string())?;
    // Keep the permit across store operations. A history lookup below releases it
    // between reads and must revalidate the same session instance and scope.
    let session = access.session.clone();
    // Tool calls inherit the original peer's negotiation, never Panel write authority.
    use crate::gateway::execution_engine::LiveUserTurn;
    let publishing = matches!(command, Command::PublishApplication { .. });
    let tool_turn = if origin.is_none()
        && presentation.is_none()
        && (publishing || matches!(kind, None | Some(ResourceKind::Surface)))
    {
        crate::tools::turn_context::current_user_turn().filter(|turn| {
            turn.principal() == actor
                && turn.root() == session
                && Some(turn.turn_id()) == run.as_deref()
        })
    } else {
        None
    };
    let tool_catalog = tool_turn.as_ref().and_then(LiveUserTurn::catalog);
    if tool_catalog
        .as_ref()
        .is_some_and(|catalog| catalog.lease != lease.lease)
    {
        return Err(Error::Denied);
    }
    let tool_origin = tool_catalog.as_ref().map(|catalog| &catalog.origin);
    let include_catalog = matches!(
        command,
        Command::List {
            include_catalog: true,
            ..
        }
    );
    let catalog = if origin.is_some() {
        PANEL.try_with(|panel| panel.6).unwrap_or_default()
    } else if let Some(origin) = tool_origin {
        origin.catalog_access()
    } else {
        crate::workbench::CatalogAccess {
            v1: true,
            v2: false,
        }
    };
    let source_access = tool_origin
        .map(PanelShellOrigin::source_access)
        .or_else(|| {
            origin.as_ref().map(|_| {
                PANEL
                    .try_with(|panel| SourceAccess {
                        sheets: panel.1,
                        documents: panel.3,
                        trade: panel.4,
                    })
                    .unwrap_or_default()
            })
        });
    let source_access = if matches!(presentation, Some(PanelRequest::Application(_))) {
        let peer = origin.as_ref().ok_or(Error::Denied)?.source_access();
        let panel = source_access.ok_or(Error::Denied)?;
        Some(SourceAccess {
            sheets: peer.sheets && panel.sheets,
            documents: peer.documents && panel.documents,
            trade: peer.trade && panel.trade,
        })
    } else {
        source_access
    };
    let publication_instance = if publishing {
        let turn = tool_turn.as_ref().ok_or(Error::Denied)?;
        let catalog = tool_catalog.as_ref().ok_or(Error::Denied)?;
        if turn.replay_only()
            || !catalog.origin.admits_workspace_apps()
            || meta.parent_session_key.is_some()
            || meta.scope_id.as_deref() != Some(turn.scope())
        {
            return Err(Error::Denied);
        }
        Some(catalog.instance.as_str())
    } else {
        None
    };
    let history_instance = match &presentation {
        Some(PanelRequest::AnswerSheet(sheet)) => Some(sheet.instance.as_str()),
        Some(PanelRequest::DesignReview { request, .. }) => Some(request.instance.as_str()),
        Some(PanelRequest::Application(request)) => Some(request.instance.as_str()),
        Some(PanelRequest::Evidence(request)) => Some(request.instance.as_str()),
        _ => publication_instance,
    };
    let mut read_authority = None;
    let checked_instance = if let Some(expected) = history_instance {
        if !key.is_interactive()
            || (!matches!(presentation, Some(PanelRequest::AnswerSheet(_)))
                && (meta.owner_user_id.as_deref() != Some(actor.as_str())
                    || meta.scope_id.is_none()))
        {
            return Err(Error::Denied);
        }
        let (instance, _authority, live) = answer_guard(
            store.as_ref(),
            &key,
            origin.as_ref().or(tool_origin).ok_or(Error::Denied)?,
            &lease,
            InstanceCheck::VerifySheet(expected, &access),
        )
        .await?;
        if publishing
            || matches!(
                presentation,
                Some(PanelRequest::DesignReview { .. } | PanelRequest::Application(_))
            )
        {
            let session = live.ok_or(Error::Denied)?;
            if session.meta.owner_user_id != meta.owner_user_id
                || session.meta.scope_id != meta.scope_id
            {
                return Err(Error::Denied);
            }
            read_authority = Some(AnswerSheetAuthority {
                session,
                history: None,
            });
        }
        Some(instance)
    } else {
        None
    };
    let review_context = read_authority
        .as_ref()
        .and_then(|_| origin.clone().map(|peer| (key.clone(), peer)));
    let (
        lease,
        guard,
        mut documents,
        needs_instance,
        access,
        presentation,
        source,
        command,
        evidence_plan,
        read_authority,
        review_plan,
    ) = tokio::task::spawn_blocking(move || {
        lease.validate().map_err(unavailable)?;
        let path = crate::utils::paths::get_data_dir()
            .map_err(unavailable)?
            .join("workbench.db");
        let mut documents = Store::open(path)?.with_catalog_access(catalog);
        if let Some(access) = source_access {
            documents = documents.with_source_access(access);
        }
        let needs_instance = documents.needs_instance(&session)?;
        let review_plan = if let Some(PanelRequest::DesignReview { request, .. }) = &presentation {
            let (review_key, peer) = review_context.as_ref().ok_or(Error::Denied)?;
            let _peer = peer.try_effect_guard().map_err(|e| match e {
                ShellEffectDenied::Busy => Error::AuthorityBusy,
                _ => Error::Denied,
            })?;
            let _session = read_authority
                .as_ref()
                .ok_or(Error::Denied)?
                .try_pin(review_key, &access.subject)?;
            Some(design_review::Plan::new(&mut documents, &access, request)?)
        } else {
            None
        };
        let mut presentation = presentation;
        let evidence_plan = if let Some(PanelRequest::Evidence(request)) = &mut presentation {
            documents.retry_deletion(&session, Some(&request.instance))?;
            Some(request.plan(&documents, &access, &command)?)
        } else {
            None
        };
        let source = match &presentation {
            Some(PanelRequest::AnswerSheet(sheet)) => {
                documents.retry_deletion(&session, Some(&sheet.instance))?;
                sheet.source(&documents, &access)?
            }
            _ => None,
        };
        Ok::<_, Error>((
            lease,
            guard,
            documents,
            needs_instance,
            access,
            presentation,
            source,
            command,
            evidence_plan,
            read_authority,
            review_plan,
        ))
    })
    .await
    .map_err(unavailable)??;
    let instance = if checked_instance.is_some() {
        checked_instance
    } else if needs_instance
        || tool_catalog.is_some()
        || presentation.is_some()
        || matches!(command, Command::Import { .. })
        || matches!(&command,Command::Get{key} if key.kind==ResourceKind::Simulation)
    {
        Some(store.workbench_instance(&key).await.map_err(unavailable)?)
    } else {
        None
    };
    if tool_catalog
        .as_ref()
        .is_some_and(|catalog| instance.as_ref() != Some(&catalog.instance))
    {
        return Err(Error::Denied);
    }
    if let Some(
        PanelRequest::Review(ReviewRequest {
            session_instance: expected,
            ..
        })
        | PanelRequest::Write(expected)
        | PanelRequest::View {
            instance: expected, ..
        }
        | PanelRequest::Trade {
            instance: expected, ..
        },
    ) = &presentation
    {
        if instance.as_ref() != Some(expected) {
            return Err(Error::Invalid);
        }
    }
    let (guard, evidence_authority) = if let Some(plan) = evidence_plan {
        let events = crate::session::store::global_session_event_store().ok_or(Error::Denied)?;
        let (mut snapshots, cut) = evidence::resolve(
            guard,
            &access.session,
            vec![plan],
            events.load_recovery_events(&key),
        )
        .await?;
        let guard = lease.enter().await;
        let (_, _peer, live) = answer_guard(
            store.as_ref(),
            &key,
            origin.as_ref().ok_or(Error::Denied)?,
            &lease,
            InstanceCheck::VerifySheet(instance.as_deref().ok_or(Error::Denied)?, &access),
        )
        .await?;
        let live = live.ok_or(Error::Denied)?;
        if live.meta.owner_user_id != meta.owner_user_id || live.meta.scope_id != meta.scope_id {
            return Err(Error::Denied);
        }
        documents = documents.with_evidence(snapshots.pop().ok_or(Error::Denied)?);
        (
            guard,
            Some(AnswerSheetAuthority {
                session: live,
                history: Some((events, HistoryPin::Recovery(cut))),
            }),
        )
    } else {
        (guard, None)
    };
    let (guard, sheet_source) = if let Some(PanelRequest::AnswerSheet(sheet)) = &presentation {
        // Never serialize unrelated workbench calls behind a full event-log read.
        let (guard, verified, history) = if let Some(source) = source {
            drop(guard);
            let events =
                crate::session::store::global_session_event_store().ok_or(Error::Denied)?;
            let snapshot = events
                .load_recovery_events(&key)
                .await
                .map_err(|_| Error::Unavailable("session history".into()))?;
            let verified = sheet.verify(&source, &snapshot.events, &access);
            let generation = snapshot.cut.ok_or(Error::Denied)?.retirement_generation;
            drop(snapshot);
            (
                lease.enter().await,
                verified,
                Some((events, HistoryPin::Retirement(generation))),
            )
        } else {
            (guard, Ok(None), None)
        };
        // Session deletion, replacement, stop and authority changes may race the log.
        let (_, _authority, session) = answer_guard(
            store.as_ref(),
            &key,
            origin.as_ref().ok_or(Error::Denied)?,
            &lease,
            InstanceCheck::VerifySheet(&sheet.instance, &access),
        )
        .await?;
        (
            guard,
            Some((
                AnswerSheetAuthority {
                    session: session.ok_or(Error::Denied)?,
                    history,
                },
                verified?,
            )),
        )
    } else {
        (guard, None)
    };
    let resolved_review = if let Some(PanelRequest::DesignReview { canvases, .. }) = &presentation {
        Some(
            review_plan
                .ok_or(Error::Denied)?
                .resolve(canvases, &access)
                .await?,
        )
    } else {
        None
    };
    // A directory entry only discovers a canvas. The document stays in CanvasStore.
    let design = if let Some(PanelRequest::Design { canvases, link }) = &presentation {
        let viewer = if origin.is_some() {
            visibility::visible_owner_filter()
        } else {
            visibility::ambient_actor()
        };
        let mut visible = std::collections::HashMap::new();
        if let Some((id, expected)) = link {
            if expected.is_empty() || instance.as_ref() != Some(expected) {
                return Err(Error::Invalid);
            }
            let doc = canvases.get(id).await.map_err(|_| Error::Denied)?;
            visible.insert(doc.id, (doc.owner_user_id, doc.project_id));
        } else {
            for entry in canvases.list_entries().await.map_err(unavailable)? {
                visible.insert(entry.row.id, (entry.owner_user_id, entry.row.project_id));
            }
        }
        Some((visible, viewer))
    } else {
        None
    };
    let live = if matches!(presentation, Some(PanelRequest::Directory)) {
        let artifacts = crate::artifacts::ArtifactStore::shared().ok_or(Error::Denied)?;
        artifacts
            .list(&access.session)
            .await
            .map_err(unavailable)?
            .into_iter()
            .filter(|record| {
                record.session_key == access.session
                    && record.origin == crate::artifacts::ArtifactOrigin::Deliverable
            })
            .map(|record| record.id)
            .collect::<Vec<_>>()
    } else {
        Vec::new()
    };
    let access_project = access.project.clone();
    // Task locals do not propagate into the blocking store transaction.
    #[cfg(all(test, any(unix, windows)))]
    let before_application_pin = application::BEFORE_APPLICATION_PIN
        .try_with(Clone::clone)
        .ok();
    tokio::task::spawn_blocking(move || {
        let _guard = guard;
        lease
            .with_current(|| {
                // The workbench permit excludes attach, detach and replacement while
                // queued. Disconnect can still invalidate any candidate. Recheck each
                // proof at the effect boundary, including after SQLite grants the write.
                let tick_viewers = if let Some(PanelRequest::Tick { record, .. }) = &presentation {
                    let mut views = lease.host.trade_views.lock().unwrap();
                    views.prune(record, &lease);
                    let viewers = views.0.get(record).ok_or(Error::Denied)?;
                    Some(
                        viewers
                            .views
                            .values()
                            .map(|(origin, _)| origin.clone())
                            .collect::<Vec<_>>(),
                    )
                } else {
                    None
                };
                let current = || {
                    // Wait only for authority on this blocking worker, never replay a document call.
                    #[cfg(all(test, any(unix, windows)))]
                    let mut before_application_pin = before_application_pin.as_ref();
                    let mut backoff_ms = EFFECT_BACKOFF_MS.into_iter();
                    loop {
                        lease.validate().map_err(unavailable)?;
                        if access_project
                            .as_ref()
                            .is_some_and(|project| !crate::projects::roster::is_member(project, &actor))
                        {
                            return Err(Error::Denied);
                        }
                        let candidates = match &tick_viewers {
                            Some(viewers) => viewers.as_slice(),
                            None if origin.is_some() => origin.as_slice(),
                            None => {
                                let Some(expected) = &tool_catalog else { return Ok(None) };
                                let live = tool_turn.as_ref().and_then(LiveUserTurn::catalog).ok_or(Error::Denied)?;
                                if !Arc::ptr_eq(expected, &live) {
                                    return Err(Error::Denied);
                                }
                                std::slice::from_ref(&expected.origin)
                            }
                        };
                        // Retire only after selecting the live origin, before either pin.
                        #[cfg(all(test, any(unix, windows)))]
                        if let Some(arrived) = before_application_pin.take() {
                            let (resume, wait) = std::sync::mpsc::channel();
                            arrived.send(resume).expect("application test stopped early");
                            wait.recv_timeout(std::time::Duration::from_secs(10))
                                .expect("application test did not release the worker");
                        }
                        let mut busy = false;
                        for candidate in candidates {
                            match candidate.try_effect_guard() {
                                Ok(guard) => return Ok(Some(guard)),
                                Err(ShellEffectDenied::Busy) => busy = true,
                                Err(_) => continue,
                            }
                        }
                        if !busy {
                            return Err(Error::Denied);
                        }
                        let Some(delay) = backoff_ms.next() else {
                            return Err(Error::AuthorityBusy);
                        };
                        std::thread::sleep(std::time::Duration::from_millis(delay));
                    }
                };
                let current = || {
                    let peer = current()?;
                    let authority = evidence_authority.as_ref().or(read_authority.as_ref())
                        .map(|authority| authority.try_pin(&key, &actor))
                        .transpose()?;
                    Ok::<_, Error>((peer, authority))
                };
                if publishing {
                    let instance = instance.as_deref().ok_or(Error::Denied)?;
                    let (receipt, written) = application::publish(
                        &mut documents, &access, instance, command, || {
                            let (Some(peer), Some(session)) = current()? else {
                                return Err(Error::Denied);
                            };
                            // The turn can retire while acquiring the peer and session pins.
                            let expected = tool_catalog.as_ref().ok_or(Error::Denied)?;
                            let live = tool_turn.as_ref().and_then(LiveUserTurn::catalog).ok_or(Error::Denied)?;
                            if !Arc::ptr_eq(expected, &live) {
                                return Err(Error::Denied);
                            }
                            Ok((peer, session))
                        },
                    )?;
                    if written {
                        publish_directory(DirectoryKind::Application, &access.session, instance);
                    }
                    return Ok(receipt);
                }
                if let Some(PanelRequest::Application(request)) = &presentation {
                    let peer = origin.as_ref().ok_or(Error::Denied)?;
                    let local = matches!(peer.ingress(), crate::config::types::policies::PanelIngress::DesktopIpc);
                    return request.execute(&documents, &access, local, current);
                }
                if let Some(PanelRequest::DesignReview { request, .. }) = &presentation {
                    let (value, written) = resolved_review.ok_or(Error::Denied)?.execute(
                        &mut documents, &access, request, current,
                    )?;
                    if written {
                        publish_directory(
                            DirectoryKind::DesignReview, &access.session, &request.instance,
                        );
                    }
                    return Ok(value);
                }
                if let Some(PanelRequest::AnswerSheet(sheet)) = &presentation {
                    let (authority, verified) = sheet_source.as_ref().ok_or(Error::Denied)?;
                    return sheet.execute(&mut documents, &access, verified.as_ref(), current, || {
                        authority.try_pin(&key, &actor)
                    });
                }
                if let (Some((visible, viewer)), Some(PanelRequest::Design { link, .. })) =
                    (design, &presentation)
                {
                    let instance = instance.as_deref().ok_or(Error::Denied)?;
                    documents.retry_deletion(&access.session, Some(instance))?;
                    let allowed = |id: &str| {
                        visible.get(id).is_some_and(|(owner, project)| {
                            visibility::canvas_visible_to(
                                owner.as_deref(),
                                project.as_deref(),
                                viewer.as_deref(),
                            )
                        })
                    };
                    let id = link.as_ref().map(|(id, _)| id.as_str());
                    let mut keys = documents.design_drafts(&access, instance, id, || {
                        let guard = current()?;
                        if id.is_some_and(|id| !allowed(id)) {
                            return Err(Error::Denied);
                        }
                        Ok(guard)
                    })?;
                    keys.retain(|key| allowed(&key.id));
                    return Ok(json!({"keys":keys, "session_instance":instance}));
                }
                if let Command::Get { key } = &command {
                    if let Some(PanelRequest::Review(request)) = &presentation {
                        documents.retry_deletion(&access.session, instance.as_deref())?;
                        let _authority = current()?;
                        let preview = documents.review_action(key, request.revision, &request.button_id, &access)?;
                        let message = format!("表单数据\n{}", serde_json::to_string(&preview.fields)?);
                        return Ok(json!({"key":key,"preview":preview,"message":message,"session_instance":instance,"generation":lease.lease.owner_generation.0.to_string()}));
                    }
                    if key.kind == ResourceKind::Surface && matches!(
                        presentation, Some(PanelRequest::Document(Presentation::Editor) | PanelRequest::Query(_) | PanelRequest::Evidence(_))
                    ) {
                        let instance = instance.as_deref().ok_or(Error::Denied)?;
                        documents.retry_deletion(&access.session, Some(instance))?;
                        let _authority = current()?;
                        let query = match &presentation {
                            Some(PanelRequest::Query(query)) => Some(query),
                            _ => None,
                        };
                        return surface_editor(&documents, &access, key, instance, query);
                    }
                    if key.kind == ResourceKind::Simulation {
                        return TradeCall {
                            lease: &lease,
                            sessions: store,
                            origin: origin.as_ref(),
                            access: &access,
                            documents: &mut documents,
                        }.execute(key, instance.ok_or(Error::Denied)?, presentation, current);
                    }
                }
                let can_edit = origin.is_some() && access.actions.contains(&Action::Edit);
                if matches!(presentation,Some(PanelRequest::Directory)){
                    let _authority=current()?;
                    documents.retry_deletion(&access.session,instance.as_deref())?;
                    return Ok(json!({"keys":documents.list(&access)?,"exports":documents.exports(&access,&live)?,"session_instance":instance}));
                }
                let reply = DocumentCall {
                    instance: instance.as_deref(),
                    store: &mut documents,
                    current,
                }
                .execute(access, command)?;
                if let Some(written) = reply.changed() {
                    crate::gateway::event_emitter::workbench::publish(written, run.as_deref());
                }
                if let Some(PanelRequest::Document(mode)) = presentation {
                    let crate::workbench::Reply::Document(document) = reply else {
                        return Err(Error::Invalid);
                    };
                    let (preview_html, preview_html_parts) = match mode {
                        Presentation::Editor => (None, Vec::new()),
                        Presentation::Preview => preview_parts(preview(&document)?),
                    };
                    let response = PresentedDocument {
                        document,
                        session_instance: instance.ok_or(Error::Invalid)?,
                        can_edit,
                        preview_html,
                        preview_html_parts,
                        waiting_for_data: None,
                    };
                    let mut response = serde_json::to_value(response)?;
                    crate::workbench::group_legacy_rows(&mut response["document"]);
                    let wire = serde_json::to_string(&response)?;
                    if wire.len() + 128 > aleph_protocol::framing::WEB_MAX_PAYLOAD_BYTES as usize
                        || aleph_client::local_ipc::parse_payload(&wire).is_err() {
                        return Err(Error::TooLarge);
                    }
                    return Ok(response);
                }
                if include_catalog {
                    let versions: &[u32] = if catalog.v2 { &[1, 2] } else { &[1] };
                    return Ok(json!({"keys":reply,"catalog_versions":versions}));
                }
                Ok(serde_json::to_value(reply)?)
            })
            .map_err(unavailable)?
    })
    .await
    .map_err(unavailable)?
}

// Keep the same host permit from metadata validation through durable cleanup.
// A missing projection host prevents document calls, but must not skip deletion.
pub(crate) struct SessionDeletion {
    _permit: Option<tokio::sync::OwnedMutexGuard<()>>,
    _answers: Option<tokio::sync::OwnedRwLockWriteGuard<()>>,
    publication: Option<tokio::sync::OwnedMutexGuard<()>>,
    session: String,
    store: Option<Store>,
    prepared: bool,
}

impl SessionDeletion {
    pub(crate) async fn enter(key: &SessionKey) -> Self {
        let (permit, answers) = match crate::capability::projection_host::projection_host() {
            Some(host) => {
                let permit = host.workbench.clone().lock_owned().await;
                let answers = host.answer_commits.clone().write_owned().await;
                (Some(permit), Some(answers))
            }
            None => (None, None),
        };
        Self {
            _permit: permit,
            _answers: answers,
            publication: None,
            session: key.to_key_string(),
            store: None,
            prepared: false,
        }
    }

    async fn open_existing(mut self) -> Result<Self, Error> {
        tokio::task::spawn_blocking(move || {
            let path = aleph_protocol::paths::data_dir()
                .ok_or_else(|| unavailable("missing data directory"))?
                .join("workbench.db");
            if path.try_exists().map_err(unavailable)? {
                let store = Store::open(path)?;
                if store.has_documents(&self.session)? {
                    self.store = Some(store);
                }
            }
            Ok(self)
        })
        .await
        .map_err(unavailable)?
    }

    pub(crate) async fn prepare(
        self,
        manager: &dyn SessionStore,
        key: &SessionKey,
    ) -> Result<Self, Error> {
        let mut deletion = self.open_existing().await?;
        let artifacts = crate::artifacts::ArtifactStore::shared().ok_or(Error::Denied)?;
        deletion.publication = Some(artifacts.lock_publication(&deletion.session).await);
        let ids = artifacts
            .source_ids(&deletion.session)
            .await
            .map_err(unavailable)?;
        if deletion.store.is_none() && ids.is_empty() {
            return Ok(deletion);
        }
        let instance = manager.workbench_instance(key).await.map_err(unavailable)?;
        tokio::task::spawn_blocking(move || {
            if !ids.is_empty() {
                if deletion.store.is_none() {
                    let path = crate::utils::paths::get_data_dir()
                        .map_err(unavailable)?
                        .join("workbench.db");
                    deletion.store = Some(Store::open(path)?);
                }
                deletion.store.as_mut().ok_or(Error::Denied)?.bind_sources(
                    &deletion.session,
                    &instance,
                    &ids,
                )?;
            }
            if let Some(store) = &deletion.store {
                deletion.prepared = store.prepare_deletion(&deletion.session, &instance)?;
            }
            Ok(deletion)
        })
        .await
        .map_err(unavailable)?
    }

    pub(crate) async fn finish(mut self, deleted: bool) -> Result<(), Error> {
        tokio::task::spawn_blocking(move || {
            if let Some(store) = &mut self.store {
                if deleted {
                    if let Some(host) = crate::capability::projection_host::projection_host() {
                        host.trade_views.lock().unwrap().delete(&self.session);
                    }
                    store.finish_deletion(&self.session)?;
                } else if self.prepared {
                    store.cancel_deletion(&self.session)?;
                }
            }
            Ok(())
        })
        .await
        .map_err(unavailable)?
    }

    // The caller confirmed metadata absence under this permit. Only recorded
    // intents can be completed. A missing key alone never authorizes a purge.
    pub(crate) async fn retry_missing(self) -> Result<(), Error> {
        let mut deletion = self.open_existing().await?;
        tokio::task::spawn_blocking(move || {
            if let Some(store) = &mut deletion.store {
                store.finish_deletion(&deletion.session)?;
            }
            Ok(())
        })
        .await
        .map_err(unavailable)?
    }
}

fn authorize(
    meta: &crate::gateway::session_store::types::SessionMetadata,
    actor: String,
    session: String,
) -> Result<Access, Error> {
    use crate::scope::ScopeId;
    if actor.trim().is_empty()
        || visibility::effective_owner(meta) != actor
        || !visibility::session_visible_to(meta, &actor)
    {
        return Err(Error::Denied);
    }
    let project = match meta.scope_id.as_deref().map(ScopeId::parse) {
        None => None,
        Some(Some(ScopeId::Personal(user))) if user == actor => None,
        Some(Some(ScopeId::Project(p))) => Some(p),
        _ => return Err(Error::Denied),
    };
    Ok(Access {
        subject: actor,
        session,
        project,
        actions: [Action::Copy, Action::Read, Action::Edit, Action::Create].into(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn workbench_catalog_source_permissions_are_independent() {
        use aleph_protocol::workbench::catalog::Reference;
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::open(dir.path().join("workbench.db")).unwrap();
        for grants in 0..8 {
            let access = SourceAccess {
                sheets: grants & 1 != 0,
                documents: grants & 2 != 0,
                trade: grants & 4 != 0,
            };
            store = store.with_source_access(access);
            for (kind, allowed) in [
                ("sheet", access.sheets),
                ("document", access.documents),
                ("simulation", access.trade),
                ("design_draft", false),
                ("evidence", false),
            ] {
                let reference: Reference = serde_json::from_value(json!({
                    "id":"r", "key":{"session":"s","kind":kind,"id":"x"}, "revision":"1", "available":true
                })).unwrap();
                assert_eq!(
                    store.source_key(&reference).is_ok(),
                    allowed,
                    "{grants} {kind}"
                );
            }
        }
    }

    #[test]
    fn workbench_catalog_sources_require_request_access_and_current_revision() {
        use aleph_protocol::workbench::{Block, Body, ResourceKey, Revision};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("workbench.db");
        let mut store = Store::open(&path).unwrap();
        let access = Access {
            session: "s".into(),
            subject: "owner".into(),
            project: None,
            actions: [Action::Read, Action::Create].into(),
        };
        let source = Document {
            key: ResourceKey {
                session: "s".into(),
                id: "report".into(),
                kind: ResourceKind::Document,
            },
            revision: Revision(0),
            body: Body::Document(vec![
                Block::Title {
                    id: "title".into(),
                    text: "hidden".into(),
                },
                Block::Paragraph {
                    id: "p".into(),
                    text: "文".repeat(130),
                },
            ]),
        };
        store.create(&access, source, "create").unwrap();
        let mut doc: Document = serde_json::from_value(json!({
            "key":{"session":"s","kind":"surface","id":"surface"},"revision":"0",
            "body":{"kind":"surface","catalog_version":2,"surface_kind":"dashboard",
                "layout":[{"id":"p"}],"components":[{"type":"embed","id":"p","reference":"r","role":"paragraph"}],
                "inputs":{},"references":[{"id":"r","key":{"session":"s","kind":"document","id":"report"},"revision":"1"}],"complete":true}
        })).unwrap();
        let denied = SourceAccess {
            sheets: true,
            trade: true,
            documents: false,
        };
        let mut restricted = Store::open(&path).unwrap().with_source_access(denied);
        assert!(matches!(
            restricted.create(&access, doc.clone(), "write"),
            Err(Error::Denied)
        ));
        store.create(&access, doc.clone(), "write").unwrap();
        assert!(matches!(
            restricted.get(&access, &doc.key),
            Err(Error::Denied)
        ));
        doc = store.get(&access, &doc.key).unwrap();
        assert!(matches!(
            catalog_sources(&restricted, &mut doc, &access, None),
            Err(Error::Denied)
        ));
        let (projected, _) = catalog_sources(&store, &mut doc, &access, None).unwrap();
        assert_eq!(projected[0]["rows"], json!([["文".repeat(128)]]));
        let Body::Surface(surface) = &mut doc.body else {
            panic!()
        };
        surface.references[0].revision = Revision(2);
        surface.references[0].available = Some(true);
        assert!(catalog_sources(&store, &mut doc, &access, None)
            .unwrap()
            .0
            .is_empty());
    }

    #[cfg(any(unix, windows))]
    #[tokio::test]
    async fn workbench_trade_wait_tick_uses_surviving_viewer() {
        if crate::utils::test_process::in_fresh_test_process().await {
            trade_wait(TradeWait::Survivor).await;
        }
    }
    #[cfg(any(unix, windows))]
    #[tokio::test]
    async fn workbench_trade_wait_play_requires_last_viewer() {
        if crate::utils::test_process::in_fresh_test_process().await {
            trade_wait(TradeWait::Disconnect).await;
        }
    }
    #[cfg(any(unix, windows))]
    #[tokio::test]
    async fn workbench_trade_wait_tick_rechecks_remote_grant_after_sqlite_wait() {
        if crate::utils::test_process::in_fresh_test_process().await {
            trade_wait(TradeWait::Renegotiate).await;
        }
    }
    #[cfg(any(unix, windows))]
    #[tokio::test]
    async fn workbench_trade_wait_play_excludes_revoked_device_before_disconnect() {
        if crate::utils::test_process::in_fresh_test_process().await {
            trade_wait(TradeWait::Revoke).await;
        }
    }
    #[cfg(any(unix, windows))]
    #[tokio::test]
    async fn workbench_trade_wait_web_revoke_before_disconnect() {
        if crate::utils::test_process::in_fresh_test_process().await {
            trade_wait(TradeWait::WebRevoke).await;
        }
    }
    #[cfg(any(unix, windows))]
    #[tokio::test]
    async fn workbench_trade_wait_web_revoke_with_ipc_survivor() {
        if crate::utils::test_process::in_fresh_test_process().await {
            trade_wait(TradeWait::WebSurvivor).await;
        }
    }
    #[cfg(any(unix, windows))]
    enum TradeWait {
        Survivor,
        Disconnect,
        Renegotiate,
        Revoke,
        WebRevoke,
        WebSurvivor,
    }
    #[cfg(any(unix, windows))]
    async fn trade_wait(scenario: TradeWait) {
        use crate::capability::{
            ownership::OwnershipTree,
            projection_host::{set_projection_host, ProjectionHost},
        };
        use crate::gateway::{
            security::store::OWNER_USER_ID,
            server::connection::dispatch::workbench_test_origin,
            session_store::file_backend::{FileSessionStore, FileSessionStoreConfig},
        };
        use aleph_protocol::workbench::{trade::OrderStatus, Revision};
        let _home = crate::utils::paths::IsolatedAlephHome::new();
        let _events = crate::session::store::install_test_event_store();
        let host = ProjectionHost::mount(
            crate::tools::registry::ToolHandlerRegistry::new(),
            Arc::new(OwnershipTree::new()),
        );
        host.mount_gateway_resources().unwrap();
        set_projection_host(host.clone());
        let temp = tempfile::tempdir().unwrap();
        let sessions = Arc::new(
            FileSessionStore::new(FileSessionStoreConfig {
                base_dir: temp.path().into(),
                ..Default::default()
            })
            .unwrap(),
        );
        let session = SessionKey::main("trade-wait");
        crate::scope::with_scope(
            Some(crate::scope::ScopeAttribution::personal(OWNER_USER_ID)),
            sessions.get_or_create(&session),
        )
        .await
        .unwrap();
        let instance = sessions.workbench_instance(&session).await.unwrap();
        let key = ResourceKey {
            session: session.to_key_string(),
            kind: ResourceKind::Simulation,
            id: "ledger".into(),
        };
        let record = Record {
            subject: OWNER_USER_ID.into(),
            project: None,
            instance: instance.clone(),
            key: key.clone(),
        };
        let access = authorize(
            &sessions.get_metadata(&session).await.unwrap().unwrap(),
            record.subject.clone(),
            key.session.clone(),
        )
        .unwrap();
        let lease = Arc::new(workbench::Lease::capture(&host).unwrap());
        let mut db = Store::open(
            crate::utils::paths::get_data_dir()
                .unwrap()
                .join("workbench.db"),
        )
        .unwrap();
        let request = |rev: u64, id: &str, command: Value| -> TradeRequest {
            serde_json::from_value(json!({"key":key,"request_id":id,"dataset_id":"example","base_revision":Revision(rev),"cursor":if rev==0 {0}else{2},"command":command})).unwrap()
        };
        let play = request(2, "play", json!({"type":"play"}));
        for req in [
            request(
                0,
                "create",
                json!({"type":"create","csv":include_str!("../../../qa/workbench/market.csv"),"initial_cash":"100"}),
            ),
            request(
                1,
                "place",
                json!({"type":"place","symbol":"AAA","quantity":"1","kind":{"kind":"market_buy","budget":"10"}}),
            ),
            play.clone(),
        ] {
            db.trade(&access, req, || true, || Ok(())).unwrap();
        }
        let before = db.get(&access, &key).unwrap();
        let (a, remote) = crate::gateway::server::connection::dispatch::device_trade_test_origin(
            "a",
            matches!(scenario, TradeWait::WebRevoke | TradeWait::WebSurvivor),
        )
        .await;
        let survivor = matches!(scenario, TradeWait::Survivor);
        let b = workbench_test_origin("b").await;
        let (playback, selected) = {
            let mut views = host.trade_views.lock().unwrap();
            for origin in if survivor || matches!(scenario, TradeWait::WebSurvivor) {
                vec![&a, &b]
            } else {
                vec![&a]
            } {
                views
                    .update(
                        record.clone(),
                        &lease,
                        origin,
                        ViewCommand::Attach {
                            view_id: "view".into(),
                        },
                    )
                    .unwrap();
            }
            let v = &views.0[&record];
            (
                v.playback.clone(),
                v.views.values().next().unwrap().0.clone(),
            )
        };
        let ticker = Ticker {
            lease: lease.clone(),
            sessions: sessions.clone(),
            record: record.clone(),
            playback: playback.clone(),
        };
        let submit = |request| {
            execute(
                sessions.clone(),
                Command::Get { key: key.clone() },
                record.subject.clone(),
                Some(b.clone()),
                None,
                Some(PanelRequest::Trade {
                    instance: instance.clone(),
                    request,
                }),
            )
        };
        let wait = crate::workbench::playback::WRITE_WAIT.get_or_init(tokio::sync::Notify::new);
        let mut barrier = rusqlite::Connection::open(
            crate::utils::paths::get_data_dir()
                .unwrap()
                .join("workbench.db"),
        )
        .unwrap();
        let lock = barrier
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .unwrap();
        let disconnect = async {
            tokio::time::timeout(std::time::Duration::from_secs(5), wait.notified())
                .await
                .unwrap();
            match scenario {
                TradeWait::Renegotiate => {
                    let mut table = remote.write().await;
                    let state = table.get_mut("a").unwrap();
                    let granted = vec![
                        aleph_protocol::system_hello::Feature::WorkspaceV1,
                        aleph_protocol::system_hello::Feature::WorkspaceTradeV1,
                    ];
                    state.replace_remote_workspace(Vec::new());
                    state.replace_remote_workspace(granted);
                    assert!(!state.disconnected.is_cancelled());
                }
                TradeWait::Revoke | TradeWait::WebRevoke | TradeWait::WebSurvivor => {
                    let mut table = remote.write().await;
                    assert_eq!(
                        crate::gateway::server::invalidate_device_sessions_locked(&mut table, "a"),
                        1
                    );
                    assert!(!table["a"].disconnected.is_cancelled());
                }
                _ => {
                    // Remove the first candidate selected for the queued tick.
                    selected.disconnected.cancel();
                    let mut views = host.trade_views.lock().unwrap();
                    views.disconnect(selected.connection_id());
                    assert_eq!(
                        views.0.get(&record).map_or(0, |v| v.views.len()),
                        usize::from(survivor)
                    );
                }
            }
            lock.rollback().unwrap();
        };
        if matches!(scenario, TradeWait::Renegotiate) {
            let clock = playback.start(&key, 2).unwrap();
            let (result, ()) = tokio::join!(ticker.tick(&key, clock.generation, 2), disconnect);
            assert!(
                result.is_err(),
                "tick committed with a stale Remote grant: {result:?}"
            );
            assert_eq!(db.get(&access, &key).unwrap(), before);
        } else if survivor {
            let clock = playback.start(&key, 2).unwrap();
            let (result, ()) = tokio::join!(ticker.tick(&key, clock.generation, 2), disconnect);
            assert_eq!(result.unwrap().revision, Revision(4));
            assert!(playback.current(&key, clock.generation, 3));
            let after = db.get(&access, &key).unwrap();
            let Body::Simulation(sim) = &after.body else {
                panic!()
            };
            assert_eq!(
                (
                    after.revision,
                    sim.cursor,
                    sim.orders[0].status,
                    sim.fills.len()
                ),
                (Revision(4), 3, OrderStatus::Filled, 1)
            );
            assert!(ticker.tick(&key, clock.generation, 2).await.is_err());
            playback.pause(&key);
            let next = playback.start(&key, 3).unwrap();
            assert!(ticker.tick(&key, clock.generation, 3).await.is_err());
            assert!(playback.current(&key, next.generation, 3));
            assert_eq!(db.get(&access, &key).unwrap(), after);
        } else {
            let fresh = request(3, "fresh", json!({"type":"play"}));
            let (result, ()) = tokio::join!(submit(fresh), disconnect);
            if matches!(scenario, TradeWait::WebSurvivor) {
                assert_eq!(result.unwrap()["revision"], "4");
                assert!(playback.clock(&key).is_some());
                playback.pause(&key);
                assert_eq!(
                    submit(request(3, "fresh", json!({"type":"play"})))
                        .await
                        .unwrap()["revision"],
                    "4"
                );
                assert!(playback.clock(&key).is_none());
                return;
            }
            assert!(
                result.is_err(),
                "play succeeded after last viewer left: {result:?}"
            );
            assert!(db.receipt(&access, &key, "fresh").unwrap().is_none());
            assert_eq!(submit(play).await.unwrap()["revision"], "3");
            assert!(playback.clock(&key).is_none());
            assert_eq!(db.get(&access, &key).unwrap(), before);
        }
    }

    #[tokio::test]
    async fn workbench_same_second_recreation_recovers_after_confirmation_failure_and_restart() {
        use crate::capability::{
            ownership::OwnershipTree,
            projection_host::{set_projection_host, ProjectionHost},
        };
        use crate::gateway::session_store::file_backend::{
            FileSessionStore, FileSessionStoreConfig,
        };
        if !crate::utils::test_process::in_fresh_test_process().await {
            return;
        }
        let _home = crate::utils::paths::IsolatedAlephHome::new();
        let _events = crate::session::store::install_test_event_store();
        let host = ProjectionHost::mount(
            crate::tools::registry::ToolHandlerRegistry::new(),
            Arc::new(OwnershipTree::new()),
        );
        host.mount_gateway_resources().unwrap();
        set_projection_host(host.clone());
        let temp = tempfile::tempdir().unwrap();
        let open = || {
            Arc::new(
                FileSessionStore::new(FileSessionStoreConfig {
                    base_dir: temp.path().into(),
                    ..Default::default()
                })
                .unwrap(),
            )
        };
        let key = SessionKey::main("workbench-recreate");
        let session = key.to_key_string();
        let store = open();
        let create_session = |store: Arc<FileSessionStore>| {
            let key = key.clone();
            async move {
                crate::scope::with_scope(
                    Some(crate::scope::ScopeAttribution::personal("alice")),
                    store.get_or_create(&key),
                )
                .await
                .unwrap()
            }
        };
        let first = create_session(store.clone()).await;
        let artifacts = crate::artifacts::ArtifactStore::shared().unwrap();
        let source = artifacts
            .put(
                &session,
                None,
                crate::artifacts::ArtifactOrigin::Inbound,
                "input.csv",
                "text/csv",
                b"2,3",
            )
            .await
            .unwrap();
        let root = crate::artifacts::ArtifactStore::default_root()
            .unwrap()
            .join(crate::artifacts::encode_session_key(&session));
        let files = ["bin", "json"].map(|ext| root.join(format!("{}.{ext}", source.id)));
        let retained = files.each_ref().map(|p| std::fs::read(p).unwrap());
        let instance = store.workbench_instance(&key).await.unwrap();
        let call = |store: Arc<FileSessionStore>, command| {
            execute(
                store,
                command,
                "alice".into(),
                None,
                Some("run".into()),
                None,
            )
        };
        let held = store.lock_metadata(&session).await.unwrap();
        let directory = execute(
            store.clone(),
            Command::List {
                include_catalog: false,
                session: session.clone(),
            },
            "alice".into(),
            None,
            None,
            Some(PanelRequest::Directory),
        );
        assert_eq!(
            tokio::time::timeout(std::time::Duration::from_secs(3), directory)
                .await
                .unwrap()
                .unwrap()["session_instance"],
            instance
        );
        let list = call(
            store.clone(),
            Command::List {
                include_catalog: false,
                session: session.clone(),
            },
        );
        assert_eq!(
            tokio::time::timeout(std::time::Duration::from_secs(3), list)
                .await
                .unwrap()
                .unwrap(),
            json!([])
        );
        drop(held);
        let resource = json!({"session":session,"kind":"sheet","id":"s"});
        let create = parse("workbench.create",json!({
            "document":{"key":resource,"revision":"0","body":{"kind":"sheet","rows":["r"],"columns":["c"],"cells":{}}},
            "request_id":"original"
        })).unwrap();
        let receipt = parse(
            "workbench.receipt",
            json!({"key":resource,"request_id":"original"}),
        )
        .unwrap();
        let get = parse("workbench.get", json!({"key":resource})).unwrap();
        let original = call(store.clone(), create.clone()).await.unwrap();
        let delete = |store: Arc<FileSessionStore>| {
            crate::gateway::handlers::session::handle_delete_db(
                JsonRpcRequest::with_id(
                    "sessions.delete",
                    Some(json!({"session_key":session})),
                    json!(1),
                ),
                store,
            )
        };
        // A failed archive move keeps the original session and its draft intact.
        let archive = temp.path().join(".archive");
        std::fs::write(&archive, b"block archive").unwrap();
        assert!(delete(store.clone()).await.error.is_some());
        std::fs::remove_file(archive).unwrap();
        drop(store);
        let store = open();
        create_session(store.clone()).await;
        assert_eq!(store.workbench_instance(&key).await.unwrap(), instance);
        assert_eq!(
            call(store.clone(), receipt.clone()).await.unwrap(),
            original
        );
        assert_eq!(
            call(store.clone(), get.clone()).await.unwrap()["revision"],
            "1"
        );
        let path = crate::utils::paths::get_data_dir()
            .unwrap()
            .join("workbench.db");
        let db = rusqlite::Connection::open(path).unwrap();
        // Deny removal inside the isolated artifact directory. Privileged runners
        // can bypass permissions, so retain the exact files for that fallback.
        #[cfg(unix)]
        let permissions = std::fs::metadata(&root).unwrap().permissions();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o555)).unwrap();
        }
        db.execute_batch("CREATE TRIGGER fail_confirmation BEFORE UPDATE ON pending_deletions BEGIN SELECT RAISE(ABORT,'failure'); END").unwrap();
        assert!(delete(store.clone()).await.error.is_some());
        assert!(store.get_metadata(&key).await.unwrap().is_none());
        db.execute_batch("DROP TRIGGER fail_confirmation").unwrap();
        drop(db);
        create_session(store.clone()).await;
        // Force equal timestamps regardless of how long CI spends crossing a second.
        let mut guard = store.lock_metadata(&session).await.unwrap();
        guard.existing_mut().unwrap().created_at = first.created_at;
        guard.commit().await.unwrap();
        drop(store);
        let store = open();
        assert_eq!(
            store.get_metadata(&key).await.unwrap().unwrap().created_at,
            first.created_at
        );
        assert_ne!(store.workbench_instance(&key).await.unwrap(), instance);
        std::fs::create_dir_all(&root).unwrap();
        #[cfg(unix)]
        std::fs::set_permissions(&root, permissions).unwrap();
        for (path, bytes) in files.iter().zip(retained) {
            if !path.exists() {
                std::fs::write(path, bytes).unwrap();
            }
        }
        assert_eq!(
            artifacts.read(&session, &source.id).await.unwrap().1,
            b"2,3"
        );
        let import = |id: &str| {
            parse("workbench.import",json!({"key":{"session":session,"kind":"sheet","id":"imported"},"artifact_id":id,"format":"csv","request_id":"import"})).unwrap()
        };
        assert!(matches!(
            call(store.clone(), import(&source.id)).await,
            Err(Error::Denied)
        ));
        assert_eq!(
            call(
                store.clone(),
                Command::List {
                    include_catalog: false,
                    session: session.clone()
                }
            )
            .await
            .unwrap(),
            json!([])
        );
        let new_source = artifacts
            .put(
                &key.to_key_string(),
                None,
                crate::artifacts::ArtifactOrigin::Inbound,
                "new.csv",
                "text/csv",
                b"3,4",
            )
            .await
            .unwrap();
        assert_eq!(
            call(store.clone(), import(&new_source.id)).await.unwrap()["revision"],
            "1"
        );
        assert_eq!(call(store.clone(), receipt).await.unwrap(), Value::Null);
        assert!(matches!(
            call(store.clone(), get).await,
            Err(Error::NotFound)
        ));
        let write = |command| {
            execute(
                store.clone(),
                command,
                "alice".into(),
                None,
                None,
                Some(PanelRequest::Write(instance.clone())),
            )
        };
        assert!(matches!(write(create.clone()).await, Err(Error::Invalid)));
        assert_eq!(call(store.clone(), create).await.unwrap()["revision"], "1");
        let params = json!({"edit":{"key":resource,"request_id":"late","base_revision":"1","ops":[{"op":"set_cell","row_id":"r","column_id":"c","text":"old"}]}});
        assert!(parse_panel("workbench.apply", params.clone(), true, false).is_err());
        assert!(parse_panel("workbench.apply", params.clone(), false, false).is_err());
        let edit = parse("workbench.apply", params).unwrap();
        assert!(matches!(write(edit).await, Err(Error::Invalid)));
        let get = parse("workbench.get", json!({"key":resource})).unwrap();
        assert_eq!(call(store.clone(), get).await.unwrap()["revision"], "1");
        host.close_and_await().await;
    }

    #[tokio::test]
    async fn workbench_sqlite_wait_orders_write_and_replay_before_session_delete() {
        use crate::capability::{
            ownership::OwnershipTree,
            projection_host::{set_projection_host, ProjectionHost},
        };
        use crate::gateway::{
            event_bus::GatewayEventBus,
            session_store::file_backend::{FileSessionStore, FileSessionStoreConfig},
        };
        if !crate::utils::test_process::in_fresh_test_process().await {
            return;
        }
        let _home = crate::utils::paths::IsolatedAlephHome::new();
        let _events = crate::session::store::install_test_event_store();
        let host = ProjectionHost::mount(
            crate::tools::registry::ToolHandlerRegistry::new(),
            Arc::new(OwnershipTree::new()),
        );
        host.mount_gateway_resources().unwrap();
        set_projection_host(host.clone());
        let bus = Arc::new(GatewayEventBus::new());
        crate::gateway::event_emitter::team_fanout::set_team_event_bus(bus.clone());
        let temp = tempfile::tempdir().unwrap();
        let store: Arc<dyn SessionStore> = Arc::new(
            FileSessionStore::new(FileSessionStoreConfig {
                base_dir: temp.path().into(),
                ..Default::default()
            })
            .unwrap()
            .with_event_bus(bus.clone()),
        );
        let key = SessionKey::main("workbench-delete");
        let session = key.to_key_string();
        let create=parse("workbench.create",json!({"document":{"key":{"session":session,"kind":"sheet","id":"s"},"revision":"0","body":{"kind":"sheet","rows":["r"],"columns":["c"],"cells":{}}},"request_id":"first"})).unwrap();
        let write = || {
            execute(
                store.clone(),
                create.clone(),
                "alice".into(),
                None,
                Some("run".into()),
                None,
            )
        };
        let db = crate::utils::paths::get_data_dir()
            .unwrap()
            .join("workbench.db");
        Store::open(&db).unwrap();
        let lock = rusqlite::Connection::open(&db).unwrap();
        for replay in [false, true] {
            crate::scope::with_scope(
                Some(crate::scope::ScopeAttribution::personal("alice")),
                store.get_or_create(&key),
            )
            .await
            .unwrap();
            if replay {
                write().await.unwrap();
            }
            let mut events = bus.subscribe();
            lock.execute_batch("BEGIN IMMEDIATE").unwrap();
            let mut pending = Box::pin(write());
            let wait = std::time::Duration::from_millis(100);
            assert!(tokio::time::timeout(wait, &mut pending).await.is_err());
            assert!(host.workbench.try_lock().is_err());
            let req = JsonRpcRequest::with_id(
                "sessions.delete",
                Some(json!({"session_key":session})),
                json!(1),
            );
            let mut deleting = Box::pin(crate::gateway::handlers::session::handle_delete_db(
                req,
                store.clone(),
            ));
            assert!(tokio::time::timeout(wait, &mut deleting).await.is_err());
            assert!(store.get_metadata(&key).await.unwrap().is_some());
            lock.execute_batch("ROLLBACK").unwrap();
            let (reply, deleted) = tokio::join!(pending, deleting);
            assert_eq!(reply.unwrap()["revision"], "1");
            assert_eq!(deleted.result.unwrap()["deleted"], true);
            let mut sequence = Vec::new();
            while let Ok(raw) = events.try_recv() {
                let event: Value = serde_json::from_str(&raw).unwrap();
                if event["topic"] == "workbench.changed" {
                    sequence.push("written");
                }
                if event["topic"] == "sessions.changed" && event["data"]["reason"] == "delete" {
                    sequence.push("deleted");
                }
            }
            assert_eq!(
                sequence,
                if replay {
                    vec!["deleted"]
                } else {
                    vec!["written", "deleted"]
                }
            );
            assert!(write().await.is_err());
        }
        host.close_and_await().await;
    }
    #[cfg(any(unix, windows))]
    #[tokio::test]
    async fn answer_sheet_requires_both_chat_and_sheet_negotiation() {
        use crate::gateway::server::connection::dispatch::workbench_test_origin_with_features;
        use aleph_protocol::system_hello::Feature;
        let features = vec![
            Feature::LiveEvents,
            Feature::ChatTranscript,
            Feature::WorkspaceV1,
            Feature::WorkspaceCatalogV1,
            Feature::WorkspaceCatalogV2,
            Feature::WorkspaceSheetV1,
        ];
        for i in 0..features.len() {
            let mut partial = features.clone();
            partial.remove(i);
            let peer = workbench_test_origin_with_features("partial", partial).await;
            assert!(answer_sheet_origin(peer).is_err());
        }
        let peer = workbench_test_origin_with_features("full", features).await;
        assert!(answer_sheet_origin(peer)
            .unwrap()
            .try_effect_guard()
            .is_ok());
    }

    #[test]
    fn workbench_requires_current_project_membership_and_owner() {
        let mut meta = crate::gateway::session_store::types::SessionMetadata {
            owner_user_id: Some("alice".into()),
            ..Default::default()
        };
        assert!(authorize(&meta, "alice".into(), "session".into()).is_ok());
        assert!(authorize(&meta, "bob".into(), "session".into()).is_err());
        for scope in ["project:p-unrelated", "personal:bob", "project:"] {
            meta.scope_id = Some(scope.into());
            assert!(authorize(&meta, "alice".into(), "session".into()).is_err());
        }
    }
    #[test]
    fn workbench_rpc_rejects_injected_actions_mode_and_identity() {
        let mut params = serde_json::to_value(super::publication("s")).unwrap();
        params.as_object_mut().unwrap().remove("action");
        assert!(parse("workbench.publish_application", params).is_err());
        assert!(parse("workbench.list", json!({"session":"s"})).is_ok());
        assert!(parse(
            "workbench.list",
            json!({"session":"s","include_catalog":true})
        )
        .is_err());
        for name in [
            "action",
            "mode",
            "workspace_v1",
            "actor",
            "subject",
            "project",
        ] {
            assert!(parse("workbench.list", json!({"session":"s",(name):"work"})).is_err());
        }
    }
}

#[test]
fn workbench_presentation_is_panel_only_and_inert() {
    let key = json!({"session":"s","kind":"sheet","id":"a"});
    let query = json!({"key":key,"presentation":"preview"});
    assert!(parse("workbench.get", query.clone()).is_err());
    assert!(matches!(
        parse_panel("workbench.get", query, true, false),
        Ok((_, Some(PanelRequest::Document(Presentation::Preview))))
    ));
    assert!(parse_panel(
        "workbench.get",
        json!({"key":key,"presentation":null}),
        true,
        false
    )
    .is_err());
    let doc: Document = serde_json::from_value(json!({"key":key,"revision":"9007199254740993","body":{"kind":"sheet","rows":["r"],"columns":["c"],"cells":{"r":{"c":"<script>&"}}}})).unwrap();
    assert_eq!(
        preview(&doc).unwrap(),
        "<table><tr><td>&lt;script&gt;&amp;</td></tr></table>"
    );
    let html = "界".repeat(65536);
    let (short, parts) = preview_parts(html.clone());
    assert!(short.is_none());
    assert!(parts
        .iter()
        .all(|part| part.len() <= aleph_client::local_ipc::MAX_STRING_BYTES));
    assert_eq!(parts.concat(), html);
    let mut oversized = doc.clone();
    let aleph_protocol::workbench::Body::Sheet(grid) = &mut oversized.body else {
        panic!()
    };
    grid.cells
        .get_mut("r")
        .unwrap()
        .insert("c".into(), "&".repeat(220_000));
    assert!(matches!(preview(&oversized), Err(Error::TooLarge)));
    let default = serde_json::to_value(crate::workbench::Reply::Document(doc)).unwrap();
    assert!(serde_json::from_value::<Document>(default).is_ok());
}

#[test]
fn present_answer_has_no_panel_or_rpc_route() {
    for method in [
        "workbench.present_answer",
        "workbench.apply",
        "workbench.list",
    ] {
        let params = json!({"block":{}, "session_instance":"i"});
        assert!(parse_panel(method, params.clone(), true, false).is_err());
        assert!(parse(method, params).is_err());
    }
}
