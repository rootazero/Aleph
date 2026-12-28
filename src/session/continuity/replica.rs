//! Immutable projections. Only a durable manifest names published evidence.
//! Verification here authenticates no principal and grants no recovery authority.
use super::{Position, PublicFact, RecoveryRecord, ScopeKey, Source};
use crate::{secrets::crypto::SecretsCrypto, session::SessionError};
use cap_std::fs::{Dir, DirBuilder, DirBuilderExt};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    cell::Cell,
    ffi::{CString, OsStr},
    fs::File,
    io::{self, BufRead, BufReader, Read, Write},
    os::unix::{
        ffi::OsStrExt,
        fs::MetadataExt,
        io::{AsRawFd, FromRawFd},
    },
    path::{Component, Path},
};
use uuid::Uuid;

const VERSION: u16 = 1;
const MANIFEST: &str = "manifest.json";
const POLICY: &str = "protection.json";
type Result<T> = std::result::Result<T, SessionError>;

#[derive(Clone, Copy)]
struct Limits {
    segment: u64,
    manifest: u64,
    total: u64,
}

const LIMITS: Limits = Limits {
    segment: 64 * 1024 * 1024,
    manifest: 16 * 1024 * 1024,
    total: 128 * 1024 * 1024,
};

pub(super) const LIMIT_EXCEEDED: &str = "replica_limit_exceeded";

pub(super) fn is_limit(error: &SessionError) -> bool {
    matches!(error, SessionError::Storage(reason) if reason == LIMIT_EXCEEDED)
}

impl Limits {
    fn charge(&mut self, name: &str, bytes: u64) -> Result<()> {
        let file_limit = match name {
            POLICY => 4096,
            MANIFEST => self.manifest,
            _ => self.segment,
        };
        if bytes > file_limit || bytes > self.total {
            return Err(SessionError::Storage(LIMIT_EXCEEDED.into()));
        }
        self.total -= bytes;
        Ok(())
    }
}

#[cfg(feature = "test-helpers")]
tokio::task_local! { static TEST_LIMITS: Limits; }

#[cfg(feature = "test-helpers")]
pub fn with_test_limits<T>(segment: u64, manifest: u64, total: u64, run: impl FnOnce() -> T) -> T {
    TEST_LIMITS.sync_scope(
        Limits {
            segment: segment.min(LIMITS.segment),
            manifest: manifest.min(LIMITS.manifest),
            total: total.min(LIMITS.total),
        },
        run,
    )
}

#[cfg(feature = "test-helpers")]
pub async fn with_test_segment_limit<T>(
    segment: u64,
    future: impl std::future::Future<Output = T>,
) -> T {
    TEST_LIMITS
        .scope(
            Limits {
                segment: segment.min(LIMITS.segment),
                ..LIMITS
            },
            future,
        )
        .await
}

fn limits() -> Limits {
    #[cfg(feature = "test-helpers")]
    if let Ok(limits) = TEST_LIMITS.try_with(|limits| *limits) {
        return limits;
    }
    LIMITS
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub version: u16,
    pub scope: ScopeKey,
    pub covered: Vec<Position>,
    pub segments: Vec<Segment>,
    pub snapshot: Option<Segment>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Segment {
    pub file: String,
    pub ranges: Vec<SourceRange>,
    pub bytes: u64,
    pub sha256: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceRange {
    pub source: Source,
    pub previous: Option<Position>,
    pub first: Position,
    pub last: Position,
    pub last_native: Option<u64>,
}

#[derive(Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Header {
    version: u16,
    scope: ScopeKey,
    ranges: Vec<SourceRange>,
}

#[derive(Clone, Copy)]
pub enum Protection<'a> {
    /// Core-selected private storage in the same protection domain as the five native journals.
    Native,
    Encrypted(&'a SecretsCrypto),
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Envelope {
    version: u16,
    salt: [u8; 32],
    nonce: [u8; 12],
    ciphertext: String,
}

fn invalid() -> SessionError {
    SessionError::Storage("invalid recovery replica".into())
}
pub(super) fn locked() -> SessionError {
    SessionError::Storage("replica protection unavailable".into())
}
pub(super) fn storage(error: io::Error) -> SessionError {
    SessionError::Storage(format!("replica I/O: {:?}", error.kind()))
}
fn json(value: &impl Serialize) -> Result<String> {
    serde_json::to_string(value).map_err(|_| invalid())
}
pub(super) fn digest(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

impl Protection<'_> {
    pub(super) fn encode(self, name: &str, text: &str) -> Result<Vec<u8>> {
        let Self::Encrypted(key) = self else {
            return Ok(text.as_bytes().to_vec());
        };
        let data = key
            .encrypt(&format!("aleph-replica-v1/{name}\n{text}"))
            .map_err(|_| locked())?;
        Ok(json(&Envelope {
            version: VERSION,
            salt: data.salt,
            nonce: data.nonce,
            ciphertext: hex::encode(data.ciphertext),
        })?
        .into_bytes())
    }

    pub(super) fn decode(self, name: &str, bytes: Vec<u8>) -> Result<String> {
        let Self::Encrypted(key) = self else {
            return String::from_utf8(bytes).map_err(|_| invalid());
        };
        let value: Envelope = serde_json::from_slice(&bytes).map_err(|_| locked())?;
        if value.version != VERSION {
            return Err(locked());
        }
        let ciphertext = hex::decode(value.ciphertext).map_err(|_| locked())?;
        let text = key
            .decrypt(&ciphertext, &value.nonce, &value.salt)
            .map_err(|_| locked())?;
        text.strip_prefix(&format!("aleph-replica-v1/{name}\n"))
            .map(str::to_owned)
            .ok_or_else(locked)
    }
}

// Each lookup is a single component relative to a pinned parent, including the root walk.
pub(crate) fn open_child(parent: &Dir, name: &OsStr, flags: i32) -> io::Result<File> {
    if name.as_bytes().contains(&b'/') || name == ".." || name == "." {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let name = CString::new(name.as_bytes())?;
    // SAFETY: the directory and C string live across openat. The returned descriptor is owned.
    let fd = unsafe {
        libc::openat(
            parent.as_raw_fd(),
            name.as_ptr(),
            flags | libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK,
            0o600 as libc::c_int,
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: openat returned a new descriptor and ownership is transferred exactly once.
    Ok(unsafe { File::from_raw_fd(fd) })
}

pub(super) fn check_private(file: &File, directory: bool) -> Result<()> {
    let meta = file.metadata().map_err(storage)?;
    // SAFETY: geteuid has no arguments or memory preconditions.
    if meta.uid() != unsafe { libc::geteuid() }
        || if directory {
            !meta.is_dir() || meta.mode() & 0o7777 != 0o700
        } else {
            !meta.is_file() || meta.nlink() != 1 || meta.mode() & 0o7777 != 0o600
        }
    {
        return Err(locked());
    }
    Ok(())
}

pub(super) fn sync(dir: &Dir) -> Result<()> {
    dir.try_clone()
        .map_err(storage)?
        .into_std_file()
        .sync_all()
        .map_err(storage)
}

fn private_child(parent: &Dir, name: &OsStr, create: bool) -> Result<File> {
    private_child_with_sync(parent, name, create, sync)
}

fn private_child_with_sync(
    parent: &Dir,
    name: &OsStr,
    create: bool,
    sync_parent: impl FnOnce(&Dir) -> Result<()>,
) -> Result<File> {
    if create {
        let mut builder = DirBuilder::new();
        builder.mode(0o700);
        match parent.create_dir_with(name, &builder) {
            Ok(()) => (),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => (),
            Err(err) => return Err(storage(err)),
        }
        // A previous mkdir may have succeeded before its parent sync failed.
        sync_parent(parent)?;
    }
    let file = open_child(parent, name, libc::O_RDONLY | libc::O_DIRECTORY).map_err(storage)?;
    check_private(&file, true)?;
    Ok(file)
}

pub(super) fn directory(root: &Path, write: bool) -> Result<Dir> {
    let mut path = root.components();
    let Some(Component::Normal(leaf)) = path.next_back() else {
        return Err(locked());
    };
    if path.next() != Some(Component::RootDir) {
        return Err(locked());
    }
    let mut parent = Dir::from_std_file(File::open("/").map_err(storage)?);
    for component in path {
        let Component::Normal(name) = component else {
            return Err(locked());
        };
        parent = Dir::from_std_file(
            open_child(&parent, name, libc::O_RDONLY | libc::O_DIRECTORY).map_err(storage)?,
        );
    }
    let base = Dir::from_std_file(private_child(&parent, leaf, write)?);
    Ok(base)
}

pub(super) fn lock_generation(root: &Path, scope: &ScopeKey, write: bool) -> Result<(String, Dir)> {
    let base = directory(root, write)?;
    let id = digest(json(scope)?.as_bytes());
    let file = private_child(&base, OsStr::new(&id), write)?;
    if write {
        file.lock()
    } else {
        file.lock_shared()
    }
    .map_err(storage)?;
    Ok((id, Dir::from_std_file(file)))
}

pub(super) struct Generation<'a> {
    // Offline reads must be bounded even if the on-disk length and digest agree.
    remaining: Option<Cell<Limits>>,
    pub(super) dir: Dir,
    visibility: Option<u64>,
    protection: Protection<'a>,
    checkpoint: &'a dyn Fn(&str) -> io::Result<()>,
}

impl<'a> Generation<'a> {
    pub(super) fn held(dir: Dir, protection: Protection<'a>) -> Self {
        Self {
            remaining: None,
            dir,
            visibility: None,
            protection,
            checkpoint: &|_| Ok(()),
        }
    }

    fn open(
        root: &Path,
        scope: &ScopeKey,
        protection: Protection<'a>,
        write: bool,
        checkpoint: &'a dyn Fn(&str) -> io::Result<()>,
    ) -> Result<Self> {
        if matches!(protection, Protection::Encrypted(key) if !key.is_usable()) {
            return Err(locked());
        }
        if scope.instance.is_nil()
            || scope.incarnation.is_nil()
            || super::attribution(&scope.owner, &scope.workspace).is_none()
        {
            return Err(invalid());
        }
        let (id, dir) = lock_generation(root, scope, write)?;
        let visibility = super::revocation::check(root, scope, &dir, protection)?;
        let generation = Self {
            remaining: (!write).then(|| Cell::new(limits())),
            dir,
            visibility,
            protection,
            checkpoint,
        };
        // Pin the protection domain independently of the manifest, even after a failed first write.
        let marker = json(&id)?;
        match generation.read(POLICY, None)? {
            Some(value) if value == marker => (),
            None if write => generation.initialize_policy(&marker)?,
            _ => return Err(locked()),
        }
        Ok(generation)
    }

    pub(super) fn reader(
        root: &Path,
        scope: &ScopeKey,
        protection: Protection<'a>,
    ) -> Result<Self> {
        Self::open(root, scope, protection, false, &|_| Ok(()))
    }

    pub(super) fn initialize_policy(&self, marker: &str) -> Result<()> {
        // Only this reserved file can precede a policy. Neither orphaned data nor a
        // different protection domain is evidence of an interrupted initialization.
        let tmp = match self.protection {
            Protection::Native => ".protection.tmp",
            Protection::Encrypted(_) => ".encrypted-protection.tmp",
        };
        let mut entries = self.dir.entries().map_err(storage)?;
        if let Some(entry) = entries.next() {
            let name = entry.map_err(storage)?.file_name();
            if entries.next().is_some() {
                return Err(locked());
            }
            // Registration may have stopped after the policy rename. Only a
            // lone marker authenticated in this protection domain is reusable.
            if name == POLICY && self.read(POLICY, None)?.as_deref() == Some(marker) {
                return sync(&self.dir);
            }
            if name != tmp {
                return Err(locked());
            }
            self.open_file(tmp, None)?.ok_or_else(locked)?;
            self.dir.remove_file(tmp).map_err(storage)?;
        }
        let bytes = self.protection.encode(POLICY, marker)?;
        limits().charge(POLICY, bytes.len() as u64)?;
        self.replace(POLICY, &bytes, tmp)
    }

    fn open_file(&self, name: &str, segment: Option<&Segment>) -> Result<Option<(File, u64)>> {
        let file = match open_child(&self.dir, OsStr::new(name), libc::O_RDONLY) {
            Ok(file) => file,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(err) => return Err(storage(err)),
        };
        check_private(&file, false)?;
        let len = file.metadata().map_err(storage)?.len();
        if segment.is_some_and(|s| s.bytes != len) {
            return Err(invalid());
        }
        #[cfg(feature = "test-helpers")]
        if segment.is_some() {
            (self.checkpoint)("read-segment").map_err(storage)?;
        }
        Ok(Some((file, len)))
    }

    fn read(&self, name: &str, segment: Option<&Segment>) -> Result<Option<String>> {
        let Some((mut file, len)) = self.open_file(name, segment)? else {
            return Ok(None);
        };
        let mut budget = self.remaining.as_ref().map_or_else(limits, Cell::get);
        budget.charge(name, len)?;
        if let Some(remaining) = &self.remaining {
            remaining.set(budget);
        }
        let mut bytes = Vec::new();
        Read::by_ref(&mut file)
            .take(len.saturating_add(1))
            .read_to_end(&mut bytes)
            .map_err(storage)?;
        if bytes.len() as u64 != len || segment.is_some_and(|s| digest(&bytes) != s.sha256) {
            return Err(invalid());
        }
        self.protection.decode(name, bytes).map(Some)
    }

    fn verify_digest(&self, segment: &Segment) -> Result<()> {
        let (mut file, len) = self
            .open_file(&segment.file, Some(segment))?
            .ok_or_else(invalid)?;
        let mut hash = Sha256::new();
        let mut buffer = [0; 32 * 1024];
        let mut remaining = len;
        while remaining > 0 {
            let count = remaining.min(buffer.len() as u64) as usize;
            file.read_exact(&mut buffer[..count]).map_err(storage)?;
            hash.update(&buffer[..count]);
            remaining -= count as u64;
        }
        if file.read(&mut buffer[..1]).map_err(storage)? != 0
            || hex::encode(hash.finalize()) != segment.sha256
        {
            return Err(invalid());
        }
        Ok(())
    }

    fn sync_manifest(&self) -> Result<()> {
        (self.checkpoint)("before-manifest-sync").map_err(storage)?;
        sync(&self.dir)
    }

    pub(super) fn replace(&self, name: &str, bytes: &[u8], tmp: &str) -> Result<()> {
        let mut file = open_child(
            &self.dir,
            OsStr::new(tmp),
            libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL,
        )
        .map_err(storage)?;
        let result = (|| {
            check_private(&file, false)?;
            let (a, b) = bytes.split_at(bytes.len() / 2);
            file.write_all(a).map_err(storage)?;
            match name {
                POLICY => (self.checkpoint)("mid-policy").map_err(storage)?,
                MANIFEST => (),
                _ => (self.checkpoint)("mid-segment").map_err(storage)?,
            }
            file.write_all(b).map_err(storage)?;
            file.sync_all().map_err(storage)?;
            self.dir.rename(tmp, &self.dir, name).map_err(storage)?;
            if name == MANIFEST {
                self.sync_manifest()
            } else {
                sync(&self.dir)
            }
        })();
        if result.is_err() {
            let _ = self.dir.remove_file(tmp);
        }
        result
    }
}

fn segment_name(name: &str) -> bool {
    name.strip_suffix(".jsonl")
        .is_some_and(|id| Uuid::parse_str(id).is_ok_and(|uuid| uuid.to_string() == id))
}

impl Manifest {
    pub(super) fn files(&self) -> impl Iterator<Item = &Segment> {
        self.snapshot.iter().chain(&self.segments)
    }

    fn validate(&self, scope: &ScopeKey) -> Result<()> {
        if self.version != VERSION || &self.scope != scope || self.covered.is_empty() {
            return Err(invalid());
        }
        let mut covered = Vec::new();
        let mut files = std::collections::HashSet::new();
        for segment in self.files() {
            if !segment_name(&segment.file)
                || !files.insert(&segment.file)
                || segment.bytes == 0
                || segment.ranges.is_empty()
                || segment.sha256.len() != 64
            {
                return Err(invalid());
            }
            for range in &segment.ranges {
                if range.first.source != range.source
                    || range.last.source != range.source
                    || range.first.commit == 0
                    || range.first.commit > range.last.commit
                    || range.first.visibility > range.last.visibility
                {
                    return Err(invalid());
                }
                advance(&mut covered, range)?;
            }
        }
        if covered != self.covered {
            return Err(invalid());
        }
        Ok(())
    }
}

fn advance(covered: &mut Vec<Position>, range: &SourceRange) -> Result<()> {
    let existing = covered.iter_mut().find(|p| p.source == range.source);
    if existing.as_deref().copied() != range.previous {
        return Err(invalid());
    }
    let before = range.previous.map_or(0, |p| p.commit);
    if range.first.commit <= before
        || range
            .previous
            .is_some_and(|p| p.visibility > range.first.visibility)
        || (range.source != Source::Session && range.first.commit != before + 1)
    {
        return Err(invalid());
    }
    if let Some(pos) = existing {
        *pos = range.last;
    } else {
        covered.push(range.last);
    }
    Ok(())
}

// Session commit IDs are global. Native sequence numbers, not commit+1, prove adjacency.
// Task revisions distinguish multiple changes to the same task in a single transaction.
fn native(record: &RecoveryRecord) -> Result<Option<u64>> {
    use PublicFact::*;
    match &record.payload {
        Task { revision, .. }
        | Dependency { revision, .. }
        | Artifacts { revision, .. }
        | TaskRun { revision, .. }
        | Comment { revision, .. }
        | Pause { revision, .. } => Ok(Some(*revision)),
        Retired if record.native_id == format!("retire:{}", record.at.commit) => Ok(None),
        _ if record.at.source == Source::Session => {
            let seq = record.native_id.parse::<u64>().map_err(|_| invalid())?;
            if seq.to_string() != record.native_id {
                return Err(invalid());
            }
            Ok(Some(seq))
        }
        _ => Ok(None),
    }
}

fn ranges(
    records: &[RecoveryRecord],
    scope: &ScopeKey,
    prior: &[SourceRange],
) -> Result<Vec<SourceRange>> {
    let mut ranges: Vec<SourceRange> = Vec::new();
    for record in records {
        let at = record.at;
        if &record.scope != scope
            || at.commit == 0
            || *record
                != RecoveryRecord::new(scope, at, record.native_id.clone(), record.payload.clone())
                    .map_err(|_| invalid())?
        {
            return Err(invalid());
        }
        let range = if let Some(range) = ranges.iter_mut().find(|r| r.source == at.source) {
            if at.commit < range.last.commit
                || at.visibility < range.last.visibility
                || (at.commit == range.last.commit
                    && (at != range.last || !matches!(at.source, Source::Session | Source::Task)))
                || (at.source != Source::Session && at.commit > range.last.commit.saturating_add(1))
            {
                return Err(invalid());
            }
            range.last = at;
            range
        } else {
            let tail = prior.iter().find(|r| r.source == at.source);
            ranges.push(SourceRange {
                source: at.source,
                previous: tail.map(|r| r.last),
                first: at,
                last: at,
                last_native: tail.and_then(|r| r.last_native),
            });
            ranges.last_mut().unwrap()
        };
        if let Some(seq) = native(record)? {
            if seq == 0
                || range
                    .last_native
                    .is_some_and(|n| seq <= n || (at.source == Source::Session && seq != n + 1))
            {
                return Err(invalid());
            }
            range.last_native = Some(seq);
        }
    }
    Ok(ranges)
}

fn tails<'a>(files: impl Iterator<Item = &'a Segment>) -> Vec<SourceRange> {
    let mut tails = Vec::<SourceRange>::new();
    for file in files {
        update_tails(&mut tails, file);
    }
    tails
}

pub(super) fn update_tails(tails: &mut Vec<SourceRange>, file: &Segment) {
    for range in &file.ranges {
        if let Some(tail) = tails.iter_mut().find(|t| t.source == range.source) {
            *tail = range.clone();
        } else {
            tails.push(range.clone());
        }
    }
}

impl Generation<'_> {
    pub(super) fn manifest(&self, scope: &ScopeKey) -> Result<Option<Manifest>> {
        let Some(text) = self.read(MANIFEST, None)? else {
            return Ok(None);
        };
        let manifest: Manifest = serde_json::from_str(&text).map_err(|_| invalid())?;
        manifest.validate(scope)?;
        if let Some(visibility) = self.visibility {
            for file in manifest.files() {
                if file
                    .ranges
                    .iter()
                    .any(|r| r.first.visibility != visibility || r.last.visibility != visibility)
                {
                    return Err(locked());
                }
            }
        }
        // Writers may reread files for verification. Bound each logical generation
        // independently instead of charging those rereads to the new publication.
        if self.remaining.is_none() {
            let (_, bytes) = self.open_file(MANIFEST, None)?.ok_or_else(invalid)?;
            self.check_publication(&manifest, bytes)?;
        }
        Ok(Some(manifest))
    }

    fn check_publication(&self, manifest: &Manifest, manifest_bytes: u64) -> Result<()> {
        let (_, policy_bytes) = self.open_file(POLICY, None)?.ok_or_else(locked)?;
        let mut budget = limits();
        budget.charge(POLICY, policy_bytes)?;
        budget.charge(MANIFEST, manifest_bytes)?;
        for file in manifest.files() {
            budget.charge(&file.file, file.bytes)?;
        }
        Ok(())
    }

    pub(super) fn segment(
        &self,
        scope: &ScopeKey,
        segment: &Segment,
        prior: &[SourceRange],
    ) -> Result<Vec<RecoveryRecord>> {
        let text = self
            .read(&segment.file, Some(segment))?
            .ok_or_else(invalid)?;
        if !text.ends_with('\n') {
            return Err(invalid());
        }
        let mut lines = text.lines();
        let header: Header =
            serde_json::from_str(lines.next().ok_or_else(invalid)?).map_err(|_| invalid())?;
        if header.version != VERSION || &header.scope != scope || header.ranges != segment.ranges {
            return Err(invalid());
        }
        let records = lines
            .map(|line| serde_json::from_str(line).map_err(|_| invalid()))
            .collect::<Result<Vec<_>>>()?;
        if ranges(&records, scope, prior)? != segment.ranges {
            return Err(invalid());
        }
        Ok(records)
    }

    // No manifest means no publication evidence. Only report candidate headers.
    pub(super) fn candidates(&self, scope: &ScopeKey) -> Result<Vec<SourceRange>> {
        let mut candidates = Vec::new();
        for entry in self.dir.entries().map_err(storage)?.take(4096) {
            let name = entry.map_err(storage)?.file_name();
            let Some(name) = name.to_str().filter(|name| segment_name(name)) else {
                continue;
            };
            if let Ok(header) = self.candidate_header(name) {
                if header.version == VERSION && &header.scope == scope {
                    candidates.extend(header.ranges);
                }
            }
        }
        Ok(candidates)
    }

    fn candidate_header(&self, name: &str) -> Result<Header> {
        const MAX_HEADER: u64 = 16 * 1024;
        let mut line = String::new();
        match self.protection {
            Protection::Native => {
                let (file, _) = self.open_file(name, None)?.ok_or_else(invalid)?;
                BufReader::new(file.take(MAX_HEADER))
                    .read_line(&mut line)
                    .map_err(storage)?;
                if !line.ends_with('\n') {
                    return Err(invalid());
                }
            }
            Protection::Encrypted(_) => {
                // The envelope authenticates the whole file, including the header.
                let text = self.read(name, None)?.ok_or_else(invalid)?;
                let (header, _) = text.split_once('\n').ok_or_else(invalid)?;
                if header.len() >= MAX_HEADER as usize {
                    return Err(invalid());
                }
                line.push_str(header);
            }
        }
        serde_json::from_str(&line).map_err(|_| invalid())
    }

    #[cfg(feature = "test-helpers")]
    fn records(&self, manifest: &Manifest) -> Result<Vec<RecoveryRecord>> {
        let mut all = Vec::new();
        let mut prior = Vec::new();
        for segment in manifest.files() {
            all.extend(self.segment(&manifest.scope, segment, &prior)?);
            update_tails(&mut prior, segment);
        }
        Ok(all)
    }

    // Only overlapping segments need reading on retry. Fresh appends never copy historical facts.
    fn additions(
        &self,
        manifest: &Manifest,
        batch: &[RecoveryRecord],
    ) -> Result<Vec<RecoveryRecord>> {
        let mut seen = std::collections::HashMap::new();
        let mut additions = Vec::new();
        let mut retries = Vec::new();
        for record in batch {
            if record.scope != manifest.scope {
                return Err(invalid());
            }
            let key = (record.at.source as u8, record.at.commit, native(record)?);
            if let Some(other) = seen.insert(key, record) {
                if other != record {
                    return Err(invalid());
                }
                continue;
            }
            if manifest
                .covered
                .iter()
                .any(|p| p.source == record.at.source && record.at.commit <= p.commit)
            {
                retries.push(record);
            } else {
                additions.push(record.clone());
            }
        }
        let mut prior = Vec::new();
        for segment in manifest.files() {
            if !retries.is_empty()
                && segment.ranges.iter().any(|r| {
                    retries.iter().any(|item| {
                        item.at.source == r.source
                            && (r.first.commit..=r.last.commit).contains(&item.at.commit)
                    })
                })
            {
                let records = self.segment(&manifest.scope, segment, &prior)?;
                retries.retain(|record| !records.contains(record));
            } else {
                // Overlapping segments were already verified by segment() before decoding.
                self.verify_digest(segment)?;
            }
            update_tails(&mut prior, segment);
        }
        if !retries.is_empty() {
            return Err(invalid());
        }
        Ok(additions)
    }

    pub(super) fn commit(
        &self,
        mut manifest: Manifest,
        records: &[RecoveryRecord],
        snapshot: bool,
    ) -> Result<Manifest> {
        let prior = tails(manifest.files());
        let ranges = ranges(records, &manifest.scope, &prior)?;
        for range in &ranges {
            advance(&mut manifest.covered, range)?;
        }
        let header = Header {
            version: VERSION,
            scope: manifest.scope.clone(),
            ranges: ranges.clone(),
        };
        let mut text = json(&header)?;
        text.push('\n');
        for record in records {
            text.push_str(&json(record)?);
            text.push('\n');
        }
        let file = format!("{}.jsonl", Uuid::new_v4());
        let bytes = self.protection.encode(&file, &text)?;
        let segment = Segment {
            file,
            ranges,
            bytes: bytes.len() as u64,
            sha256: digest(&bytes),
        };
        if snapshot {
            manifest.snapshot = Some(segment);
        } else {
            manifest.segments.push(segment);
        }
        manifest.validate(&manifest.scope)?;
        // Preflight the exact stored envelopes before renaming even the new segment.
        let manifest_bytes = self.protection.encode(MANIFEST, &json(&manifest)?)?;
        self.check_publication(&manifest, manifest_bytes.len() as u64)?;
        let segment = manifest.files().last().ok_or_else(invalid)?;
        self.replace(&segment.file, &bytes, &format!(".{}.tmp", Uuid::new_v4()))?;
        (self.checkpoint)("before-manifest").map_err(storage)?;
        if self.segment(&manifest.scope, segment, &prior)? != records {
            return Err(invalid());
        }
        self.replace(
            MANIFEST,
            &manifest_bytes,
            &format!(".{}.tmp", Uuid::new_v4()),
        )?;
        (self.checkpoint)("before-readback").map_err(storage)?;
        if self.manifest(&manifest.scope)?.as_ref() != Some(&manifest) {
            return Err(invalid());
        }
        Ok(manifest)
    }
}

pub(super) fn append(
    root: &Path,
    previous: Option<&Manifest>,
    batch: &[RecoveryRecord],
    protection: Protection<'_>,
    checkpoint: &dyn Fn(&str) -> io::Result<()>,
) -> Result<Manifest> {
    let scope = previous
        .map(|m| &m.scope)
        .or_else(|| batch.first().map(|r| &r.scope))
        .ok_or_else(invalid)?;
    let generation = Generation::open(root, scope, protection, true, checkpoint)?;
    if let Some(visibility) = generation.visibility {
        if batch.iter().any(|r| r.at.visibility != visibility) {
            return Err(locked());
        }
    }
    if generation.manifest(scope)?.as_ref() != previous {
        return Err(invalid());
    }
    let current = previous.cloned().unwrap_or_else(|| Manifest::empty(scope));
    let records = generation.additions(&current, batch)?;
    if records.is_empty() {
        // The prior rename may have succeeded even when its directory sync failed.
        generation.sync_manifest()?;
        return Ok(current);
    }
    generation.commit(current, &records, false)
}

impl Manifest {
    pub(super) fn empty(scope: &ScopeKey) -> Self {
        Self {
            version: VERSION,
            scope: scope.clone(),
            covered: vec![],
            segments: vec![],
            snapshot: None,
        }
    }
}

/// The legacy journals currently have no application-layer cipher. Core must select a
/// protection domain explicitly when a publisher is connected to startup.
#[cfg(feature = "test-helpers")]
pub fn publish(
    root: &Path,
    previous: Option<&Manifest>,
    batch: &[RecoveryRecord],
) -> Result<Manifest> {
    publish_with_protection(root, previous, batch, Protection::Native)
}

#[cfg(feature = "test-helpers")]
pub fn publish_with_protection(
    root: &Path,
    previous: Option<&Manifest>,
    batch: &[RecoveryRecord],
    protection: Protection<'_>,
) -> Result<Manifest> {
    append(root, previous, batch, protection, &|_| Ok(()))
}

#[cfg(feature = "test-helpers")]
pub fn publish_until(
    root: &Path,
    previous: Option<&Manifest>,
    batch: &[RecoveryRecord],
    checkpoint: impl Fn(&str) -> io::Result<()>,
) -> Result<Manifest> {
    append(root, previous, batch, Protection::Native, &checkpoint)
}

#[cfg(feature = "test-helpers")]
pub fn reopen(
    root: &Path,
    scope: &ScopeKey,
    protection: Protection<'_>,
) -> Result<(Manifest, Vec<RecoveryRecord>)> {
    let generation = Generation::reader(root, scope, protection)?;
    let manifest = generation.manifest(scope)?.ok_or_else(invalid)?;
    let records = generation.records(&manifest)?;
    Ok((manifest, records))
}

#[cfg(feature = "test-helpers")]
pub fn compact(root: &Path, previous: &Manifest, protection: Protection<'_>) -> Result<Manifest> {
    snapshot(root, previous, protection, &|_| Ok(()))
}

#[cfg(feature = "test-helpers")]
pub fn compact_until(
    root: &Path,
    previous: &Manifest,
    checkpoint: impl Fn(&str),
) -> Result<Manifest> {
    snapshot(root, previous, Protection::Native, &|stage| {
        checkpoint(stage);
        Ok(())
    })
}

#[cfg(feature = "test-helpers")]
fn snapshot(
    root: &Path,
    previous: &Manifest,
    protection: Protection<'_>,
    checkpoint: &dyn Fn(&str) -> io::Result<()>,
) -> Result<Manifest> {
    let generation = Generation::open(root, &previous.scope, protection, true, checkpoint)?;
    if generation.manifest(&previous.scope)?.as_ref() != Some(previous) {
        return Err(invalid());
    }
    let records = generation.records(previous)?;
    if previous.segments.is_empty() {
        generation.sync_manifest()?;
        return Ok(previous.clone());
    }
    let next = generation.commit(Manifest::empty(&previous.scope), &records, true)?;
    if next.covered != previous.covered || generation.records(&next)? != records {
        return Err(invalid());
    }
    for segment in previous.files() {
        generation.dir.remove_file(&segment.file).map_err(storage)?;
    }
    sync(&generation.dir)?;
    Ok(next)
}

#[cfg(test)]
#[test]
fn mkdir_retry_syncs_the_existing_childs_parent() {
    let temp = tempfile::tempdir().unwrap();
    let parent = Dir::from_std_file(File::open(temp.path()).unwrap());
    let child = OsStr::new("recovery");
    for _ in 0..2 {
        assert!(
            private_child_with_sync(&parent, child, true, |_| Err(storage(io::Error::other(
                "sync failed"
            ))))
            .is_err()
        );
        assert!(temp.path().join(child).is_dir());
    }
    private_child(&parent, child, true).unwrap();
}
