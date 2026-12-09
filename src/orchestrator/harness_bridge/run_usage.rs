use std::sync::{Arc, Mutex};

use aleph_protocol::team_usage::UsageCostTotal;

use crate::harness::{trace::LoopTraceEvent, TraceSink};
use crate::orchestrator::dispatch::TokenBreakdown;
use crate::pricing::{CostEstimate, CostStatus};

/// Records the root run's settlements while forwarding the existing trace.
/// Child accounting keeps its own sink and contributes to the team report.
#[derive(Default)]
pub(super) struct RunUsage {
    pub tokens: TokenBreakdown,
    pub cost: UsageCostTotal,
    pub provider: String,
    pub model: Option<String>,
}

impl RunUsage {
    pub fn estimate(&self) -> Option<CostEstimate> {
        let cost = &self.cost;
        let status = if cost.usd.is_none() {
            if cost.unpriced_calls == 0 {
                return None;
            }
            CostStatus::Unknown
        } else if cost.partial_calls > 0 || cost.unpriced_calls > 0 {
            CostStatus::PartialMissingPrice
        } else {
            CostStatus::Complete
        };
        Some(CostEstimate {
            usd: cost.usd.unwrap_or_default(),
            status,
            provider: self.provider.clone(),
            model: self.model.clone().unwrap_or_default(),
            basis: None,
        })
    }
}

pub(super) struct RunUsageSink {
    pub usage: Mutex<RunUsage>,
    pub next: Option<Arc<dyn TraceSink>>,
}

impl TraceSink for RunUsageSink {
    fn on_trace(&self, event: &LoopTraceEvent) {
        if let LoopTraceEvent::ProviderUsage {
            input_tokens,
            output_tokens,
            cache_read_tokens,
            cache_creation_tokens,
            thinking_tokens,
            facts: Some(facts),
            ..
        } = event
        {
            let mut usage = self.usage.lock().unwrap_or_else(|error| error.into_inner());
            usage.tokens.accumulate(
                *input_tokens,
                *output_tokens,
                *cache_read_tokens,
                *cache_creation_tokens,
                *thinking_tokens,
            );
            usage.tokens.output_includes_reasoning |= thinking_tokens.is_some();
            usage.provider.clone_from(&facts.provider);
            usage.model.clone_from(&facts.dispatched_model);
            let cost = &mut usage.cost;
            if let Some(usd) = facts.cost.usd {
                cost.usd = Some(cost.usd.unwrap_or_default() + usd);
            }
            let count = match (facts.cost.usd, facts.cost.status) {
                (Some(_), CostStatus::Complete) => &mut cost.complete_calls,
                (Some(_), CostStatus::PartialMissingPrice) => &mut cost.partial_calls,
                _ => &mut cost.unpriced_calls,
            };
            *count = count.saturating_add(1);
        }
        if let Some(next) = &self.next {
            next.on_trace(event);
        }
    }

    fn flush(&self) {
        if let Some(next) = &self.next {
            next.flush();
        }
    }
}
