//! Shared team usage queries for the Gateway and the mounted tool.

use std::collections::BTreeMap;

use aleph_protocol::team_usage::{
    AgentUsageTotal, ModelUsageTotal, TeamUsageMode, TeamUsageQuery, TeamUsageReport,
    UsageCostTotal, UsageTotal,
};

use crate::agents::swarm::tasks::CoordTaskStore;
use crate::error::{AlephError, Result};
use crate::gateway::session_store::SessionStore;
use crate::resilience::StateDatabase;
use crate::routing::session_key::SessionKey;
use crate::sync_primitives::Arc;
use crate::teams::TeamStore;

#[derive(Clone)]
pub struct TeamUsageVisibility {
    sessions: Arc<dyn SessionStore>,
    tasks: Arc<dyn CoordTaskStore>,
}

impl TeamUsageVisibility {
    pub fn new(sessions: Arc<dyn SessionStore>, tasks: Arc<dyn CoordTaskStore>) -> Self {
        Self { sessions, tasks }
    }

    async fn visible(
        &self,
        team_id: &str,
        session: &str,
        coord_task: Option<&str>,
    ) -> Result<bool> {
        let Some(key) = SessionKey::from_key_string(session) else {
            return Ok(false);
        };
        let metadata = self.sessions.get_metadata(&key).await.map_err(|error| {
            AlephError::other(format!("Failed to check usage session visibility: {error}"))
        })?;
        let Some(metadata) = metadata else {
            return Ok(false);
        };
        if !crate::gateway::visibility::session_visible(&metadata) {
            return Ok(false);
        }
        if let Some(id) = coord_task {
            return Ok(self
                .tasks
                .get_task(id)
                .await?
                .is_some_and(|task| task.team_id.as_deref() == Some(team_id)));
        }
        Ok(true)
    }
}

/// The caller authorizes the team before requesting its report. Team-run
/// aggregation also checks the current visibility of each accounting scope.
pub async fn report_team_usage(
    query: &TeamUsageQuery,
    teams: &dyn TeamStore,
    db: &StateDatabase,
    visibility: Option<&TeamUsageVisibility>,
) -> Result<TeamUsageReport> {
    let members = teams.get_members(&query.team_id).await?;
    let mut report = TeamUsageReport {
        team_id: query.team_id.clone(),
        since: query.since,
        until: query.until,
        member_count: members.len(),
        total: UsageTotal::default(),
        per_agent: Vec::new(),
        mode: None,
        by_model: None,
    };
    if query.mode == TeamUsageMode::MemberHistory {
        let agents = members
            .into_iter()
            .map(|member| member.agent_id)
            .collect::<Vec<_>>();
        report.per_agent = db
            .aggregate_usage_by_agents(&agents, query.since, query.until)
            .await?;
        let mut total = AgentUsageTotal::default();
        for agent in &report.per_agent {
            add_tokens(&mut total, agent);
        }
        let ratio = total.cache_hit_ratio();
        report.total = usage_total(total, ratio);
        return Ok(report);
    }

    let since = query.since.unwrap_or(i64::MIN);
    let until = query.until.unwrap_or(i64::MAX);
    if since > until {
        return Err(AlephError::invalid_config(
            "since must be less than or equal to until",
        ));
    }
    let visibility =
        visibility.ok_or_else(|| AlephError::other("Team-run visibility is unavailable"))?;
    let mut scopes = Vec::new();
    for (session, task) in db.team_usage_scopes(&query.team_id, since, until).await? {
        if visibility
            .visible(&query.team_id, &session, task.as_deref())
            .await?
        {
            scopes.push((session, task));
        }
    }
    let mut agents = BTreeMap::new();
    let mut models = BTreeMap::new();
    let mut total = ObservedTotal::default();
    for row in db
        .aggregate_team_runs(&query.team_id, since, until, &scopes)
        .await?
    {
        let agent = agents
            .entry(row.agent.agent_id.clone())
            .or_insert_with(|| AgentUsageTotal {
                agent_id: row.agent.agent_id.clone(),
                ..AgentUsageTotal::default()
            });
        add_tokens(agent, &row.agent);
        let model = models
            .entry((row.provider, row.dispatched_model, row.reported_model))
            .or_insert_with(ObservedTotal::default);
        for subtotal in [&mut total, model] {
            subtotal.add(
                &row.agent,
                row.reported_cache_calls,
                row.reported_cache_input,
                &row.cost,
            );
        }
    }
    report.mode = Some(TeamUsageMode::TeamRuns);
    report.total = total.finish();
    report.per_agent = agents.into_values().collect();
    report.by_model = Some(
        models
            .into_iter()
            .map(
                |((provider, dispatched_model, reported_model), total)| ModelUsageTotal {
                    provider,
                    dispatched_model,
                    reported_model,
                    totals: total.finish(),
                },
            )
            .collect(),
    );
    Ok(report)
}

fn add_tokens(total: &mut AgentUsageTotal, row: &AgentUsageTotal) {
    total.call_count = total.call_count.saturating_add(row.call_count);
    total.input_tokens = total.input_tokens.saturating_add(row.input_tokens);
    total.output_tokens = total.output_tokens.saturating_add(row.output_tokens);
    total.cache_read_tokens = total
        .cache_read_tokens
        .saturating_add(row.cache_read_tokens);
    total.cache_creation_tokens = total
        .cache_creation_tokens
        .saturating_add(row.cache_creation_tokens);
    total.reasoning_tokens = total.reasoning_tokens.saturating_add(row.reasoning_tokens);
}

fn usage_total(tokens: AgentUsageTotal, cache_hit_ratio: Option<f64>) -> UsageTotal {
    UsageTotal {
        call_count: tokens.call_count,
        input_tokens: tokens.input_tokens,
        output_tokens: tokens.output_tokens,
        cache_read_tokens: tokens.cache_read_tokens,
        cache_creation_tokens: tokens.cache_creation_tokens,
        reasoning_tokens: tokens.reasoning_tokens,
        cache_hit_ratio,
        ..UsageTotal::default()
    }
}

#[derive(Default)]
struct ObservedTotal {
    tokens: AgentUsageTotal,
    cache_input: u64,
    cache_reported_calls: u64,
    cost: UsageCostTotal,
}

impl ObservedTotal {
    fn add(
        &mut self,
        tokens: &AgentUsageTotal,
        cache_reported_calls: u64,
        cache_input: u64,
        cost: &UsageCostTotal,
    ) {
        add_tokens(&mut self.tokens, tokens);
        self.cache_input = self.cache_input.saturating_add(cache_input);
        self.cache_reported_calls = self
            .cache_reported_calls
            .saturating_add(cache_reported_calls);
        if let Some(usd) = cost.usd {
            self.cost.usd = Some(self.cost.usd.unwrap_or_default() + usd);
        }
        self.cost.complete_calls = self.cost.complete_calls.saturating_add(cost.complete_calls);
        self.cost.partial_calls = self.cost.partial_calls.saturating_add(cost.partial_calls);
        self.cost.unpriced_calls = self.cost.unpriced_calls.saturating_add(cost.unpriced_calls);
    }

    fn finish(self) -> UsageTotal {
        let context_tokens = self
            .tokens
            .input_tokens
            .saturating_add(self.tokens.output_tokens)
            .saturating_add(self.tokens.cache_read_tokens)
            .saturating_add(self.tokens.cache_creation_tokens);
        let cache_prompt = self
            .cache_input
            .saturating_add(self.tokens.cache_read_tokens);
        let ratio =
            (cache_prompt > 0).then(|| self.tokens.cache_read_tokens as f64 / cache_prompt as f64);
        UsageTotal {
            context_tokens: Some(context_tokens),
            cache_reported_calls: Some(self.cache_reported_calls),
            cost: Some(self.cost),
            ..usage_total(self.tokens, ratio)
        }
    }
}
