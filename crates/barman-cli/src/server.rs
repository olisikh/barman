use serde::Serialize;
use std::{
    os::unix::{
        fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
        prelude::AsRawFd,
        process::CommandExt,
    },
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

use crate::daemon::LAUNCH_AGENT_LABEL;

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct ServerStatus {
    pub launch_agent_installed: bool,
    pub launch_agent_loaded: bool,
    pub launch_agent_running: bool,
    pub host_running: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host_state: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub diagnostics: Vec<String>,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub diagnostics_omitted: u64,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub plugins_omitted: u64,
    pub detail: String,
}

fn is_zero(value: &u64) -> bool {
    *value == 0
}

#[derive(Debug)]
struct LaunchctlResult {
    success: bool,
    stdout: String,
    stderr: String,
}

type Runner<'a> = dyn Fn(&[String]) -> Result<LaunchctlResult, String> + 'a;

pub fn run(args: &[String]) -> Result<String, String> {
    let action = args.first().ok_or(
        "usage: barman server <run|start|status|plugins|reload|restart|stop|install> [options]",
    )?;
    if action == "help" || action == "--help" || action == "-h" {
        return Ok("usage: barman server <run|start|status|plugins|reload|restart|stop|install> [options]\nstart runs directly if no plist is installed; install writes the login LaunchAgent; start after install loads it".into());
    }
    if action == "install" {
        crate::install_launch_agent(&args[1..])?;
        return Ok(String::new());
    }
    if action == "run" {
        crate::run_host(&args[1..])?;
        return Ok(String::new());
    }
    let options = parse_options(&args[1..])?;
    let runner = |arguments: &[String]| execute_launchctl(arguments);
    match action.as_str() {
        "status" => {
            let status = server_status(&options.plist, &runner)?;
            serde_json::to_string_pretty(&status).map_err(|error| error.to_string())
        }
        "plugins" | "reload" => {
            let data = crate::daemon::request(action)?;
            serde_json::to_string_pretty(&data).map_err(|error| error.to_string())
        }
        "start" => start_server(&options, &runner),
        "stop" => stop_server(&options.plist, &runner),
        "restart" => restart_server(&options, &runner),
        _ => Err(format!(
            "unknown server action `{action}`; expected run, start, status, plugins, reload, restart, stop, or install"
        )),
    }
}

struct Options {
    plist: PathBuf,
    config: Option<PathBuf>,
}
fn parse_options(args: &[String]) -> Result<Options, String> {
    let mut plist = default_plist_path()?;
    let mut config = None;
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--plist" => {
                index += 1;
                plist = PathBuf::from(args.get(index).ok_or("--plist requires a path")?);
            }
            "--config" | "-c" => {
                index += 1;
                config = Some(PathBuf::from(
                    args.get(index).ok_or("--config requires a path")?,
                ));
            }
            other => return Err(format!("unknown server argument `{other}`")),
        }
        index += 1;
    }
    Ok(Options { plist, config })
}
fn default_plist_path() -> Result<PathBuf, String> {
    let home = std::env::var_os("HOME").ok_or("HOME is not set")?;
    Ok(PathBuf::from(home).join("Library/LaunchAgents/com.barman.agent.plist"))
}
fn default_log_path() -> Result<PathBuf, String> {
    let home = std::env::var_os("HOME").ok_or("HOME is not set")?;
    Ok(PathBuf::from(home).join("Library/Logs/Barman/barman.log"))
}

fn execute_launchctl(arguments: &[String]) -> Result<LaunchctlResult, String> {
    let output = Command::new("/bin/launchctl")
        .args(arguments)
        .output()
        .map_err(|error| format!("execute /bin/launchctl: {error}"))?;
    Ok(LaunchctlResult {
        success: output.status.success(),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    })
}
fn domain_and_target() -> (String, String) {
    let domain = format!("gui/{}", unsafe { libc::geteuid() });
    let target = format!("{domain}/{LAUNCH_AGENT_LABEL}");
    (domain, target)
}

fn launch_agent_status(
    plist: &Path,
    target: &str,
    runner: &Runner<'_>,
) -> Result<LaunchAgentStatus, String> {
    let installed = match std::fs::symlink_metadata(plist) {
        Ok(metadata) if metadata.is_file() && metadata.uid() == unsafe { libc::geteuid() } => true,
        Ok(_) => {
            return Err(format!(
                "refusing unsafe LaunchAgent plist {}",
                plist.display()
            ))
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
        Err(error) => {
            return Err(format!(
                "inspect LaunchAgent plist {}: {error}",
                plist.display()
            ))
        }
    };
    let output = runner(&["print".into(), target.into()])?;
    if output.success {
        let body = format!("{}\n{}", output.stdout, output.stderr);
        let pid = body.lines().find_map(|line| {
            line.trim()
                .strip_prefix("pid = ")
                .and_then(|pid| pid.trim().parse::<u32>().ok())
                .filter(|pid| *pid > 0)
        });
        let running = body.lines().any(|line| line.trim() == "state = running") || pid.is_some();
        Ok(LaunchAgentStatus {
            installed,
            loaded: true,
            running,
            pid,
        })
    } else if is_not_loaded(&output) {
        Ok(LaunchAgentStatus {
            installed,
            loaded: false,
            running: false,
            pid: None,
        })
    } else {
        Err(format_launchctl_failure("print", &output))
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct LaunchAgentStatus {
    installed: bool,
    loaded: bool,
    running: bool,
    pid: Option<u32>,
}

fn is_not_loaded(output: &LaunchctlResult) -> bool {
    let text = format!("{} {}", output.stdout, output.stderr).to_ascii_lowercase();
    [
        "could not find service",
        "service not found",
        "no such process",
        "not loaded",
    ]
    .iter()
    .any(|needle| text.contains(needle))
}
fn server_status(plist: &Path, runner: &Runner<'_>) -> Result<ServerStatus, String> {
    let (_, target) = domain_and_target();
    let launch_agent = launch_agent_status(plist, &target, runner)?;
    let host = host_status()?;
    let host_running = host.is_some();
    let host_state = host
        .as_ref()
        .and_then(|value| value.get("state"))
        .and_then(|value| value.as_str())
        .map(str::to_owned);
    let diagnostics: Vec<String> = host
        .as_ref()
        .and_then(|value| value.get("diagnostics"))
        .and_then(|value| value.as_array())
        .map(|values| {
            values
                .iter()
                .filter_map(|value| value.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();
    let mut detail = match (
        launch_agent.installed,
        launch_agent.loaded,
        launch_agent.running,
        host_running,
    ) {
        (true, true, true, true) => "LaunchAgent loaded; Barman host responding",
        (true, true, false, false) => "LaunchAgent loaded but Barman host is not responding",
        (true, false, _, true) => {
            "Barman host running outside launchd; LaunchAgent installed but not loaded"
        }
        (true, false, _, false) => "LaunchAgent installed but not loaded",
        (false, _, _, true) => "Barman host running directly; no LaunchAgent installed",
        (false, _, _, false) => "Barman is stopped; no LaunchAgent installed",
        (true, true, _, true) => "LaunchAgent loaded; Barman host responding",
        (true, true, _, false) => "LaunchAgent loaded but Barman host is not responding",
    }
    .to_string();
    if host_running
        && (!diagnostics.is_empty()
            || host
                .as_ref()
                .and_then(|v| v.get("diagnostics_omitted"))
                .and_then(|v| v.as_u64())
                .unwrap_or(0)
                > 0)
    {
        detail.push_str("; host is running with errors");
    }
    Ok(ServerStatus {
        launch_agent_installed: launch_agent.installed,
        launch_agent_loaded: launch_agent.loaded,
        launch_agent_running: launch_agent.running,
        host_running,
        host_state,
        diagnostics,
        diagnostics_omitted: host
            .as_ref()
            .and_then(|v| v.get("diagnostics_omitted"))
            .and_then(|v| v.as_u64())
            .unwrap_or(0),
        plugins_omitted: host
            .as_ref()
            .and_then(|v| v.get("plugins_omitted"))
            .and_then(|v| v.as_u64())
            .unwrap_or(0),
        detail,
    })
}

fn start_server(options: &Options, runner: &Runner<'_>) -> Result<String, String> {
    let host = crate::daemon::status_with_timeout(Duration::from_secs(10))?;
    if let Some(host) = host.as_ref() {
        let (_, target) = domain_and_target();
        let launch = launch_agent_status(&options.plist, &target, runner)?;
        if !launch.installed && !launch.loaded {
            let pid = host
                .get("pid")
                .and_then(|v| v.as_u64())
                .and_then(|v| u32::try_from(v).ok())
                .ok_or("host status has invalid PID")?;
            wait_for_direct_ready(pid, Duration::from_secs(10), |_| Ok(false))?;
        }
    }
    start_server_with_host(options, runner, host.is_some(), start_direct, || {
        wait_for_launch_agent_ready(&options.plist, runner)
    })
}

fn start_server_with_host(
    options: &Options,
    runner: &Runner<'_>,
    host_running: bool,
    direct_start: impl Fn(Option<&Path>) -> Result<String, String>,
    wait_ready: impl Fn() -> Result<(), String>,
) -> Result<String, String> {
    let (_, target) = domain_and_target();
    let launch_agent = launch_agent_status(&options.plist, &target, runner)?;
    if launch_agent.installed && options.config.is_some() {
        return Err("--config cannot override an installed LaunchAgent; run `barman server install --config PATH` first".into());
    }
    if launch_agent.loaded {
        if host_running {
            if launch_agent.running {
                wait_ready()?;
                return Ok("Barman server is already running under launchd and responding".into());
            }
            return Err("Barman is running directly while its LaunchAgent is loaded but stopped; run `barman server restart` to hand over safely".into());
        }
        execute_checked(runner, vec!["kickstart".into(), "-k".into(), target])?;
        wait_ready()?;
        return Ok("Barman LaunchAgent started and responding".into());
    }
    if launch_agent.installed {
        if host_running {
            return Err("Barman is already running outside launchd; run `barman server restart` to hand it over".into());
        }
        let (domain, _) = domain_and_target();
        execute_checked(
            runner,
            vec![
                "bootstrap".into(),
                domain,
                options.plist.display().to_string(),
            ],
        )?;
        wait_ready()?;
        return Ok("Barman LaunchAgent loaded, started and responding".into());
    }
    if host_running {
        return Ok("Barman server is already running directly (no LaunchAgent installed)".into());
    }
    direct_start(options.config.as_deref())
}

fn stop_server(plist: &Path, runner: &Runner<'_>) -> Result<String, String> {
    let (_, target) = domain_and_target();
    let launch_agent = launch_agent_status(plist, &target, runner)?;
    let host_running = if launch_agent.loaded {
        false
    } else {
        host_status()?.is_some()
    };
    stop_server_with_host(runner, launch_agent, host_running, stop_direct_host, || {
        wait_for_launch_agent_shutdown(plist, &target, runner)
    })
}

fn stop_server_with_host(
    runner: &Runner<'_>,
    launch_agent: LaunchAgentStatus,
    host_running: bool,
    stop_direct: impl FnOnce() -> Result<(), String>,
    wait_stopped: impl FnOnce() -> Result<(), String>,
) -> Result<String, String> {
    let (_, target) = domain_and_target();
    if launch_agent.loaded {
        execute_checked(runner, vec!["bootout".into(), target.clone()])?;
        wait_stopped()?;
        return Ok("Barman LaunchAgent stopped and unloaded; host runtime lock released".into());
    }
    if host_running {
        stop_direct()?;
        return Ok("Barman server stopped".into());
    }
    Ok("Barman server is already stopped".into())
}

fn restart_server(options: &Options, runner: &Runner<'_>) -> Result<String, String> {
    let (_, target) = domain_and_target();
    let launch_agent = launch_agent_status(&options.plist, &target, runner)?;
    let host_running = if launch_agent.loaded {
        false
    } else {
        host_status()?.is_some()
    };
    restart_server_with_host(
        options,
        runner,
        launch_agent,
        host_running,
        stop_direct_host,
        start_direct,
        || wait_for_lock_release(Duration::from_secs(5), host_lock_is_released),
        || wait_for_launch_agent_ready(&options.plist, runner),
    )
}

#[allow(clippy::too_many_arguments)] // Dependencies are explicit seams for isolated lifecycle tests.
fn restart_server_with_host(
    options: &Options,
    runner: &Runner<'_>,
    launch_agent: LaunchAgentStatus,
    host_running: bool,
    stop_direct: impl Fn() -> Result<(), String>,
    direct_start: impl Fn(Option<&Path>) -> Result<String, String>,
    wait_lock_release: impl Fn() -> Result<(), String>,
    wait_ready: impl Fn() -> Result<(), String>,
) -> Result<String, String> {
    let (_, target) = domain_and_target();
    if launch_agent.loaded && !launch_agent.installed {
        return Err(format!("LaunchAgent is loaded but the plist is missing at {}; pass --plist PATH to restart it safely", options.plist.display()));
    }
    if launch_agent.installed {
        if options.config.is_some() {
            return Err("--config cannot override an installed LaunchAgent; run `barman server install --config PATH` first".into());
        }
        if launch_agent.loaded {
            execute_checked(runner, vec!["bootout".into(), target])?;
        } else if host_running {
            stop_direct()?;
        }
        wait_lock_release()?;
        let (domain, _) = domain_and_target();
        execute_checked(
            runner,
            vec![
                "bootstrap".into(),
                domain,
                options.plist.display().to_string(),
            ],
        )?;
        wait_ready()?;
        return Ok("Barman LaunchAgent restarted and responding".into());
    }
    if host_running {
        stop_direct()?;
    }
    direct_start(options.config.as_deref())
}

fn wait_for_matching_host(
    timeout: Duration,
    mut inspect: impl FnMut(Duration) -> Result<(LaunchAgentStatus, Option<serde_json::Value>), String>,
) -> Result<(), String> {
    let deadline = Instant::now() + timeout;
    loop {
        let (launch, host) = inspect(deadline.saturating_duration_since(Instant::now()))?;
        if launch.running {
            if let (Some(expected_pid), Some(host)) = (launch.pid, host.as_ref()) {
                if host_is_ready(host, expected_pid) && Instant::now() <= deadline {
                    return Ok(());
                }
            }
        }
        if Instant::now() >= deadline {
            return Err(format!(
                "Barman LaunchAgent did not become ready with matching host IPC within {} seconds",
                timeout.as_secs()
            ));
        }
        std::thread::sleep(
            Duration::from_millis(100).min(deadline.saturating_duration_since(Instant::now())),
        );
    }
}

fn host_is_ready(host: &serde_json::Value, pid: u32) -> bool {
    host.get("pid").and_then(|v| v.as_u64()) == Some(u64::from(pid))
        && matches!(
            host.get("state").and_then(|v| v.as_str()),
            Some("running" | "degraded")
        )
}

fn wait_for_launch_agent_ready(plist: &Path, runner: &Runner<'_>) -> Result<(), String> {
    let (_, target) = domain_and_target();
    wait_for_matching_host(Duration::from_secs(10), |remaining| {
        let started = Instant::now();
        let launch = launch_agent_status(plist, &target, runner)?;
        let remaining = remaining.saturating_sub(started.elapsed());
        let host = if remaining.is_zero() {
            None
        } else {
            crate::daemon::status_with_timeout(remaining).ok().flatten()
        };
        Ok((launch, host))
    })
}

const HOST_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(5);

fn wait_for_stop_condition(
    timeout: Duration,
    mut inspect_unloaded: impl FnMut() -> Result<bool, String>,
    mut inspect_lock_released: impl FnMut() -> Result<bool, String>,
) -> Result<(), String> {
    let deadline = Instant::now() + timeout;
    loop {
        let unloaded = inspect_unloaded()?;
        let lock_released = inspect_lock_released()?;
        if unloaded && lock_released {
            return Ok(());
        }
        if Instant::now() >= deadline {
            if !unloaded {
                return Err(format!(
                    "launchctl bootout succeeded but Barman LaunchAgent remained loaded after {} seconds",
                    timeout.as_secs()
                ));
            }
            return Err(format!(
                "Barman LaunchAgent unloaded but host runtime lock was not released within {} seconds; socket cleanup may still be pending",
                timeout.as_secs()
            ));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn wait_for_launch_agent_shutdown(
    plist: &Path,
    target: &str,
    runner: &Runner<'_>,
) -> Result<(), String> {
    wait_for_stop_condition(
        HOST_SHUTDOWN_TIMEOUT,
        || launch_agent_status(plist, target, runner).map(|status| !status.loaded),
        host_lock_is_released,
    )
}

fn stop_direct_host() -> Result<(), String> {
    if host_status()?.is_none() {
        return Ok(());
    }
    crate::daemon::request("stop")?;
    wait_for_lock_release(Duration::from_secs(5), host_lock_is_released)
}

fn wait_for_lock_release(
    timeout: Duration,
    mut check: impl FnMut() -> Result<bool, String>,
) -> Result<(), String> {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if check()? {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    if check()? {
        Ok(())
    } else {
        Err(format!(
            "Barman host did not release its runtime lock within {} seconds",
            timeout.as_secs()
        ))
    }
}

fn host_lock_is_released() -> Result<bool, String> {
    let home = std::env::var_os("HOME").ok_or("HOME is not set")?;
    let path = PathBuf::from(home).join(".config/barman/run/barman.lock");
    let lock = match std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(&path)
    {
        Ok(lock) => lock,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(true),
        Err(error) => return Err(format!("open Barman runtime lock: {error}")),
    };
    let metadata = lock
        .metadata()
        .map_err(|error| format!("inspect Barman runtime lock: {error}"))?;
    if !metadata.is_file() || metadata.uid() != unsafe { libc::geteuid() } {
        return Err("refusing unsafe Barman runtime lock".into());
    }
    let result = unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
    if result == 0 {
        unsafe {
            libc::flock(lock.as_raw_fd(), libc::LOCK_UN);
        }
        Ok(true)
    } else {
        let error = std::io::Error::last_os_error();
        if error.kind() == std::io::ErrorKind::WouldBlock {
            Ok(false)
        } else {
            Err(format!("probe Barman runtime lock: {error}"))
        }
    }
}

fn host_status() -> Result<Option<serde_json::Value>, String> {
    crate::daemon::status_with_timeout(Duration::from_secs(3))
}

fn start_direct(config: Option<&Path>) -> Result<String, String> {
    let config = match config {
        Some(path) => path.to_path_buf(),
        None => crate::default_config()?,
    };
    let executable =
        std::env::current_exe().map_err(|error| format!("resolve barman executable: {error}"))?;
    let log_path = default_log_path()?;
    let parent = log_path.parent().ok_or("log path has no parent")?;
    crate::ensure_owned_directory(parent)?;
    let log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(&log_path)
        .map_err(|error| format!("open server log {}: {error}", log_path.display()))?;
    let metadata = log
        .metadata()
        .map_err(|error| format!("inspect server log: {error}"))?;
    if !metadata.is_file() || metadata.uid() != unsafe { libc::geteuid() } {
        return Err("refusing unsafe server log path".into());
    }
    log.set_permissions(std::fs::Permissions::from_mode(0o600))
        .map_err(|error| format!("secure server log: {error}"))?;
    let stderr = log
        .try_clone()
        .map_err(|error| format!("duplicate server log handle: {error}"))?;
    let mut child = Command::new(executable)
        .arg("server")
        .arg("run")
        .arg("--config")
        .arg(&config)
        .stdin(Stdio::null())
        .stdout(Stdio::from(log))
        .stderr(Stdio::from(stderr))
        .process_group(0)
        .spawn()
        .map_err(|error| format!("start Barman server process: {error}"))?;
    let pid = child.id();
    let result = wait_for_direct_ready(pid, Duration::from_secs(10), |_| {
        child
            .try_wait()
            .map(|exit| exit.is_some())
            .map_err(|error| format!("check Barman server startup: {error}"))
    });
    match result {
        Ok(()) => Ok(format!("Barman server started directly (pid {pid})")),
        Err(error) => {
            let _ = child.kill();
            let _ = child.wait();
            Err(error)
        }
    }
}

fn wait_for_direct_ready(
    pid: u32,
    timeout: Duration,
    mut exited: impl FnMut(u32) -> Result<bool, String>,
) -> Result<(), String> {
    let deadline = Instant::now() + timeout;
    loop {
        if exited(pid)? {
            return Err("Barman server exited during startup".into());
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(format!(
                "Barman server did not become ready within {} seconds",
                timeout.as_secs()
            ));
        }
        if let Ok(Some(host)) = crate::daemon::status_with_timeout(remaining) {
            if host_is_ready(&host, pid) && Instant::now() <= deadline {
                return Ok(());
            }
        }
        std::thread::sleep(
            Duration::from_millis(100).min(deadline.saturating_duration_since(Instant::now())),
        );
    }
}

fn execute_checked(runner: &Runner<'_>, arguments: Vec<String>) -> Result<(), String> {
    let action = arguments.first().map(String::as_str).unwrap_or("launchctl");
    let output = runner(&arguments)?;
    if output.success {
        Ok(())
    } else {
        Err(format_launchctl_failure(action, &output))
    }
}
fn format_launchctl_failure(action: &str, output: &LaunchctlResult) -> String {
    let detail = [output.stderr.trim(), output.stdout.trim()]
        .into_iter()
        .find(|text| !text.is_empty())
        .unwrap_or("no diagnostic output");
    format!("launchctl {action} failed: {detail}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{collections::VecDeque, sync::Mutex};

    fn temp_plist() -> (PathBuf, PathBuf) {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let id = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let root =
            std::env::temp_dir().join(format!("barman-server-test-{}-{id}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let plist = root.join("agent.plist");
        std::fs::write(&plist, "temporary generated plist").unwrap();
        (root, plist)
    }
    struct FakeLaunchctl {
        outputs: Mutex<VecDeque<LaunchctlResult>>,
        calls: Mutex<Vec<Vec<String>>>,
    }
    impl FakeLaunchctl {
        fn new(outputs: impl IntoIterator<Item = LaunchctlResult>) -> Self {
            Self {
                outputs: Mutex::new(outputs.into_iter().collect()),
                calls: Mutex::new(Vec::new()),
            }
        }
        fn run(&self, args: &[String]) -> Result<LaunchctlResult, String> {
            self.calls.lock().unwrap().push(args.to_vec());
            Ok(self
                .outputs
                .lock()
                .unwrap()
                .pop_front()
                .expect("test launchctl output"))
        }
        fn calls(&self) -> Vec<Vec<String>> {
            self.calls.lock().unwrap().clone()
        }
    }
    fn ok(text: &str) -> LaunchctlResult {
        LaunchctlResult {
            success: true,
            stdout: text.into(),
            stderr: String::new(),
        }
    }
    fn fail(text: &str) -> LaunchctlResult {
        LaunchctlResult {
            success: false,
            stdout: String::new(),
            stderr: text.into(),
        }
    }

    #[test]
    fn readiness_requires_ready_state_and_expected_pid() {
        for state in ["starting", "", "unknown"] {
            assert!(!host_is_ready(
                &serde_json::json!({"pid": 42, "state": state}),
                42
            ));
        }
        assert!(!host_is_ready(
            &serde_json::json!({"pid": 43, "state": "running"}),
            42
        ));
        assert!(!host_is_ready(&serde_json::json!({"pid": 42}), 42));
        for state in ["running", "degraded"] {
            assert!(host_is_ready(
                &serde_json::json!({"pid": 42, "state": state}),
                42
            ));
        }
        let calls = std::cell::Cell::new(0);
        wait_for_matching_host(Duration::from_secs(1), |_| {
            let n = calls.get(); calls.set(n + 1);
            Ok((LaunchAgentStatus { installed: true, loaded: true, running: true, pid: Some(42) },
                Some(serde_json::json!({"pid": 42, "state": if n == 0 { "starting" } else { "degraded" }}))))
        }).unwrap();
        assert_eq!(calls.get(), 2);
    }

    #[test]
    fn server_status_distinguishes_loaded_running_and_launchctl_errors() {
        let (root, plist) = temp_plist();
        let running = FakeLaunchctl::new([ok("state = running\npid = 42")]);
        let status = launch_agent_status(&plist, "gui/501/com.barman.agent", &|args| {
            running.run(args)
        })
        .unwrap();
        assert_eq!(
            status,
            LaunchAgentStatus {
                installed: true,
                loaded: true,
                running: true,
                pid: Some(42),
            }
        );
        let idle = FakeLaunchctl::new([ok("state = waiting")]);
        let status =
            launch_agent_status(&plist, "gui/501/com.barman.agent", &|args| idle.run(args))
                .unwrap();
        assert_eq!(
            status,
            LaunchAgentStatus {
                installed: true,
                loaded: true,
                running: false,
                pid: None,
            }
        );
        let unloaded = FakeLaunchctl::new([fail("Could not find service com.barman.agent")]);
        let status = launch_agent_status(&plist, "gui/501/com.barman.agent", &|args| {
            unloaded.run(args)
        })
        .unwrap();
        assert_eq!(
            status,
            LaunchAgentStatus {
                installed: true,
                loaded: false,
                running: false,
                pid: None,
            }
        );
        let broken = FakeLaunchctl::new([fail("permission denied")]);
        assert!(
            launch_agent_status(&plist, "gui/501/com.barman.agent", &|args| broken.run(args))
                .unwrap_err()
                .contains("permission denied")
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn installed_start_bootstraps_with_one_path_argument_and_restart_orders_bootout_first() {
        let (root, plist) = temp_plist();
        let fake = FakeLaunchctl::new([fail("Could not find service com.barman.agent"), ok("")]);
        let options = Options {
            plist: plist.clone(),
            config: None,
        };
        start_server_with_host(
            &options,
            &|args| fake.run(args),
            false,
            |_| Ok("started directly".into()),
            || Ok(()),
        )
        .unwrap();
        let calls = fake.calls();
        assert_eq!(calls[1][0], "bootstrap");
        assert_eq!(calls[1][2], plist.display().to_string());
        assert_eq!(calls[1].len(), 3);

        let fake = FakeLaunchctl::new([ok(""), ok("")]);
        restart_server_with_host(
            &options,
            &|args| fake.run(args),
            LaunchAgentStatus {
                installed: true,
                loaded: true,
                running: true,
                pid: Some(41),
            },
            false,
            || panic!("launchd-owned host should be booted out"),
            |_| panic!("installed restart must not spawn directly"),
            || Ok(()),
            || Ok(()),
        )
        .unwrap();
        assert_eq!(
            fake.calls()
                .iter()
                .map(|call| call[0].as_str())
                .collect::<Vec<_>>(),
            ["bootout", "bootstrap"]
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn launch_agent_start_requires_matching_ipc_pid_and_reports_readiness_failure() {
        let wrong_pid = wait_for_matching_host(Duration::ZERO, |_| {
            Ok((
                LaunchAgentStatus {
                    installed: true,
                    loaded: true,
                    running: true,
                    pid: Some(51),
                },
                Some(serde_json::json!({"pid": 52})),
            ))
        });
        assert!(wrong_pid.unwrap_err().contains("matching host IPC"));

        let (root, plist) = temp_plist();
        let options = Options {
            plist,
            config: None,
        };
        let fake = FakeLaunchctl::new([fail("Could not find service"), ok("")]);
        let result = start_server_with_host(
            &options,
            &|args| fake.run(args),
            false,
            |_| panic!("installed start must not spawn directly"),
            || Err("host IPC did not become ready".into()),
        );
        assert!(result.unwrap_err().contains("did not become ready"));
        assert_eq!(
            fake.calls().len(),
            2,
            "bootstrap is issued before readiness check"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn restart_waits_for_old_lock_before_bootstrap_and_checks_new_host() {
        let (root, plist) = temp_plist();
        let options = Options {
            plist,
            config: None,
        };
        let fake = FakeLaunchctl::new([ok("state = running\npid = 41"), ok(""), ok("")]);
        let phase = std::cell::Cell::new(0);
        let result = restart_server_with_host(
            &options,
            &|args| fake.run(args),
            LaunchAgentStatus {
                installed: true,
                loaded: true,
                running: true,
                pid: Some(41),
            },
            false,
            || panic!("launchd-owned host should be booted out"),
            |_| panic!("installed restart must not spawn directly"),
            || {
                assert_eq!(fake.calls().len(), 1, "bootout must precede lock wait");
                phase.set(1);
                Ok(())
            },
            || {
                assert_eq!(phase.get(), 1);
                assert_eq!(fake.calls()[1][0], "bootstrap");
                Err("replacement host failed readiness".into())
            },
        );
        assert!(result.unwrap_err().contains("failed readiness"));
        assert_eq!(
            fake.calls()
                .iter()
                .map(|call| call[0].as_str())
                .collect::<Vec<_>>(),
            ["bootout", "bootstrap"]
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn launchctl_stop_unloads_and_surfaces_errors_without_keepalive_restart() {
        let root =
            std::env::temp_dir().join(format!("barman-server-stop-launchd-{}", std::process::id()));
        let fake = FakeLaunchctl::new([ok("")]);
        let waited = std::cell::Cell::new(false);
        let result = stop_server_with_host(
            &|args| fake.run(args),
            LaunchAgentStatus {
                installed: true,
                loaded: true,
                running: true,
                pid: Some(41),
            },
            false,
            || panic!("launchd-owned host should be booted out"),
            || {
                waited.set(true);
                Ok(())
            },
        )
        .unwrap();
        assert!(result.contains("stopped"));
        assert!(waited.get());
        assert_eq!(
            fake.calls()
                .iter()
                .map(|call| call[0].as_str())
                .collect::<Vec<_>>(),
            ["bootout"]
        );
        let broken = FakeLaunchctl::new([fail("bootout denied")]);
        assert!(stop_server_with_host(
            &|args| broken.run(args),
            LaunchAgentStatus {
                installed: true,
                loaded: true,
                running: true,
                pid: Some(41),
            },
            false,
            || Ok(()),
            || Ok(()),
        )
        .unwrap_err()
        .contains("bootout denied"));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn launchd_stop_waits_for_asynchronous_unload_transition() {
        let checks = std::cell::Cell::new(0);
        wait_for_stop_condition(
            Duration::from_secs(1),
            || {
                let check = checks.get();
                checks.set(check + 1);
                Ok(check >= 2)
            },
            || Ok(true),
        )
        .unwrap();
        assert_eq!(checks.get(), 3);
        let error = wait_for_stop_condition(Duration::from_millis(1), || Ok(false), || Ok(true))
            .unwrap_err();
        assert!(error.contains("remained loaded after"), "{error}");
    }

    #[test]
    fn loaded_job_can_start_without_selected_plist_but_restart_refuses_to_guess_path() {
        let root =
            std::env::temp_dir().join(format!("barman-loaded-no-plist-{}", std::process::id()));
        let options = Options {
            plist: root.join("missing.plist"),
            config: None,
        };
        let fake = FakeLaunchctl::new([ok("state = waiting"), ok("")]);
        assert!(start_server_with_host(
            &options,
            &|args| fake.run(args),
            false,
            |_| panic!("loaded job must not direct spawn"),
            || Ok(())
        )
        .unwrap()
        .contains("started"));
        assert_eq!(
            fake.calls()
                .iter()
                .map(|call| call[0].as_str())
                .collect::<Vec<_>>(),
            ["print", "kickstart"]
        );

        let fake = FakeLaunchctl::new([ok("state = running")]);
        assert!(restart_server_with_host(
            &options,
            &|args| fake.run(args),
            LaunchAgentStatus {
                installed: false,
                loaded: true,
                running: true,
                pid: Some(42),
            },
            false,
            || Ok(()),
            |_| Ok(String::new()),
            || Ok(()),
            || Ok(())
        )
        .unwrap_err()
        .contains("plist is missing"));
        assert_eq!(
            fake.calls().len(),
            0,
            "missing-plist restart must not unload the job"
        );
    }

    #[test]
    fn direct_restart_stops_old_host_before_starting_the_replacement() {
        let root = std::env::temp_dir().join(format!(
            "barman-server-restart-direct-{}",
            std::process::id()
        ));
        let options = Options {
            plist: root.join("missing.plist"),
            config: Some(PathBuf::from("/tmp/config.toml")),
        };
        let fake = FakeLaunchctl::new([fail("Could not find service com.barman.agent")]);
        let stopped = std::cell::Cell::new(false);
        let result = restart_server_with_host(
            &options,
            &|args| fake.run(args),
            LaunchAgentStatus {
                installed: false,
                loaded: false,
                running: false,
                pid: None,
            },
            true,
            || {
                stopped.set(true);
                Ok(())
            },
            |config| {
                assert!(stopped.get());
                assert_eq!(config, Some(Path::new("/tmp/config.toml")));
                Ok("direct replacement started".into())
            },
            || Ok(()),
            || Ok(()),
        )
        .unwrap();
        assert_eq!(result, "direct replacement started");
    }

    #[test]
    fn direct_stop_uses_host_ipc_seam_only_when_runtime_is_active() {
        let fake = FakeLaunchctl::new([fail("Could not find service com.barman.agent")]);
        let stopped = std::cell::Cell::new(false);
        let result = stop_server_with_host(
            &|args| fake.run(args),
            LaunchAgentStatus {
                installed: false,
                loaded: false,
                running: false,
                pid: None,
            },
            true,
            || {
                stopped.set(true);
                Ok(())
            },
            || panic!("direct stop must not wait for launchd"),
        )
        .unwrap();
        assert_eq!(result, "Barman server stopped");
        assert!(stopped.get());
        assert!(fake.calls().is_empty());
    }

    #[test]
    fn start_without_install_uses_direct_runtime_and_existing_host_is_noop() {
        let root =
            std::env::temp_dir().join(format!("barman-server-uninstalled-{}", std::process::id()));
        let options = Options {
            plist: root.join("missing.plist"),
            config: Some(PathBuf::from("/tmp/config with spaces.toml")),
        };
        let fake = FakeLaunchctl::new([fail("Could not find service com.barman.agent")]);
        let started_with = std::cell::RefCell::new(None);
        let message = start_server_with_host(
            &options,
            &|args| fake.run(args),
            false,
            |config| {
                *started_with.borrow_mut() = config.map(Path::to_path_buf);
                Ok("direct host started".into())
            },
            || Ok(()),
        )
        .unwrap();
        assert_eq!(message, "direct host started");
        assert_eq!(*started_with.borrow(), options.config);
        assert_eq!(
            fake.calls().len(),
            1,
            "uninstalled start should not call bootstrap"
        );

        let fake = FakeLaunchctl::new([fail("Could not find service com.barman.agent")]);
        let message = start_server_with_host(
            &options,
            &|args| fake.run(args),
            true,
            |_| panic!("already running should not spawn"),
            || Ok(()),
        )
        .unwrap();
        assert!(message.contains("already running directly"));
        assert!(
            parse_options(&["--config".into(), "/tmp/config with spaces.toml".into()])
                .unwrap()
                .config
                .unwrap()
                .ends_with("config with spaces.toml")
        );
    }
}
