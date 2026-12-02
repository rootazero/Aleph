use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};

use aleph_skills_parser::{
    guard::{Finding, ScanVerdict, ThreatLevel, MAX_SCAN_BYTES},
    manifest::{enforce_guard, guard_manifest_bytes, parse_skill_content_from, trust_for_source},
};
use aleph_skills_provider_ipc::{
    domain::SkillManifest, manifest_digest, validate_catalog_request, CatalogIssue,
    CatalogObservation, ObservationKey, RootLayout, RootSpec, SkillDocument, SkillSummary,
    SkillTicket, WireError, WirePath, MAX_MANIFESTS, MAX_MANIFEST_BYTES, MAX_RESOURCE_BYTES,
    MAX_RESOURCE_PATHS,
};
use cap_std::fs::Dir;

use crate::filesystem::{hidden, map_file_error, read_file, Budget, FileIdentity, ResolvedRoot};

const MAX_PARTITIONS: usize = 32;
const MAX_COMPANION_SCAN_FILES: usize = 64;

struct Entry {
    root: RootSpec,
    canonical: PathBuf,
    root_identity: FileIdentity,
    file_identity: FileIdentity,
    summary: SkillSummary,
}

struct Partition {
    key: ObservationKey,
    entries: Vec<Entry>,
}

#[derive(Default)]
pub struct Catalog {
    partitions: VecDeque<Partition>,
}

impl Catalog {
    pub fn observe(
        &mut self,
        key: ObservationKey,
        roots: &[RootSpec],
    ) -> Result<CatalogObservation, WireError> {
        validate_catalog_request(&key, roots)?;
        let mut observation = CatalogObservation {
            key: key.clone(),
            complete: true,
            entries: Vec::new(),
            issues: Vec::new(),
        };
        let mut entries = BTreeMap::<String, Entry>::new();
        let mut budget = Budget::default();
        let mut manifest_count = 0;
        for root in roots {
            let resolved = match ResolvedRoot::open(root) {
                Ok(Some(resolved)) => resolved,
                Ok(None) => continue,
                Err(error) => {
                    issue(&mut observation, root, None, error, false)?;
                    continue;
                }
            };
            let paths = match manifests(root, &resolved, &mut budget) {
                Ok(paths) => paths,
                Err(error) => {
                    issue(&mut observation, root, None, error, false)?;
                    continue;
                }
            };
            for path in paths {
                manifest_count += 1;
                if manifest_count > MAX_MANIFESTS {
                    return Err(WireError::Capacity);
                }
                let (manifest, text, file_identity) =
                    match load(root, &resolved, &path, &mut budget).and_then(|document| {
                        guard_bundle(&resolved.directory, &path, root, &mut budget)?;
                        Ok(document)
                    }) {
                        Ok(document) => document,
                        Err(error) => {
                            let invalid_file = matches!(
                                error,
                                WireError::InvalidManifest(_)
                                    | WireError::DocumentTooLarge
                                    | WireError::InvalidPath
                            );
                            issue(&mut observation, root, Some(path), error, invalid_file)?;
                            continue;
                        }
                    };
                let id = manifest.id().as_str();
                let unique_source = match entries.get_mut(id) {
                    Some(entry) => {
                        entry.summary.unique_source = false;
                        if entry.root.source.priority() >= root.source.priority() {
                            continue;
                        }
                        false
                    }
                    None => true,
                };
                let ticket = SkillTicket {
                    key: key.clone(),
                    root_id: root.id.clone(),
                    relative_manifest_path: path.into(),
                    digest: manifest_digest(text.as_bytes()),
                };
                entries.insert(
                    id.to_owned(),
                    Entry {
                        root: root.clone(),
                        canonical: resolved.canonical.clone(),
                        root_identity: resolved.identity,
                        file_identity,
                        summary: SkillSummary {
                            metadata: manifest.metadata().clone(),
                            ticket,
                            unique_source,
                        },
                    },
                );
            }
        }
        observation.entries = entries
            .values()
            .map(|entry| entry.summary.clone())
            .collect();
        observation.validate(&key, roots)?;
        if observation.complete {
            self.partitions
                .retain(|partition| partition.key.scope != key.scope);
            if self.partitions.len() == MAX_PARTITIONS {
                self.partitions.pop_front();
            }
            self.partitions.push_back(Partition {
                key,
                entries: entries.into_values().collect(),
            });
        }
        Ok(observation)
    }

    fn entry(&self, ticket: &SkillTicket) -> Result<&Entry, WireError> {
        self.partitions
            .iter()
            .find(|partition| partition.key == ticket.key)
            .and_then(|partition| {
                partition
                    .entries
                    .iter()
                    .find(|entry| entry.summary.ticket == *ticket)
            })
            .ok_or(WireError::StaleTicket)
    }

    pub fn read(&self, ticket: &SkillTicket) -> Result<SkillDocument, WireError> {
        let entry = self.entry(ticket)?;
        let mut budget = Budget::default();
        let (_, manifest, source_text, resources) = reopen(entry, &mut budget)?;
        Ok(SkillDocument {
            ticket: ticket.clone(),
            manifest,
            source_text,
            resources: resources.into_iter().map(Into::into).collect(),
        })
    }

    pub fn read_resource(
        &self,
        ticket: &SkillTicket,
        path: &WirePath,
    ) -> Result<String, WireError> {
        if !path.is_relative_file()
            || path
                .as_path()
                .iter()
                .any(|component| hidden(Path::new(component)))
        {
            return Err(WireError::InvalidPath);
        }
        let entry = self.entry(ticket)?;
        let mut budget = Budget::default();
        let (root, _, _, resources) = reopen(entry, &mut budget)?;
        let manifest = ticket.relative_manifest_path.as_path();
        if !resources.iter().any(|file| file == path.as_path()) {
            return Err(WireError::NotFound);
        }
        let path = resource_base(manifest).join(path.as_path());
        let path = path.strip_prefix(".").unwrap_or(&path);
        let (bytes, _) = read_file(&root.directory, path, MAX_RESOURCE_BYTES, &mut budget)?;
        guard(&entry.root, path, &bytes)?;
        String::from_utf8(bytes).map_err(|error| WireError::Io(error.to_string()))
    }
}

fn issue(
    observation: &mut CatalogObservation,
    root: &RootSpec,
    path: Option<PathBuf>,
    error: WireError,
    invalid_file: bool,
) -> Result<(), WireError> {
    if error == WireError::Capacity || observation.issues.len() == MAX_MANIFESTS {
        return Err(WireError::Capacity);
    }
    observation.complete &= invalid_file;
    observation.issues.push(CatalogIssue {
        root_id: root.id.clone(),
        relative_manifest_path: path.map(Into::into),
        error,
    });
    Ok(())
}

fn skill_name(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.eq_ignore_ascii_case("SKILL.md"))
}

fn markdown_tool_name(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.to_ascii_lowercase().ends_with(".skill.md"))
}

fn children(
    directory: &Dir,
    path: &Path,
    budget: &mut Budget,
) -> Result<Vec<(PathBuf, bool)>, WireError> {
    let mut children = Vec::new();
    for child in directory.read_dir(path).map_err(map_file_error)? {
        budget.visit()?;
        let child = child.map_err(map_file_error)?;
        let name = PathBuf::from(child.file_name());
        if hidden(&name) {
            continue;
        }
        let kind = child.file_type().map_err(map_file_error)?;
        if kind.is_dir() || kind.is_file() {
            children.push((path.join(name), kind.is_dir()));
        }
    }
    children.sort_unstable_by(|left, right| left.0.cmp(&right.0));
    Ok(children)
}

fn manifests(
    spec: &RootSpec,
    root: &ResolvedRoot,
    budget: &mut Budget,
) -> Result<Vec<PathBuf>, WireError> {
    if spec.layout == RootLayout::Manifest {
        let requested = spec
            .path
            .as_path()
            .file_name()
            .ok_or(WireError::InvalidPath)?;
        if root.canonical.file_name() != Some(requested) {
            return Err(WireError::InvalidPath);
        }
        return Ok(vec![PathBuf::from(requested)]);
    }
    let mut paths = Vec::new();
    let mut directories = vec![PathBuf::from(".")];
    while let Some(path) = directories.pop() {
        let children = children(&root.directory, &path, budget)?;
        for (child, is_dir) in children.into_iter().rev() {
            let child = child.strip_prefix(".").unwrap_or(&child).to_path_buf();
            crate::filesystem::check_path_bound(&child)?;
            if is_dir {
                directories.push(child);
            } else if skill_name(&child)
                || (spec.layout == RootLayout::MarkdownTools && markdown_tool_name(&child))
            {
                paths.push(child);
            }
        }
    }
    paths.sort_unstable();
    Ok(paths)
}

fn guard(spec: &RootSpec, path: &Path, bytes: &[u8]) -> Result<(), WireError> {
    guard_manifest_bytes(
        &path.to_string_lossy(),
        bytes,
        trust_for_source(&spec.source),
    )
    .map_err(|error| WireError::InvalidManifest(error.to_string()))
}

fn load(
    spec: &RootSpec,
    root: &ResolvedRoot,
    path: &Path,
    budget: &mut Budget,
) -> Result<(SkillManifest, String, FileIdentity), WireError> {
    let (bytes, identity) = read_file(&root.directory, path, MAX_MANIFEST_BYTES, budget)?;
    guard(spec, path, &bytes)?;
    let text =
        String::from_utf8(bytes).map_err(|error| WireError::InvalidManifest(error.to_string()))?;
    let manifest = parse_skill_content_from(&text, spec.source.clone(), &path.display())
        .map_err(|error| WireError::InvalidManifest(error.to_string()))?;
    Ok((manifest, text, identity))
}

type OpenedSkill = (ResolvedRoot, SkillManifest, String, Vec<PathBuf>);

fn reopen(entry: &Entry, budget: &mut Budget) -> Result<OpenedSkill, WireError> {
    let root = ResolvedRoot::open(&entry.root)
        .map_err(|_| WireError::StaleTicket)?
        .ok_or(WireError::StaleTicket)?;
    if root.canonical != entry.canonical || root.identity != entry.root_identity {
        return Err(WireError::StaleTicket);
    }
    let ticket = &entry.summary.ticket;
    let (manifest, text, identity) = load(
        &entry.root,
        &root,
        ticket.relative_manifest_path.as_path(),
        budget,
    )
    .map_err(|_| WireError::StaleTicket)?;
    if identity != entry.file_identity
        || manifest_digest(text.as_bytes()) != ticket.digest
        || manifest.metadata() != &entry.summary.metadata
    {
        return Err(WireError::StaleTicket);
    }
    let resources = guard_bundle(
        &root.directory,
        ticket.relative_manifest_path.as_path(),
        &entry.root,
        budget,
    )?;
    Ok((root, manifest, text, resources))
}

fn resource_base(manifest: &Path) -> &Path {
    manifest
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
}

fn bundle_files(
    directory: &Dir,
    manifest: &Path,
    budget: &mut Budget,
) -> Result<Vec<PathBuf>, WireError> {
    let base = resource_base(manifest);
    let mut resources = Vec::new();
    let mut directories = vec![base.to_path_buf()];
    while let Some(path) = directories.pop() {
        let entries = children(directory, &path, budget)?;
        if path != base
            && entries
                .iter()
                .any(|(child, is_dir)| !is_dir && skill_name(child))
        {
            continue;
        }
        for (child, is_dir) in entries {
            crate::filesystem::check_path_bound(&child)?;
            if is_dir {
                directories.push(child);
            } else if !skill_name(&child) {
                if resources.len() == MAX_RESOURCE_PATHS {
                    return Err(WireError::Capacity);
                }
                let child = child.strip_prefix(".").unwrap_or(&child);
                let relative = child
                    .strip_prefix(base.strip_prefix(".").unwrap_or(base))
                    .map_err(|_| WireError::InvalidPath)?;
                resources.push(relative.to_path_buf());
            }
        }
    }
    resources.sort_unstable();
    Ok(resources)
}

fn guard_bundle(
    directory: &Dir,
    manifest: &Path,
    spec: &RootSpec,
    budget: &mut Budget,
) -> Result<Vec<PathBuf>, WireError> {
    let base = resource_base(manifest);
    let resources = bundle_files(directory, manifest, budget)?;
    for relative in resources.iter().take(MAX_COMPANION_SCAN_FILES) {
        let path = base.join(relative);
        let path = path.strip_prefix(".").unwrap_or(&path);
        match read_file(directory, path, MAX_SCAN_BYTES as usize, budget) {
            Ok((bytes, _)) => guard(spec, path, &bytes)?,
            Err(WireError::DocumentTooLarge) => {
                let verdict = ScanVerdict {
                    level: ThreatLevel::Caution,
                    findings: vec![Finding {
                        file: path.to_string_lossy().into_owned(),
                        pattern_id: "oversized_file",
                        level: ThreatLevel::Caution,
                    }],
                };
                enforce_guard(verdict, trust_for_source(&spec.source))
                    .map_err(|error| WireError::InvalidManifest(error.to_string()))?;
            }
            Err(error) => return Err(error),
        }
    }
    Ok(resources)
}
