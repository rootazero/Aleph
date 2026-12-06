use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::time::Duration;

use aleph_skills_provider_ipc::{RootSpec, SkillSummary};
use tokio::time::Instant;

use crate::capability::facade::BackendLease;
use crate::capability::ownership::VisibilityScope;

pub(super) const FRESH_FOR: Duration = Duration::from_secs(2);
const MAX_PARTITIONS: usize = 32;

/// Core constructs the visibility envelope and the ordered roots only after
/// authenticating the caller. The child receives an opaque partition key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkillContext {
    pub(crate) visibility: VisibilityScope,
    pub(crate) roots: Vec<RootSpec>,
    pub(super) plugin_revision: Option<u64>,
}

impl SkillContext {
    pub(crate) fn new(visibility: VisibilityScope, roots: Vec<RootSpec>) -> Self {
        Self {
            visibility,
            roots,
            plugin_revision: None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct SkillEntry {
    pub summary: SkillSummary,
    pub lease: BackendLease,
    pub(super) generation: u64,
}

impl SkillEntry {
    pub(crate) fn provider_generation(&self) -> u64 {
        self.generation
    }
}

#[derive(Debug)]
pub struct SkillCatalog {
    pub entries: Vec<SkillEntry>,
    pub revision: u64,
    pub(super) generation: u64,
    pub(super) context: SkillContext,
    observed_at: Instant,
}

impl SkillCatalog {
    pub(super) fn new(
        entries: Vec<SkillEntry>,
        context: SkillContext,
        generation: u64,
        revision: u64,
    ) -> Arc<Self> {
        Arc::new(Self {
            entries,
            revision,
            generation,
            context,
            observed_at: Instant::now(),
        })
    }

    pub(super) fn is_fresh(&self) -> bool {
        self.observed_at.elapsed() < FRESH_FOR
    }

    pub(super) fn contains(&self, entry: &SkillEntry) -> bool {
        self.generation == entry.generation
            && self
                .entries
                .iter()
                .any(|current| current.lease == entry.lease && current.summary == entry.summary)
    }
}

#[derive(Clone, Debug)]
pub enum SkillCatalogChange {
    All,
    Scope(VisibilityScope),
}

#[derive(Default)]
pub(super) struct CatalogCache {
    by_scope: HashMap<VisibilityScope, Arc<SkillCatalog>>,
    order: VecDeque<VisibilityScope>,
}

impl CatalogCache {
    pub(super) fn get(&self, context: &SkillContext) -> Option<Arc<SkillCatalog>> {
        self.by_scope
            .get(&context.visibility)
            .filter(|catalog| &catalog.context == context)
            .cloned()
    }

    pub(super) fn latest_for_roots(&self, context: &SkillContext) -> Option<Arc<SkillCatalog>> {
        self.order
            .iter()
            .rev()
            .filter_map(|scope| self.by_scope.get(scope))
            .find(|catalog| {
                let observed = &catalog.context;
                observed.visibility.principal == context.visibility.principal
                    && observed.visibility.workspace == context.visibility.workspace
                    && observed.plugin_revision == context.plugin_revision
                    && observed.roots == context.roots
            })
            .cloned()
    }

    pub(super) fn insert(&mut self, catalog: Arc<SkillCatalog>) -> Option<VisibilityScope> {
        let scope = catalog.context.visibility.clone();
        self.remove(&scope);
        let evicted = (self.order.len() == MAX_PARTITIONS).then(|| {
            let oldest = self.order.pop_front().expect("catalog cache at capacity");
            self.by_scope.remove(&oldest);
            oldest
        });
        self.order.push_back(scope.clone());
        self.by_scope.insert(scope, catalog);
        evicted
    }

    pub(super) fn remove(&mut self, scope: &VisibilityScope) -> bool {
        self.order.retain(|item| item != scope);
        self.by_scope.remove(scope).is_some()
    }

    pub(super) fn clear(&mut self) {
        self.order.clear();
        self.by_scope.clear();
    }
}
