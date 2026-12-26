use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    os::unix::{
        fs::{FileTypeExt, MetadataExt, OpenOptionsExt, PermissionsExt},
        net::{UnixListener, UnixStream},
        prelude::AsRawFd,
    },
    path::{Path, PathBuf},
    sync::{mpsc, Arc, RwLock},
    time::{Duration, Instant},
};

pub const LAUNCH_AGENT_LABEL: &str = "com.barman.agent";
const PROTOCOL_VERSION: u32 = 1;
const MAX_FRAME: usize = 4096;
const SERVER_IO_TIMEOUT: Duration = Duration::from_secs(3);
const CLIENT_TIMEOUT: Duration = Duration::from_secs(60);
const MAX_CLIENT_WORKERS: usize = 16;

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Request {
    version: u32,
    command: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    management: Option<crate::management::Request>,
}
#[derive(Debug, Serialize, Deserialize)]
struct Response {
    ok: bool,
    message: String,
    data: Option<serde_json::Value>,
}
#[derive(Clone, Debug, Default, Serialize)]
pub struct Snapshot {
    pub pid: u32,
    pub state: String,
    pub config: String,
    pub plugins: Vec<(String, String)>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub diagnostics: Vec<String>,
}
pub enum Command {
    Reload(mpsc::Sender<Result<(), String>>),
    Manage(
        crate::management::Request,
        mpsc::Sender<Result<(), String>>,
        mpsc::Sender<String>,
    ),
    Stop(mpsc::Sender<Result<(), String>>),
}

pub struct HostRuntime {
    pub commands: Option<mpsc::Receiver<Command>>,
    pub snapshot: Arc<RwLock<Snapshot>>,
    _slot: HostSlot,
    socket_path: PathBuf,
    stop_server: mpsc::Sender<()>,
    server: Option<std::thread::JoinHandle<()>>,
}
impl Drop for HostRuntime {
    fn drop(&mut self) {
        let _ = self.stop_server.send(());
        if let Some(server) = self.server.take() {
            let _ = server.join();
        }
        if let Ok(meta) = fs::symlink_metadata(&self.socket_path) {
            if meta.file_type().is_socket() && meta.uid() == unsafe { libc::geteuid() } {
                let _ = fs::remove_file(&self.socket_path);
            }
        }
    }
}

/// Excludes both a running host and a simultaneous host start without creating an IPC endpoint.
pub struct HostSlot(File);

impl Drop for HostSlot {
    fn drop(&mut self) {
        // Explicit unlock also covers a child briefly inheriting the descriptor.
        unsafe {
            libc::flock(self.0.as_raw_fd(), libc::LOCK_UN);
        }
    }
}

impl HostSlot {
    pub fn try_acquire() -> Result<Option<Self>, String> {
        let home = std::env::var_os("HOME").ok_or("HOME is not set")?;
        Self::try_acquire_at(&PathBuf::from(home).join(".config/barman/run"))
    }

    fn try_acquire_at(dir: &Path) -> Result<Option<Self>, String> {
        fs::create_dir_all(dir).map_err(|e| format!("create runtime directory: {e}"))?;
        let dir_meta =
            fs::symlink_metadata(dir).map_err(|e| format!("inspect runtime directory: {e}"))?;
        if !dir_meta.is_dir() || dir_meta.uid() != unsafe { libc::geteuid() } {
            return Err("runtime directory must be a user-owned directory".into());
        }
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))
            .map_err(|e| format!("secure runtime directory: {e}"))?;
        let lock_path = dir.join("barman.lock");
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(&lock_path)
            .map_err(|e| format!("open host lock: {e}"))?;
        let lock_meta = lock
            .metadata()
            .map_err(|e| format!("inspect host lock: {e}"))?;
        if !lock_meta.is_file() || lock_meta.uid() != unsafe { libc::geteuid() } {
            return Err("refusing unsafe host lock file".into());
        }
        fs::set_permissions(&lock_path, fs::Permissions::from_mode(0o600))
            .map_err(|e| format!("secure host lock: {e}"))?;
        if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            let error = std::io::Error::last_os_error();
            if error.kind() == std::io::ErrorKind::WouldBlock {
                return Ok(None);
            }
            return Err(format!("lock host slot: {error}"));
        }
        Ok(Some(Self(lock)))
    }
}

impl HostRuntime {
    pub fn acquire() -> Result<Self, String> {
        let home = std::env::var_os("HOME").ok_or("HOME is not set")?;
        Self::acquire_at(&PathBuf::from(home).join(".config/barman/run"))
    }

    fn acquire_at(dir: &Path) -> Result<Self, String> {
        let slot = HostSlot::try_acquire_at(dir)?.ok_or("Barman is already running")?;
        let socket_path = dir.join("barman.sock");
        // Stale endpoint cleanup is permitted only while holding the exclusive lock,
        // and only for a socket owned by this user.
        if let Ok(meta) = fs::symlink_metadata(&socket_path) {
            if !meta.file_type().is_socket() || meta.uid() != unsafe { libc::geteuid() } {
                return Err(
                    "refusing to remove a non-socket or foreign-owned runtime endpoint".into(),
                );
            }
            fs::remove_file(&socket_path).map_err(|e| format!("remove stale socket: {e}"))?;
        }
        let listener =
            UnixListener::bind(&socket_path).map_err(|e| format!("bind host socket: {e}"))?;
        fs::set_permissions(&socket_path, fs::Permissions::from_mode(0o600))
            .map_err(|e| format!("secure host socket: {e}"))?;
        listener
            .set_nonblocking(true)
            .map_err(|e| format!("configure host socket: {e}"))?;
        let (command_tx, commands) = mpsc::channel();
        let (stop_server, stop_rx) = mpsc::channel();
        let snapshot = Arc::new(RwLock::new(Snapshot {
            pid: std::process::id(),
            state: "starting".into(),
            ..Snapshot::default()
        }));
        let server_snapshot = Arc::clone(&snapshot);
        let uid = unsafe { libc::geteuid() };
        let active_clients = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let server = std::thread::Builder::new()
            .name("barman-ipc".into())
            .spawn(move || {
                use std::sync::atomic::Ordering;
                loop {
                    if stop_rx.try_recv().is_ok() {
                        break;
                    }
                    match listener.accept() {
                        Ok((stream, _)) => {
                            if !acquire_client_slot(&active_clients) {
                                // Dropping an over-capacity stream is preferable to making
                                // the accept loop wait behind a slow or pending client.
                                drop(stream);
                                continue;
                            }
                            let active = Arc::clone(&active_clients);
                            let worker_active = Arc::clone(&active_clients);
                            let commands = command_tx.clone();
                            let snapshot = Arc::clone(&server_snapshot);
                            if std::thread::Builder::new()
                                .name("barman-ipc-client".into())
                                .spawn(move || {
                                    serve_client(stream, uid, &commands, &snapshot);
                                    worker_active.fetch_sub(1, Ordering::AcqRel);
                                })
                                .is_err()
                            {
                                active.fetch_sub(1, Ordering::AcqRel);
                            }
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                            std::thread::sleep(Duration::from_millis(10))
                        }
                        Err(_) => break,
                    }
                }
            })
            .map_err(|e| format!("start IPC listener: {e}"))?;
        Ok(Self {
            commands: Some(commands),
            snapshot,
            _slot: slot,
            socket_path,
            stop_server,
            server: Some(server),
        })
    }
}

fn acquire_client_slot(active: &std::sync::atomic::AtomicUsize) -> bool {
    use std::sync::atomic::Ordering;
    let mut count = active.load(Ordering::Acquire);
    loop {
        if count >= MAX_CLIENT_WORKERS {
            return false;
        }
        match active.compare_exchange_weak(count, count + 1, Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) => return true,
            Err(actual) => count = actual,
        }
    }
}

fn serve_client(
    mut stream: UnixStream,
    uid: u32,
    commands: &mpsc::Sender<Command>,
    snapshot: &Arc<RwLock<Snapshot>>,
) {
    // Accepted sockets may inherit the listener's nonblocking mode on macOS.
    if stream.set_nonblocking(false).is_err() {
        return;
    }
    let _ = stream.set_read_timeout(Some(SERVER_IO_TIMEOUT));
    let _ = stream.set_write_timeout(Some(SERVER_IO_TIMEOUT));
    if peer_uid(&stream) != Some(uid) {
        let _ = write_response(
            &mut stream,
            Response {
                ok: false,
                message: "peer user does not match host user".into(),
                data: None,
            },
        );
        return;
    }
    let request = match read_request(&mut stream) {
        Ok(r) if r.version == PROTOCOL_VERSION => r,
        Ok(_) => {
            let _ = write_response(
                &mut stream,
                Response {
                    ok: false,
                    message: "unsupported protocol version".into(),
                    data: None,
                },
            );
            return;
        }
        Err(e) => {
            let _ = write_response(
                &mut stream,
                Response {
                    ok: false,
                    message: e,
                    data: None,
                },
            );
            return;
        }
    };
    match request.command.as_str() {
        "status" => {
            let response = match snapshot.read() {
                Ok(snapshot) => status_response(&snapshot),
                Err(_) => Response {
                    ok: false,
                    message: "host status unavailable".into(),
                    data: None,
                },
            };
            let _ = write_response(&mut stream, response);
        }
        "plugins" => {
            let plugins = snapshot.read().map(|snapshot| snapshot.plugins.clone());
            match plugins {
                Ok(plugins) => {
                    // Each piece is bounded even when an individual plugin name is large.
                    let json = serde_json::to_string(&plugins).unwrap_or_else(|_| "[]".into());
                    if write_chunks(&mut stream, "plugins_chunk", &json).is_err() {
                        return;
                    }
                    let _ = write_response(
                        &mut stream,
                        Response {
                            ok: true,
                            message: "loaded plugins".into(),
                            data: None,
                        },
                    );
                }
                Err(_) => {
                    let _ = write_response(
                        &mut stream,
                        Response {
                            ok: false,
                            message: "plugin list unavailable".into(),
                            data: None,
                        },
                    );
                }
            }
        }
        "reload" | "stop" | "manage" => {
            let (tx, rx) = mpsc::channel();
            let (progress_tx, progress_rx) = mpsc::channel::<String>();
            let command = match request.command.as_str() {
                "reload" => Command::Reload(tx),
                "stop" => Command::Stop(tx),
                _ => match request.management {
                    Some(operation) => Command::Manage(operation, tx, progress_tx),
                    None => {
                        let _ = write_response(
                            &mut stream,
                            Response {
                                ok: false,
                                message: "missing management operation".into(),
                                data: None,
                            },
                        );
                        return;
                    }
                },
            };
            if commands.send(command).is_err() {
                let _ = write_response(
                    &mut stream,
                    Response {
                        ok: false,
                        message: "host is shutting down".into(),
                        data: None,
                    },
                );
                return;
            }
            let started = std::time::Instant::now();
            let outcome = loop {
                while let Ok(line) = progress_rx.try_recv() {
                    if write_progress(&mut stream, &line).is_err() {
                        return;
                    }
                }
                let elapsed = started.elapsed();
                if elapsed >= CLIENT_TIMEOUT {
                    break Err(
                        "request outcome unknown: host did not respond before timeout".to_string(),
                    );
                }
                let wait = (CLIENT_TIMEOUT - elapsed).min(std::time::Duration::from_millis(50));
                match rx.recv_timeout(wait) {
                    Ok(result) => break Ok(result),
                    Err(mpsc::RecvTimeoutError::Timeout) => continue,
                    Err(mpsc::RecvTimeoutError::Disconnected) => {
                        break Err(
                            "request outcome unknown: host did not respond before timeout"
                                .to_string(),
                        );
                    }
                }
            };
            while let Ok(line) = progress_rx.try_recv() {
                if write_progress(&mut stream, &line).is_err() {
                    return;
                }
            }
            match outcome {
                Ok(Ok(())) => {
                    let _ = write_response(
                        &mut stream,
                        Response {
                            ok: true,
                            message: format!("{} completed", request.command),
                            data: None,
                        },
                    );
                }
                Ok(Err(e)) => {
                    let _ = write_response(
                        &mut stream,
                        Response {
                            ok: false,
                            message: e,
                            data: None,
                        },
                    );
                }
                Err(message) => {
                    let _ = write_response(
                        &mut stream,
                        Response {
                            ok: false,
                            message,
                            data: None,
                        },
                    );
                }
            }
        }
        _ => {
            let _ = write_response(
                &mut stream,
                Response {
                    ok: false,
                    message: "unknown command".into(),
                    data: None,
                },
            );
        }
    }
}
fn peer_uid(stream: &UnixStream) -> Option<u32> {
    let (mut uid, mut gid) = (0, 0);
    // macOS getpeereid authenticates the connecting local user's effective UID.
    let rc = unsafe { libc::getpeereid(stream.as_raw_fd(), &mut uid, &mut gid) };
    (rc == 0).then_some(uid)
}
fn read_request(stream: &mut UnixStream) -> Result<Request, String> {
    let mut prefix = [0; 4];
    stream
        .read_exact(&mut prefix)
        .map_err(|e| format!("read frame length: {e}"))?;
    let len = u32::from_be_bytes(prefix) as usize;
    if len == 0 || len > MAX_FRAME {
        return Err("request frame length is outside 1..=4096 bytes".into());
    }
    let mut body = vec![0; len];
    stream
        .read_exact(&mut body)
        .map_err(|e| format!("read request frame: {e}"))?;
    serde_json::from_slice(&body).map_err(|e| format!("invalid request JSON: {e}"))
}
// Keep each frame bounded. Status is a summary with explicit omitted entry counts;
// a full plugin list that cannot fit is rejected rather than silently shortened.
fn status_response(snapshot: &Snapshot) -> Response {
    let mut plugins = snapshot.plugins.clone();
    let mut diagnostics = snapshot.diagnostics.clone();
    let mut config = snapshot.config.clone();
    loop {
        let data = serde_json::json!({
            "pid": snapshot.pid, "state": snapshot.state, "config": config,
            "plugins": plugins, "diagnostics": diagnostics,
            "plugins_omitted": snapshot.plugins.len() - plugins.len(),
            "diagnostics_omitted": snapshot.diagnostics.len() - diagnostics.len(),
            "config_truncated": config.len() != snapshot.config.len(),
        });
        let response = Response {
            ok: true,
            message: "host status".into(),
            data: Some(data),
        };
        if serde_json::to_vec(&response).is_ok_and(|bytes| bytes.len() <= MAX_FRAME) {
            return response;
        }
        if !diagnostics.is_empty() {
            diagnostics.pop();
        } else if !plugins.is_empty() {
            plugins.pop();
        } else if !config.is_empty() {
            config.clear();
        } else {
            return Response {
                ok: false,
                message: "host status fields exceed frame limit".into(),
                data: None,
            };
        }
    }
}

fn write_response(stream: &mut UnixStream, mut response: Response) -> std::io::Result<()> {
    let mut bytes = serde_json::to_vec(&response).unwrap_or_default();
    if bytes.len() > MAX_FRAME {
        // Never turn a known rejection into an unknown transport outcome.
        if response.ok {
            response = Response {
                ok: false,
                message: "response exceeds frame limit; full plugin list unavailable".into(),
                data: None,
            };
        } else {
            let original = response.message;
            let mut end = original.len().min(512);
            while !original.is_char_boundary(end) {
                end -= 1;
            }
            response.message = format!("{} [diagnostic truncated]", &original[..end]);
            response.data = None;
        }
        bytes = serde_json::to_vec(&response).unwrap_or_else(|_| {
            b"{\"ok\":false,\"message\":\"serialization failure\",\"data\":null}".to_vec()
        });
    }
    stream.write_all(&(bytes.len() as u32).to_be_bytes())?;
    stream.write_all(&bytes)
}
fn write_chunks(stream: &mut UnixStream, key: &str, message: &str) -> std::io::Result<()> {
    let mut remaining = message;
    while !remaining.is_empty() {
        let mut end = remaining.len().min(500);
        while !remaining.is_char_boundary(end) {
            end -= 1;
        }
        let (chunk, rest) = remaining.split_at(end);
        remaining = rest;
        let bytes = serde_json::to_vec(&serde_json::json!({ key: chunk }))?;
        if bytes.len() > MAX_FRAME {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "chunk exceeds size limit",
            ));
        }
        stream.write_all(&(bytes.len() as u32).to_be_bytes())?;
        stream.write_all(&bytes)?;
    }
    Ok(())
}
fn write_progress(stream: &mut UnixStream, message: &str) -> std::io::Result<()> {
    write_chunks(stream, "progress", message)
}

pub fn request(command: &str) -> Result<serde_json::Value, String> {
    let home = std::env::var_os("HOME").ok_or("HOME is not set")?;
    request_at(
        &PathBuf::from(home).join(".config/barman/run/barman.sock"),
        command,
    )
}
pub fn request_management(
    operation: crate::management::Request,
) -> Result<serde_json::Value, String> {
    request_management_with_progress(operation, |_| {})
}

pub fn request_management_with_progress(
    operation: crate::management::Request,
    on_progress: impl FnMut(String),
) -> Result<serde_json::Value, String> {
    let home = std::env::var_os("HOME").ok_or("HOME is not set")?;
    let mut on_progress = on_progress;
    request_at_with_management(
        &PathBuf::from(home).join(".config/barman/run/barman.sock"),
        "manage",
        Some(operation),
        &mut on_progress,
    )
}

fn request_at(path: &Path, command: &str) -> Result<serde_json::Value, String> {
    request_at_with_management(path, command, None, &mut |_| {})
}

fn request_at_with_management(
    path: &Path,
    command: &str,
    management: Option<crate::management::Request>,
    on_progress: &mut dyn FnMut(String),
) -> Result<serde_json::Value, String> {
    request_at_deadline(path, command, management, on_progress, None)
}

pub(crate) fn status_with_timeout(timeout: Duration) -> Result<Option<serde_json::Value>, String> {
    let home = std::env::var_os("HOME").ok_or("HOME is not set")?;
    status_at_with_timeout(
        &PathBuf::from(home).join(".config/barman/run/barman.sock"),
        timeout,
    )
}

fn status_at_with_timeout(
    path: &Path,
    timeout: Duration,
) -> Result<Option<serde_json::Value>, String> {
    let deadline = Instant::now() + timeout;
    let address =
        socket2::SockAddr::unix(path).map_err(|e| format!("invalid Barman socket path: {e}"))?;
    let socket = socket2::Socket::new(socket2::Domain::UNIX, socket2::Type::STREAM, None)
        .map_err(|e| format!("cannot create Barman status socket: {e}"))?;
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return Err("Barman status deadline expired before connecting".into());
    }
    match socket.connect_timeout(&address, remaining) {
        Ok(()) => {}
        Err(error)
            if matches!(
                error.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused
            ) =>
        {
            return Ok(None)
        }
        Err(error) => return Err(format!("cannot connect to Barman: {error}")),
    }
    let fd: std::os::fd::OwnedFd = socket.into();
    request_on_stream(fd.into(), "status", None, &mut |_| {}, Some(deadline)).map(Some)
}

fn request_at_deadline(
    path: &Path,
    command: &str,
    management: Option<crate::management::Request>,
    on_progress: &mut dyn FnMut(String),
    deadline: Option<Instant>,
) -> Result<serde_json::Value, String> {
    let stream = UnixStream::connect(path).map_err(|e| format!("cannot connect to Barman: {e}"))?;
    request_on_stream(stream, command, management, on_progress, deadline)
}

fn request_on_stream(
    mut stream: UnixStream,
    command: &str,
    management: Option<crate::management::Request>,
    on_progress: &mut dyn FnMut(String),
    deadline: Option<Instant>,
) -> Result<serde_json::Value, String> {
    if deadline.is_some() {
        stream.set_nonblocking(true).map_err(|e| e.to_string())?;
    } else {
        stream
            .set_read_timeout(Some(CLIENT_TIMEOUT))
            .map_err(|e| e.to_string())?;
        stream
            .set_write_timeout(Some(CLIENT_TIMEOUT))
            .map_err(|e| e.to_string())?;
    }
    let body = serde_json::to_vec(&Request {
        version: PROTOCOL_VERSION,
        command: command.into(),
        management,
    })
    .map_err(|e| e.to_string())?;
    if body.len() > MAX_FRAME {
        return Err("request exceeds 4096-byte frame limit".into());
    }
    write_with_deadline(&mut stream, &(body.len() as u32).to_be_bytes(), deadline)
        .and_then(|_| write_with_deadline(&mut stream, &body, deadline))
        .map_err(|e| format!("request outcome unknown: cannot send complete request: {e}"))?;
    let mut plugin_chunks = String::new();
    loop {
        let mut prefix = [0; 4];
        read_with_deadline(&mut stream, &mut prefix, deadline)
            .map_err(|e| format!("request outcome unknown: cannot read response length: {e}"))?;
        let len = u32::from_be_bytes(prefix) as usize;
        if len > MAX_FRAME {
            return Err("request outcome unknown: response frame exceeded size limit".into());
        }
        let mut bytes = vec![0; len];
        read_with_deadline(&mut stream, &mut bytes, deadline)
            .map_err(|e| format!("request outcome unknown: cannot read response: {e}"))?;
        let value: serde_json::Value = serde_json::from_slice(&bytes)
            .map_err(|e| format!("request outcome unknown: invalid response: {e}"))?;
        if let Some(chunk) = value.get("plugins_chunk").and_then(|value| value.as_str()) {
            if command != "plugins" {
                return Err("request outcome unknown: unexpected plugin data".into());
            }
            plugin_chunks.push_str(chunk);
            continue;
        }
        if let Some(progress) = value.get("progress").and_then(|value| value.as_str()) {
            on_progress(progress.to_string());
            continue;
        }
        let response: Response = serde_json::from_value(value)
            .map_err(|e| format!("request outcome unknown: invalid response: {e}"))?;
        if !response.ok {
            return Err(response.message);
        }
        if !plugin_chunks.is_empty() {
            return serde_json::from_str(&plugin_chunks)
                .map_err(|e| format!("request outcome unknown: invalid plugin list: {e}"));
        }
        return Ok(response
            .data
            .unwrap_or(serde_json::Value::String(response.message)));
    }
}

fn wait_for_socket(
    stream: &UnixStream,
    events: libc::c_short,
    deadline: Instant,
) -> std::io::Result<()> {
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "status deadline expired",
            ));
        }
        let timeout_ms = (remaining.as_millis() + 1).min(i32::MAX as u128) as i32;
        let mut descriptor = libc::pollfd {
            fd: stream.as_raw_fd(),
            events,
            revents: 0,
        };
        // SAFETY: descriptor is valid for one pollfd and the stream owns its descriptor
        // for the whole call. Poll neither retains the pointer nor changes ownership.
        let ready = unsafe { libc::poll(&mut descriptor, 1, timeout_ms) };
        if ready > 0 {
            return Ok(());
        }
        if ready < 0 {
            let error = std::io::Error::last_os_error();
            if error.kind() != std::io::ErrorKind::Interrupted {
                return Err(error);
            }
        }
    }
}

fn read_with_deadline(
    stream: &mut UnixStream,
    mut bytes: &mut [u8],
    deadline: Option<Instant>,
) -> std::io::Result<()> {
    let Some(deadline) = deadline else {
        return stream.read_exact(bytes);
    };
    while !bytes.is_empty() {
        wait_for_socket(stream, libc::POLLIN, deadline)?;
        match stream.read(bytes) {
            Ok(0) => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::UnexpectedEof,
                    "response closed",
                ))
            }
            Ok(n) => bytes = &mut bytes[n..],
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::Interrupted | std::io::ErrorKind::WouldBlock
                ) =>
            {
                continue
            }
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

fn write_with_deadline(
    stream: &mut UnixStream,
    mut bytes: &[u8],
    deadline: Option<Instant>,
) -> std::io::Result<()> {
    let Some(deadline) = deadline else {
        return stream.write_all(bytes);
    };
    while !bytes.is_empty() {
        wait_for_socket(stream, libc::POLLOUT, deadline)?;
        match stream.write(bytes) {
            Ok(0) => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::WriteZero,
                    "request closed",
                ))
            }
            Ok(n) => bytes = &bytes[n..],
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::Interrupted | std::io::ErrorKind::WouldBlock
                ) =>
            {
                continue
            }
            Err(e) => return Err(e),
        }
    }
    Ok(())
}
pub fn launch_agent_plist(
    executable: &Path,
    config: &Path,
    log_dir: &Path,
) -> Result<String, String> {
    let executable = executable
        .canonicalize()
        .map_err(|e| format!("resolve executable: {e}"))?;
    let config = config
        .canonicalize()
        .map_err(|e| format!("resolve config: {e}"))?;
    if !executable.is_absolute() || !config.is_absolute() {
        return Err("launch agent paths must be absolute".into());
    }
    let label = LAUNCH_AGENT_LABEL;
    Ok(format!("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n<plist version=\"1.0\"><dict>\n<key>Label</key><string>{label}</string>\n<key>ProgramArguments</key><array><string>{}</string><string>server</string><string>run</string><string>--config</string><string>{}</string></array>\n<key>RunAtLoad</key><true/>\n<key>KeepAlive</key><false/>\n<key>StandardOutPath</key><string>{}/barman.log</string>\n<key>StandardErrorPath</key><string>{}/barman.log</string>\n</dict></plist>\n", xml_escape(&executable.to_string_lossy()), xml_escape(&config.to_string_lossy()), xml_escape(&log_dir.to_string_lossy()), xml_escape(&log_dir.to_string_lossy())))
}
fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('\"', "&quot;")
        .replace('\'', "&apos;")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn oversized_status_and_plugin_list_are_decodable() {
        let dir = std::env::temp_dir().join(format!("barman-large-ipc-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let host = HostRuntime::acquire_at(&dir).unwrap();
        let plugins: Vec<_> = (0..100)
            .map(|i| {
                (
                    format!("plugin-{i}-{}", "界".repeat(60)),
                    "running".to_string(),
                )
            })
            .collect();
        {
            let mut snapshot = host.snapshot.write().unwrap();
            snapshot.state = "degraded".into();
            snapshot.plugins = plugins.clone();
            snapshot.diagnostics = vec!["😃\"".repeat(2000); 30];
        }
        let socket = dir.join("barman.sock");
        let status = request_at(&socket, "status").unwrap();
        assert_eq!(status["state"], "degraded");
        assert!(status["diagnostics_omitted"].as_u64().unwrap() > 0);
        assert!(status["plugins_omitted"].as_u64().unwrap() > 0);
        assert_eq!(
            request_at(&socket, "plugins").unwrap(),
            serde_json::to_value(plugins).unwrap()
        );
        drop(host);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn oversized_control_error_remains_known_rejection() {
        let (mut writer, mut reader) = UnixStream::pair().unwrap();
        write_response(
            &mut writer,
            Response {
                ok: false,
                message: "界\"".repeat(5000),
                data: None,
            },
        )
        .unwrap();
        let mut prefix = [0; 4];
        reader.read_exact(&mut prefix).unwrap();
        let mut bytes = vec![0; u32::from_be_bytes(prefix) as usize];
        reader.read_exact(&mut bytes).unwrap();
        let response: Response = serde_json::from_slice(&bytes).unwrap();
        assert!(!response.ok);
        assert!(response.message.contains("diagnostic truncated"));
    }

    #[test]
    fn stalled_status_read_obeys_deadline() {
        let (client, mut server) = UnixStream::pair().unwrap();
        let worker = std::thread::spawn(move || {
            let _ = read_request(&mut server);
            std::thread::sleep(Duration::from_millis(250));
        });
        let start = Instant::now();
        let error = request_on_stream(
            client,
            "status",
            None,
            &mut |_| {},
            Some(start + Duration::from_millis(40)),
        )
        .unwrap_err();
        assert!(error.contains("cannot read response"));
        assert!(start.elapsed() < Duration::from_millis(200));
        worker.join().unwrap();
    }

    #[test]
    fn deadline_client_reads_status_after_server_closes_reply() {
        let dir = PathBuf::from(format!("/tmp/barman-reply-{}", std::process::id()));
        let host = HostRuntime::acquire_at(&dir).unwrap();
        let path = dir.join("barman.sock");
        for _ in 0..5 {
            let status = status_at_with_timeout(&path, Duration::from_secs(3))
                .unwrap()
                .unwrap();
            assert_eq!(status["state"], "starting");
        }
        drop(host);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn status_deadline_applies_to_a_real_socket_with_no_acceptor() {
        let path = PathBuf::from(format!("/tmp/barman-probe-{}.sock", std::process::id()));
        let listener = UnixListener::bind(&path).unwrap();
        // SAFETY: this live Unix listener owns the descriptor; reducing the backlog
        // makes repeated client probes exercise a full accept queue without any peers.
        assert_eq!(unsafe { libc::listen(listener.as_raw_fd(), 1) }, 0);
        let budget = Duration::from_millis(40);
        let expired = status_at_with_timeout(&path, Duration::ZERO);
        let started = Instant::now();
        let probes: Vec<_> = (0..5)
            .map(|_| status_at_with_timeout(&path, budget))
            .collect();
        let elapsed = started.elapsed();
        drop(listener);
        fs::remove_file(path).unwrap();
        assert!(expired.unwrap_err().contains("before connecting"));
        assert!(probes
            .into_iter()
            .all(|result| !matches!(result, Ok(Some(_)))));
        assert!(
            elapsed < Duration::from_secs(2),
            "status probes stalled for {elapsed:?}"
        );
    }

    #[test]
    fn request_frames_reject_oversized_and_unknown_fields() {
        let (mut writer, mut reader) = UnixStream::pair().unwrap();
        writer
            .write_all(&((MAX_FRAME as u32 + 1).to_be_bytes()))
            .unwrap();
        assert!(read_request(&mut reader).unwrap_err().contains("outside"));
        let (mut writer, mut reader) = UnixStream::pair().unwrap();
        let body = br#"{"version":1,"command":"status","extra":1}"#;
        writer
            .write_all(&(body.len() as u32).to_be_bytes())
            .unwrap();
        writer.write_all(body).unwrap();
        assert!(read_request(&mut reader)
            .unwrap_err()
            .contains("invalid request JSON"));
    }

    #[test]
    fn management_request_reaches_host_and_propagates_rejection() {
        let dir =
            std::env::temp_dir().join(format!("barman-management-ipc-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let host = HostRuntime::acquire_at(&dir).unwrap();
        let socket = dir.join("barman.sock");
        let progress = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let progress_client = std::sync::Arc::clone(&progress);
        let client = std::thread::spawn(move || {
            request_at_with_management(
                &socket,
                "manage",
                Some(crate::management::Request {
                    config_path: "/tmp/config.toml".into(),
                    operation: crate::management::Operation::Remove { id: "clock".into() },
                    verbose: false,
                }),
                &mut |line| progress_client.lock().unwrap().push(line),
            )
        });
        match host
            .commands
            .as_ref()
            .unwrap()
            .recv_timeout(Duration::from_secs(2))
            .unwrap()
        {
            Command::Manage(request, reply, progress) => {
                assert_eq!(request.config_path, "/tmp/config.toml");
                assert!(
                    matches!(request.operation, crate::management::Operation::Remove { id } if id == "clock")
                );
                progress.send("checking candidate".into()).unwrap();
                reply.send(Err("candidate rejected".into())).unwrap();
            }
            _ => panic!("expected management request"),
        }
        assert!(client
            .join()
            .unwrap()
            .unwrap_err()
            .contains("candidate rejected"));
        assert_eq!(*progress.lock().unwrap(), ["checking candidate"]);
        drop(host);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn malformed_response_after_dispatch_is_unknown() {
        let dir = std::env::temp_dir().join(format!("barman-bad-response-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir(&dir).unwrap();
        let socket = dir.join("socket");
        let listener = UnixListener::bind(&socket).unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            assert_eq!(read_request(&mut stream).unwrap().command, "manage");
            stream.write_all(&3u32.to_be_bytes()).unwrap();
            stream.write_all(b"bad").unwrap();
        });
        let error = request_at_with_management(
            &socket,
            "manage",
            Some(crate::management::Request {
                config_path: "/tmp/config.toml".into(),
                operation: crate::management::Operation::Remove { id: "clock".into() },
                verbose: false,
            }),
            &mut |_| {},
        )
        .unwrap_err();
        assert!(error.contains("outcome unknown"), "{error}");
        server.join().unwrap();
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn host_slot_excludes_start_without_binding_an_endpoint() {
        let dir = std::env::temp_dir().join(format!("barman-slot-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let slot = HostSlot::try_acquire_at(&dir).unwrap().unwrap();
        assert!(!dir.join("barman.sock").exists());
        assert!(HostSlot::try_acquire_at(&dir).unwrap().is_none());
        assert!(HostRuntime::acquire_at(&dir).is_err());
        drop(slot);
        drop(HostRuntime::acquire_at(&dir).unwrap());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn isolated_host_authenticates_and_routes_status_reload_stop_and_restart() {
        let dir = std::env::temp_dir().join(format!(
            "barman-test-{}-{}",
            unsafe { libc::geteuid() },
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        let runtime = HostRuntime::acquire_at(&dir).unwrap();
        let duplicate = match HostRuntime::acquire_at(&dir) {
            Ok(host) => {
                drop(host);
                panic!("duplicate host acquired lock");
            }
            Err(error) => error,
        };
        assert!(duplicate.contains("already running"));
        runtime.snapshot.write().unwrap().state = "running".into();
        runtime.snapshot.write().unwrap().plugins = vec![("clock".into(), "running".into())];
        let socket = dir.join("barman.sock");
        assert_eq!(
            fs::symlink_metadata(&socket).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(request_at(&socket, "status").unwrap()["state"], "running");
        assert_eq!(request_at(&socket, "plugins").unwrap()[0][0], "clock");

        let (commands, response) = (runtime.commands.as_ref().unwrap(), "reload");
        let (result_tx, result_rx) = mpsc::channel();
        let socket_for_reload = socket.clone();
        let client =
            std::thread::spawn(move || result_tx.send(request_at(&socket_for_reload, response)));
        match commands.recv_timeout(Duration::from_secs(2)).unwrap() {
            Command::Reload(reply) => {
                let _ = reply.send(Err("candidate invalid".into()));
            }
            _ => panic!("expected reload"),
        }
        assert!(client.join().unwrap().is_ok());
        assert!(result_rx
            .recv()
            .unwrap()
            .unwrap_err()
            .contains("candidate invalid"));
        // A rejected reload does not mutate the active status snapshot.
        assert_eq!(request_at(&socket, "status").unwrap()["state"], "running");

        let socket_for_success = socket.clone();
        let client = std::thread::spawn(move || request_at(&socket_for_success, "reload"));
        match commands.recv_timeout(Duration::from_secs(2)).unwrap() {
            Command::Reload(reply) => {
                let _ = reply.send(Ok(()));
            }
            _ => panic!("expected successful reload"),
        }
        assert!(client.join().unwrap().is_ok());

        let socket_for_stop = socket.clone();
        let client = std::thread::spawn(move || request_at(&socket_for_stop, "stop"));
        match commands.recv_timeout(Duration::from_secs(2)).unwrap() {
            Command::Stop(reply) => {
                let _ = reply.send(Ok(()));
            }
            _ => panic!("expected stop"),
        }
        assert_eq!(
            client.join().unwrap().unwrap(),
            serde_json::Value::String("stop completed".into())
        );
        drop(runtime);
        assert!(!socket.exists());
        let restarted = HostRuntime::acquire_at(&dir).unwrap();
        drop(restarted);
        let _ = fs::remove_dir_all(dir);
    }
    #[test]
    fn pending_reload_does_not_block_accepting_stop() {
        let dir = std::env::temp_dir().join(format!(
            "barman-pending-stop-{}-{}",
            unsafe { libc::geteuid() },
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        let runtime = HostRuntime::acquire_at(&dir).unwrap();
        let socket = dir.join("barman.sock");
        let reload_socket = socket.clone();
        let reload_client = std::thread::spawn(move || request_at(&reload_socket, "reload"));
        let reload_reply = match runtime
            .commands
            .as_ref()
            .unwrap()
            .recv_timeout(Duration::from_secs(2))
            .unwrap()
        {
            Command::Reload(reply) => reply,
            _ => panic!("expected pending reload"),
        };

        let stop_socket = socket.clone();
        let stop_client = std::thread::spawn(move || request_at(&stop_socket, "stop"));
        let stop_reply = match runtime
            .commands
            .as_ref()
            .unwrap()
            .recv_timeout(Duration::from_secs(2))
            .expect("stop must be accepted while reload reply is pending")
        {
            Command::Stop(reply) => reply,
            _ => panic!("expected stop after pending reload"),
        };
        stop_reply.send(Ok(())).unwrap();
        assert!(stop_client.join().unwrap().is_ok());
        reload_reply
            .send(Err("test reload rejected".into()))
            .unwrap();
        assert!(reload_client
            .join()
            .unwrap()
            .unwrap_err()
            .contains("test reload rejected"));
        drop(runtime);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn launch_agent_escapes_paths_and_does_not_keepalive() {
        let dir = std::env::temp_dir().join(format!("barman plist & {}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let executable = std::env::current_exe().unwrap();
        let config = executable.clone();
        let plist = launch_agent_plist(&executable, &config, &dir).unwrap();
        assert!(plist.contains("<key>KeepAlive</key><false/>"));
        assert!(plist.contains("ProgramArguments"));
        assert!(plist.contains("barman plist &amp; "));
        let _ = fs::remove_dir_all(dir);
    }
}
