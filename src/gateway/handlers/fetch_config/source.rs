//! Saved Fetch connections are management resources, never URL routing targets.

use super::{
    invalidate_shared_firecrawl, saved_connection, Config, Connection, SharedTokenManager,
};
use crate::capability::{
    resource_set::{ResourceLease, ResourceSet, ResourceSpec},
    zahir_facade::ZahirFacade,
};
use crate::sync_primitives::Arc;
use arc_swap::ArcSwap;
use hmac::{digest::KeyInit, Hmac, Mac};
use sha2::Sha256;
use std::collections::HashMap;
use uuid::Uuid;

const UNAVAILABLE: &str = "Failed to refresh saved Fetch connections";

#[derive(Clone)]
pub struct FetchContext {
    pub(in crate::gateway::handlers) vault: Arc<SharedTokenManager>,
    source: Option<Arc<Source>>,
}

// Keep the standalone handler API for callers without a running catalog.
impl From<Arc<SharedTokenManager>> for FetchContext {
    fn from(vault: Arc<SharedTokenManager>) -> Self {
        Self {
            vault,
            source: None,
        }
    }
}

impl From<Arc<FetchContext>> for FetchContext {
    fn from(context: Arc<FetchContext>) -> Self {
        (*context).clone()
    }
}

struct Source {
    resources: ResourceSet,
    key: [u8; 32],
    bindings: ArcSwap<HashMap<String, Binding>>,
}

#[derive(Clone)]
struct Binding {
    inputs: Inputs,
    revision: Uuid,
    verified: bool,
    lease: ResourceLease,
}

#[derive(Clone, PartialEq, Eq)]
struct Inputs {
    provider_type: String,
    base_url: Option<String>,
    timeout_seconds: Option<u64>,
    credential: Option<[u8; 32]>,
    enabled: bool,
}

impl Source {
    fn inputs(&self, connection: &Connection) -> Inputs {
        let credential = connection.api_key.as_ref().map(|key| {
            let mut mac = Hmac::<Sha256>::new_from_slice(&self.key).expect("valid HMAC key");
            mac.update(key.as_bytes());
            mac.finalize().into_bytes().into()
        });
        Inputs {
            provider_type: connection.provider_type.clone(),
            base_url: connection.base_url.clone(),
            timeout_seconds: connection.timeout_seconds,
            credential,
            enabled: connection.enabled,
        }
    }
}

pub(crate) struct SavedConnections {
    config: std::sync::Weak<tokio::sync::RwLock<Config>>,
    source: std::sync::Weak<Source>,
    llm: std::sync::Weak<crate::thinker::MultiProviderRegistry>,
}

impl SavedConnections {
    pub(crate) async fn lock_llm_config(
        &self,
    ) -> Result<
        (
            tokio::sync::OwnedRwLockWriteGuard<Config>,
            Option<Arc<crate::thinker::MultiProviderRegistry>>,
        ),
        &'static str,
    > {
        let config = self.config.upgrade().ok_or("LLM configuration closed")?;
        Ok((config.write_owned().await, self.llm.upgrade()))
    }

    pub(crate) async fn reconcile(
        &self,
        vault: &Arc<SharedTokenManager>,
        key: &str,
    ) -> Result<(), &'static str> {
        let fetch_key = key.starts_with("fetch:") || key.starts_with("web_fetch:");
        if !key.starts_with("search:") && !fetch_key {
            return Ok(());
        }
        let config = self.config.upgrade().ok_or(UNAVAILABLE)?;
        let mut cfg = config.write().await;
        let loaded = key.strip_prefix("search:").is_none_or(|name| {
            crate::search::try_global_search_handle()
                .is_none_or(|handle| handle.refresh(&cfg, Some(name)))
        });
        if fetch_key || key == "search:firecrawl" {
            FetchContext {
                source: Some(self.source.upgrade().ok_or(UNAVAILABLE)?),
                vault: vault.clone(),
            }
            .refresh(&mut cfg)?;
        }
        loaded
            .then_some(())
            .ok_or("Credential persisted but Search reload failed")
    }
}

impl FetchContext {
    pub fn bind_config(
        &self,
        config: &Arc<tokio::sync::RwLock<Config>>,
    ) -> Result<(), &'static str> {
        self.bind_config_with_llm(config, None)
    }

    pub fn bind_config_with_llm(
        &self,
        config: &Arc<tokio::sync::RwLock<Config>>,
        registry: Option<&Arc<crate::thinker::MultiProviderRegistry>>,
    ) -> Result<(), &'static str> {
        let saved = SavedConnections {
            config: Arc::downgrade(config),
            source: Arc::downgrade(self.source.as_ref().ok_or(UNAVAILABLE)?),
            llm: registry.map(Arc::downgrade).unwrap_or_default(),
        };
        self.vault
            .connections
            .set(saved)
            .map_err(|_| "Fetch configuration already bound")
    }

    pub fn mount(
        cfg: &mut Config,
        vault: Arc<SharedTokenManager>,
        facade: Arc<ZahirFacade>,
    ) -> Result<Arc<Self>, &'static str> {
        let context = Self {
            vault,
            source: Some(Arc::new(Source {
                resources: ResourceSet::new(facade, "aleph/fetch/backends", "FetchBackend"),
                key: rand::random(),
                bindings: ArcSwap::default(),
            })),
        };
        context.refresh(cfg)?;
        Ok(Arc::new(context))
    }

    pub(in crate::gateway::handlers) fn refresh(
        &self,
        cfg: &mut Config,
    ) -> Result<(), &'static str> {
        if self.source.is_some() {
            self.connections(cfg)?;
        }
        Ok(())
    }

    // The app Config write guard serializes edits, vault updates and publication.
    // Return the same resolved rows to the RPC. Only keyed digests survive in bindings.
    pub(super) fn connections(
        &self,
        cfg: &mut Config,
    ) -> Result<HashMap<String, Connection>, &'static str> {
        let mut rows = HashMap::new();
        let mut failed = false;
        self.vault.with_secret_reader(|read| {
            let names = cfg
                .fetch
                .iter()
                .flat_map(|f| f.backends.keys().map(String::as_str))
                .filter(|name| *name != "firecrawl")
                .chain(["firecrawl"]);
            for name in names {
                match saved_connection(cfg, name, |key| {
                    read(key)
                        .map(|v| v.map(|s| s.expose().to_owned()))
                        .map_err(|_| UNAVAILABLE)
                }) {
                    Ok(Some(c)) => {
                        rows.insert(name.to_owned(), c);
                    }
                    Ok(None) => (),
                    Err(_) => failed = true,
                }
            }
        });
        let Some(source) = &self.source else {
            return if failed { Err(UNAVAILABLE) } else { Ok(rows) };
        };
        let current = source.bindings.load();
        let mut prepared = HashMap::with_capacity(rows.len());
        let mut invalidated = false;
        let mut changed = current.len() != rows.len();
        for (name, row) in &mut rows {
            let inputs = source.inputs(row);
            let previous = current.get(name);
            let retained = previous.filter(|b| b.inputs == inputs);
            if previous.is_some() && retained.is_none() && row.verified {
                // A vault write may have bypassed the settings event. Never carry a
                // successful probe across a change detected during reconciliation.
                if name == "firecrawl" {
                    invalidate_shared_firecrawl(cfg);
                } else if let Some(backend) =
                    cfg.fetch.as_mut().and_then(|f| f.backends.get_mut(name))
                {
                    backend.verified = false;
                }
                row.verified = false;
                invalidated = true;
            }
            changed |= retained.is_none_or(|b| b.verified != row.verified);
            let revision = retained.map_or_else(Uuid::new_v4, |b| b.revision);
            prepared.insert(name.clone(), (revision, inputs, row.verified));
        }
        if !failed && !changed {
            return Ok(rows);
        }
        if invalidated && cfg.save_incremental(&["fetch"]).is_err() {
            failed = true;
        }
        let entries = prepared
            .iter()
            .map(|(name, (revision, inputs, verified))| {
                let provider_type = match inputs.provider_type.as_str() {
                    known @ ("firecrawl" | "crawl4ai") => known,
                    _ => "unknown",
                };
                ResourceSpec::new(
                    name,
                    *revision,
                    serde_json::json!({
                        "provider_type": provider_type, "enabled": inputs.enabled,
                        "verified": verified, "shares_search": name == "firecrawl"
                    }),
                )
            })
            .collect();
        let mut next = HashMap::with_capacity(prepared.len());
        if !failed
            && source
                .resources
                .publish(entries, |leases| {
                    for (name, (revision, inputs, verified)) in prepared.drain() {
                        let lease = leases[&name].clone();
                        next.insert(
                            name,
                            Binding {
                                revision,
                                inputs,
                                verified,
                                lease,
                            },
                        );
                    }
                    source.bindings.store(Arc::new(next));
                })
                .is_ok()
        {
            return Ok(rows);
        }
        // A failed batch cannot preserve authority for a committed removal or
        // credential rotation. Retain siblings and force a fresh lease on retry.
        let mut keep = (**current).clone();
        keep.retain(|name, old| {
            if prepared
                .get(name)
                .is_some_and(|(_, inputs, _)| *inputs == old.inputs)
            {
                return true;
            }
            source.resources.revoke(name);
            false
        });
        source.bindings.store(Arc::new(keep));
        Err(UNAVAILABLE)
    }

    pub(super) fn capture(
        &self,
        name: &str,
        saved: &Connection,
    ) -> Result<Option<ResourceLease>, &'static str> {
        let Some(source) = &self.source else {
            return Ok(None);
        };
        source
            .bindings
            .load()
            .get(name)
            .filter(|b| b.inputs == source.inputs(saved))
            .map(|b| Some(b.lease.clone()))
            .ok_or(UNAVAILABLE)
    }
}
