use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

pub type ProgressHandler = Arc<dyn Fn(String) + Send + Sync>;

thread_local! {
    static UPDATE_DEADLINE: Cell<Option<Instant>> = const { Cell::new(None) };
    static PROGRESS_HANDLER: RefCell<Option<ProgressHandler>> = const { RefCell::new(None) };
    static PROGRESS_VERBOSE: Cell<bool> = const { Cell::new(false) };
}

struct ProgressRestore {
    handler: Option<ProgressHandler>,
    verbose: bool,
}

impl Drop for ProgressRestore {
    fn drop(&mut self) {
        let handler = self.handler.take();
        PROGRESS_HANDLER.with(|slot| *slot.borrow_mut() = handler);
        PROGRESS_VERBOSE.with(|slot| slot.set(self.verbose));
    }
}

/// Install a per-thread progress handler for the duration of `operation`.
/// Git command output is only reported when `verbose` is true.
pub fn with_progress<T>(
    handler: Option<ProgressHandler>,
    verbose: bool,
    operation: impl FnOnce() -> T,
) -> T {
    let previous = ProgressRestore {
        handler: PROGRESS_HANDLER.with(|slot| std::mem::replace(&mut *slot.borrow_mut(), handler)),
        verbose: PROGRESS_VERBOSE.with(|slot| slot.replace(verbose)),
    };
    let _restore = previous;
    operation()
}

pub fn progress_message(message: impl AsRef<str>) {
    let message = message.as_ref();
    PROGRESS_HANDLER.with(|slot| {
        if let Some(handler) = slot.borrow().as_ref() {
            let mut text = String::with_capacity(message.len() + 1);
            text.push_str(message);
            if !text.ends_with('\n') {
                text.push('\n');
            }
            handler(text);
        }
    });
}

fn progress_verbose() -> bool {
    PROGRESS_VERBOSE.with(Cell::get)
}

fn short_revision(revision: &str) -> &str {
    &revision[..revision.len().min(7)]
}

/// Bound Git subprocesses in one sweep and reject a candidate that finishes late.
pub fn with_update_deadline<T>(
    duration: Duration,
    operation: impl FnOnce() -> Result<T, String>,
) -> Result<T, String> {
    struct Reset(Option<Instant>);
    impl Drop for Reset {
        fn drop(&mut self) {
            UPDATE_DEADLINE.with(|current| current.set(self.0));
        }
    }
    let deadline = Instant::now() + duration;
    let previous = UPDATE_DEADLINE.with(|current| current.replace(Some(deadline)));
    let _reset = Reset(previous);
    if Instant::now() >= deadline {
        return Err("plugin update sweep deadline exceeded".into());
    }
    let result = operation()?;
    if Instant::now() >= deadline {
        return Err("plugin update sweep deadline exceeded; candidate was not published".into());
    }
    Ok(result)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Mode {
    ReadOnly,
    Install,
    #[cfg(test)]
    Update,
}

pub struct Prepared {
    pub paths: Vec<PathBuf>,
    sources: Vec<String>,
    proposed_lock: LockFile,
    original_lock: LockFile,
    lock_path: PathBuf,
    config_path: PathBuf,
    config_snapshot: Option<Vec<u8>>,
    defaults_snapshot: Option<Vec<u8>>,
    lock_snapshot: Option<Vec<u8>>,
    _writer_lock: Option<StateLock>,
    writable: bool,
    proposed_config: Option<Vec<u8>>,
    config_only_update: bool,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
struct LockFile {
    version: u32,
    #[serde(default)]
    packages: BTreeMap<String, LockedPackage>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
struct LockedPackage {
    revision: String,
}

#[derive(Debug)]
enum Source<'a> {
    Local(&'a str),
    Git {
        declaration: &'a str,
        /// Canonical repository key used for checkout paths and lockfile pins.
        /// Plugin subdirectories share this key so one checkout and pin serves
        /// every selected plugin from the repository.
        repo_key: Cow<'a, str>,
        /// Repository-root source in the notation the user supplied, used
        /// when a CLI install turns a monorepo subpath into a collection.
        root_source: Cow<'a, str>,
        owner: &'a str,
        repo: &'a str,
        subdir: Vec<&'a str>,
    },
}

fn github_parts<'a>(
    value: &str,
    owner: &'a str,
    repo_suffix: &'a str,
) -> Result<(&'a str, &'a str), String> {
    if !safe_component(owner) {
        return Err(format!("invalid Git package source: {value}"));
    }
    let repo = repo_suffix.strip_suffix(".git").unwrap_or(repo_suffix);
    if !safe_component(repo) {
        return Err(format!("invalid Git package source: {value}"));
    }
    Ok((owner, repo))
}

fn plugin_subdir<'a>(value: &str, parts: &[&'a str]) -> Result<Vec<&'a str>, String> {
    if parts.iter().any(|part| !safe_component(part)) {
        return Err(format!("invalid Git package source: {value}"));
    }
    Ok(parts.to_vec())
}

fn source(value: &str) -> Result<Source<'_>, String> {
    if let Some(rest) = value.strip_prefix("github:") {
        let parts: Vec<_> = rest.split('/').collect();
        if parts.len() < 2 {
            return Err(format!("invalid Git package source: {value}"));
        }
        let (owner, repo) = github_parts(value, parts[0], parts[1])?;
        let subdir = plugin_subdir(value, &parts[2..])?;
        return Ok(Source::Git {
            declaration: value,
            repo_key: Cow::Owned(format!("git:github.com/{owner}/{repo}")),
            root_source: Cow::Owned(format!("github:{owner}/{repo}")),
            owner,
            repo,
            subdir,
        });
    }
    let Some(rest) = value.strip_prefix("git:") else {
        return Ok(Source::Local(value));
    };
    let parts: Vec<_> = rest.split('/').collect();
    if parts.len() < 3 || parts[0] != "github.com" {
        return Err(format!("invalid Git package source: {value}"));
    }
    let (owner, repo) = github_parts(value, parts[1], parts[2])?;
    let subdir = plugin_subdir(value, &parts[3..])?;
    Ok(Source::Git {
        declaration: value,
        repo_key: Cow::Owned(format!("git:github.com/{owner}/{repo}")),
        root_source: Cow::Owned(format!("git:github.com/{owner}/{repo}")),
        owner,
        repo,
        subdir,
    })
}

fn locked_key(lock: &LockFile, canonical: &str) -> Result<Option<String>, String> {
    let legacy = format!("{canonical}.git");
    match (lock.packages.get(canonical), lock.packages.get(&legacy)) {
        (Some(a), Some(b)) if a.revision != b.revision => Err(format!(
            "conflicting lock pins for {canonical} and {legacy}"
        )),
        (Some(_), _) => Ok(Some(canonical.to_owned())),
        (None, Some(_)) => Ok(Some(legacy)),
        _ => Ok(None),
    }
}

pub enum InstallSource {
    Single(String),
    Collection { source: String, plugin_id: String },
}

/// Convert an explicit `plugin install SOURCE` into the config entry form.
/// A single-component Git subpath like `<repo>/<id>` becomes a collection
/// selection (`{ source = "<repo>", plugins = ["<id>"] }`); deeper subpaths
/// and repository roots stay single package declarations.
pub fn classify_install_source(value: &str) -> Result<InstallSource, String> {
    match source(value)? {
        Source::Local(_) => Ok(InstallSource::Single(value.to_string())),
        Source::Git {
            root_source,
            subdir,
            ..
        } => {
            if subdir.len() == 1 {
                Ok(InstallSource::Collection {
                    source: root_source.into_owned(),
                    plugin_id: subdir[0].to_string(),
                })
            } else {
                Ok(InstallSource::Single(value.to_string()))
            }
        }
    }
}

/// Canonical repository key for a configured source, if it is a Git source.
pub fn repo_key_of_source(value: &str) -> Result<Option<String>, String> {
    match source(value)? {
        Source::Local(_) => Ok(None),
        Source::Git { repo_key, .. } => Ok(Some(repo_key.into_owned())),
    }
}

/// Return whether a package declaration uses either supported Git notation.
/// Malformed Git declarations are still routed through preparation so their
/// syntax error is reported instead of treating them as local paths.
pub fn is_git_declaration(value: &str) -> bool {
    value.starts_with("git:") || value.starts_with("github:")
}

fn safe_component(value: &str) -> bool {
    !value.is_empty()
        && value != "."
        && value != ".."
        && !value.starts_with('-')
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b'.')
}

fn paths_for_config(config_path: &Path) -> Result<(PathBuf, PathBuf, PathBuf), String> {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let parent = config_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
        .canonicalize()
        .map_err(|e| format!("resolve config parent: {e}"))?;
    let metadata = fs::metadata(&parent).map_err(|e| format!("inspect config parent: {e}"))?;
    let mode = metadata.permissions().mode();
    let owned = metadata.uid() == unsafe { libc::geteuid() };
    if !metadata.is_dir() || !owned || mode & 0o022 != 0 {
        return Err(format!(
            "refusing unsafe config directory {}",
            parent.display()
        ));
    }
    let name = config_path
        .file_name()
        .ok_or_else(|| "config path has no file name".to_string())?
        .to_string_lossy();
    Ok((
        parent.join(format!(".{name}.barman.lock")),
        parent.join(format!(".{name}.barman-packages")),
        parent.join(format!(".{name}.barman.writer.lock")),
    ))
}

fn read_optional(path: &Path) -> Result<Option<Vec<u8>>, String> {
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    let mut file = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(path)
    {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("open {}: {error}", path.display())),
    };
    let metadata = file
        .metadata()
        .map_err(|e| format!("inspect {}: {e}", path.display()))?;
    if !metadata.is_file() || metadata.uid() != unsafe { libc::geteuid() } {
        return Err(format!(
            "refusing unsafe package lockfile {}",
            path.display()
        ));
    }
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)
        .map_err(|e| format!("read {}: {e}", path.display()))?;
    Ok(Some(bytes))
}

fn ensure_private_directory(path: &Path) -> Result<(), String> {
    use std::os::unix::fs::DirBuilderExt;
    match fs::DirBuilder::new().mode(0o700).create(path) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(error) => {
            return Err(format!(
                "create private directory {}: {error}",
                path.display()
            ))
        }
    }
    verify_private_directory(path)
}

fn verify_private_directory(path: &Path) -> Result<(), String> {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let metadata =
        fs::symlink_metadata(path).map_err(|e| format!("inspect {}: {e}", path.display()))?;
    if !metadata.file_type().is_dir()
        || metadata.uid() != unsafe { libc::geteuid() }
        || metadata.permissions().mode() & 0o077 != 0
    {
        return Err(format!(
            "refusing unsafe package directory {}",
            path.display()
        ));
    }
    Ok(())
}

fn git<I, S>(args: I, rewrite: Option<(&str, &Path)>) -> Result<std::process::Output, String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    let args: Vec<_> = args
        .into_iter()
        .map(|value| value.as_ref().to_os_string())
        .collect();
    let command_text = args
        .iter()
        .map(|value| value.to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join(" ");
    let mut command = Command::new("git");
    for (key, _) in std::env::vars_os() {
        if key.to_string_lossy().starts_with("GIT_") {
            command.env_remove(key);
        }
    }
    command
        .args(&args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null");
    #[cfg(test)]
    let test_rewrite = TEST_REWRITE.with(|value| value.borrow().clone());
    #[cfg(test)]
    let rewrite = rewrite.or_else(|| {
        test_rewrite
            .as_ref()
            .map(|(url, path)| (url.as_str(), path.as_path()))
    });
    if let Some((url, local)) = rewrite {
        let prefix = format!("file://{}", local.display());
        command
            .env("GIT_CONFIG_COUNT", "1")
            .env("GIT_CONFIG_KEY_0", format!("url.{prefix}.insteadOf"))
            .env("GIT_CONFIG_VALUE_0", url);
    }
    let deadline = UPDATE_DEADLINE.with(|current| current.get());
    let timeout = match deadline {
        Some(deadline) => deadline
            .checked_duration_since(Instant::now())
            .filter(|remaining| !remaining.is_zero())
            .ok_or("plugin update sweep deadline exceeded")?
            .min(Duration::from_secs(15)),
        None => Duration::from_secs(15),
    };
    let output = run_bounded(&mut command, timeout)?;
    if progress_verbose() {
        let mut report = format!("$ git {command_text}");
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        if !stdout.trim().is_empty() {
            report.push('\n');
            report.push_str(stdout.trim_end());
        }
        if !stderr.trim().is_empty() {
            report.push('\n');
            report.push_str(stderr.trim_end());
        }
        if !output.status.success() {
            report.push_str(&format!("\n[{}]", output.status));
        }
        progress_message(report);
    }
    Ok(output)
}

const MAX_GIT_OUTPUT: usize = 64 * 1024;

fn run_bounded(command: &mut Command, timeout: Duration) -> Result<Output, String> {
    use std::os::fd::AsRawFd;
    use std::os::unix::process::CommandExt;

    command
        .process_group(0)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command.spawn().map_err(|e| format!("start git: {e}"))?;
    let mut stdout = child.stdout.take().ok_or("git stdout unavailable")?;
    let mut stderr = child.stderr.take().ok_or("git stderr unavailable")?;
    let terminate = |child: &mut std::process::Child| {
        // The child has its own process group, so helpers are terminated too.
        unsafe {
            libc::kill(-(child.id() as i32), libc::SIGKILL);
        }
        let _ = child.kill();
    };
    for fd in [stdout.as_raw_fd(), stderr.as_raw_fd()] {
        let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
        if flags < 0 || unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0 {
            terminate(&mut child);
            let _ = child.wait();
            return Err(format!(
                "configure git output: {}",
                std::io::Error::last_os_error()
            ));
        }
    }
    let started = Instant::now();
    let mut out = Vec::new();
    let mut err = Vec::new();
    loop {
        if let Err(error) = drain_git_output(&mut stdout, &mut out)
            .and_then(|_| drain_git_output(&mut stderr, &mut err))
        {
            terminate(&mut child);
            let _ = child.wait();
            return Err(error);
        }
        match child.try_wait() {
            Ok(Some(status)) => {
                drain_git_output(&mut stdout, &mut out)?;
                drain_git_output(&mut stderr, &mut err)?;
                return Ok(Output {
                    status,
                    stdout: out,
                    stderr: err,
                });
            }
            Ok(None) => {}
            Err(error) => {
                terminate(&mut child);
                let _ = child.wait();
                return Err(format!("wait for git: {error}"));
            }
        }
        if started.elapsed() >= timeout {
            terminate(&mut child);
            let _ = child.wait();
            return Err(format!(
                "git command exceeded {} second deadline",
                timeout.as_secs()
            ));
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn drain_git_output(reader: &mut impl Read, buffer: &mut Vec<u8>) -> Result<(), String> {
    let mut chunk = [0u8; 8192];
    loop {
        match reader.read(&mut chunk) {
            Ok(0) => return Ok(()),
            Ok(count) if buffer.len() + count <= MAX_GIT_OUTPUT => {
                buffer.extend_from_slice(&chunk[..count])
            }
            Ok(_) => return Err("git output exceeded 64 KiB limit".into()),
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => return Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(format!("read git output: {error}")),
        }
    }
}

fn valid_revision(revision: &str) -> bool {
    revision.len() == 40 && revision.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn checkout_path(cache: &Path, declaration: &str, revision: &str) -> PathBuf {
    let source_key = format!("{}\n{}", declaration, revision);
    let hash = source_key
        .bytes()
        .fold(0xcbf29ce484222325u64, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x100000001b3)
        });
    cache.join(format!("{hash:016x}")).join(revision)
}

fn plugin_path(
    root: &Path,
    declaration: &str,
    subdir: &[&str],
    allow_missing: bool,
) -> Result<PathBuf, String> {
    let root = root
        .canonicalize()
        .map_err(|error| format!("resolve checkout for {declaration}: {error}"))?;
    let mut path = root.clone();
    for component in subdir {
        path.push(component);
    }
    if subdir.is_empty() {
        return Ok(root);
    }
    let resolved = match path.canonicalize() {
        Ok(resolved) => resolved,
        Err(error) if allow_missing && error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(path);
        }
        Err(error) => {
            return Err(format!(
                "resolve plugin directory `{declaration}` inside its checkout: {error}"
            ))
        }
    };
    if !resolved.starts_with(&root) {
        return Err(format!(
            "plugin directory for {declaration} escapes its checkout"
        ));
    }
    let metadata = fs::metadata(&resolved)
        .map_err(|error| format!("inspect plugin directory for {declaration}: {error}"))?;
    if !metadata.is_dir() {
        return Err(format!("plugin path for {declaration} is not a directory"));
    }
    Ok(resolved)
}

fn remote_head(declaration: &str, owner: &str, repo: &str) -> Result<String, String> {
    let url = format!("https://github.com/{owner}/{repo}.git");
    let output = git(["ls-remote", &url, "HEAD"], None)?;
    if !output.status.success() {
        return Err(format!(
            "fetch {declaration}: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    let revision = String::from_utf8_lossy(&output.stdout)
        .split_whitespace()
        .next()
        .unwrap_or("")
        .to_string();
    if !valid_revision(&revision) {
        return Err(format!(
            "Git source {declaration} returned an invalid HEAD revision"
        ));
    }
    Ok(revision)
}

/// A Git package whose configured lock pin differs from the current remote HEAD.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PluginUpdate {
    pub source: String,
    pub locked: Option<String>,
    pub latest: String,
}

/// Compare configured Git package pins with their remote HEAD without modifying
/// the config, package cache, or lockfile. Local packages are ignored.
pub fn check_updates(config_path: &Path, sources: &[String]) -> Result<Vec<PluginUpdate>, String> {
    let mut git_sources = BTreeMap::<String, (String, String)>::new();
    for declaration in sources {
        match source(declaration)? {
            Source::Local(_) => {}
            Source::Git {
                repo_key,
                owner,
                repo,
                ..
            } => {
                git_sources.insert(repo_key.into_owned(), (owner.to_string(), repo.to_string()));
            }
        }
    }
    if git_sources.is_empty() {
        return Ok(Vec::new());
    }
    let (lock_path, _, writer_lock_path) = paths_for_config(config_path)?;
    let lock = {
        let _reader = acquire_reader(&writer_lock_path)?;
        let snapshot = read_optional(&lock_path)?;
        match snapshot {
            Some(bytes) => {
                let lock: LockFile = toml::from_str(
                    std::str::from_utf8(&bytes)
                        .map_err(|e| format!("lockfile is not UTF-8: {e}"))?,
                )
                .map_err(|e| format!("parse lockfile: {e}"))?;
                if lock.version != 1 {
                    return Err(format!("unsupported package lock version {}", lock.version));
                }
                lock
            }
            None => LockFile {
                version: 1,
                packages: BTreeMap::new(),
            },
        }
    };
    let mut updates = Vec::new();
    for (declaration, (owner, repo)) in git_sources {
        let latest = remote_head(&declaration, &owner, &repo)?;
        let key = locked_key(&lock, &declaration)?;
        let locked = key
            .as_ref()
            .and_then(|key| lock.packages.get(key))
            .map(|package| package.revision.clone());
        if locked.as_deref() != Some(latest.as_str()) {
            updates.push(PluginUpdate {
                source: declaration,
                locked,
                latest,
            });
        }
    }
    Ok(updates)
}

fn fetch_checkout(
    cache: &Path,
    declaration: &str,
    owner: &str,
    repo: &str,
) -> Result<(PathBuf, String), String> {
    ensure_private_directory(cache)?;
    let url = format!("https://github.com/{owner}/{repo}.git");
    let revision = remote_head(declaration, owner, repo)?;
    let destination = checkout_path(cache, declaration, &revision);
    let parent = destination
        .parent()
        .ok_or_else(|| "invalid cache destination".to_string())?;
    ensure_private_directory(parent)?;
    if destination.exists() {
        progress_message(format!(
            "Using cached checkout for {declaration} at {}",
            short_revision(&revision)
        ));
        verify_checkout(&destination, &revision)?;
        return Ok((destination, revision));
    }
    progress_message(format!(
        "Cloning {declaration} at {}...",
        short_revision(&revision)
    ));
    let tmp = parent.join(format!(
        "..stage-{}-{}",
        std::process::id(),
        unique_suffix()
    ));
    {
        use std::os::unix::fs::DirBuilderExt;
        fs::DirBuilder::new()
            .mode(0o700)
            .create(&tmp)
            .map_err(|e| format!("create staging directory {}: {e}", tmp.display()))?;
    }
    let _stage_guard = StagingGuard(tmp.clone());
    let clone = git(
        [
            "clone",
            "--quiet",
            "--no-checkout",
            "--",
            &url,
            tmp.to_str().ok_or("non-UTF8 cache path")?,
        ],
        None,
    )?;
    if !clone.status.success() {
        let _ = fs::remove_dir_all(&tmp);
        return Err(format!(
            "clone {declaration}: {}",
            String::from_utf8_lossy(&clone.stderr).trim()
        ));
    }
    let rev = git(
        [
            "-C",
            tmp.to_str().ok_or("non-UTF8 cache path")?,
            "checkout",
            "--quiet",
            "--detach",
            &revision,
        ],
        None,
    )?;
    if !rev.status.success() {
        let _ = fs::remove_dir_all(&tmp);
        return Err(format!(
            "checkout {declaration}: {}",
            String::from_utf8_lossy(&rev.stderr).trim()
        ));
    }
    let status = git(
        [
            "-C",
            tmp.to_str().ok_or("non-UTF8 cache path")?,
            "rev-parse",
            "HEAD",
        ],
        None,
    )?;
    if !status.status.success() || String::from_utf8_lossy(&status.stdout).trim() != revision {
        let _ = fs::remove_dir_all(&tmp);
        return Err(format!("verify staged revision for {declaration} failed"));
    }
    make_read_only(&tmp)?;
    if let Err(error) = fs::rename(&tmp, &destination) {
        let cleanup = remove_staged_checkout(&tmp);
        return Err(match cleanup {
            Ok(()) => format!("publish checkout: {error}"),
            Err(cleanup_error) => {
                format!("publish checkout: {error}; cleanup failed: {cleanup_error}")
            }
        });
    }
    progress_message(format!(
        "Cached {declaration} at {}",
        short_revision(&revision)
    ));
    Ok((destination, revision))
}

fn make_read_only(root: &Path) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for entry in fs::read_dir(root).map_err(|e| format!("read staged checkout: {e}"))? {
            let path = entry
                .map_err(|e| format!("read staged checkout entry: {e}"))?
                .path();
            let metadata =
                fs::symlink_metadata(&path).map_err(|e| format!("inspect staged checkout: {e}"))?;
            if metadata.file_type().is_symlink() {
                continue;
            }
            if metadata.is_dir() {
                make_read_only(&path)?;
            } else if metadata.is_file() {
                fs::set_permissions(
                    &path,
                    fs::Permissions::from_mode(metadata.permissions().mode() & 0o555),
                )
                .map_err(|e| format!("make checkout file read-only: {e}"))?;
            } else {
                return Err(format!(
                    "unsupported staged checkout entry: {}",
                    path.display()
                ));
            }
        }
        fs::set_permissions(root, fs::Permissions::from_mode(0o555))
            .map_err(|e| format!("make checkout directory read-only: {e}"))?;
    }
    Ok(())
}

struct StagingGuard(PathBuf);
impl Drop for StagingGuard {
    fn drop(&mut self) {
        if fs::symlink_metadata(&self.0).is_ok() {
            let _ = remove_staged_checkout(&self.0);
        }
    }
}

fn remove_staged_checkout(root: &Path) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    fn make_directories_writable(path: &Path) -> Result<(), String> {
        let metadata = fs::symlink_metadata(path).map_err(|e| e.to_string())?;
        if !metadata.file_type().is_dir() {
            return Ok(());
        }
        fs::set_permissions(
            path,
            fs::Permissions::from_mode(metadata.permissions().mode() | 0o700),
        )
        .map_err(|e| e.to_string())?;
        for entry in fs::read_dir(path).map_err(|e| e.to_string())? {
            make_directories_writable(&entry.map_err(|e| e.to_string())?.path())?;
        }
        Ok(())
    }
    make_directories_writable(root)?;
    fs::remove_dir_all(root).map_err(|e| e.to_string())
}

fn unique_suffix() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos()
}

fn verify_checkout(path: &Path, revision: &str) -> Result<(), String> {
    if !valid_revision(revision) {
        return Err("invalid locked Git revision".into());
    }
    let metadata = fs::symlink_metadata(path)
        .map_err(|error| format!("inspect locked checkout {}: {error}", path.display()))?;
    if !metadata.file_type().is_dir() {
        return Err(format!("locked checkout is missing: {}", path.display()));
    }
    let path_arg = path.to_str().ok_or("non-UTF8 checkout path")?;
    let output = git(["-C", path_arg, "rev-parse", "HEAD"], None)?;
    if !output.status.success() || String::from_utf8_lossy(&output.stdout).trim() != revision {
        return Err(format!(
            "locked checkout does not match revision {revision}"
        ));
    }
    let status = git(
        [
            "-C",
            path_arg,
            "status",
            "--porcelain=v1",
            "--untracked-files=all",
        ],
        None,
    )?;
    if !status.status.success() || !status.stdout.is_empty() {
        return Err(format!(
            "locked checkout has uncommitted changes: {}",
            path.display()
        ));
    }
    Ok(())
}

struct StateLock(File);

impl Drop for StateLock {
    fn drop(&mut self) {
        use std::os::fd::AsRawFd;
        // Explicit unlock prevents a concurrently spawned child that briefly
        // inherited the open file description from retaining the lock.
        unsafe {
            libc::flock(self.0.as_raw_fd(), libc::LOCK_UN);
        }
    }
}

fn acquire_writer(path: &Path) -> Result<StateLock, String> {
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(path)
        .map_err(|e| format!("open package lock {}: {e}", path.display()))?;
    let metadata = file
        .metadata()
        .map_err(|e| format!("inspect package lock: {e}"))?;
    if !metadata.is_file() || metadata.uid() != unsafe { libc::geteuid() } {
        return Err("refusing unsafe package lock file".into());
    }
    if unsafe {
        libc::flock(
            std::os::fd::AsRawFd::as_raw_fd(&file),
            libc::LOCK_EX | libc::LOCK_NB,
        )
    } != 0
    {
        return Err(format!(
            "lock package state: {}",
            std::io::Error::last_os_error()
        ));
    }
    Ok(StateLock(file))
}

fn acquire_reader(path: &Path) -> Result<Option<StateLock>, String> {
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    let file = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(path)
    {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("open package lock {}: {error}", path.display())),
    };
    let metadata = file
        .metadata()
        .map_err(|e| format!("inspect package lock: {e}"))?;
    if !metadata.is_file() || metadata.uid() != unsafe { libc::geteuid() } {
        return Err("refusing unsafe package lock file".into());
    }
    if unsafe {
        libc::flock(
            std::os::fd::AsRawFd::as_raw_fd(&file),
            libc::LOCK_SH | libc::LOCK_NB,
        )
    } != 0
    {
        return Err(format!(
            "lock package state: {}",
            std::io::Error::last_os_error()
        ));
    }
    Ok(Some(StateLock(file)))
}

pub fn prepare(config_path: &Path, sources: &[String], mode: Mode) -> Result<Prepared, String> {
    prepare_after_lock(config_path, sources, mode, None, || {})
}

/// Prepare an update candidate. Missing paths inside the currently locked
/// checkout are tolerated only for repositories that this update will refresh;
/// `update_at` must replace those paths with a validated new checkout before
/// publication.
pub fn prepare_for_update(
    config_path: &Path,
    sources: &[String],
    refreshed_repositories: &BTreeSet<String>,
) -> Result<Prepared, String> {
    prepare_after_lock(
        config_path,
        sources,
        Mode::Install,
        Some(refreshed_repositories),
        || {},
    )
}

fn prepare_after_lock(
    config_path: &Path,
    sources: &[String],
    mode: Mode,
    allow_missing_repositories: Option<&BTreeSet<String>>,
    after_lock: impl FnOnce(),
) -> Result<Prepared, String> {
    recover(config_path)?;
    let (lock_path, cache, writer_lock_path) = paths_for_config(config_path)?;
    let writer_lock = if mode == Mode::ReadOnly {
        acquire_reader(&writer_lock_path)?
    } else {
        Some(acquire_writer(&writer_lock_path)?)
    };
    after_lock();
    let journal = journal_path(config_path)?;
    if file_exists(&journal)? {
        if mode == Mode::ReadOnly {
            drop(writer_lock);
            recover(config_path)?;
            return prepare(config_path, sources, mode);
        }
        recover_locked(config_path, &lock_path, &journal)?;
    }
    let config_snapshot = read_optional_config(config_path)?;
    let defaults_snapshot = crate::layers::read_defaults(config_path)?;
    let lock_snapshot = read_optional(&lock_path)?;
    if mode == Mode::ReadOnly && writer_lock.is_none() && file_exists(&writer_lock_path)? {
        return Err("package state changed while acquiring a read lock; retry".into());
    }
    if mode == Mode::ReadOnly && writer_lock.is_none() && lock_snapshot.is_some() {
        return Err("package lock exists without its synchronization file".into());
    }
    let mut lock: LockFile = match &lock_snapshot {
        Some(bytes) => toml::from_str(
            std::str::from_utf8(bytes).map_err(|e| format!("lockfile is not UTF-8: {e}"))?,
        )
        .map_err(|e| format!("parse lockfile: {e}"))?,
        None => LockFile {
            version: 1,
            packages: BTreeMap::new(),
        },
    };
    if lock_snapshot.is_some() && lock.version != 1 {
        return Err(format!("unsupported package lock version {}", lock.version));
    }
    let original_lock = lock.clone();
    let mut paths = Vec::with_capacity(sources.len());
    for value in sources {
        match source(value)? {
            Source::Local(local) => paths
                .push(barman_core::resolve_path(config_path, local).map_err(|e| e.to_string())?),
            Source::Git {
                declaration,
                repo_key,
                owner,
                repo,
                subdir,
                ..
            } => {
                let existing_key = locked_key(&lock, repo_key.as_ref())?;
                let locked = existing_key
                    .as_ref()
                    .and_then(|key| lock.packages.get(key))
                    .map(|p| p.revision.clone());
                let checkout_key = existing_key.as_deref().unwrap_or(repo_key.as_ref());
                let had_locked_checkout = locked.is_some();
                let (root, revision) = match mode {
                    Mode::ReadOnly => {
                        let rev = locked
                            .ok_or_else(|| format!("Git source {declaration} is not locked"))?;
                        if !valid_revision(&rev) {
                            return Err(format!("invalid locked revision for {declaration}"));
                        }
                        let root = checkout_path(&cache, checkout_key, &rev);
                        verify_private_directory(&cache)?;
                        verify_private_directory(root.parent().ok_or("invalid checkout parent")?)?;
                        verify_checkout(&root, &rev)?;
                        (root, rev)
                    }
                    Mode::Install => {
                        if let Some(rev) = locked {
                            if !valid_revision(&rev) {
                                return Err(format!("invalid locked revision for {declaration}"));
                            }
                            let root = checkout_path(&cache, checkout_key, &rev);
                            verify_private_directory(&cache)?;
                            verify_private_directory(
                                root.parent().ok_or("invalid checkout parent")?,
                            )?;
                            verify_checkout(&root, &rev)?;
                            (root, rev)
                        } else {
                            fetch_checkout(&cache, repo_key.as_ref(), owner, repo)?
                        }
                    }
                    #[cfg(test)]
                    Mode::Update => fetch_checkout(&cache, repo_key.as_ref(), owner, repo)?,
                };
                let allow_missing = had_locked_checkout
                    && mode == Mode::Install
                    && allow_missing_repositories
                        .is_some_and(|repositories| repositories.contains(repo_key.as_ref()));
                let path = plugin_path(&root, declaration, &subdir, allow_missing)?;
                if mode != Mode::ReadOnly && existing_key.is_none() {
                    lock.packages.insert(
                        repo_key.into_owned(),
                        LockedPackage {
                            revision: revision.clone(),
                        },
                    );
                }
                paths.push(path);
            }
        }
    }
    Ok(Prepared {
        paths,
        sources: sources.to_vec(),
        proposed_lock: lock,
        original_lock,
        lock_path,
        config_path: config_path.to_path_buf(),
        config_snapshot,
        defaults_snapshot,
        lock_snapshot,
        _writer_lock: writer_lock,
        writable: mode != Mode::ReadOnly,
        proposed_config: None,
        config_only_update: false,
    })
}

impl Prepared {
    pub fn matches_config(&self, config: Option<&[u8]>, defaults: Option<&[u8]>) -> bool {
        self.config_snapshot.as_deref() == config && self.defaults_snapshot.as_deref() == defaults
    }

    /// Return indices of Git declarations, excluding local packages.
    pub fn git_indices(&self) -> Result<Vec<usize>, String> {
        let mut indices = Vec::new();
        for (index, declaration) in self.sources.iter().enumerate() {
            if matches!(source(declaration)?, Source::Git { .. }) {
                indices.push(index);
            }
        }
        Ok(indices)
    }

    /// Group Git package indices by canonical repository key, preserving the
    /// first occurrence order. One fetch/checkout per repository serves every
    /// selected plugin from that source.
    pub fn git_repositories(&self) -> Result<Vec<(String, Vec<usize>)>, String> {
        let mut repositories: Vec<(String, Vec<usize>)> = Vec::new();
        for index in self.git_indices()? {
            let Source::Git { repo_key, .. } = source(&self.sources[index])? else {
                unreachable!("git_indices only returns Git sources");
            };
            if let Some((_, indices)) = repositories
                .iter_mut()
                .find(|(key, _)| key == repo_key.as_ref())
            {
                indices.push(index);
            } else {
                repositories.push((repo_key.into_owned(), vec![index]));
            }
        }
        Ok(repositories)
    }

    /// Return the currently proposed lock revision for a Git package, if any.
    pub fn locked_revision(&self, index: usize) -> Option<String> {
        let source_value = self.sources.get(index)?;
        let Source::Git { repo_key, .. } = source(source_value).ok()? else {
            return None;
        };
        locked_key(&self.proposed_lock, repo_key.as_ref())
            .ok()
            .flatten()
            .as_ref()
            .and_then(|key| self.proposed_lock.packages.get(key))
            .map(|package| package.revision.clone())
    }

    /// Stage a new HEAD for one already-declared Git source without publishing it.
    pub fn update_at(&mut self, index: usize) -> Result<Vec<usize>, String> {
        if !self.writable {
            return Err("cannot update a read-only package preparation".into());
        }
        let declaration = self
            .sources
            .get(index)
            .ok_or("package index is out of range")?;
        let Source::Git {
            repo_key,
            owner,
            repo,
            ..
        } = source(declaration)?
        else {
            return Err(format!(
                "package `{declaration}` is local and cannot be Git-updated"
            ));
        };
        let (_, cache, _) = paths_for_config(&self.config_path)?;
        let (root, revision) = fetch_checkout(&cache, repo_key.as_ref(), owner, repo)?;
        let mut refreshed = Vec::new();
        for (position, source_value) in self.sources.iter().enumerate() {
            let Ok(Source::Git {
                declaration: sibling_declaration,
                repo_key: sibling_key,
                subdir,
                ..
            }) = source(source_value)
            else {
                continue;
            };
            if sibling_key.as_ref() == repo_key.as_ref() {
                refreshed.push((
                    position,
                    plugin_path(&root, sibling_declaration, &subdir, false)?,
                ));
            }
        }
        self.proposed_lock
            .packages
            .remove(&format!("{}.git", repo_key));
        self.proposed_lock
            .packages
            .insert(repo_key.into_owned(), LockedPackage { revision });
        let indices = refreshed.iter().map(|(position, _)| *position).collect();
        for (position, path) in refreshed {
            *self
                .paths
                .get_mut(position)
                .ok_or("resolved package index is out of range")? = path;
        }
        Ok(indices)
    }

    /// Attach an already validated config candidate to this package preparation.
    pub fn set_config(&mut self, candidate: Vec<u8>) {
        self.proposed_config = Some(candidate);
    }

    pub fn set_config_only_update(&mut self, candidate: Vec<u8>) {
        self.proposed_config = Some(candidate);
        self.config_only_update = true;
    }

    /// Drop one effective package from a prepared candidate (used by removal
    /// after the candidate config has already been validated).
    pub fn remove_package(&mut self, index: usize) {
        if index < self.paths.len() && index < self.sources.len() {
            self.paths.remove(index);
            self.sources.remove(index);
        }
    }

    pub fn commit(self) -> Result<(), String> {
        if !self.writable {
            return Err("cannot commit a read-only package preparation".into());
        }
        let current_config = read_optional_config(&self.config_path)?;
        let current_defaults = crate::layers::read_defaults(&self.config_path)?;
        let current_lock = read_optional(&self.lock_path)?;
        if current_config != self.config_snapshot
            || current_defaults != self.defaults_snapshot
            || current_lock != self.lock_snapshot
        {
            return Err("config or package lock changed while packages were being prepared".into());
        }
        if self.proposed_config.is_none() && self.proposed_lock == self.original_lock {
            return Ok(());
        }
        if self.config_only_update && self.proposed_lock == self.original_lock {
            if let Some(candidate) = &self.proposed_config {
                let mode = match fs::symlink_metadata(&self.config_path) {
                    Ok(metadata) => {
                        use std::os::unix::fs::{MetadataExt, PermissionsExt};
                        if !metadata.file_type().is_file()
                            || metadata.uid() != unsafe { libc::geteuid() }
                        {
                            return Err("refusing unsafe config path".into());
                        }
                        metadata.permissions().mode() & 0o777
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => 0o600,
                    Err(error) => return Err(format!("inspect config: {error}")),
                };
                return atomic_write(&self.config_path, candidate, mode);
            }
        }
        let text = toml::to_string(&self.proposed_lock)
            .map_err(|e| format!("serialize package lock: {e}"))?;
        if let Some(candidate) = &self.proposed_config {
            return commit_config_and_lock(&self, candidate, text.as_bytes());
        }
        let parent = self.lock_path.parent().unwrap_or(Path::new("."));
        let temp = parent.join(format!(
            ".barman-lock-{}-{}",
            std::process::id(),
            unique_suffix()
        ));
        use std::os::unix::fs::OpenOptionsExt;
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&temp)
            .map_err(|e| format!("create staged lockfile: {e}"))?;
        let result = (|| {
            file.write_all(text.as_bytes())
                .map_err(|e| format!("write staged lockfile: {e}"))?;
            file.sync_all()
                .map_err(|e| format!("sync staged lockfile: {e}"))?;
            fs::rename(&temp, &self.lock_path)
                .map_err(|e| format!("publish package lockfile: {e}"))?;
            // After rename the new lock is authoritative. A directory sync failure
            // cannot be reported as a rejected transaction without lying about the
            // committed on-disk state.
            if let Err(error) = File::open(parent).and_then(|directory| directory.sync_all()) {
                eprintln!("barman: warning: cannot sync package lock directory: {error}");
            }
            Ok(())
        })();
        if result.is_err() {
            let _ = fs::remove_file(temp);
        }
        result
    }
}

/// Durable intent for a validated config/lock pair. Readers recover it under
/// the same writer lock before using either file.
#[derive(Deserialize, Serialize)]
struct Journal {
    version: u32,
    config_before: Option<Vec<u8>>,
    config_after: Vec<u8>,
    lock_before: Option<Vec<u8>>,
    lock_after: Vec<u8>,
    config_mode: u32,
}

fn journal_path(config_path: &Path) -> Result<PathBuf, String> {
    let parent = config_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let name = config_path
        .file_name()
        .ok_or("config path has no file name")?
        .to_string_lossy();
    Ok(parent.join(format!(".{name}.barman.lock.transaction")))
}

fn file_exists(path: &Path) -> Result<bool, String> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(format!("inspect {}: {error}", path.display())),
    }
}

/// Read a config file, distinguishing a missing file from an existing empty file.
/// A dangling symlink is an error rather than an absent configuration.
fn read_optional_config(path: &Path) -> Result<Option<Vec<u8>>, String> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            match fs::symlink_metadata(path) {
                Ok(_) => Err(format!("read config {}: {error}", path.display())),
                Err(metadata_error) if metadata_error.kind() == std::io::ErrorKind::NotFound => {
                    Ok(None)
                }
                Err(metadata_error) => Err(format!(
                    "inspect config {}: {metadata_error}",
                    path.display()
                )),
            }
        }
        Err(error) => Err(format!("read config {}: {error}", path.display())),
    }
}

/// Read the optional user config while excluding a cooperating publication. A
/// missing writer lock is checked again after the read because writers never
/// remove that file. This retains read-only behavior for configs that have never
/// been managed, and returns `None` when the user has not created a config yet.
pub(crate) fn snapshot_optional(config_path: &Path) -> Result<Option<Vec<u8>>, String> {
    snapshot_optional_after_read(config_path, || {})
}

fn snapshot_optional_after_read(
    config_path: &Path,
    after_read: impl FnOnce(),
) -> Result<Option<Vec<u8>>, String> {
    let mut after_read = Some(after_read);
    let parent = config_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let name = config_path
        .file_name()
        .ok_or("config path has no file name")?
        .to_string_lossy();
    let writer_path = parent.join(format!(".{name}.barman.writer.lock"));
    let journal = journal_path(config_path)?;
    for _ in 0..8 {
        let reader = acquire_reader(&writer_path)?;
        if file_exists(&journal)? {
            drop(reader);
            recover(config_path)?;
            continue;
        }
        let bytes = read_optional_config(config_path)?;
        if let Some(after_read) = after_read.take() {
            after_read();
        }
        if reader.is_none() && file_exists(&writer_path)? {
            continue;
        }
        return Ok(bytes);
    }
    Err("config changed repeatedly while acquiring a consistent snapshot".into())
}

/// Read the user config as bytes, treating an absent file as an empty user layer.
pub fn snapshot(config_path: &Path) -> Result<Vec<u8>, String> {
    snapshot_optional(config_path).map(|bytes| bytes.unwrap_or_default())
}

#[cfg(test)]
fn snapshot_after_read(config_path: &Path, after_read: impl FnOnce()) -> Result<Vec<u8>, String> {
    snapshot_optional_after_read(config_path, after_read).map(|bytes| bytes.unwrap_or_default())
}

/// Finish an authorized interrupted config/lock publication, if one exists.
/// No journal means no writes, including for ordinary local-only configs.
pub fn recover(config_path: &Path) -> Result<(), String> {
    let journal = journal_path(config_path)?;
    if !file_exists(&journal)? {
        return Ok(());
    }
    let (lock_path, _, writer_path) = paths_for_config(config_path)?;
    let _writer = acquire_writer(&writer_path)?;
    recover_locked(config_path, &lock_path, &journal)
}

fn atomic_write(path: &Path, bytes: &[u8], mode: u32) -> Result<(), String> {
    use std::os::unix::fs::OpenOptionsExt;
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let temp = parent.join(format!(
        ".barman-transaction-{}-{}",
        std::process::id(),
        unique_suffix()
    ));
    let result = (|| {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(mode)
            .open(&temp)
            .map_err(|e| format!("create staged transaction file: {e}"))?;
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(fs::Permissions::from_mode(mode))
            .map_err(|e| format!("set staged transaction file permissions: {e}"))?;
        file.write_all(bytes)
            .map_err(|e| format!("write staged transaction file: {e}"))?;
        file.sync_all()
            .map_err(|e| format!("sync staged transaction file: {e}"))?;
        fs::rename(&temp, path).map_err(|e| format!("publish {}: {e}", path.display()))?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

fn sync_parent(path: &Path) -> Result<(), String> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    File::open(parent)
        .and_then(|directory| directory.sync_all())
        .map_err(|e| format!("sync transaction directory {}: {e}", parent.display()))
}

fn recover_locked(config_path: &Path, lock_path: &Path, journal_path: &Path) -> Result<(), String> {
    let Some(bytes) = read_optional(journal_path)? else {
        return Ok(());
    };
    let journal: Journal = serde_json::from_slice(&bytes).map_err(|e| {
        format!(
            "invalid transaction journal {}: {e}",
            journal_path.display()
        )
    })?;
    if journal.version != 2 {
        return Err("unsupported transaction journal version".into());
    }
    let config = read_optional_config(config_path)?;
    let lock = read_optional(lock_path)?;
    if (config != journal.config_before
        && config.as_deref() != Some(journal.config_after.as_slice()))
        || (lock != journal.lock_before && lock.as_deref() != Some(journal.lock_after.as_slice()))
    {
        return Err("transaction recovery stopped: config or lock was changed externally; preserve the journal and resolve the conflict manually".into());
    }
    inject_transaction_failure("before_lock")?;
    if lock.as_deref() != Some(journal.lock_after.as_slice()) {
        atomic_write(lock_path, &journal.lock_after, 0o600)?;
    }
    inject_transaction_failure("after_lock")?;
    if config.as_deref() != Some(journal.config_after.as_slice()) {
        // If a user tightened permissions after the interruption, recovery
        // must not restore a broader mode recorded before that change. A config
        // that did not exist before the transaction is created with the
        // transaction's private mode.
        use std::os::unix::fs::PermissionsExt;
        let mode = match &config {
            Some(_) => {
                let current_mode = fs::symlink_metadata(config_path)
                    .map_err(|e| format!("inspect config permissions during recovery: {e}"))?
                    .permissions()
                    .mode();
                journal.config_mode & current_mode & 0o777
            }
            None => journal.config_mode,
        };
        atomic_write(config_path, &journal.config_after, mode)?;
    }
    inject_transaction_failure("after_config")?;
    sync_parent(config_path)?;
    fs::remove_file(journal_path).map_err(|e| format!("remove transaction journal: {e}"))?;
    inject_transaction_failure("after_journal_removal")?;
    sync_parent(config_path)?;
    Ok(())
}

fn commit_config_and_lock(prepared: &Prepared, config: &[u8], lock: &[u8]) -> Result<(), String> {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let current = read_optional_config(&prepared.config_path)?;
    let current_defaults = crate::layers::read_defaults(&prepared.config_path)?;
    let current_lock = read_optional(&prepared.lock_path)?;
    if current != prepared.config_snapshot
        || current_defaults != prepared.defaults_snapshot
        || current_lock != prepared.lock_snapshot
    {
        return Err("config or package lock changed while packages were being prepared".into());
    }
    let config_mode = match &current {
        Some(_) => {
            let metadata = fs::symlink_metadata(&prepared.config_path)
                .map_err(|e| format!("inspect config: {e}"))?;
            if !metadata.file_type().is_file() || metadata.uid() != unsafe { libc::geteuid() } {
                return Err("refusing unsafe config path".into());
            }
            metadata.permissions().mode() & 0o777
        }
        None => 0o600,
    };
    let journal_path = journal_path(&prepared.config_path)?;
    if read_optional(&journal_path)?.is_some() {
        return Err("a previous package transaction needs recovery".into());
    }
    let journal = Journal {
        version: 2,
        config_before: current,
        config_after: config.to_vec(),
        lock_before: current_lock,
        lock_after: lock.to_vec(),
        config_mode,
    };
    let bytes = serde_json::to_vec(&journal).map_err(|e| format!("serialize transaction: {e}"))?;
    inject_transaction_failure("before_journal")?;
    atomic_write(&journal_path, &bytes, 0o600)?;
    // The durable intent is now visible. A later error is not a rejection:
    // recovery may finish the transaction after the caller loses its response.
    let intent_sync =
        inject_transaction_failure("intent_sync").and_then(|()| sync_parent(&journal_path));
    // Even if syncing the intent failed, attempt completion under the lock.
    // A prior durability failure remains an unknown outcome to the caller.
    let completion = recover_locked(&prepared.config_path, &prepared.lock_path, &journal_path);
    match (intent_sync, completion) {
        (Ok(()), Ok(())) => Ok(()),
        (intent, completion) => Err(format!(
            "transaction outcome unknown; inspect config and lock before retrying: {}{}",
            intent.err().map(|e| format!("{e}; ")).unwrap_or_default(),
            completion.err().unwrap_or_else(|| {
                "publication completed but intent durability was uncertain".into()
            }),
        )),
    }
}

fn inject_transaction_failure(_step: &str) -> Result<(), String> {
    #[cfg(test)]
    if TEST_TRANSACTION_FAILURE.with(|failure| failure.borrow().as_deref() == Some(_step)) {
        return Err(format!("injected transaction failure at {_step}"));
    }
    Ok(())
}

#[cfg(test)]
thread_local! {
    static TEST_TRANSACTION_FAILURE: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
    static TEST_REWRITE: std::cell::RefCell<Option<(String, PathBuf)>> = const { std::cell::RefCell::new(None) };
}

#[cfg(all(test, target_os = "macos"))]
pub(crate) fn with_test_rewrite<T>(url: &str, path: &Path, operation: impl FnOnce() -> T) -> T {
    struct Reset(Option<(String, PathBuf)>);
    impl Drop for Reset {
        fn drop(&mut self) {
            TEST_REWRITE.with(|current| *current.borrow_mut() = self.0.take());
        }
    }
    let previous = TEST_REWRITE.with(|current| {
        current
            .borrow_mut()
            .replace((url.to_string(), path.to_path_buf()))
    });
    let _reset = Reset(previous);
    operation()
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixture(PathBuf);
    impl Fixture {
        fn new() -> Self {
            static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
            let path = std::env::temp_dir().join(format!(
                "barman-packages-{}-{}-{}",
                std::process::id(),
                unique_suffix(),
                NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            ));
            fs::create_dir(&path).unwrap();
            fs::write(path.join("config.toml"), "packages=[]\n").unwrap();
            Self(path)
        }
        fn config(&self) -> PathBuf {
            self.0.join("config.toml")
        }
        fn repo(&self) -> PathBuf {
            let repo = self.0.join("repo.git");
            fs::create_dir_all(&repo).unwrap();
            assert!(Command::new("git")
                .args(["init", "--bare", repo.to_str().unwrap()])
                .status()
                .unwrap()
                .success());
            repo
        }
        fn push(repo: &Path, fixture: &Path, content: &str) {
            let work = fixture.join(format!("work-{}", unique_suffix()));
            fs::create_dir_all(&work).unwrap();
            let run = |args: &[&str]| {
                let output = Command::new("git")
                    .current_dir(&work)
                    .args(args)
                    .output()
                    .unwrap();
                assert!(
                    output.status.success(),
                    "{}",
                    String::from_utf8_lossy(&output.stderr)
                );
            };
            run(&["init"]);
            run(&["config", "user.email", "test@example.com"]);
            run(&["config", "user.name", "Test"]);
            fs::write(work.join("plugin.toml"), content).unwrap();
            run(&["add", "."]);
            run(&["commit", "-m", "fixture"]);
            run(&["branch", "-M", "main"]);
            run(&["remote", "add", "origin", repo.to_str().unwrap()]);
            run(&["push", "--force", "-u", "origin", "main"]);
            let head = Command::new("git")
                .args([
                    "--git-dir",
                    repo.to_str().unwrap(),
                    "symbolic-ref",
                    "HEAD",
                    "refs/heads/main",
                ])
                .status()
                .unwrap();
            assert!(head.success());
        }
        fn declaration() -> String {
            "git:github.com/test/package".into()
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = Command::new("chmod")
                .args(["-R", "u+w", self.0.to_str().unwrap()])
                .status();
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn missing_config_is_an_empty_user_layer_and_can_be_created_by_a_transaction() {
        let fixture = Fixture::new();
        let config = fixture.config();
        fs::remove_file(&config).unwrap();
        assert_eq!(snapshot_optional(&config).unwrap(), None);
        assert_eq!(snapshot(&config).unwrap(), b"");
        let read_only = prepare(&config, &[], Mode::ReadOnly).unwrap();
        assert!(read_only.matches_config(None, None));

        let desired = b"packages=[]\n# created\n";
        let mut prepared = prepare(&config, &[], Mode::Install).unwrap();
        prepared.set_config(desired.to_vec());
        prepared.commit().unwrap();
        assert_eq!(fs::read(&config).unwrap(), desired);
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(&config).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }

    #[test]
    fn transaction_creating_missing_config_recovers_each_failpoint() {
        for step in [
            "before_journal",
            "intent_sync",
            "before_lock",
            "after_lock",
            "after_config",
            "after_journal_removal",
        ] {
            let fixture = Fixture::new();
            let config = fixture.config();
            fs::remove_file(&config).unwrap();
            let desired = b"packages=[]\n# create transaction\n";
            let mut prepared = prepare(&config, &[], Mode::Install).unwrap();
            prepared.set_config(desired.to_vec());
            TEST_TRANSACTION_FAILURE.with(|failure| *failure.borrow_mut() = Some(step.into()));
            let error = prepared.commit().unwrap_err();
            TEST_TRANSACTION_FAILURE.with(|failure| *failure.borrow_mut() = None);
            let journal = journal_path(&config).unwrap();
            if step == "before_journal" {
                assert!(!error.contains("unknown"), "{step}: {error}");
                assert!(!config.exists());
                assert!(!journal.exists());
            } else {
                assert!(error.contains("outcome unknown"), "{step}: {error}");
                assert_eq!(snapshot(&config).unwrap(), desired, "recovery after {step}");
                assert!(!journal.exists(), "journal remained after {step}");
                use std::os::unix::fs::PermissionsExt;
                assert_eq!(
                    fs::metadata(&config).unwrap().permissions().mode() & 0o777,
                    0o600
                );
            }
        }
    }

    #[test]
    fn snapshot_retries_if_first_writer_appears_during_read() {
        let fixture = Fixture::new();
        let config = fixture.config();
        let updated = b"packages=[]\n# committed while reading\n";
        let observed = snapshot_after_read(&config, || {
            let mut prepared = prepare(&config, &[], Mode::Install).unwrap();
            prepared.set_config(updated.to_vec());
            prepared.commit().unwrap();
        })
        .unwrap();
        assert_eq!(observed, updated);
    }

    #[test]
    fn read_only_preparation_rejects_writer_created_after_reader_check() {
        let fixture = Fixture::new();
        let config = fixture.config();
        let result = prepare_after_lock(&config, &[], Mode::ReadOnly, None, || {
            let mut writer = prepare(&config, &[], Mode::Install).unwrap();
            writer.set_config(b"packages=[]\n# new\n".to_vec());
            writer.commit().unwrap();
        });
        let error = match result {
            Err(error) => error,
            Ok(_) => panic!("accepted raced read"),
        };
        assert!(error.contains("read lock"), "{error}");
    }

    #[test]
    fn snapshot_refuses_to_read_during_publication_lock() {
        let fixture = Fixture::new();
        let config = fixture.config();
        let prepared = prepare(&config, &[], Mode::Install).unwrap();
        assert!(snapshot(&config)
            .unwrap_err()
            .contains("lock package state"));
        drop(prepared);
        assert_eq!(snapshot(&config).unwrap(), b"packages=[]\n");
    }

    #[test]
    fn transaction_publishes_config_and_recovers_interrupted_publication() {
        let fixture = Fixture::new();
        let config = fixture.config();
        let mut prepared = prepare(&config, &[], Mode::Install).unwrap();
        let original = fs::read(&config).unwrap();
        let candidate = b"packages = []\n# candidate\n".to_vec();
        prepared.set_config(candidate.clone());
        prepared.commit().unwrap();
        assert_eq!(fs::read(&config).unwrap(), candidate);
        assert!(!journal_path(&config).unwrap().exists());

        let (lock_path, _, _) = paths_for_config(&config).unwrap();
        let lock_before = read_optional(&lock_path).unwrap();
        let journal = Journal {
            version: 2,
            config_before: Some(candidate.clone()),
            config_after: original.clone(),
            lock_before,
            lock_after: b"version = 1\n[packages]\n".to_vec(),
            config_mode: 0o644,
        };
        let path = journal_path(&config).unwrap();
        fs::write(&path, serde_json::to_vec(&journal).unwrap()).unwrap();
        fs::write(&lock_path, &journal.lock_after).unwrap();
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&config, fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(snapshot(&config).unwrap(), original);
        assert_eq!(
            fs::metadata(&config).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(fs::read(&config).unwrap(), original);
        assert_eq!(fs::read(&lock_path).unwrap(), journal.lock_after);
        assert!(!path.exists());
    }

    #[test]
    fn transaction_failpoints_distinguish_rejection_from_recoverable_unknown() {
        for step in [
            "before_journal",
            "intent_sync",
            "before_lock",
            "after_lock",
            "after_config",
            "after_journal_removal",
        ] {
            let fixture = Fixture::new();
            let config = fixture.config();
            let original = fs::read(&config).unwrap();
            let desired = b"packages=[]\n# transaction candidate\n";
            let mut prepared = prepare(&config, &[], Mode::Install).unwrap();
            prepared.set_config(desired.to_vec());
            TEST_TRANSACTION_FAILURE.with(|failure| *failure.borrow_mut() = Some(step.into()));
            let error = prepared.commit().unwrap_err();
            TEST_TRANSACTION_FAILURE.with(|failure| *failure.borrow_mut() = None);
            let journal = journal_path(&config).unwrap();
            if step == "before_journal" {
                assert!(!error.contains("unknown"), "{step}: {error}");
                assert!(!journal.exists());
                assert_eq!(fs::read(&config).unwrap(), original);
            } else {
                assert!(error.contains("outcome unknown"), "{step}: {error}");
                assert_eq!(snapshot(&config).unwrap(), desired, "recovery after {step}");
                assert!(!journal.exists(), "journal remained after {step}");
            }
        }
    }

    #[test]
    fn recovery_preserves_external_edits_and_journal_on_conflict() {
        let fixture = Fixture::new();
        let config = fixture.config();
        let journal = Journal {
            version: 2,
            config_before: Some(fs::read(&config).unwrap()),
            config_after: b"packages=['new']\n".to_vec(),
            lock_before: None,
            lock_after: b"version=1\n[packages]\n".to_vec(),
            config_mode: 0o600,
        };
        let path = journal_path(&config).unwrap();
        fs::write(&path, serde_json::to_vec(&journal).unwrap()).unwrap();
        fs::write(&config, b"# external edit\n").unwrap();
        assert!(recover(&config).unwrap_err().contains("changed externally"));
        assert_eq!(fs::read(&config).unwrap(), b"# external edit\n");
        assert!(path.exists());
    }

    #[test]
    fn update_sweep_budget_caps_git_and_rejects_late_candidates() {
        let error = with_update_deadline(Duration::from_millis(100), || {
            git(["-c", "alias.slow=!sleep 1", "slow"], None).map(|_| ())
        })
        .unwrap_err();
        assert!(error.contains("deadline"), "{error}");
        let error = with_update_deadline(Duration::from_millis(10), || {
            std::thread::sleep(Duration::from_millis(20));
            Ok(())
        })
        .unwrap_err();
        assert!(error.contains("candidate was not published"), "{error}");
        assert!(git(["--version"], None).unwrap().status.success());
    }

    #[test]
    fn git_subprocess_output_is_bounded_and_deadline_is_enforced() {
        let mut output = Command::new("/bin/sh");
        output.args(["-c", "printf expected; printf diagnostic >&2"]);
        let result = run_bounded(&mut output, Duration::from_secs(2)).unwrap();
        assert_eq!(result.stdout, b"expected");
        assert_eq!(result.stderr, b"diagnostic");

        let mut noisy = Command::new("/bin/sh");
        noisy.args([
            "-c",
            "while :; do printf 01234567890123456789012345678901; done",
        ]);
        assert!(run_bounded(&mut noisy, Duration::from_secs(3))
            .unwrap_err()
            .contains("output exceeded"));

        let mut slow = Command::new("/bin/sh");
        slow.args(["-c", "sleep 10"]);
        let started = Instant::now();
        assert!(run_bounded(&mut slow, Duration::from_millis(100))
            .unwrap_err()
            .contains("deadline"));
        assert!(started.elapsed() < Duration::from_secs(3));
    }

    #[test]
    fn git_verbose_progress_emits_command_and_output_only_when_enabled() {
        let lines = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let sink = Arc::clone(&lines);
        with_progress(
            Some(Arc::new(move |line: String| {
                sink.lock().unwrap().push(line);
            })),
            true,
            || {
                git(["--version"], None).unwrap();
            },
        );
        let output = lines.lock().unwrap().join("");
        assert!(output.contains("$ git --version"), "{output}");
        assert!(output.contains("git version"), "{output}");

        let lines = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let sink = Arc::clone(&lines);
        with_progress(
            Some(Arc::new(move |line: String| {
                sink.lock().unwrap().push(line);
            })),
            false,
            || {
                git(["--version"], None).unwrap();
            },
        );
        assert!(lines.lock().unwrap().is_empty());
    }

    #[test]
    fn git_does_not_configure_a_credential_helper() {
        let github = git(
            [
                "config",
                "--get-urlmatch",
                "credential.helper",
                "https://github.com",
            ],
            None,
        )
        .unwrap();
        assert!(!github.status.success() && github.stdout.is_empty());
    }

    #[test]
    fn git_environment_is_sanitized() {
        if std::env::var_os("BARMAN_TEST_GIT_ENV_CHILD").is_some() {
            let result = git(["config", "--get", "barman.injected"], None).unwrap();
            assert!(!result.status.success());
            assert!(result.stdout.is_empty());
            return;
        }
        let output = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "packages::tests::git_environment_is_sanitized"])
            .env("BARMAN_TEST_GIT_ENV_CHILD", "1")
            .env("GIT_CONFIG_COUNT", "1")
            .env("GIT_CONFIG_KEY_0", "barman.injected")
            .env("GIT_CONFIG_VALUE_0", "should-not-be-visible")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[test]
    fn shared_writable_config_directory_is_rejected() {
        use std::os::unix::fs::PermissionsExt;
        let fixture = Fixture::new();
        fs::set_permissions(&fixture.0, fs::Permissions::from_mode(0o777)).unwrap();
        assert!(paths_for_config(&fixture.config())
            .err()
            .unwrap()
            .contains("unsafe config directory"));
    }

    #[test]
    fn package_lock_symlinks_are_rejected() {
        use std::os::unix::fs::symlink;
        let fixture = Fixture::new();
        let target = fixture.0.join("outside");
        fs::write(&target, "original").unwrap();
        let (lock, _, _) = paths_for_config(&fixture.config()).unwrap();
        symlink(&target, lock).unwrap();
        assert!(prepare(&fixture.config(), &[], Mode::ReadOnly).is_err());
        assert_eq!(fs::read_to_string(target).unwrap(), "original");
    }

    #[test]
    fn package_cache_symlinks_are_rejected_without_fetching() {
        use std::os::unix::fs::symlink;
        let fixture = Fixture::new();
        let (lock, cache, writer) = paths_for_config(&fixture.config()).unwrap();
        fs::write(writer, "").unwrap();
        fs::write(
            lock,
            format!(
                "version = 1\n[packages.\"git:github.com/test/package\"]\nrevision = \"{}\"\n",
                "a".repeat(40)
            ),
        )
        .unwrap();
        let outside = fixture.0.join("outside");
        fs::create_dir(&outside).unwrap();
        symlink(outside, cache).unwrap();
        assert!(
            prepare(&fixture.config(), &[Fixture::declaration()], Mode::ReadOnly)
                .err()
                .unwrap()
                .contains("unsafe package directory")
        );
    }

    #[test]
    fn simultaneous_package_writers_are_rejected() {
        let fixture = Fixture::new();
        let first = prepare(&fixture.config(), &[], Mode::Install).unwrap();
        assert!(prepare(&fixture.config(), &[], Mode::Install).is_err());
        assert!(prepare(&fixture.config(), &[], Mode::ReadOnly).is_err());
        first.commit().unwrap();
        let reader = prepare(&fixture.config(), &[], Mode::ReadOnly).unwrap();
        assert!(prepare(&fixture.config(), &[], Mode::Install).is_err());
        drop(reader);
        if let Err(error) = prepare(&fixture.config(), &[], Mode::Install) {
            panic!("reader lock not released: {error}");
        }
    }

    #[test]
    fn staged_checkout_cleanup_does_not_follow_symlinks() {
        use std::os::unix::fs::symlink;
        let fixture = Fixture::new();
        let stage = fixture.0.join("stage");
        let outside = fixture.0.join("outside");
        fs::create_dir(&stage).unwrap();
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("keep"), "keep").unwrap();
        symlink(&outside, stage.join("link")).unwrap();
        make_read_only(&stage).unwrap();
        remove_staged_checkout(&stage).unwrap();
        assert_eq!(fs::read_to_string(outside.join("keep")).unwrap(), "keep");
    }

    #[test]
    fn modified_locked_checkout_is_rejected() {
        let fixture = Fixture::new();
        let repo = fixture.repo();
        Fixture::push(&repo, &fixture.0, "v1");
        let checkout = fixture.0.join("checkout");
        let output = Command::new("git")
            .args(["clone", repo.to_str().unwrap(), checkout.to_str().unwrap()])
            .output()
            .unwrap();
        assert!(output.status.success());
        let output = git(
            ["-C", checkout.to_str().unwrap(), "rev-parse", "HEAD"],
            None,
        )
        .unwrap();
        let revision = String::from_utf8(output.stdout).unwrap().trim().to_string();
        verify_checkout(&checkout, &revision).unwrap();
        fs::write(checkout.join("plugin.toml"), "modified").unwrap();
        assert!(verify_checkout(&checkout, &revision)
            .unwrap_err()
            .contains("uncommitted"));
    }

    #[test]
    fn making_checkout_read_only_does_not_follow_symlinks() {
        use std::os::unix::fs::{symlink, PermissionsExt};
        let fixture = Fixture::new();
        let checkout = fixture.0.join("checkout");
        let external = fixture.0.join("external");
        fs::create_dir(&checkout).unwrap();
        fs::create_dir(&external).unwrap();
        let target = external.join("target");
        fs::write(&target, "keep permissions").unwrap();
        fs::set_permissions(&target, fs::Permissions::from_mode(0o600)).unwrap();
        symlink(&external, checkout.join("link")).unwrap();
        make_read_only(&checkout).unwrap();
        assert_eq!(
            fs::metadata(target).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }

    #[test]
    fn local_paths_preserve_order_and_readonly_never_creates_lock() {
        let fixture = Fixture::new();
        let sources = vec!["one".to_string(), "~/two".to_string()];
        let prepared = prepare(&fixture.config(), &sources, Mode::ReadOnly).unwrap();
        assert_eq!(
            prepared.paths[0],
            barman_core::resolve_path(&fixture.config(), "one").unwrap()
        );
        assert_eq!(
            prepared.paths[1],
            barman_core::resolve_path(&fixture.config(), "~/two").unwrap()
        );
        assert!(prepared.commit().is_err());
        assert!(!paths_for_config(&fixture.config()).unwrap().0.exists());
    }

    struct RewriteGuard;
    impl RewriteGuard {
        fn new(repo: &Path) -> Self {
            TEST_REWRITE.with(|value| {
                *value.borrow_mut() = Some((
                    "https://github.com/test/package.git".into(),
                    repo.to_path_buf(),
                ))
            });
            Self
        }
    }
    impl Drop for RewriteGuard {
        fn drop(&mut self) {
            TEST_REWRITE.with(|value| *value.borrow_mut() = None);
        }
    }

    #[test]
    fn install_pins_then_reuses_offline_and_missing_pin_does_not_advance() {
        let fixture = Fixture::new();
        let repo = fixture.repo();
        Fixture::push(&repo, &fixture.0, "v1");
        let declaration = Fixture::declaration();
        let _guard = RewriteGuard::new(&repo);
        let staged = prepare(
            &fixture.config(),
            std::slice::from_ref(&declaration),
            Mode::Install,
        )
        .unwrap();
        let pin_path = staged.paths[0].clone();
        staged.commit().unwrap();
        let offline = prepare(
            &fixture.config(),
            std::slice::from_ref(&declaration),
            Mode::ReadOnly,
        )
        .unwrap();
        assert_eq!(offline.paths[0], pin_path);
        drop(offline);
        assert!(Command::new("chmod")
            .args(["-R", "u+w", pin_path.to_str().unwrap()])
            .status()
            .unwrap()
            .success());
        fs::remove_dir_all(&pin_path).unwrap();
        assert!(prepare(&fixture.config(), &[declaration], Mode::Install).is_err());
    }

    #[test]
    fn update_changes_pin_and_uncommitted_prepare_does_not_publish_lock() {
        let fixture = Fixture::new();
        let repo = fixture.repo();
        Fixture::push(&repo, &fixture.0, "v1");
        let _guard = RewriteGuard::new(&repo);
        let declaration = Fixture::declaration();
        let first = prepare(
            &fixture.config(),
            std::slice::from_ref(&declaration),
            Mode::Install,
        )
        .unwrap();
        let one = first.paths[0].clone();
        first.commit().unwrap();
        Fixture::push(&repo, &fixture.0, "v2");
        let updated = prepare(&fixture.config(), &[declaration], Mode::Update).unwrap();
        assert_ne!(updated.paths[0], one);
        let lock = paths_for_config(&fixture.config()).unwrap().0;
        let before = fs::read(&lock).unwrap();
        drop(updated);
        assert_eq!(fs::read(lock).unwrap(), before);
    }

    #[test]
    fn stale_config_rejects_commit_without_publishing_lock() {
        let fixture = Fixture::new();
        let staged = prepare(&fixture.config(), &[], Mode::Install).unwrap();
        fs::write(fixture.config(), "packages=['changed']\\n").unwrap();
        assert!(staged.commit().is_err());
        assert!(!paths_for_config(&fixture.config()).unwrap().0.exists());
    }

    #[test]
    fn check_updates_reports_updated_remote_head_without_mutating_state() {
        let fixture = Fixture::new();
        let repo = fixture.repo();
        Fixture::push(&repo, &fixture.0, "v1");
        let _guard = RewriteGuard::new(&repo);
        let declaration = Fixture::declaration();
        let sources = vec![declaration.clone()];

        let unpinned = check_updates(&fixture.config(), &sources).unwrap();
        assert_eq!(unpinned.len(), 1);
        assert!(unpinned[0].locked.is_none());
        let first = unpinned[0].latest.clone();
        assert_eq!(unpinned[0].source, declaration);

        let staged = prepare(&fixture.config(), &sources, Mode::Install).unwrap();
        staged.commit().unwrap();
        assert!(check_updates(&fixture.config(), &sources)
            .unwrap()
            .is_empty());
        let lock_path = paths_for_config(&fixture.config()).unwrap().0;
        let before = fs::read(&lock_path).unwrap();

        Fixture::push(&repo, &fixture.0, "v2");
        let updates = check_updates(&fixture.config(), &sources).unwrap();
        assert_eq!(updates.len(), 1);
        assert_eq!(updates[0].locked.as_deref(), Some(first.as_str()));
        assert_ne!(updates[0].latest, first);
        assert_eq!(fs::read(&lock_path).unwrap(), before);
        assert!(check_updates(&fixture.config(), &["local".into()])
            .unwrap()
            .is_empty());
    }

    #[test]
    fn rejects_traversal_and_option_injection() {
        for value in [
            "git:github.com/../repo",
            "git:github.com/owner/../x",
            "git:github.com/owner/-x",
            "github:olisikh",
            "github:olisikh/../x",
            "github:olisikh/-x",
            "github:olisikh/calendar.barman/extra/../x",
            "github:olisikh/calendar.barman//plugins",
            "github:olisikh/calendar.barman/",
            "git:github.com/owner/repo/../x",
        ] {
            assert!(source(value).is_err(), "{value}");
        }
        assert!(matches!(source("--upload-pack=x"), Ok(Source::Local(_))));
    }

    #[test]
    fn github_shorthand_canonicalizes_to_git_declaration() {
        let parsed = source("github:olisikh/calendar.barman").unwrap();
        match parsed {
            Source::Git {
                declaration,
                repo_key,
                owner,
                repo,
                subdir,
                ..
            } => {
                assert_eq!(declaration, "github:olisikh/calendar.barman");
                assert_eq!(repo_key, "git:github.com/olisikh/calendar.barman");
                assert_eq!(owner, "olisikh");
                assert_eq!(repo, "calendar.barman");
                assert!(subdir.is_empty());
            }
            other => panic!("expected Git source, got {other:?}"),
        }
        let with_suffix = source("github:olisikh/calendar.barman.git").unwrap();
        match with_suffix {
            Source::Git { repo_key, repo, .. } => {
                assert_eq!(repo_key, "git:github.com/olisikh/calendar.barman");
                assert_eq!(repo, "calendar.barman");
            }
            other => panic!("expected Git source, got {other:?}"),
        }
        let monorepo = source("github:olisikh/barman-plugins/calendar").unwrap();
        match monorepo {
            Source::Git {
                repo_key,
                root_source,
                subdir,
                ..
            } => {
                assert_eq!(repo_key, "git:github.com/olisikh/barman-plugins");
                assert_eq!(root_source, "github:olisikh/barman-plugins");
                assert_eq!(subdir, ["calendar"]);
            }
            other => panic!("expected Git source, got {other:?}"),
        }
    }

    #[test]
    fn suffixed_aliases_share_identity_and_legacy_conflicts_are_rejected() {
        let canonical = repo_key_of_source("github:test/package").unwrap().unwrap();
        assert_eq!(
            repo_key_of_source("git:github.com/test/package.git")
                .unwrap()
                .unwrap(),
            canonical
        );
        let mut lock = LockFile {
            version: 1,
            packages: BTreeMap::new(),
        };
        let legacy = format!("{canonical}.git");
        lock.packages.insert(
            legacy.clone(),
            LockedPackage {
                revision: "a".repeat(40),
            },
        );
        assert_eq!(locked_key(&lock, &canonical).unwrap(), Some(legacy));
        lock.packages.insert(
            canonical.clone(),
            LockedPackage {
                revision: "b".repeat(40),
            },
        );
        assert!(locked_key(&lock, &canonical)
            .unwrap_err()
            .contains("conflicting"));
    }

    #[test]
    fn legacy_suffix_pin_reuses_checkout_then_migrates_on_update() {
        let fixture = Fixture::new();
        let repo = fixture.repo();
        Fixture::push(&repo, &fixture.0, "v1");
        let _guard = RewriteGuard::new(&repo);
        let sources = vec![
            "github:test/package".to_string(),
            "git:github.com/test/package.git".to_string(),
        ];
        let prepared = prepare(&fixture.config(), &sources, Mode::Install).unwrap();
        assert_eq!(prepared.paths[0], prepared.paths[1]);
        let revision = prepared.locked_revision(0).unwrap();
        prepared.commit().unwrap();
        let (lock_path, cache, _) = paths_for_config(&fixture.config()).unwrap();
        let canonical = "git:github.com/test/package";
        let legacy = format!("{canonical}.git");
        let old_path = checkout_path(&cache, canonical, &revision);
        let legacy_path = checkout_path(&cache, &legacy, &revision);
        fs::rename(old_path.parent().unwrap(), legacy_path.parent().unwrap()).unwrap();
        let mut lock: LockFile = toml::from_str(&fs::read_to_string(&lock_path).unwrap()).unwrap();
        let pin = lock.packages.remove(canonical).unwrap();
        lock.packages.insert(legacy.clone(), pin);
        fs::write(&lock_path, toml::to_string(&lock).unwrap()).unwrap();
        let mut prepared = prepare(&fixture.config(), &sources, Mode::Install).unwrap();
        assert_eq!(prepared.paths[0], legacy_path);
        assert_eq!(prepared.paths[0], prepared.paths[1]);
        assert_eq!(prepared.update_at(0).unwrap(), vec![0, 1]);
        prepared.commit().unwrap();
        let lock: LockFile = toml::from_str(&fs::read_to_string(&lock_path).unwrap()).unwrap();
        assert!(lock.packages.contains_key(canonical));
        assert!(!lock.packages.contains_key(&legacy));
    }

    #[test]
    fn github_shorthand_prepares_and_locks_under_canonical_declaration() {
        let fixture = Fixture::new();
        let repo = fixture.repo();
        Fixture::push(&repo, &fixture.0, "v1");
        let _guard = RewriteGuard::new(&repo);
        let sources = vec!["github:test/package".to_string()];
        let staged = prepare(&fixture.config(), &sources, Mode::Install).unwrap();
        staged.commit().unwrap();
        let lock_path = paths_for_config(&fixture.config()).unwrap().0;
        let lock = fs::read_to_string(&lock_path).unwrap();
        assert!(
            lock.contains("[packages.\"git:github.com/test/package\"]"),
            "{lock}"
        );
        let offline = prepare(&fixture.config(), &sources, Mode::ReadOnly).unwrap();
        assert_eq!(offline.paths.len(), 1);
        assert!(check_updates(&fixture.config(), &sources)
            .unwrap()
            .is_empty());
    }
}
