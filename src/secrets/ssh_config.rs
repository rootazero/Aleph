//! Read-only resolution of the static connection fields in authorized SSH config files.

use std::path::PathBuf;

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct SshConnectionMetadata {
    pub(crate) host_name: Option<String>,
    pub(crate) user: Option<String>,
    pub(crate) port: Option<u16>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub(crate) enum SshConfigError {
    #[error("invalid SSH alias")]
    InvalidAlias,
    #[error("SSH configuration path is outside the authorized sources")]
    UnauthorizedPath,
    #[error("SSH configuration path is not a regular file or safe directory")]
    UnsafePath,
    #[error("SSH configuration source could not be read")]
    SourceUnavailable,
    #[error("SSH configuration source changed during resolution")]
    SourceChanged,
    #[error("invalid SSH configuration")]
    InvalidConfig,
    #[error("SSH configuration requires dynamic resolution")]
    Unresolved,
    #[error("SSH configuration include cycle")]
    IncludeCycle,
    #[error("SSH configuration resolution exceeded its limits")]
    LimitExceeded,
    #[error("secure SSH configuration reads are unsupported on this platform")]
    UnsupportedPlatform,
}

pub(crate) fn valid_alias(alias: &str) -> bool {
    !alias.is_empty()
        && alias.len() <= 255
        && !alias.starts_with(['-', '.'])
        && alias
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
}

/// Resolve sources in caller-supplied precedence order. Paths must be absolute and
/// symlink-free. Relative includes use the explicit source's parent throughout its
/// include tree. Unset fields retain `None`.
pub(crate) fn resolve_ssh_config(
    config_sources: &[PathBuf],
    include_roots: &[PathBuf],
    alias: &str,
) -> Result<SshConnectionMetadata, SshConfigError> {
    if !valid_alias(alias) {
        return Err(SshConfigError::InvalidAlias);
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        unix::resolve(config_sources, include_roots, alias)
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = (config_sources, include_roots);
        Err(SshConfigError::UnsupportedPlatform)
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
mod unix {
    use super::{SshConfigError as Error, SshConnectionMetadata};
    use std::collections::BTreeMap;
    use std::ffi::{CStr, CString, OsStr};
    use std::fs::File;
    use std::io::{self, Read, Seek, SeekFrom};
    use std::mem::MaybeUninit;
    use std::os::fd::{AsRawFd, FromRawFd, IntoRawFd};
    use std::os::unix::ffi::OsStrExt;
    use std::path::{Component, Path, PathBuf};
    use std::ptr::NonNull;

    const MAX_BYTES: usize = 512 * 1024;
    const MAX_LINE_BYTES: usize = 8 * 1024;
    const MAX_SOURCES: usize = 64;
    const MAX_ROOTS: usize = 32;
    const MAX_INCLUDE_DEPTH: usize = 8;
    const MAX_PATHS: usize = 128;
    const MAX_PATH_BYTES: usize = 4096;
    const MAX_PATH_COMPONENTS: usize = 64;
    const MAX_GLOB_ENTRIES: usize = 4096;

    pub(super) fn resolve(
        config_sources: &[PathBuf],
        include_roots: &[PathBuf],
        alias: &str,
    ) -> Result<SshConnectionMetadata, Error> {
        if config_sources.len() > MAX_SOURCES || include_roots.len() > MAX_ROOTS {
            return Err(Error::LimitExceeded);
        }
        let sources = config_sources
            .iter()
            .map(|path| absolute_path(path))
            .collect::<Result<Vec<_>, _>>()?;
        let roots = include_roots
            .iter()
            .map(|path| absolute_path(path))
            .collect::<Result<Vec<_>, _>>()?;
        let mut resolver = Resolver {
            alias,
            roots,
            tree: FileTree::default(),
            metadata: SshConnectionMetadata::default(),
            canonicalization_set: false,
            proxy_set: false,
            active_files: Vec::new(),
            bytes: 0,
            files: 0,
        };
        resolver.pin_sources(&sources)?;
        for source in sources {
            let base = source.parent().ok_or(Error::UnsafePath)?;
            resolver.read_config(&source, base, 0)?;
        }
        resolver.tree.verify()?;
        Ok(resolver.metadata)
    }

    struct Resolver<'a> {
        alias: &'a str,
        roots: Vec<PathBuf>,
        tree: FileTree,
        metadata: SshConnectionMetadata,
        canonicalization_set: bool,
        proxy_set: bool,
        active_files: Vec<Identity>,
        bytes: usize,
        files: usize,
    }

    impl Resolver<'_> {
        fn pin_sources(&mut self, sources: &[PathBuf]) -> Result<(), Error> {
            for root in &self.roots {
                if !self.tree.pin(root, Kind::Directory, false)? {
                    return Err(Error::SourceUnavailable);
                }
            }
            for source in sources {
                if !self.tree.pin(source, Kind::Regular, false)? {
                    return Err(Error::SourceUnavailable);
                }
            }
            Ok(())
        }

        fn read_config(&mut self, path: &Path, base: &Path, depth: usize) -> Result<(), Error> {
            if depth > MAX_INCLUDE_DEPTH || self.files >= MAX_SOURCES {
                return Err(Error::LimitExceeded);
            }
            let entry = self.tree.entries.get(path).ok_or(Error::SourceChanged)?;
            let identity = identity(entry.stamp.as_ref().ok_or(Error::SourceChanged)?);
            if self.active_files.contains(&identity) {
                return Err(Error::IncludeCycle);
            }
            let Some(Observation::Bytes(bytes)) = &entry.observation else {
                return Err(Error::SourceChanged);
            };
            if bytes.len() > MAX_BYTES - self.bytes {
                return Err(Error::LimitExceeded);
            }
            let bytes = bytes.clone();
            let config = std::str::from_utf8(&bytes).map_err(|_| Error::InvalidConfig)?;
            self.bytes += bytes.len();
            self.files += 1;
            self.active_files.push(identity);
            let result = self.parse(config, base, depth);
            self.active_files.pop();
            result
        }

        fn parse(&mut self, config: &str, base: &Path, depth: usize) -> Result<(), Error> {
            let mut active = true;
            for line in config.lines() {
                if line.len() > MAX_LINE_BYTES {
                    return Err(Error::LimitExceeded);
                }
                let Some(Directive {
                    keyword,
                    args,
                    raw_args,
                }) = parse_line(line)?
                else {
                    continue;
                };
                match keyword.as_str() {
                    "host" => active = host_matches(&args, self.alias)?,
                    // Match starts its own block, independent of the preceding Host.
                    "match" => return Err(Error::Unresolved),
                    _ if !active => continue,
                    "hostname" => {
                        let value = one_arg(&args)?;
                        if self.metadata.host_name.is_none() {
                            self.metadata.host_name = Some(static_value(value)?);
                        }
                    }
                    "user" => {
                        let value = one_arg(&args)?;
                        if self.metadata.user.is_none() {
                            self.metadata.user = Some(static_value(value)?);
                        }
                    }
                    "port" => {
                        let port = one_arg(&args)?
                            .parse::<u16>()
                            .ok()
                            .filter(|port| *port != 0)
                            .ok_or(Error::InvalidConfig)?;
                        self.metadata.port.get_or_insert(port);
                    }
                    "include" => {
                        if args.is_empty() {
                            return Err(Error::InvalidConfig);
                        }
                        for arg in args {
                            for path in self.include_paths(base, &arg)? {
                                self.read_config(&path, base, depth + 1)?;
                            }
                        }
                    }
                    "canonicalizehostname" => {
                        let value = one_arg(&args)?;
                        if !self.canonicalization_set {
                            if !value.eq_ignore_ascii_case("no") {
                                return Err(Error::Unresolved);
                            }
                            self.canonicalization_set = true;
                        }
                    }
                    "proxycommand" | "proxyjump" => {
                        if !self.proxy_set {
                            // ProxyCommand stores a command string. Only the literal
                            // sentinel is safe, including with respect to shell quoting.
                            let disabled = if keyword == "proxycommand" {
                                raw_args.trim_start_matches([' ', '\t']) == "none"
                            } else {
                                matches!(one_arg(&args), Ok("none"))
                            };
                            if !disabled {
                                return Err(Error::Unresolved);
                            }
                            self.proxy_set = true;
                        }
                    }
                    "knownhostscommand"
                    | "localcommand"
                    | "remotecommand"
                    | "pkcs11provider"
                    | "securitykeyprovider" => return Err(Error::Unresolved),
                    _ => {}
                }
            }
            Ok(())
        }

        fn include_paths(&mut self, base: &Path, arg: &str) -> Result<Vec<PathBuf>, Error> {
            if arg.is_empty() {
                return Err(Error::InvalidConfig);
            }
            if arg.starts_with('~') || arg.contains(['%', '$', '`']) {
                return Err(Error::Unresolved);
            }
            let path = absolute_path(&base.join(arg))?;
            let (root, suffix) = self
                .roots
                .iter()
                .filter_map(|root| {
                    let suffix = path.strip_prefix(root).ok()?;
                    if has_glob(root.as_os_str()) {
                        return None;
                    }
                    Some((root, suffix))
                })
                .max_by_key(|(root, _)| root.as_os_str().len())
                .ok_or(Error::UnauthorizedPath)?;
            let mut paths = Vec::new();
            self.tree.expand(root, suffix, &mut paths)?;
            paths.sort_unstable();
            Ok(paths)
        }
    }

    fn one_arg(args: &[String]) -> Result<&str, Error> {
        match args {
            [value] if !value.is_empty() => Ok(value),
            _ => Err(Error::InvalidConfig),
        }
    }

    fn static_value(value: &str) -> Result<String, Error> {
        if value.contains(['%', '$', '`']) || value.starts_with('~') {
            return Err(Error::Unresolved);
        }
        if value.chars().any(char::is_control) {
            return Err(Error::InvalidConfig);
        }
        Ok(value.to_owned())
    }

    struct Directive<'a> {
        keyword: String,
        args: Vec<String>,
        raw_args: &'a str,
    }

    fn parse_line(line: &str) -> Result<Option<Directive<'_>>, Error> {
        if line.contains('\0') {
            return Err(Error::InvalidConfig);
        }
        let line = line.trim_start_matches([' ', '\t']);
        if line.is_empty() || line.starts_with('#') {
            return Ok(None);
        }
        let end = line.find([' ', '\t', '=']).unwrap_or(line.len());
        let (keyword, rest) = line.split_at(end);
        if keyword.is_empty() || !keyword.bytes().all(|byte| byte.is_ascii_alphanumeric()) {
            return Err(Error::InvalidConfig);
        }
        let rest = rest.trim_start_matches([' ', '\t']);
        let raw_args = rest.strip_prefix('=').unwrap_or(rest);
        let mut chars = raw_args.chars().peekable();
        let mut args = Vec::new();
        while let Some(first) = chars.next() {
            match first {
                ' ' | '\t' => continue,
                '#' => break,
                _ => {}
            }
            let mut quote = None;
            let mut value = String::new();
            let mut current = Some(first);
            while let Some(ch) = current {
                match ch {
                    '\\' if matches!(chars.peek(), Some('\\' | '\'' | '"' | ' ' | '\t')) => {
                        value.push(chars.next().ok_or(Error::InvalidConfig)?);
                    }
                    '\'' | '"' if quote == Some(ch) => quote = None,
                    '\'' | '"' if quote.is_none() => quote = Some(ch),
                    ' ' | '\t' if quote.is_none() => break,
                    _ => value.push(ch),
                }
                current = chars.next();
            }
            if quote.is_some() {
                return Err(Error::InvalidConfig);
            }
            args.push(value);
        }
        Ok(Some(Directive {
            keyword: keyword.to_ascii_lowercase(),
            args,
            raw_args,
        }))
    }

    fn host_matches(patterns: &[String], alias: &str) -> Result<bool, Error> {
        if patterns.is_empty() {
            return Err(Error::InvalidConfig);
        }
        let mut matched = false;
        for pattern in patterns {
            let (pattern, negated) = match pattern.strip_prefix('!') {
                Some(pattern) => (pattern, true),
                None => (pattern.as_str(), false),
            };
            if pattern.is_empty() {
                return Err(Error::InvalidConfig);
            }
            if host_pattern(pattern.as_bytes(), alias.as_bytes()) {
                if negated {
                    return Ok(false);
                }
                matched = true;
            }
        }
        Ok(matched)
    }

    // OpenSSH Host patterns use `*` and `?`, with `!` handled at the list level.
    fn host_pattern(pattern: &[u8], alias: &[u8]) -> bool {
        let (mut column, mut character) = (0, 0);
        let mut restart = None;
        while character < alias.len() {
            match pattern.get(column) {
                Some(b'*') => {
                    column += 1;
                    restart = Some((column, character));
                }
                Some(byte) if *byte == b'?' || *byte == alias[character] => {
                    column += 1;
                    character += 1;
                }
                _ => {
                    let Some((after_star, previous)) = restart else {
                        return false;
                    };
                    column = after_star;
                    character = previous + 1;
                    restart = Some((column, character));
                }
            }
        }
        pattern[column..].iter().all(|byte| *byte == b'*')
    }

    fn has_glob(component: &OsStr) -> bool {
        component
            .as_bytes()
            .iter()
            .any(|byte| b"*?[\\".contains(byte))
    }

    fn absolute_path(path: &Path) -> Result<PathBuf, Error> {
        if !path.is_absolute() || path.as_os_str().as_bytes().contains(&0) {
            return Err(Error::UnauthorizedPath);
        }
        if path.as_os_str().len() > MAX_PATH_BYTES
            || path.components().count() > MAX_PATH_COMPONENTS
        {
            return Err(Error::LimitExceeded);
        }
        if path
            .components()
            .any(|component| component == Component::ParentDir)
        {
            return Err(Error::UnauthorizedPath);
        }
        Ok(path.components().collect())
    }

    type Identity = (libc::dev_t, libc::ino_t);

    fn identity(stamp: &libc::stat) -> Identity {
        (stamp.st_dev, stamp.st_ino)
    }

    fn unchanged(before: &libc::stat, after: &libc::stat, contents: bool) -> bool {
        identity(before) == identity(after)
            && before.st_mode == after.st_mode
            && (!contents
                || (before.st_size == after.st_size
                    && before.st_mtime == after.st_mtime
                    && before.st_mtime_nsec == after.st_mtime_nsec
                    && before.st_ctime == after.st_ctime
                    && before.st_ctime_nsec == after.st_ctime_nsec))
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Kind {
        Directory,
        Regular,
    }

    impl Kind {
        fn matches(self, stamp: &libc::stat) -> bool {
            let mode = stamp.st_mode & libc::S_IFMT;
            match self {
                Self::Directory => mode == libc::S_IFDIR,
                Self::Regular => mode == libc::S_IFREG,
            }
        }
    }

    fn read_bytes(mut file: &File, limit: usize) -> Result<Vec<u8>, Error> {
        let mut bytes = Vec::new();
        file.take((limit + 1) as u64)
            .read_to_end(&mut bytes)
            .map_err(unavailable)?;
        file.seek(SeekFrom::Start(0)).map_err(unavailable)?;
        if bytes.len() > limit {
            return Err(Error::LimitExceeded);
        }
        Ok(bytes)
    }

    fn read_names(dir: &File, limit: usize) -> Result<Vec<CString>, Error> {
        let mut names = Vec::new();
        let mut directory = DirectoryStream::open(dir).map_err(unavailable)?;
        while let Some(name) = directory.next().map_err(unavailable)? {
            if names.len() == limit {
                return Err(Error::LimitExceeded);
            }
            names.push(name.to_owned());
        }
        names.sort_unstable();
        Ok(names)
    }

    enum Observation {
        Bytes(std::rc::Rc<[u8]>),
        Names(Vec<CString>),
    }

    struct Entry {
        stamp: Option<libc::stat>,
        file: Option<File>,
        observation: Option<Observation>,
    }

    #[derive(Default)]
    struct FileTree {
        entries: BTreeMap<PathBuf, Entry>,
        glob_entries: usize,
        pinned_bytes: usize,
    }

    impl FileTree {
        fn pin(&mut self, path: &Path, kind: Kind, glob: bool) -> Result<bool, Error> {
            if !self.entries.contains_key(path) {
                let (parent, name) = if let Some(parent) = path.parent() {
                    if !self.pin(parent, Kind::Directory, glob)? {
                        return Ok(false);
                    }
                    (self.parent_fd(path)?, path_name(path)?)
                } else {
                    (libc::AT_FDCWD, c"/".to_owned())
                };
                if self.entries.len() >= MAX_PATHS {
                    return Err(Error::LimitExceeded);
                }
                let stamp = stat_at(parent, &name).map_err(unavailable)?;
                self.entries.insert(
                    path.to_owned(),
                    Entry {
                        stamp,
                        file: None,
                        observation: None,
                    },
                );
            }
            let parent = self.parent_fd(path)?;
            let entry = self.entries.get_mut(path).ok_or(Error::SourceChanged)?;
            let Some(stamp) = &entry.stamp else {
                return Ok(false);
            };
            if !kind.matches(stamp) {
                if glob && kind == Kind::Directory && Kind::Regular.matches(stamp) {
                    return Ok(false);
                }
                return Err(Error::UnsafePath);
            }
            if entry.file.is_none() {
                let mut flags =
                    libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK;
                if kind == Kind::Directory {
                    flags |= libc::O_DIRECTORY;
                }
                let file =
                    open_at(parent, &path_name(path)?, flags).map_err(|error| {
                        match error.raw_os_error() {
                            Some(libc::ENOENT | libc::ENOTDIR | libc::ELOOP) => {
                                Error::SourceChanged
                            }
                            _ => Error::SourceUnavailable,
                        }
                    })?;
                let opened = stat_fd(&file).map_err(unavailable)?;
                if !unchanged(stamp, &opened, kind == Kind::Regular) {
                    return Err(Error::SourceChanged);
                }
                if kind == Kind::Regular {
                    let bytes = read_bytes(&file, MAX_BYTES - self.pinned_bytes)?;
                    self.pinned_bytes += bytes.len();
                    entry.observation = Some(Observation::Bytes(bytes.into()));
                }
                entry.file = Some(file);
            }
            Ok(true)
        }

        fn parent_fd(&self, path: &Path) -> Result<libc::c_int, Error> {
            match path.parent() {
                Some(parent) => self
                    .entries
                    .get(parent)
                    .and_then(|entry| entry.file.as_ref())
                    .map(File::as_raw_fd)
                    .ok_or(Error::SourceChanged),
                None => Ok(libc::AT_FDCWD),
            }
        }

        fn verify(&self) -> Result<(), Error> {
            // Recheck only what resolution consumed, bounded by the first observations.
            for entry in self.entries.values() {
                let Some(observation) = &entry.observation else {
                    continue;
                };
                let file = entry.file.as_ref().ok_or(Error::SourceChanged)?;
                let matches = match observation {
                    Observation::Bytes(bytes) => {
                        read_bytes(file, bytes.len()).is_ok_and(|current| current == bytes.as_ref())
                    }
                    Observation::Names(names) => {
                        read_names(file, names.len()).is_ok_and(|current| current == *names)
                    }
                };
                if !matches {
                    return Err(Error::SourceChanged);
                }
            }
            // Check each binding through its pinned parent, including absent includes.
            for (path, entry) in &self.entries {
                let live = stat_at(self.parent_fd(path)?, &path_name(path)?)
                    .map_err(|_| Error::SourceChanged)?;
                match (entry.stamp.as_ref(), live.as_ref()) {
                    (None, None) => {}
                    (Some(before), Some(after)) => {
                        if !unchanged(before, after, entry.observation.is_some()) {
                            return Err(Error::SourceChanged);
                        }
                    }
                    _ => return Err(Error::SourceChanged),
                }
            }
            Ok(())
        }

        fn expand(
            &mut self,
            root: &Path,
            suffix: &Path,
            paths: &mut Vec<PathBuf>,
        ) -> Result<(), Error> {
            let mut suffix_components = suffix.components();
            let Some(Component::Normal(component)) = suffix_components.next() else {
                if self.pin(root, Kind::Regular, true)? {
                    paths.push(root.to_owned());
                }
                return Ok(());
            };
            if !has_glob(component) {
                return self.expand(&root.join(component), suffix_components.as_path(), paths);
            }
            if !self.pin(root, Kind::Directory, true)? {
                return Ok(());
            }
            let pattern = CString::new(component.as_bytes()).map_err(|_| Error::InvalidConfig)?;
            let entry = self.entries.get_mut(root).ok_or(Error::SourceChanged)?;
            let dir = entry.file.as_ref().ok_or(Error::SourceChanged)?;
            if entry.observation.is_none() {
                entry.stamp = Some(stat_fd(dir).map_err(unavailable)?);
            }
            let names = read_names(dir, MAX_GLOB_ENTRIES - self.glob_entries)?;
            self.glob_entries += names.len();
            match &entry.observation {
                None => entry.observation = Some(Observation::Names(names.clone())),
                Some(Observation::Names(previous)) if previous == &names => {}
                _ => return Err(Error::SourceChanged),
            }
            for name in names {
                let name = name.as_c_str();
                if name == c"." || name == c".." {
                    continue;
                }
                // SAFETY: Both arguments are valid C strings for this call.
                match unsafe { libc::fnmatch(pattern.as_ptr(), name.as_ptr(), libc::FNM_PERIOD) } {
                    0 => {}
                    libc::FNM_NOMATCH => continue,
                    _ => return Err(Error::InvalidConfig),
                }
                let child = root.join(OsStr::from_bytes(name.to_bytes()));
                if child.as_os_str().len() > MAX_PATH_BYTES {
                    return Err(Error::LimitExceeded);
                }
                self.expand(&child, suffix_components.as_path(), paths)?;
            }
            Ok(())
        }
    }

    fn path_name(path: &Path) -> Result<CString, Error> {
        match path.file_name() {
            Some(name) => CString::new(name.as_bytes()).map_err(|_| Error::UnauthorizedPath),
            None if path == Path::new("/") => Ok(c"/".to_owned()),
            None => Err(Error::UnauthorizedPath),
        }
    }

    fn open_at(parent: libc::c_int, name: &CStr, flags: libc::c_int) -> io::Result<File> {
        // SAFETY: `name` is NUL-terminated. The flags do not allow creation.
        let fd = unsafe { libc::openat(parent, name.as_ptr(), flags) };
        if fd == -1 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: openat returned a new descriptor, which File owns from here.
        Ok(unsafe { File::from_raw_fd(fd) })
    }

    fn stat_at(parent: libc::c_int, name: &CStr) -> io::Result<Option<libc::stat>> {
        let mut stamp = MaybeUninit::uninit();
        // SAFETY: `name` is NUL-terminated and the output points to writable storage.
        let status = unsafe {
            libc::fstatat(
                parent,
                name.as_ptr(),
                stamp.as_mut_ptr(),
                libc::AT_SYMLINK_NOFOLLOW,
            )
        };
        if status == 0 {
            // SAFETY: A successful fstatat initialized the output.
            return Ok(Some(unsafe { stamp.assume_init() }));
        }
        let error = io::Error::last_os_error();
        if error.raw_os_error() == Some(libc::ENOENT) {
            Ok(None)
        } else {
            Err(error)
        }
    }

    fn stat_fd(file: &File) -> io::Result<libc::stat> {
        let mut stamp = MaybeUninit::uninit();
        // SAFETY: The file is live and the output points to writable storage.
        if unsafe { libc::fstat(file.as_raw_fd(), stamp.as_mut_ptr()) } != 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: A successful fstat initialized the output.
        Ok(unsafe { stamp.assume_init() })
    }

    struct DirectoryStream(NonNull<libc::DIR>);

    impl DirectoryStream {
        fn open(dir: &File) -> io::Result<Self> {
            let file = open_at(
                dir.as_raw_fd(),
                c".",
                libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC,
            )?;
            // SAFETY: The descriptor is a live directory with an independent read offset.
            let stream = unsafe { libc::fdopendir(file.as_raw_fd()) };
            let stream = NonNull::new(stream).ok_or_else(io::Error::last_os_error)?;
            let _ = file.into_raw_fd();
            Ok(Self(stream))
        }

        fn next(&mut self) -> io::Result<Option<&CStr>> {
            // SAFETY: errno is thread-local. The stream is live and the returned name
            // is NUL-terminated and borrowed until the next call on this stream.
            unsafe {
                #[cfg(target_os = "linux")]
                let errno = libc::__errno_location();
                #[cfg(target_os = "macos")]
                let errno = libc::__error();
                *errno = 0;
                let entry = libc::readdir(self.0.as_ptr());
                if entry.is_null() {
                    return match *errno {
                        0 => Ok(None),
                        error => Err(io::Error::from_raw_os_error(error)),
                    };
                }
                Ok(Some(CStr::from_ptr((*entry).d_name.as_ptr())))
            }
        }
    }

    impl Drop for DirectoryStream {
        fn drop(&mut self) {
            // SAFETY: The stream owns its descriptor and is closed exactly once.
            unsafe { libc::closedir(self.0.as_ptr()) };
        }
    }

    fn unavailable(_: io::Error) -> Error {
        Error::SourceUnavailable
    }

    #[cfg(test)]
    mod tests {
        use super::super::resolve_ssh_config;
        use super::*;
        use std::fs;
        use std::os::unix::fs::symlink;

        struct Fixture {
            _temp: tempfile::TempDir,
            root: PathBuf,
        }

        impl Fixture {
            fn new() -> Self {
                let temp = tempfile::tempdir().unwrap();
                let root = temp.path().canonicalize().unwrap();
                Self { _temp: temp, root }
            }

            fn write(&self, path: &str, contents: impl AsRef<[u8]>) -> PathBuf {
                let path = self.root.join(path);
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                fs::write(&path, contents).unwrap();
                path
            }

            fn query(&self, config: &str, alias: &str) -> Result<SshConnectionMetadata, Error> {
                let source = self.write("config", config);
                resolve_ssh_config(&[source], std::slice::from_ref(&self.root), alias)
            }
        }

        #[test]
        fn guided_ssh_static_lookup_does_not_connect() {
            let listener = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
            listener.set_nonblocking(true).unwrap();
            let port = listener.local_addr().unwrap().port();
            let config = format!("Host fixture\nHostName 127.0.0.1\nUser fixture\nPort {port}\n");
            let metadata = Fixture::new().query(&config, "fixture").unwrap();
            assert_eq!(metadata.port, Some(port));
            assert_eq!(
                listener.accept().unwrap_err().kind(),
                std::io::ErrorKind::WouldBlock
            );
        }

        #[test]
        fn first_obtained_fields_across_matching_blocks_and_sources() {
            let fixture = Fixture::new();
            let user = fixture.write(
                "user/ssh.conf",
                "uSeR=global-user # comment\n\
                 Host svc-* !svc-excluded\n\
                     HostName = \"compute.example\"\n\
                 Host svc-?\n\
                     HostName %h\n\
                     User=lower-priority\n\
                 Host *\n\
                     IdentityFile /synthetic/do-not-read\n",
            );
            let system = fixture.write("system/ssh.conf", "Port 2202\nHost svc-*\nUser fallback\n");
            assert_eq!(
                resolve_ssh_config(&[user.clone(), system], &[], "svc-a").unwrap(),
                SshConnectionMetadata {
                    host_name: Some("compute.example".to_owned()),
                    user: Some("global-user".to_owned()),
                    port: Some(2202),
                },
            );
            assert_eq!(
                resolve_ssh_config(&[user], &[], "svc-excluded").unwrap(),
                SshConnectionMetadata {
                    user: Some("global-user".to_owned()),
                    ..SshConnectionMetadata::default()
                },
            );
            assert_eq!(
                fixture
                    .query("Host !other\nPort 123\nHost other\nUser there\n", "svc")
                    .unwrap(),
                SshConnectionMetadata::default(),
            );
        }

        #[test]
        fn includes_expand_in_lexical_order_and_keep_the_source_base_and_host_scope() {
            let fixture = Fixture::new();
            fixture.write("parts/b.conf", "Port 2200\n");
            fixture.write(
                "parts/a.conf",
                "Include \"detail a.conf\"\nHost other\nUser other\n",
            );
            fixture.write("detail a.conf", "Port 2222\n");
            fixture.write("parts/.hidden.conf", "Match exec hidden-marker\n");
            fixture.write("never", "Match exec inactive-marker\n");
            assert_eq!(
                fixture
                    .query(
                        "Host other\nInclude never ../escape\nHost svc\n\
                     Include absent.conf parts/[ab].conf parts/*.conf\nUser inline\n",
                        "svc",
                    )
                    .unwrap(),
                SshConnectionMetadata {
                    user: Some("inline".to_owned()),
                    port: Some(2222),
                    ..SshConnectionMetadata::default()
                },
            );
        }

        #[test]
        fn only_explicit_sources_and_include_roots_are_visible() {
            let fixture = Fixture::new();
            let extra = fixture.write("allowed/extra", "HostName fixture.example\n");
            let _outside = fixture.write("outside/payload", "Match exec outside-marker\n");
            let source = fixture.write("selected/config", format!("Include {}\n", extra.display()));
            let root = fixture.root.join("allowed");
            assert_eq!(
                resolve_ssh_config(
                    std::slice::from_ref(&source),
                    std::slice::from_ref(&root),
                    "svc"
                )
                .unwrap()
                .host_name
                .as_deref(),
                Some("fixture.example"),
            );
            assert_eq!(
                resolve_ssh_config(&[source], &[], "svc"),
                Err(Error::UnauthorizedPath),
            );
            let source = fixture.write("allowed/config", "Include ../outside/payload\n");
            assert_eq!(
                resolve_ssh_config(std::slice::from_ref(&source), &[root], "svc"),
                Err(Error::UnauthorizedPath)
            );
            assert_eq!(
                resolve_ssh_config(&[PathBuf::from("config")], &[], "svc"),
                Err(Error::UnauthorizedPath)
            );
            assert_eq!(
                resolve_ssh_config(&[fixture.root.join("absent")], &[], "svc"),
                Err(Error::SourceUnavailable)
            );
            assert_eq!(
                resolve_ssh_config(&[source], &[], "../../evil"),
                Err(Error::InvalidAlias)
            );
        }

        #[test]
        fn aliases_and_dynamic_rules_are_checked_without_expansion() {
            let fixture = Fixture::new();
            for alias in [
                "",
                ".",
                "-oProxyCommand=marker",
                "user@svc",
                "ssh://svc",
                "svc/other",
                "foo*",
                "svc\n",
                "测试",
                &"a".repeat(256),
            ] {
                assert_eq!(
                    resolve_ssh_config(&[fixture.root.join("absent")], &[], alias),
                    Err(Error::InvalidAlias)
                );
            }
            for config in [
                "ProxyCommand marker-command %h\n",
                "ProxyCommand NONE\n",
                "ProxyCommand \"none\"\n",
                "ProxyJump jump.example\n",
                "ProxyJump NONE\n",
                "CanonicalizeHostname always\n",
                "Host unrelated\nMatch exec marker-command\n",
                "Match host svc\n",
                "KnownHostsCommand marker-command\n",
                "LocalCommand marker-command\n",
                "RemoteCommand marker-command\n",
                "HostName %h.example\n",
                "Include ${SSH_FIXTURE}/other\n",
                "Include ~/other\n",
            ] {
                let result = fixture.query(config, "svc");
                assert_eq!(result, Err(Error::Unresolved), "{config}");
                assert!(!result.unwrap_err().to_string().contains("marker"));
            }
            assert_eq!(
                fixture
                    .query(
                        "ProxyJump none\nCanonicalizeHostname no\nHost svc\n\
                    ProxyCommand marker-command\nCanonicalizeHostname yes\nPort 22\n\
                    Host other\nProxyJump unreachable\n",
                        "svc"
                    )
                    .unwrap()
                    .port,
                Some(22),
            );
            for config in [
                "Port 0\n",
                "Port 65536\n",
                "User one two\n",
                "Include\n",
                "Host\n",
                "HostName \"unterminated\n",
            ] {
                assert_eq!(fixture.query(config, "svc"), Err(Error::InvalidConfig));
            }
        }

        #[test]
        fn symlinks_and_special_files_are_refused_at_every_path_level() {
            let fixture = Fixture::new();
            let outside = Fixture::new();
            let payload = outside.write("payload", "HostName outside.example\n");
            let link = fixture.root.join("leaf.conf");
            symlink(&payload, &link).unwrap();
            assert_eq!(
                resolve_ssh_config(&[link], &[], "svc"),
                Err(Error::UnsafePath)
            );
            assert_eq!(
                fixture.query("Include *.conf\n", "svc"),
                Err(Error::UnsafePath)
            );
            let parent = fixture.root.join("indirect");
            symlink(&outside.root, &parent).unwrap();
            assert_eq!(
                resolve_ssh_config(&[parent.join("payload")], &[], "svc"),
                Err(Error::UnsafePath)
            );
            assert_eq!(
                fixture.query("Include indirect/payload\n", "svc"),
                Err(Error::UnsafePath)
            );
            assert_eq!(
                resolve_ssh_config(&[], &[parent], "svc"),
                Err(Error::UnsafePath)
            );
            let fifo = path_name(&fixture.root.join("fifo")).unwrap();
            let dir = File::open(&fixture.root).unwrap();
            // SAFETY: The directory and the NUL-terminated name are live test fixtures.
            assert_eq!(
                unsafe { libc::mkfifoat(dir.as_raw_fd(), fifo.as_ptr(), 0o600) },
                0
            );
            assert_eq!(
                fixture.query("Include fifo\n", "svc"),
                Err(Error::UnsafePath)
            );
        }

        #[test]
        fn replacement_and_in_place_modification_invalidate_pinned_files() {
            let fixture = Fixture::new();
            let source = fixture.write("nested/config", "User fixture-original\n");
            let mut tree = FileTree::default();
            assert!(tree.pin(&source, Kind::Regular, false).unwrap());
            assert!(tree.verify().is_ok());
            fixture.write("nested/config", "User fixture-modified\n");
            assert_eq!(tree.verify(), Err(Error::SourceChanged));

            let mut tree = FileTree::default();
            assert!(tree.pin(&source, Kind::Regular, false).unwrap());
            fs::rename(&source, fixture.root.join("original")).unwrap();
            fixture.write("nested/config", "User fixture-replacement\n");
            assert_eq!(tree.verify(), Err(Error::SourceChanged));
        }

        #[test]
        fn replacement_of_an_authorized_parent_cannot_redirect_a_pinned_lookup() {
            let fixture = Fixture::new();
            let source = fixture.write("allowed/nested/config", "User fixture-approved\n");
            let mut tree = FileTree::default();
            assert!(tree
                .pin(source.parent().unwrap(), Kind::Directory, false)
                .unwrap());
            fs::rename(fixture.root.join("allowed"), fixture.root.join("moved")).unwrap();
            fixture.write("allowed/nested/config", "User fixture-replacement\n");
            assert!(tree.pin(&source, Kind::Regular, false).unwrap());
            let mut read = String::new();
            tree.entries[&source]
                .file
                .as_ref()
                .unwrap()
                .read_to_string(&mut read)
                .unwrap();
            assert_eq!(read, "User fixture-approved\n");
            assert_eq!(tree.verify(), Err(Error::SourceChanged));
        }

        #[test]
        fn pinned_files_reject_different_bytes_when_metadata_matches() {
            let fixture = Fixture::new();
            let source = fixture.write("config", "User fixture-one\n");
            let mut tree = FileTree::default();
            assert!(tree.pin(&source, Kind::Regular, false).unwrap());
            assert!(tree.verify().is_ok());

            fixture.write("config", "User fixture-two\n");
            let entry = tree.entries.get_mut(&source).unwrap();
            // Model a filesystem that reports the same metadata for both writes.
            entry.stamp = Some(stat_fd(entry.file.as_ref().unwrap()).unwrap());
            assert_eq!(tree.verify(), Err(Error::SourceChanged));
        }

        #[test]
        fn equal_stat_does_not_hide_changed_config_bytes() {
            let fixture = Fixture::new();
            let source = fixture.write("config", "Port 1234\n");
            let mut resolver = Resolver {
                alias: "svc",
                roots: vec![fixture.root.clone()],
                tree: FileTree::default(),
                metadata: SshConnectionMetadata::default(),
                canonicalization_set: false,
                proxy_set: false,
                active_files: Vec::new(),
                bytes: 0,
                files: 0,
            };
            resolver.pin_sources(std::slice::from_ref(&source)).unwrap();
            resolver.read_config(&source, &fixture.root, 0).unwrap();
            resolver.tree.verify().unwrap();
            fixture.write("config", "Port 5678\n");
            // Simulate a filesystem reporting identical metadata for both reads.
            let entry = resolver.tree.entries.get_mut(&source).unwrap();
            entry.stamp = Some(stat_fd(entry.file.as_ref().unwrap()).unwrap());
            assert_eq!(resolver.tree.verify(), Err(Error::SourceChanged));
        }

        #[test]
        fn equal_stat_does_not_hide_changed_glob_names() {
            let fixture = Fixture::new();
            fixture.write("parts/first.tmp", "");
            let mut tree = FileTree::default();
            let mut paths = Vec::new();
            tree.expand(&fixture.root, Path::new("parts/*.conf"), &mut paths)
                .unwrap();
            assert!(paths.is_empty());
            tree.verify().unwrap();
            let parts = fixture.root.join("parts");
            fs::rename(parts.join("first.tmp"), parts.join("first.conf")).unwrap();
            let entry = tree.entries.get_mut(&parts).unwrap();
            entry.stamp = Some(stat_fd(entry.file.as_ref().unwrap()).unwrap());
            assert_eq!(tree.verify(), Err(Error::SourceChanged));
        }

        #[test]
        fn glob_and_missing_path_changes_invalidate_the_snapshot() {
            let fixture = Fixture::new();
            fixture.write("parts/existing.conf", "Port 2345\n");
            let mut tree = FileTree::default();
            let mut paths = Vec::new();
            tree.expand(&fixture.root, Path::new("parts/*.conf"), &mut paths)
                .unwrap();
            assert_eq!(paths, [fixture.root.join("parts/existing.conf")]);
            fixture.write("parts/created.conf", "Port 1234\n");
            assert_eq!(tree.verify(), Err(Error::SourceChanged));

            let mut tree = FileTree::default();
            assert!(!tree
                .pin(&fixture.root.join("absent/part"), Kind::Regular, false)
                .unwrap());
            fixture.write("absent/part", "Port 1234\n");
            assert_eq!(tree.verify(), Err(Error::SourceChanged));
        }

        #[test]
        fn cycles_use_file_identity_and_repeated_includes_can_complete() {
            let fixture = Fixture::new();
            fixture.write("part", "User repeated\n");
            assert_eq!(
                fixture
                    .query("Include part part\n", "svc")
                    .unwrap()
                    .user
                    .as_deref(),
                Some("repeated")
            );
            let config = fixture.write("config", "Include via-hard-link\n");
            fs::hard_link(config, fixture.root.join("via-hard-link")).unwrap();
            assert_eq!(
                fixture.query("Include via-hard-link\n", "svc"),
                Err(Error::IncludeCycle)
            );
            fixture.write("part", "Include config\n");
            assert_eq!(
                fixture.query("Include part\n", "svc"),
                Err(Error::IncludeCycle)
            );
        }

        #[test]
        fn resolution_bounds_bytes_depth_visits_and_directory_entries() {
            let fixture = Fixture::new();
            fixture.write("part", format!("#{}\n", "x".repeat(1022)).repeat(257));
            assert_eq!(
                fixture.query("Include part part\n", "svc"),
                Err(Error::LimitExceeded)
            );
            assert_eq!(
                fixture.query(&format!("#{}", "x".repeat(MAX_LINE_BYTES)), "svc"),
                Err(Error::LimitExceeded)
            );
            for level in 0..=MAX_INCLUDE_DEPTH {
                fixture.write(
                    &format!("depth-{level}"),
                    format!("Include depth-{}\n", level + 1),
                );
            }
            assert_eq!(
                fixture.query("Include depth-0\n", "svc"),
                Err(Error::LimitExceeded)
            );
            fixture.write("empty", "");
            assert_eq!(
                fixture.query(
                    &format!("Include {}\n", "empty ".repeat(MAX_SOURCES)),
                    "svc"
                ),
                Err(Error::LimitExceeded)
            );
            fixture.write("parts/empty", "");
            assert_eq!(
                fixture.query(
                    &"Include parts/missing*\n".repeat(MAX_GLOB_ENTRIES / 3 + 1),
                    "svc"
                ),
                Err(Error::LimitExceeded)
            );
        }
    }
}

#[cfg(all(test, not(any(target_os = "linux", target_os = "macos"))))]
#[test]
fn unsupported_platform_fails_closed() {
    assert_eq!(
        resolve_ssh_config(&[PathBuf::from("fixture.conf")], &[], "fixture"),
        Err(SshConfigError::UnsupportedPlatform),
    );
}
