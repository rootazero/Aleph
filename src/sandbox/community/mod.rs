//! Local operator registry. The trusted user data root is resolved by Core.
mod dispatch;
mod executable;
mod plugin;
mod snapshot;
mod state;

use aleph_slot_api::sandbox::Manifest;
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use snapshot::Snapshot;
use state::State;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use uuid::Uuid;

pub use dispatch::{Dispatch, Selection};
pub use snapshot::Directory;
pub use state::AuditEvent;

#[derive(Clone, Debug)]
pub struct CommunityRegistry {
    root: PathBuf,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Source {
    pub root: Directory,
    pub descriptor: PathBuf,
    pub plugin: Option<String>,
    pub generation: Uuid,
}

#[derive(Debug, Clone, Eq, PartialEq, Serialize, Deserialize)]
pub struct Grant {
    pub digest: String,
    pub authorization: Uuid,
}

#[derive(Debug, Clone, Eq, PartialEq, Serialize, Deserialize)]
pub struct Binding {
    pub id: String,
    pub workspace: Directory,
    pub grant: Option<Grant>,
}

#[derive(Debug, Serialize)]
pub struct Inspection {
    pub source: Source,
    pub manifest: Manifest,
    pub workspace: Directory,
    pub revision: u64,
    pub digest: String,
    pub trust_notice: &'static str,
}

#[derive(Debug, Serialize)]
pub struct Status {
    pub revision: u64,
    pub sources: BTreeMap<String, Source>,
    pub bindings: Vec<Binding>,
    pub running: BTreeMap<Uuid, String>,
    pub cleanup_unconfirmed: BTreeSet<String>,
    pub unavailable: BTreeMap<String, String>,
    pub binding_errors: BTreeMap<PathBuf, String>,
    pub audit: Vec<AuditEvent>,
}

impl CommunityRegistry {
    pub fn open() -> Result<Self> {
        let data = aleph_protocol::paths::data_dir().context("unknown trusted user data root")?;
        ensure!(data.is_absolute(), "relative user data root");
        Ok(Self::at(data))
    }
    fn at(data: PathBuf) -> Self {
        Self {
            root: data.join("community-sandbox"),
        }
    }

    /// A direct package is the directory containing the static descriptor.
    pub fn register(&self, descriptor: &Path) -> Result<String> {
        let descriptor = std::path::absolute(descriptor)?;
        let parent = descriptor.parent().context("missing package root")?;
        ensure!(
            fs::symlink_metadata(parent)?.is_dir(),
            "expected real package directory"
        );
        let source = Source {
            root: Directory::read(parent)?,
            descriptor: descriptor.file_name().context("missing descriptor")?.into(),
            plugin: None,
            generation: Uuid::new_v4(),
        };
        let mut locked = self.lock()?;
        let snapshot = Snapshot::read(&self.root, &source)?;
        let id = snapshot.manifest.id;
        let state = &mut locked.state;
        if let Some(existing) = state.sources.get(&id) {
            ensure!(
                existing.plugin.is_none()
                    && existing.root.path == source.root.path
                    && existing.descriptor == source.descriptor,
                "sandbox source conflict"
            );
        }
        state.idle(&id)?;
        state.revoke(&id);
        state.sources.insert(id.clone(), source);
        state.record(&id, "register")?;
        locked.save()?;
        Ok(id)
    }

    fn review(&self, state: &State, id: &str, workspace: &Path) -> Result<Inspection> {
        let workspace = Directory::read(workspace)?;
        state.binding(&workspace)?;
        let source = state.sources.get(id).context("unknown sandbox adapter")?;
        self.require_enabled(source)?;
        let snapshot = Snapshot::read(&self.root, source)?;
        ensure!(snapshot.manifest.id == id, "adapter identity changed");
        let digest = snapshot.digest(source, &workspace)?;
        Ok(Inspection {source:source.clone(),manifest:snapshot.manifest,workspace,revision:state.revision,digest,
            trust_notice:"第三方本机程序可见整个工作区，可能拥有高权限。Core 无法证明其隔离或防止其外传数据。系统组件、容器与虚拟机不在摘要范围内。仅允许普通前台 Bash 与 Code Exec 的已声明模式，不授权额外目录、环境、凭据或网络。"})
    }

    pub fn inspect(&self, id: &str, workspace: &Path) -> Result<Inspection> {
        self.review(&self.lock()?.state, id, workspace)
    }

    pub fn select(&self, id: &str, workspace: &Path, digest: &str, revision: u64) -> Result<()> {
        let mut locked = self.lock()?;
        let state = &mut locked.state;
        state.check_revision(revision)?;
        let review = self.review(state, id, workspace)?;
        ensure!(digest == review.digest, "stale sandbox digest");
        state.idle(id)?;
        if let Some(previous) = state.binding(&review.workspace)? {
            state.idle(&previous.id)?;
        }
        state.bindings.retain(|b| b.workspace != review.workspace);
        state.bindings.push(Binding {
            id: id.to_owned(),
            workspace: review.workspace,
            grant: Some(Grant {
                digest: review.digest,
                authorization: Uuid::new_v4(),
            }),
        });
        state.record(id, "select")?;
        locked.save()
    }

    pub fn revoke(&self, id: &str) -> Result<()> {
        let mut locked = self.lock()?;
        let state = &mut locked.state;
        ensure!(
            state.sources.contains_key(id) || state.bindings.iter().any(|b| b.id == id),
            "unknown sandbox adapter"
        );
        state.revoke(id);
        state.record(id, "revoke")?;
        locked.save()
    }

    pub fn reset(&self, workspace: &Path, revision: u64) -> Result<()> {
        let mut locked = self.lock()?;
        let state = &mut locked.state;
        state.check_revision(revision)?;
        let path = workspace.canonicalize()?;
        let index = state
            .bindings
            .iter()
            .position(|b| b.workspace.path == path)
            .context("unknown sandbox binding")?;
        let binding = state.bindings.remove(index);
        state.idle(&binding.id)?;
        state.record(&binding.id, "reset")?;
        locked.save()
    }

    pub fn ack_cleanup(&self, id: &str, revision: u64) -> Result<()> {
        let mut locked = self.lock()?;
        let state = &mut locked.state;
        state.check_revision(revision)?;
        let mut orphaned = Vec::new();
        for (&job, owner) in &state.jobs {
            if owner == id {
                ensure!(!self.running(job)?, "sandbox execution still active");
                orphaned.push(job);
            }
        }
        ensure!(
            state.cleanup_unconfirmed.remove(id) || !orphaned.is_empty(),
            "no unconfirmed sandbox cleanup"
        );
        for job in &orphaned {
            state.jobs.remove(job);
        }
        state.record(id, "ack-cleanup")?;
        locked.save()?;
        for job in orphaned {
            let _ = fs::remove_file(self.job_path(job));
        }
        Ok(())
    }

    pub fn status(&self) -> Result<Status> {
        let locked = self.lock()?;
        let mut state = locked.state;
        let mut running = BTreeMap::new();
        for (job, id) in state.jobs {
            if self.running(job)? {
                running.insert(job, id);
            } else {
                state.cleanup_unconfirmed.insert(id);
            }
        }
        let mut unavailable = BTreeMap::new();
        for (id, source) in &state.sources {
            if let Err(error) = self
                .require_enabled(source)
                .and_then(|_| Snapshot::read(&self.root, source))
                .and_then(|snapshot| {
                    ensure!(snapshot.manifest.id == *id, "adapter identity changed");
                    for binding in &state.bindings {
                        if binding.id == *id {
                            if let Some(grant) = &binding.grant {
                                ensure!(
                                    snapshot.digest(source, &binding.workspace)? == grant.digest,
                                    "sandbox content changed"
                                );
                            }
                        }
                    }
                    Ok(())
                })
            {
                unavailable.insert(id.clone(), error.to_string());
            }
        }
        let mut binding_errors = BTreeMap::new();
        for binding in &state.bindings {
            let error = if !state.sources.contains_key(&binding.id) {
                Some("sandbox source unavailable")
            } else if state.cleanup_unconfirmed.contains(&binding.id) {
                Some("sandbox cleanup unconfirmed")
            } else if binding.grant.is_none() {
                Some("sandbox authorization withdrawn")
            } else if Directory::read(&binding.workspace.path).ok().as_ref()
                != Some(&binding.workspace)
            {
                Some("workspace identity changed")
            } else {
                unavailable.get(&binding.id).map(String::as_str)
            };
            if let Some(error) = error {
                binding_errors.insert(binding.workspace.path.clone(), error.to_owned());
            }
        }
        Ok(Status {
            revision: state.revision,
            sources: state.sources,
            bindings: state.bindings,
            cleanup_unconfirmed: state.cleanup_unconfirmed,
            running,
            audit: state.audit,
            unavailable,
            binding_errors,
        })
    }
}

#[cfg(test)]
mod tests;
