//! Only Core creates evidence, study identities and approval decisions.
use super::{
    evidence::affected,
    experiment::{Budget, ExperimentPlan, Receipt},
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use uuid::Uuid;

pub(super) fn id() -> String {
    Uuid::new_v4().to_string()
}
type Result<T> = std::result::Result<T, String>;
fn check(text: &str) -> Result<()> {
    if text.trim().is_empty() || text.len() > 8192 {
        Err("expected 1–8192 bytes".into())
    } else {
        Ok(())
    }
}
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum State {
    Preparing,
    Running,
    Pausing,
    Paused,
    AwaitingApproval,
    Complete,
    Partial,
    Stopped,
    Failed,
}
#[derive(Serialize, Deserialize)]
pub struct Question {
    pub id: String,
    pub text: String,
}
#[derive(Serialize, Deserialize)]
pub struct Source {
    pub id: String,
    pub locator: String,
    pub title: String,
    pub excerpt: String,
    pub digest: String,
    #[serde(default)]
    pub file_version: Option<String>,
    pub lead_only: bool,
    pub private: bool,
    pub excluded: bool,
    #[serde(default)]
    pub superseded: bool,
    pub call_id: String,
    pub observed_ms: Option<i64>,
}
impl Source {
    pub(super) fn citable(&self) -> bool {
        !self.excluded && !self.superseded && !self.lead_only
    }
}
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Direct,
    Inference,
    Disputed,
    Insufficient,
}
#[derive(Serialize, Deserialize)]
pub struct Finding {
    pub id: String,
    pub question_id: String,
    pub text: String,
    pub dependencies: Vec<String>,
    pub counterevidence: Vec<String>,
    pub stale: bool,
    pub kind: Kind,
}
#[derive(Serialize, Deserialize)]
pub struct Report {
    pub id: String,
    pub title: String,
    pub content: String,
    pub stale: bool,
    pub private: bool,
}
#[derive(Serialize, Deserialize)]
pub struct Decision {
    pub id: String,
    pub kind: String,
    pub detail: String,
    pub destination: String,
    // Previously the bare search provider name could equal any encoded destination.
    #[serde(default)]
    typed_destination: bool,
    pub status: String,
    pub scope: u64,
}
pub(crate) enum Destination<'a> {
    Search(&'a str),
    Fetch,
}
impl Destination<'_> {
    pub fn key(self) -> String {
        match self {
            Self::Search(name) => format!("search:{name}"),
            Self::Fetch => "fetch:web_fetch".into(),
        }
    }
}
#[derive(Default, Serialize, Deserialize)]
pub struct SourceScope {
    local_only: bool,
    domains: Vec<String>,
}
impl SourceScope {
    fn new(local_only: bool, domains: Vec<String>) -> Result<Self> {
        if domains.len() > 32 {
            return Err("too many domains".into());
        }
        let mut set = BTreeSet::new();
        for domain in domains {
            let name = domain.trim().to_ascii_lowercase();
            if name.len() > 253
                || name.split('.').any(|label| {
                    label.is_empty()
                        || label.len() > 63
                        || label.starts_with('-')
                        || label.ends_with('-')
                        || !label
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
                })
            {
                return Err("expected a domain name".into());
            }
            set.insert(name);
        }
        Ok(Self {
            local_only,
            domains: set.into_iter().collect(),
        })
    }
    pub fn permits(&self, url: &url::Url) -> bool {
        !self.local_only
            && (self.domains.is_empty()
                || url.domain().is_some_and(|host| {
                    self.domains.iter().any(|domain| {
                        host == domain
                            || host
                                .strip_suffix(domain.as_str())
                                .is_some_and(|p| p.ends_with('.'))
                    })
                }))
    }
    pub fn permits_search(&self, args: &serde_json::Value) -> bool {
        !self.local_only
            && (self.domains.is_empty() || args["domains"] == serde_json::json!(self.domains))
    }
    pub fn restricted(&self) -> bool {
        self.local_only || !self.domains.is_empty()
    }
}
#[derive(Serialize, Deserialize)]
pub struct Reference {
    pub study_id: String,
    pub revision: String,
    pub linked: bool,
}
#[derive(Serialize, Deserialize)]
pub struct Study {
    #[serde(default)]
    pub reference: Option<Reference>,
    #[serde(default)]
    pub source_scope: SourceScope,
    pub owner: String,
    pub session_key: String,
    pub study_id: String,
    pub run_id: String,
    pub revision: String,
    pub state: State,
    pub generation: u64,
    pub scope: u64,
    pub brief: String,
    pub cwd: String,
    pub private: bool,
    pub questions: Vec<Question>,
    pub sources: Vec<Source>,
    pub findings: Vec<Finding>,
    pub reports: Vec<Report>,
    #[serde(default)]
    pub publication_attempt: Option<String>,
    #[serde(default)]
    pub publication_call: Option<String>,
    pub decisions: Vec<Decision>,
    pub budget: Budget,
    pub reason: Option<String>,
    pub receipt: Option<Receipt>,
    pub commands: Vec<String>,
    pub logs: std::collections::BTreeMap<String, serde_json::Value>,
    pub calls: BTreeSet<String>,
    pub stopping: bool,
    pub resume_nonce: Option<String>,
    pub process: String,
}
#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Action {
    Pause,
    Resume,
    Stop,
    AddQuestion {
        text: String,
    },
    EditQuestion {
        id: String,
        text: String,
    },
    RemoveQuestion {
        id: String,
    },
    AddSource {
        locator: String,
    },
    ExcludeSource {
        id: String,
    },
    RestoreSource {
        id: String,
    },
    SetScope {
        local_only: bool,
        domains: Vec<String>,
    },
    EditQuery {
        id: String,
        terms: String,
    },
    DecideQueries {
        ids: Vec<String>,
        approve: bool,
    },
    DecideQuery {
        id: String,
        approve: bool,
    },
    ConfirmExperiment {
        id: String,
        approve: bool,
    },
    ExportReport {
        id: String,
    },
}
#[derive(Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Contribution {
    Inspect,
    Reference {
        study_id: String,
        revision: String,
    },
    Question {
        text: String,
    },
    Finding {
        question_id: String,
        text: String,
        dependencies: Vec<String>,
        #[serde(default)]
        counterevidence: Vec<String>,
        classification: Kind,
    },
    Report {
        title: String,
    },
    Experiment {
        plan: ExperimentPlan,
    },
}
fn process_id() -> &'static str {
    static PROCESS: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    PROCESS.get_or_init(id)
}
impl Study {
    pub fn interrupted(&self) -> bool {
        self.process != process_id()
            && (self.budget.in_flight > 0
                || matches!(
                    self.state,
                    State::Running | State::Pausing | State::Preparing
                ))
    }
    pub fn reconcile(&mut self) {
        if !self.interrupted() {
            return;
        }
        self.process = process_id().into();
        let uncertain = self.budget.in_flight > 0;
        self.budget.in_flight = 0;
        self.pause(uncertain);
        self.reason = Some(
            if uncertain {
                "An interrupted operation may have run. Automatic replay blocked."
            } else {
                "Restarted. Resume explicitly."
            }
            .into(),
        );
    }
    pub fn release_resume(&mut self, token: &str) -> Result<()> {
        if self.resume_nonce.is_none() || self.resume_message() != token {
            return Err("already claimed".into());
        }
        self.pause(false);
        Ok(())
    }
    pub fn resume_message(&self) -> String {
        format!(
            "Resume research study {} / {}",
            self.study_id,
            self.resume_nonce.as_deref().unwrap_or_default()
        )
    }
    pub fn resume_into(&mut self, run: &str, cwd: &str, owner: &str, message: &str) -> Result<()> {
        if self.owner != owner
            || self.cwd != cwd
            || self.state != State::Running
            || self.resume_nonce.is_none()
            || self.resume_message() != message
        {
            return Err("resume no longer available in this workspace".into());
        }
        // Continuations load the current transcript, including intervening turns.
        self.private = true;
        self.resume_nonce = None;
        self.run_id = run.into();
        self.process = process_id().into();
        Ok(())
    }
    pub fn new(session: &str, run: &str, brief: &str, cwd: &str, private: bool) -> Self {
        Self {
            reference: None,
            source_scope: SourceScope::default(),
            owner: String::new(),
            session_key: session.into(),
            study_id: id(),
            run_id: run.into(),
            revision: "1".into(),
            state: State::Running,
            generation: 1,
            scope: 1,
            brief: brief.into(),
            cwd: cwd.into(),
            private,
            questions: vec![Question {
                id: id(),
                text: brief.into(),
            }],
            sources: vec![],
            findings: vec![],
            reports: vec![],
            publication_attempt: None,
            publication_call: None,
            decisions: vec![],
            budget: Budget::default(),
            reason: None,
            receipt: None,
            commands: vec![],
            logs: Default::default(),
            calls: BTreeSet::new(),
            stopping: false,
            resume_nonce: None,
            process: process_id().into(),
        }
    }
    fn accepts_reference(&self, prior: &Self) -> bool {
        self.session_key == prior.session_key
            && self.owner == prior.owner
            && self.cwd == prior.cwd
            && prior.study_id != self.study_id
            && matches!(prior.state, State::Complete | State::Partial)
            && prior.budget.in_flight == 0
            && prior.questions.len() < 64
    }
    pub fn offer_reference(&mut self, prior: &Self) {
        if self.accepts_reference(prior) {
            self.reference = Some(Reference {
                study_id: prior.study_id.clone(),
                revision: prior.revision.clone(),
                linked: false,
            });
        }
    }
    pub fn follow_up(&mut self, prior: Self) -> Result<()> {
        if self.state != State::Running
            || !self.accepts_reference(&prior)
            || self.generation != 1
            || !self.calls.is_empty()
            || !self.decisions.is_empty()
            || !self.findings.is_empty()
            || self.questions.len() != 1
            || !self.sources.is_empty()
        {
            return Err("reference must be the first contribution to a new study".into());
        }
        let reference = self
            .reference
            .as_mut()
            .filter(|r| !r.linked && r.study_id == prior.study_id && r.revision == prior.revision)
            .ok_or("study reference unavailable or changed")?;
        reference.linked = true;
        self.private = true;
        self.source_scope = prior.source_scope;
        self.questions.extend(prior.questions);
        // Retain exclusions, but never transfer approvals, results or executable plans.
        self.sources = prior
            .sources
            .into_iter()
            .filter(|s| !s.locator.starts_with("experiment:///"))
            .collect();
        Ok(())
    }
    pub fn observe(&mut self, tool: &str, call_id: &str, value: &serde_json::Value) {
        for item in super::capture::capture(tool, value) {
            if !item.private && !self.permits_locator(&item.locator) {
                continue;
            }
            self.private |= item.private;
            let version = (tool == "file_read")
                .then(|| value["file_version"].as_str())
                .flatten();
            if self.sources.iter().any(|s| {
                s.locator == item.locator
                    && (s.excluded
                        || (!s.superseded
                            && ((s.digest == item.digest
                                && s.file_version.as_deref() == version
                                && s.lead_only == item.lead_only)
                                || (!s.lead_only && item.lead_only))))
            }) {
                continue;
            }
            if !item.lead_only {
                let previous: Vec<_> = self
                    .sources
                    .iter_mut()
                    .filter(|s| {
                        !s.superseded
                            && s.locator == item.locator
                            && (version.is_none() || s.file_version.as_deref() != version)
                    })
                    .filter_map(|s| {
                        s.superseded = true;
                        (!s.lead_only).then(|| s.id.clone())
                    })
                    .collect();
                for key in previous {
                    if let Err(reason) = self.invalidate(key) {
                        self.state = State::Failed;
                        self.reason = Some(reason);
                        return;
                    }
                }
            }
            self.sources.push(Source {
                id: id(),
                locator: item.locator,
                title: item.title,
                excerpt: item.excerpt,
                digest: item.digest,
                file_version: version.map(String::from),
                lead_only: item.lead_only,
                private: item.private,
                excluded: false,
                superseded: false,
                call_id: call_id.into(),
                observed_ms: Some(chrono::Utc::now().timestamp_millis()),
            });
        }
    }
    pub fn filter_search(&self, value: &mut serde_json::Value) {
        if self.source_scope.restricted() || self.sources.iter().any(|s| s.excluded) {
            if let Some(rows) = value["results"].as_array_mut() {
                rows.retain(|row| {
                    row["url"]
                        .as_str()
                        .is_some_and(|locator| self.permits_locator(locator))
                });
            }
            if let Some(fields) = value.as_object_mut() {
                fields.retain(|k, _| {
                    matches!(
                        k.as_str(),
                        "results" | "query" | "queries" | "provider_used"
                    )
                });
            }
        }
    }
    pub fn permits_locator(&self, locator: &str) -> bool {
        url::Url::parse(locator).is_ok_and(|mut url| {
            url.set_fragment(None);
            self.source_scope.permits(&url)
                && !self
                    .sources
                    .iter()
                    .any(|s| s.excluded && s.locator == url.as_str())
        })
    }
    fn invalidate(&mut self, changed: String) -> Result<()> {
        let edges = self
            .findings
            .iter()
            .map(|f| {
                (
                    f.id.clone(),
                    f.dependencies
                        .iter()
                        .chain(&f.counterevidence)
                        .chain([&f.question_id])
                        .cloned()
                        .collect(),
                )
            })
            .collect();
        let stale = affected(&edges, &BTreeSet::from([changed]))?;
        for f in &mut self.findings {
            f.stale |= stale.contains(&f.id)
        }
        for report in &mut self.reports {
            report.stale = true
        }
        self.scope += 1;
        for d in &mut self.decisions {
            if d.status == "pending" {
                d.status = "denied".into()
            }
        }
        Ok(())
    }
    pub fn pause(&mut self, stop: bool) {
        self.generation += 1;
        self.resume_nonce = None;
        self.stopping |= stop;
        self.state = if self.budget.in_flight > 0 {
            State::Pausing
        } else if self.stopping {
            State::Stopped
        } else {
            State::Paused
        };
    }
    pub fn settle(&mut self, generation: u64) -> bool {
        self.budget.settle();
        if self.state == State::Pausing && self.budget.in_flight == 0 {
            self.state = if self.stopping {
                State::Stopped
            } else {
                State::Paused
            }
        }
        self.generation == generation && self.state == State::Running
    }
    pub fn control(&mut self, action: Action) -> Result<()> {
        if self.stopping || matches!(self.state, State::Failed | State::Stopped) {
            return Err("study closed".into());
        }
        let changed = match action {
            Action::Pause | Action::Stop => {
                self.pause(matches!(action, Action::Stop));
                return Ok(());
            }
            Action::Resume => {
                if !matches!(self.state, State::Paused | State::Partial)
                    || self.budget.in_flight != 0
                    || self.decisions.iter().any(|d| d.status == "pending")
                {
                    return Err("study is not ready to resume".into());
                }
                self.generation += 1;
                // A new run needs its own report, even when the model stops early.
                for report in &mut self.reports {
                    report.stale = true;
                }
                self.resume_nonce = Some(id());
                self.process = process_id().into();
                self.state = State::Running;
                self.reason = None;
                return Ok(());
            }
            Action::AddQuestion { text } => self.add_question(text)?,
            Action::EditQuestion { id, text } => {
                check(&text)?;
                self.questions
                    .iter_mut()
                    .find(|q| q.id == id)
                    .ok_or("unknown question")?
                    .text = text;
                id
            }
            Action::RemoveQuestion { id } => {
                if self.questions.len() == 1 || !self.questions.iter().any(|q| q.id == id) {
                    return Err("keep at least one question".into());
                }
                self.questions.retain(|q| q.id != id);
                id
            }
            Action::AddSource { locator } => {
                check(&locator)?;
                let mut url = url::Url::parse(&locator).map_err(|_| "invalid source")?;
                url.set_fragment(None);
                if !matches!(url.scheme(), "http" | "https")
                    || !url.username().is_empty()
                    || url.password().is_some()
                    || !self.source_scope.permits(&url)
                    || self.sources.iter().any(|s| s.locator == url.as_str())
                {
                    return Err("invalid or duplicate source".into());
                }
                let key = id();
                self.sources.push(Source {
                    id: key.clone(),
                    locator: url.to_string(),
                    title: locator,
                    excerpt: String::new(),
                    digest: String::new(),
                    file_version: None,
                    lead_only: true,
                    private: false,
                    excluded: false,
                    superseded: false,
                    call_id: String::new(),
                    observed_ms: None,
                });
                key
            }
            Action::ExcludeSource { id: ref key } | Action::RestoreSource { id: ref key } => {
                let exclude = matches!(action, Action::ExcludeSource { .. });
                let loc = self
                    .sources
                    .iter()
                    .find(|s| s.id == *key)
                    .ok_or("unknown source")?
                    .locator
                    .clone();
                let ids: Vec<_> = self
                    .sources
                    .iter_mut()
                    .filter(|s| s.locator == loc)
                    .map(|s| {
                        s.excluded = exclude;
                        s.id.clone()
                    })
                    .collect();
                for source in ids {
                    self.invalidate(source)?
                }
                self.pause(false);
                return Ok(());
            }
            Action::SetScope {
                local_only,
                domains,
            } => {
                self.source_scope = SourceScope::new(local_only, domains)?;
                for f in &mut self.findings {
                    f.stale = true;
                }
                id()
            }
            Action::EditQuery { id, terms } => {
                check(&terms)?;
                let d = self
                    .decisions
                    .iter_mut()
                    .find(|d| {
                        d.id == id
                            && d.kind == "query"
                            && d.scope == self.scope
                            && d.status == "pending"
                    })
                    .ok_or("query is not pending")?;
                d.detail = terms;
                return Ok(());
            }
            Action::DecideQueries { ids, approve } => {
                let pending: Vec<_> = self
                    .decisions
                    .iter()
                    .filter(|d| d.kind == "query" && d.scope == self.scope && d.status == "pending")
                    .map(|d| &d.id)
                    .collect();
                if ids.is_empty() || !ids.iter().eq(pending) {
                    return Err("review all pending queries before batch confirmation".into());
                }
                for id in ids {
                    self.control(Action::DecideQuery { id, approve })?;
                }
                return Ok(());
            }
            Action::DecideQuery {
                id: ref key,
                approve,
            }
            | Action::ConfirmExperiment {
                id: ref key,
                approve,
            } => {
                let kind = if matches!(action, Action::DecideQuery { .. }) {
                    "query"
                } else {
                    "experiment"
                };
                let d = self
                    .decisions
                    .iter_mut()
                    .find(|d| {
                        d.id == *key
                            && d.kind == kind
                            && d.scope == self.scope
                            && d.status == "pending"
                    })
                    .ok_or("decision is not pending")?;
                if approve && kind == "query" && !d.typed_destination {
                    return Err(
                        "deny the legacy query, then resume to review its destination".into(),
                    );
                }
                d.status = if approve { "approved" } else { "denied" }.into();
                if !self.decisions.iter().any(|d| d.status == "pending")
                    && self.state == State::AwaitingApproval
                {
                    self.state = State::Paused
                }
                return Ok(());
            }
            Action::ExportReport { .. } => return Err("use the authorized report read path".into()),
        };
        self.invalidate(changed)?;
        self.pause(false);
        Ok(())
    }
    fn add_question(&mut self, text: String) -> Result<String> {
        check(&text)?;
        if self.questions.len() >= 64 {
            return Err("question limit".into());
        }
        let key = id();
        self.questions.push(Question {
            id: key.clone(),
            text,
        });
        Ok(key)
    }
    pub fn approved_queries(&self) -> Vec<(String, String)> {
        self.decisions
            .iter()
            .filter(|d| {
                d.kind == "query"
                    && d.typed_destination
                    && d.scope == self.scope
                    && d.status == "approved"
            })
            .map(|d| (d.destination.clone(), d.detail.clone()))
            .collect()
    }
    pub fn request(&mut self, kind: &str, destination: &str, detail: &str) {
        if self.decisions.iter().any(|d| {
            d.scope == self.scope
                && d.kind == kind
                && (kind != "query" || d.typed_destination)
                && d.destination == destination
                && d.detail == detail
        }) {
            return;
        }
        self.decisions.push(Decision {
            id: id(),
            kind: kind.into(),
            detail: detail.into(),
            destination: destination.into(),
            typed_destination: true,
            scope: self.scope,
            status: "pending".into(),
        });
        self.state = State::AwaitingApproval;
    }
    pub fn contribute(&mut self, op: Contribution) -> Result<()> {
        if self.state != State::Running {
            return Err("study is not running".into());
        }
        match op {
            Contribution::Inspect => {}
            Contribution::Reference { .. } => return Err("reference requires Core lookup".into()),
            Contribution::Question { text } => {
                self.add_question(text)?;
            }
            Contribution::Experiment { plan } => {
                plan.validate()?;
                if plan.cwd != self.cwd
                    || self.receipt.as_ref().is_some_and(|r| {
                        r.plan != plan
                            || self.commands.len() != r.samples.len()
                            || r.samples.len() >= 2 * plan.repetitions as usize
                    })
                {
                    return Err("experiment plan or workspace conflict".into());
                }
                let versions = plan
                    .inputs
                    .iter()
                    .map(|input| {
                        self.sources
                            .iter()
                            .find(|s| {
                                s.private && !s.excluded && !s.superseded && s.locator == *input
                            })
                            .and_then(|s| s.file_version.clone())
                            .ok_or("read each input file before proposing the experiment")
                    })
                    .collect::<std::result::Result<Vec<_>, _>>()?;
                let mut receipt = Receipt::new(plan)?;
                receipt.versions = versions;
                if !receipt.matches_inputs() {
                    return Err("experiment inputs changed".into());
                }
                if let Some(prior) = &self.receipt {
                    if prior.detail() != receipt.detail() {
                        return Err("conditions changed, start a new comparison".into());
                    }
                }
                self.private = true;
                self.request("experiment", "bash", &receipt.detail());
                if self.receipt.is_none() {
                    self.receipt = Some(receipt);
                }
            }
            Contribution::Finding {
                question_id,
                text,
                dependencies,
                counterevidence,
                classification,
            } => {
                check(&text)?;
                if !self.questions.iter().any(|q| q.id == question_id) {
                    return Err("unknown question".into());
                }
                let observed = |key: &String| {
                    self.sources.iter().any(|s| {
                        s.id == *key
                            && s.citable()
                            && (s.private || self.permits_locator(&s.locator))
                    })
                };
                let supported = |key: &String| {
                    observed(key)
                        || self
                            .findings
                            .iter()
                            .any(|f| f.id == *key && !f.stale && f.kind != Kind::Insufficient)
                };
                if !dependencies.iter().chain(&counterevidence).all(supported)
                    || (classification != Kind::Insufficient && dependencies.is_empty())
                    || (classification == Kind::Direct && !dependencies.iter().all(observed))
                    || (classification == Kind::Disputed && counterevidence.is_empty())
                    || counterevidence.iter().any(|k| dependencies.contains(k))
                {
                    return Err("finding needs distinct, observed, current evidence".into());
                }
                self.findings.push(Finding {
                    id: id(),
                    question_id,
                    text,
                    dependencies,
                    counterevidence,
                    stale: false,
                    kind: classification,
                });
            }
            Contribution::Report { title } => {
                check(&title)?;
                if self.budget.in_flight != 0 {
                    return Err("operations not settled".into());
                }
                self.report(title)?;
            }
        }
        Ok(())
    }
}
#[cfg(test)]
mod tests;
