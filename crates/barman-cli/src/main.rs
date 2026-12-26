#[cfg(target_os = "macos")]
mod bar;
mod changeset;
mod config;
mod daemon;
#[cfg(target_os = "macos")]
mod images;
mod layers;
mod management;
mod packages;
#[cfg(target_os = "macos")]
mod popup;
mod server;

#[cfg(test)]
use barman_core::load_config;
use barman_core::{resolve_path, Config, Error, Item, Manifest};
#[cfg(not(test))]
use barman_plugin::load_parallel;
use barman_plugin::PluginHandle;
use serde::Serialize;
use std::{
    collections::{HashMap, HashSet},
    env,
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    process,
    sync::Arc,
};

#[derive(Serialize)]
struct Report {
    packages: Vec<PackageReport>,
    layout: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    layout_error: Option<String>,
    configuration_errors: Vec<String>,
}
#[derive(Serialize)]
struct PackageReport {
    #[serde(skip_serializing_if = "Option::is_none")]
    id: Option<String>,
    path: String,
    items: Vec<Item>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}
struct Inspection {
    report: Report,
    runtimes: Vec<PluginHandle>,
    font_files: Vec<PathBuf>,
}

#[cfg(target_os = "macos")]
fn make_session(
    config: Config,
    groups: [Vec<(String, Item)>; 3],
    plugins: Vec<PluginHandle>,
    font_files: Vec<PathBuf>,
    diagnostics: Vec<String>,
    failed_plugins: Vec<(String, String)>,
) -> bar::Session {
    bar::Session {
        bar: config.bar,
        theme: config.theme,
        item_configs: config.items,
        groups,
        plugins,
        font_files,
        publication: None,
        diagnostics,
        failed_plugins,
    }
}

#[cfg(target_os = "macos")]
fn session_failures(report: &Report) -> (Vec<String>, Vec<(String, String)>) {
    let failed_plugins = report
        .packages
        .iter()
        .filter_map(|package| {
            package.error.as_ref().map(|_| {
                (
                    package.id.clone().unwrap_or_else(|| package.path.clone()),
                    "failed".to_string(),
                )
            })
        })
        .collect();
    (report_errors(report), failed_plugins)
}

fn load_resolved_config(
    path: &Path,
    mode: packages::Mode,
) -> Result<(Config, Option<packages::Prepared>), String> {
    let user_snapshot = packages::snapshot_optional(path)?;
    let user_bytes = user_snapshot.as_deref().unwrap_or_default();
    let defaults_bytes = layers::read_defaults(path)?;
    let config = layers::merge(user_bytes, defaults_bytes.as_deref(), path)?;
    barman_core::validate_bar_config(&config.bar).map_err(|error| error.to_string())?;
    let effective = config.effective_packages();
    let sources: Vec<String> = effective
        .iter()
        .map(|package| package.source.clone())
        .collect();
    let prepared = if sources
        .iter()
        .any(|source| packages::is_git_declaration(source))
    {
        let prepared = packages::prepare(path, &sources, mode)?;
        if !prepared.matches_config(user_snapshot.as_deref(), defaults_bytes.as_deref()) {
            return Err("config changed while packages were being prepared".into());
        }
        Some(prepared)
    } else {
        None
    };
    Ok((config, prepared))
}

#[cfg(target_os = "macos")]
fn load_startup_session(path: &Path) -> Result<bar::Session, String> {
    let (config, mut prepared) = load_resolved_config(path, packages::Mode::Install)?;
    let Inspection {
        report,
        runtimes,
        font_files,
    } = inspect_config_with_paths(
        &config,
        path,
        prepared
            .as_ref()
            .map(|candidate| candidate.paths.as_slice()),
    );
    let errors = report_errors(&report);
    if let Some(candidate) = prepared.take() {
        candidate.commit()?;
    }
    for error in &errors {
        eprintln!("barman: {error}");
    }
    let groups = render_groups(&config, &report);
    let failed_plugins = session_failures(&report).1;
    Ok(make_session(
        config,
        groups,
        runtimes,
        font_files,
        errors,
        failed_plugins,
    ))
}

#[cfg(target_os = "macos")]
fn load_candidate(path: &Path) -> Result<bar::Session, String> {
    let (config, prepared) = load_resolved_config(path, packages::Mode::Install)?;
    let Inspection {
        report,
        runtimes,
        font_files,
    } = inspect_config_with_paths(
        &config,
        path,
        prepared
            .as_ref()
            .map(|candidate| candidate.paths.as_slice()),
    );
    let errors = report_errors(&report);
    if !errors.is_empty() {
        for mut runtime in runtimes {
            let _ = runtime.shutdown();
        }
        return Err(errors.join("; "));
    }
    let groups = render_groups(&config, &report);
    let mut session = make_session(config, groups, runtimes, font_files, Vec::new(), Vec::new());
    session.publication = prepared;
    Ok(session)
}

#[cfg(target_os = "macos")]
fn load_host_candidate(
    path: &Path,
    request: Option<management::Request>,
    progress: Option<std::sync::mpsc::Sender<String>>,
) -> Result<bar::Session, String> {
    let Some(request) = request else {
        return load_candidate(path);
    };
    if management::canonical_config(path)?.as_path() != Path::new(&request.config_path) {
        return Err("running host uses a different config path".into());
    }
    let progress = progress.map(|sender| {
        Arc::new(move |line: String| {
            let _ = sender.send(line);
        }) as packages::ProgressHandler
    });
    let candidate =
        management::prepare_with_progress(path, &request.operation, progress, request.verbose)?;
    let groups = render_groups(&candidate.config, &candidate.inspection.report);
    let (diagnostics, failed_plugins) = session_failures(&candidate.inspection.report);
    let mut session = make_session(
        candidate.config,
        groups,
        candidate.inspection.runtimes,
        candidate.inspection.font_files,
        diagnostics,
        failed_plugins,
    );
    session.publication = Some(candidate.publication);
    Ok(session)
}

fn install_launch_agent(args: &[String]) -> Result<(), String> {
    let mut config = None;
    let mut plist_path = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--config" | "-c" => {
                i += 1;
                config = Some(PathBuf::from(
                    args.get(i).ok_or("--config requires a path")?,
                ));
            }
            "--plist" => {
                i += 1;
                plist_path = Some(PathBuf::from(args.get(i).ok_or("--plist requires a path")?));
            }
            other => return Err(format!("unknown argument `{other}`")),
        }
        i += 1;
    }
    let home = env::var_os("HOME").ok_or("HOME is not set")?;
    let config = config.unwrap_or(default_config()?);
    let executable = env::current_exe().map_err(|e| format!("resolve barman executable: {e}"))?;
    let logs = PathBuf::from(&home).join("Library/Logs/Barman");
    ensure_owned_directory(&logs)?;
    let plist = daemon::launch_agent_plist(&executable, &config, &logs)?;
    let destination = plist_path
        .unwrap_or_else(|| PathBuf::from(home).join("Library/LaunchAgents/com.barman.agent.plist"));
    let parent = destination
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let parent = prepare_launch_agent_parent(parent)?;
    let filename = destination
        .file_name()
        .ok_or("launch agent destination has no file name")?;
    let destination = parent.join(filename);
    write_launch_agent(&destination, plist.as_bytes())?;
    println!(
        "wrote {}. Use `barman server start` to load the LaunchAgent.",
        destination.display()
    );
    Ok(())
}

fn ensure_owned_directory(path: &Path) -> Result<PathBuf, String> {
    let path = if let Ok(meta) = std::fs::symlink_metadata(path) {
        if !meta.is_dir() || meta.uid() != unsafe { libc::geteuid() } {
            return Err(format!("refusing unsafe directory {}", path.display()));
        }
        path.to_path_buf()
    } else {
        create_missing_directory_path(path)?
    };
    let meta = std::fs::symlink_metadata(&path)
        .map_err(|e| format!("inspect directory {}: {e}", path.display()))?;
    if !meta.is_dir() || meta.uid() != unsafe { libc::geteuid() } {
        return Err(format!("refusing unsafe directory {}", path.display()));
    }
    Ok(path)
}

fn prepare_launch_agent_parent(path: &Path) -> Result<PathBuf, String> {
    let resolved = if path.exists() {
        path.canonicalize()
            .map_err(|e| format!("resolve launch agent parent {}: {e}", path.display()))?
    } else {
        create_missing_directory_path(path)?
    };
    let meta = std::fs::symlink_metadata(&resolved)
        .map_err(|e| format!("inspect launch agent parent {}: {e}", resolved.display()))?;
    if !meta.is_dir() {
        return Err(format!(
            "launch agent parent is not a directory: {}",
            resolved.display()
        ));
    }
    let mode = meta.permissions().mode();
    let user_owned = meta.uid() == unsafe { libc::geteuid() };
    let sticky_shared_tmp = meta.uid() == 0 && mode & 0o1000 != 0 && mode & 0o002 != 0;
    if !(user_owned && (mode & 0o022 == 0 || mode & 0o1000 != 0)) && !sticky_shared_tmp {
        return Err(format!(
            "launch agent parent is not a safe user-owned or sticky temporary directory: {}",
            resolved.display()
        ));
    }
    Ok(resolved)
}

fn create_missing_directory_path(path: &Path) -> Result<PathBuf, String> {
    if path.exists() {
        return path
            .canonicalize()
            .map_err(|e| format!("resolve directory {}: {e}", path.display()));
    }
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let safe_parent = create_missing_directory_path(parent)?;
    let name = path
        .file_name()
        .ok_or_else(|| format!("directory path has no name: {}", path.display()))?;
    let child = safe_parent.join(name);
    match std::fs::DirBuilder::new().mode(0o700).create(&child) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(format!("create directory {}: {error}", child.display())),
    }
    let meta = std::fs::symlink_metadata(&child)
        .map_err(|e| format!("inspect directory {}: {e}", child.display()))?;
    if !meta.is_dir() || meta.uid() != unsafe { libc::geteuid() } {
        return Err(format!("refusing unsafe directory {}", child.display()));
    }
    child
        .canonicalize()
        .map_err(|e| format!("resolve directory {}: {e}", child.display()))
}

struct StagedPlist {
    path: PathBuf,
    committed: bool,
}
impl Drop for StagedPlist {
    fn drop(&mut self) {
        if !self.committed {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

fn write_launch_agent(destination: &Path, contents: &[u8]) -> Result<(), String> {
    write_launch_agent_before_replace(destination, contents, || Ok(()))
}

fn write_launch_agent_before_replace(
    destination: &Path,
    contents: &[u8],
    before_replace: impl FnOnce() -> Result<(), String>,
) -> Result<(), String> {
    validate_plist_target(destination)?;
    let parent = destination
        .parent()
        .ok_or("launch agent destination has no parent")?;
    let name = destination
        .file_name()
        .ok_or("launch agent destination has no file name")?
        .to_string_lossy();
    static NEXT_TEMP: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let (temp_path, mut file) = (0..100)
        .find_map(|_| {
            let nonce = NEXT_TEMP.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let path = parent.join(format!(".{name}.barman.{}.{}.tmp", process::id(), nonce));
            match std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .custom_flags(libc::O_NOFOLLOW)
                .open(&path)
            {
                Ok(file) => Some(Ok((path, file))),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => None,
                Err(error) => Some(Err(error)),
            }
        })
        .transpose()
        .map_err(|e| format!("create staged launch agent: {e}"))?
        .ok_or("could not allocate unique staged launch-agent file")?;
    let mut staged = StagedPlist {
        path: temp_path,
        committed: false,
    };
    std::io::Write::write_all(&mut file, contents)
        .map_err(|e| format!("write staged launch agent: {e}"))?;
    file.sync_all()
        .map_err(|e| format!("sync staged launch agent: {e}"))?;
    drop(file);
    before_replace()?;
    validate_plist_target(destination)?;
    std::fs::rename(&staged.path, destination).map_err(|e| {
        format!(
            "atomically replace launch agent {}: {e}",
            destination.display()
        )
    })?;
    staged.committed = true;
    if let Ok(directory) = std::fs::File::open(parent) {
        let _ = directory.sync_all();
    }
    Ok(())
}

fn validate_plist_target(destination: &Path) -> Result<(), String> {
    match std::fs::symlink_metadata(destination) {
        Ok(meta) if meta.is_file() && meta.uid() == unsafe { libc::geteuid() } => Ok(()),
        Ok(_) => Err(format!(
            "refusing to overwrite unsafe launch agent path {}",
            destination.display()
        )),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(format!(
            "inspect launch agent target {}: {error}",
            destination.display()
        )),
    }
}

fn main() {
    if let Err(message) = run(env::args().skip(1).collect()) {
        eprintln!("barman: {message}");
        process::exit(1);
    }
}
fn run(args: Vec<String>) -> Result<(), String> {
    if args.is_empty() {
        return Err("usage: barman <config|plugin|server> [options]".into());
    }
    // Hidden convenience alias; help and errors keep the singular command names.
    let command = match args[0].as_str() {
        "plugins" => "plugin",
        other => other,
    };
    if command == "plugin" {
        println!("{}", management::run(&args[1..])?);
        return Ok(());
    }
    if command == "server" {
        let output = server::run(&args[1..])?;
        if !output.is_empty() {
            println!("{output}");
        }
        return Ok(());
    }
    if command == "config" {
        let output = config::run(&args[1..])?;
        if !output.is_empty() {
            print!("{output}");
        }
        return Ok(());
    }
    Err(format!("unknown command `{command}`"))
}

/// Internal foreground host entry point used by `barman server run` and LaunchAgent.
pub(crate) fn run_host(args: &[String]) -> Result<(), String> {
    let mut path = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--config" | "-c" => {
                i += 1;
                path = Some(PathBuf::from(
                    args.get(i).ok_or("--config requires a path")?,
                ));
            }
            other => return Err(format!("unknown argument `{other}`")),
        }
        i += 1;
    }
    let path = path.map(Ok).unwrap_or_else(default_config)?;

    #[cfg(target_os = "macos")]
    {
        // Claim the per-user host slot before evaluating any Lua package code.
        let runtime = daemon::HostRuntime::acquire()?;
        let session = load_startup_session(&path)?;
        bar::run_host(session, runtime, path, Arc::new(load_host_candidate))
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = path;
        Err("barman run currently requires macOS and AppKit".into())
    }
}

fn render_groups(config: &Config, report: &Report) -> [Vec<(String, Item)>; 3] {
    let selected: HashSet<_> = report.layout.iter().cloned().collect();
    let mut items = HashMap::new();
    for package in &report.packages {
        if let Some(id) = &package.id {
            for item in &package.items {
                let qualified = item.qualified_id(id);
                if selected.contains(&qualified) {
                    items.insert(qualified, item.clone());
                }
            }
        }
    }
    std::array::from_fn(|index| {
        let group = match index {
            0 => &config.layout.left,
            1 => &config.layout.center,
            _ => &config.layout.right,
        };
        group
            .iter()
            .filter_map(|id| items.remove(id).map(|item| (id.clone(), item)))
            .collect()
    })
}

struct PackageSlot {
    id: Option<String>,
    path: String,
    local_path: Option<PathBuf>,
    manifest: Option<Manifest>,
    error: Option<String>,
    items: Vec<Item>,
}

#[cfg(test)]
fn inspect_config(config: &Config, config_path: &Path) -> Inspection {
    inspect_config_with_paths(config, config_path, None)
}

fn inspect_config_with_paths(
    config: &Config,
    config_path: &Path,
    package_paths: Option<&[PathBuf]>,
) -> Inspection {
    let effective = config.effective_packages();
    let mut slots: Vec<_> = effective
        .iter()
        .enumerate()
        .map(|(index, package)| {
            let configured_path = &package.source;
            match match package_paths {
                Some(paths) => paths.get(index).cloned().ok_or_else(|| {
                    format!("missing resolved path for package `{configured_path}`")
                }),
                None => {
                    resolve_path(config_path, configured_path).map_err(|error| error.to_string())
                }
            } {
                Err(error) => PackageSlot {
                    id: None,
                    path: configured_path.clone(),
                    local_path: None,
                    manifest: None,
                    error: Some(error),
                    items: Vec::new(),
                },
                Ok(local_path) => match barman_core::load_manifest(&local_path.join("plugin.toml"))
                {
                    Ok(manifest) => {
                        let declared_id = manifest.id.clone();
                        if let Some(expected) = &package.plugin_id {
                            if declared_id != *expected {
                                let manifest_path = local_path.join("plugin.toml");
                                let message = format!(
                                    "plugin selected as `{expected}` declared ID `{declared_id}` at {}",
                                    manifest_path.display()
                                );
                                return PackageSlot {
                                    id: Some(declared_id),
                                    path: local_path.display().to_string(),
                                    local_path: Some(local_path),
                                    manifest: Some(manifest),
                                    error: Some(message),
                                    items: Vec::new(),
                                };
                            }
                        }
                        PackageSlot {
                            id: Some(declared_id),
                            path: local_path.display().to_string(),
                            local_path: Some(local_path),
                            manifest: Some(manifest),
                            error: None,
                            items: Vec::new(),
                        }
                    }
                    Err(error) => {
                        let manifest_path = local_path.join("plugin.toml");
                        PackageSlot {
                            id: None,
                            path: local_path.display().to_string(),
                            local_path: Some(local_path),
                            manifest: None,
                            error: Some(format!(
                                "cannot load manifest at {}: {error}",
                                manifest_path.display()
                            )),
                            items: Vec::new(),
                        }
                    }
                },
            }
        })
        .collect();

    let mut by_id = HashMap::<String, Vec<usize>>::new();
    for (index, slot) in slots.iter().enumerate() {
        if let Some(id) = &slot.id {
            by_id.entry(id.clone()).or_default().push(index);
        }
    }
    for (id, indices) in &by_id {
        if indices.len() > 1 {
            for &index in indices {
                slots[index].error = Some(Error::DuplicatePackage(id.clone()).to_string());
            }
        }
    }

    let manifests_available = slots.iter().all(|slot| slot.manifest.is_some());
    let mut configuration_errors = Vec::new();
    if manifests_available {
        let known_ids: HashSet<_> = by_id.keys().cloned().collect();
        for id in config
            .plugins
            .keys()
            .filter(|id| !known_ids.contains(*id) && !config.layered_defaults.plugins.contains(*id))
        {
            configuration_errors.push(format!(
                "settings supplied for package `{id}` which is not listed in `packages`"
            ));
        }
    }

    let eligible: Vec<_> = slots
        .iter()
        .enumerate()
        .filter(|(_, slot)| slot.error.is_none() && slot.manifest.is_some())
        .map(|(index, slot)| {
            (
                index,
                slot.local_path.clone().expect("valid manifest has path"),
                slot.id
                    .as_ref()
                    .and_then(|id| config.plugins.get(id))
                    .cloned(),
            )
        })
        .collect();
    let inputs = eligible
        .iter()
        .map(|(_, path, settings)| (path.clone(), settings.clone()))
        .collect();
    let workers = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1);
    #[cfg(test)]
    let results = barman_plugin::load_parallel_with_cache_root(
        inputs,
        workers,
        &config_path
            .parent()
            .unwrap_or(Path::new("."))
            .join(".barman-test-cache"),
    );
    #[cfg(not(test))]
    let results = load_parallel(inputs, workers);
    let mut runtimes = Vec::new();
    let mut all_items = Vec::<(String, Item)>::new();
    for ((slot_index, _, _), result) in eligible.into_iter().zip(results) {
        match result {
            Ok(runtime) => {
                slots[slot_index].items = runtime.items.clone();
                all_items.extend(
                    runtime
                        .items
                        .iter()
                        .cloned()
                        .map(|item| (runtime.manifest.id.clone(), item)),
                );
                runtimes.push(runtime);
            }
            Err(error) => {
                let label = slots[slot_index].id.as_deref().unwrap_or("unknown");
                slots[slot_index].error = Some(format!("plugin `{label}` failed: {error}"));
            }
        }
    }

    let package_failed = slots.iter().any(|slot| slot.error.is_some());
    for (plugin, item) in &all_items {
        let qualified = item.qualified_id(plugin);
        if let Err(error) = barman_core::resolve_style(config, &qualified, item, &[]) {
            configuration_errors.push(format!("item `{qualified}`: {error}"));
        }
        for state in item.states.keys() {
            if let Err(error) =
                barman_core::resolve_style(config, &qualified, item, &[state.as_str()])
            {
                configuration_errors.push(format!("item `{qualified}` state `{state}`: {error}"));
            }
        }
    }
    for (key, item_config) in &config.items {
        let matching_item = all_items
            .iter()
            .find(|(plugin, item)| item.qualified_id(plugin) == *key)
            .map(|(_, item)| item);
        if !package_failed
            && manifests_available
            && !config.layered_defaults.items.contains(key)
            && matching_item.is_none()
        {
            configuration_errors.push(format!(
                "item configuration `{key}` does not match a configured item"
            ));
        }
        if let Err(error) = barman_core::validate_style(&item_config.style) {
            configuration_errors.push(format!("item `{key}` style: {error}"));
        }
        for (state, state_config) in &item_config.states {
            if let Err(error) = barman_core::validate_style(&state_config.style) {
                configuration_errors.push(format!("item `{key}` state `{state}`: {error}"));
            }
        }
        for (node_id, node_config) in &item_config.nodes {
            if let Err(error) = barman_core::validate_node_config(node_config) {
                configuration_errors.push(format!("item `{key}` node `{node_id}`: {error}"));
            }
            if let Some(item) = matching_item {
                if !barman_core::content_node_ids(&item.content).contains(node_id) {
                    configuration_errors.push(format!(
                        "item `{key}` node `{node_id}` does not match a content node"
                    ));
                }
            }
        }
        if let Some(popup_config) = &item_config.popup {
            if let Err(error) = barman_core::validate_popup_config(popup_config) {
                configuration_errors.push(format!("item `{key}` popup: {error}"));
            }
            for (node_id, node_config) in &popup_config.nodes {
                if let Err(error) = barman_core::validate_node_config(node_config) {
                    configuration_errors
                        .push(format!("item `{key}` popup node `{node_id}`: {error}"));
                }
            }
            if let Some(item) = matching_item {
                match &item.popup {
                    Some(popup) => {
                        let ids = barman_core::content_node_ids(&popup.content);
                        for node_id in popup_config.nodes.keys() {
                            if !ids.contains(node_id) {
                                configuration_errors.push(format!(
                                    "item `{key}` popup node `{node_id}` does not match a popup content node"
                                ));
                            }
                        }
                    }
                    None => configuration_errors.push(format!(
                        "item `{key}` popup configuration does not match a configured popup"
                    )),
                }
            }
        }
    }

    let failed_ids: HashSet<_> = slots
        .iter()
        .filter(|slot| slot.error.is_some())
        .filter_map(|slot| slot.id.clone())
        .collect();
    let known_ids: HashSet<_> = slots.iter().filter_map(|slot| slot.id.clone()).collect();
    let unknown_manifest_failure = slots.iter().any(|slot| slot.manifest.is_none());
    let (layout, layout_error) = inspection_layout(
        &config.layout,
        &all_items,
        &failed_ids,
        &known_ids,
        unknown_manifest_failure,
        package_failed,
    );
    let mut font_files = Vec::new();
    for slot in &slots {
        if let Some(local_path) = &slot.local_path {
            collect_font_files(local_path, &mut font_files);
        }
    }
    font_files.sort();
    font_files.dedup();
    Inspection {
        report: Report {
            packages: slots
                .into_iter()
                .map(|slot| PackageReport {
                    id: slot.id,
                    path: slot.path,
                    items: slot.items,
                    error: slot.error,
                })
                .collect(),
            layout,
            layout_error,
            configuration_errors,
        },
        runtimes,
        font_files,
    }
}

fn collect_font_files(directory: &Path, output: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(directory) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(metadata) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if metadata.file_type().is_symlink() {
            continue;
        }
        if metadata.is_dir() {
            collect_font_files(&path, output);
        } else if metadata.is_file()
            && path
                .extension()
                .and_then(|extension| extension.to_str())
                .is_some_and(|extension| {
                    matches!(
                        extension.to_ascii_lowercase().as_str(),
                        "ttf" | "otf" | "ttc"
                    )
                })
        {
            output.push(path);
        }
    }
}

fn report_errors(report: &Report) -> Vec<String> {
    report
        .packages
        .iter()
        .filter_map(|package| package.error.clone())
        .chain(report.layout_error.iter().cloned())
        .chain(report.configuration_errors.iter().cloned())
        .collect()
}

fn inspection_layout(
    layout: &barman_core::Layout,
    items: &[(String, Item)],
    failed_ids: &HashSet<String>,
    known_ids: &HashSet<String>,
    unknown_manifest_failure: bool,
    package_failed: bool,
) -> (Vec<String>, Option<String>) {
    let mut errors = Vec::new();
    let mut resolved = Vec::new();
    let mut seen = HashSet::new();
    let available: HashSet<_> = items
        .iter()
        .map(|(plugin, item)| item.qualified_id(plugin))
        .collect();
    let mut uncertain = false;
    for id in layout
        .left
        .iter()
        .chain(&layout.center)
        .chain(&layout.right)
    {
        let package_id = id.split_once('.').map(|(package, _)| package);
        if package_id.is_some_and(|package| failed_ids.contains(package)) {
            continue;
        }
        if !available.contains(id) {
            let package_is_unknown = match package_id {
                Some(package) => !known_ids.contains(package),
                None => true,
            };
            if unknown_manifest_failure && package_is_unknown {
                uncertain = true;
                continue;
            }
            errors.push(format!("layout references unknown item `{id}`"));
            continue;
        }
        if !seen.insert(id) {
            errors.push(format!("layout contains duplicate item `{id}`"));
            continue;
        }
        resolved.push(id.clone());
    }
    if uncertain {
        errors.push("layout has references that cannot be checked because a package manifest is unavailable".into());
    }
    if package_failed {
        errors.push("layout is partial because one or more packages failed".into());
    }
    let error = if errors.is_empty() {
        None
    } else {
        Some(errors.join("; "))
    };
    (resolved, error)
}

fn default_config() -> Result<PathBuf, String> {
    let home = env::var_os("HOME").ok_or("HOME is not set; pass --config PATH")?;
    Ok(Path::new(&home).join(".config/barman/config.toml"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(id: &str, position: barman_core::Position) -> Item {
        Item {
            id: id.into(),
            position,
            content: barman_core::Content::Text {
                text: id.into(),
                meta: Default::default(),
            },
            visible: true,
            padding: 0,
            foreground: None,
            background: None,
            ..Default::default()
        }
    }

    #[test]
    fn inspection_resolves_local_paths_and_preserves_supplied_path_order() {
        let root = env::temp_dir().join(format!("barman-resolved-paths-{}", process::id()));
        std::fs::create_dir_all(&root).unwrap();
        for name in ["first", "second"] {
            let package = root.join(name);
            std::fs::create_dir_all(&package).unwrap();
            std::fs::write(
                package.join("plugin.toml"),
                format!("id='{name}'\nversion='1'\napi_version=1\n"),
            )
            .unwrap();
            std::fs::write(
                package.join("init.lua"),
                "return {init=function(s,c) local f=assert(io.open(c.cache_dir..'/context.txt','w')); f:write(c.package_dir..'\\n'..c.cache_dir); f:close() end, items={{id='item'}}}",
            )
            .unwrap();
        }
        let path = root.join("config.toml");
        std::fs::write(&path, "packages=['first','second']\n").unwrap();
        let config = load_config(&path).unwrap();
        let local = inspect_config(&config, &path);
        assert_eq!(
            local
                .report
                .packages
                .iter()
                .map(|p| p.id.as_deref())
                .collect::<Vec<_>>(),
            vec![Some("first"), Some("second")]
        );
        let canonical_root = root.canonicalize().unwrap();
        for name in ["first", "second"] {
            let cache_dir = canonical_root.join(".barman-test-cache").join(name);
            let context = std::fs::read_to_string(cache_dir.join("context.txt")).unwrap();
            let lines: Vec<_> = context.lines().collect();
            assert_eq!(
                lines,
                vec![
                    canonical_root.join(name).display().to_string(),
                    cache_dir.display().to_string()
                ]
            );
        }
        drop(local);
        let supplied = inspect_config_with_paths(
            &config,
            &path,
            Some(&[root.join("second"), root.join("first")]),
        );
        assert_eq!(
            supplied
                .report
                .packages
                .iter()
                .map(|p| p.id.as_deref())
                .collect::<Vec<_>>(),
            vec![Some("second"), Some("first")]
        );
        drop(supplied);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn git_candidate_installs_only_on_commit_and_restarts_from_locked_copy() {
        use std::{fs, process::Command, time::SystemTime};
        let root = env::temp_dir().join(format!(
            "barman-git-candidate-{}-{:?}",
            process::id(),
            SystemTime::now()
        ));
        fs::create_dir(&root).unwrap();
        let repo = root.join("repo.git");
        let work = root.join("work");
        fs::create_dir(&work).unwrap();
        let run = |cwd: &Path, args: &[&str]| {
            let output = Command::new("git")
                .current_dir(cwd)
                .args(args)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
        };
        run(&root, &["init", "--bare", repo.to_str().unwrap()]);
        run(&work, &["init"]);
        run(&work, &["config", "user.name", "Barman Test"]);
        run(&work, &["config", "user.email", "test@example.invalid"]);
        fs::write(
            work.join("plugin.toml"),
            "id='fixture'\nversion='1'\napi_version=1\n",
        )
        .unwrap();
        fs::write(
            work.join("init.lua"),
            "return {init=function(s,c) local f=assert(io.open(c.cache_dir..'/context.txt','w')); f:write(c.package_dir..'\\n'..c.cache_dir); f:close() end, items={{id='alpha'},{id='beta'}}}",
        )
        .unwrap();
        run(&work, &["add", "."]);
        run(&work, &["commit", "-m", "initial"]);
        run(&work, &["branch", "-M", "main"]);
        run(&work, &["push", repo.to_str().unwrap(), "main"]);
        run(
            &root,
            &[
                "--git-dir",
                repo.to_str().unwrap(),
                "symbolic-ref",
                "HEAD",
                "refs/heads/main",
            ],
        );
        let config_path = root.join("config.toml");
        let config = "packages=['git:github.com/test/package']\n[layout]\nright=['fixture.alpha','fixture.beta']\n";
        fs::write(&config_path, config).unwrap();
        packages::with_test_rewrite("https://github.com/test/package.git", &repo, || {
            let mut candidate = load_candidate(&config_path).unwrap();
            assert_eq!(candidate.groups[2].len(), 2);
            let canonical_root = root.canonicalize().unwrap();
            let cache_dir = canonical_root.join(".barman-test-cache/fixture");
            let context = fs::read_to_string(cache_dir.join("context.txt")).unwrap();
            let lines: Vec<_> = context.lines().collect();
            assert_eq!(lines.len(), 2);
            let git_package_dir = PathBuf::from(lines[0]);
            assert!(git_package_dir.is_absolute());
            assert_eq!(git_package_dir, git_package_dir.canonicalize().unwrap());
            assert!(
                git_package_dir.starts_with(canonical_root.join(".config.toml.barman-packages"))
            );
            assert_eq!(Path::new(lines[1]), cache_dir);
            let lock = root.join(".config.toml.barman.lock");
            assert!(!lock.exists());
            candidate.publication.take().unwrap().commit().unwrap();
            let original_lock = fs::read(&lock).unwrap();
            drop(candidate);

            fs::write(
                &config_path,
                "packages=['github:test/package']\n[layout]\nright=['fixture.alpha']\n",
            )
            .unwrap();
            let explicit = load_candidate(&config_path).unwrap();
            assert_eq!(explicit.groups[2].len(), 1);
            assert_eq!(explicit.groups[2][0].0, "fixture.alpha");
            drop(explicit);
            assert_eq!(fs::read(&lock).unwrap(), original_lock);

            fs::write(
                &config_path,
                "packages=['git:github.com/test/package']\n[layout]\nright=['missing.item']\n",
            )
            .unwrap();
            assert!(load_candidate(&config_path)
                .err()
                .unwrap()
                .contains("unknown item"));
            assert_eq!(fs::read(&lock).unwrap(), original_lock);
            fs::write(&config_path, config).unwrap();
            fs::rename(&repo, root.join("offline.git")).unwrap();
            let offline = load_candidate(&config_path).unwrap();
            assert_eq!(offline.groups[2].len(), 2);
            let offline_context = fs::read_to_string(cache_dir.join("context.txt")).unwrap();
            assert_eq!(
                offline_context.lines().next(),
                Some(git_package_dir.to_string_lossy().as_ref())
            );
            drop(offline);
        });
        let _ = Command::new("chmod")
            .args(["-R", "u+w", root.to_str().unwrap()])
            .status();
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn startup_session_keeps_healthy_items_when_git_plugin_schema_is_broken() {
        use std::{fs, process::Command, time::SystemTime};
        let root = env::temp_dir().join(format!(
            "barman-startup-partial-{}-{:?}",
            process::id(),
            SystemTime::now()
        ));
        fs::create_dir(&root).unwrap();
        let repo = root.join("repo.git");
        let work = root.join("work");
        fs::create_dir(&work).unwrap();
        let run = |cwd: &Path, args: &[&str]| {
            let output = Command::new("git")
                .current_dir(cwd)
                .args(args)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
        };
        run(&root, &["init", "--bare", repo.to_str().unwrap()]);
        run(&work, &["init"]);
        run(&work, &["config", "user.name", "Barman Test"]);
        run(&work, &["config", "user.email", "test@example.invalid"]);
        fs::write(
            work.join("plugin.toml"),
            "id='broken'\nversion='1'\napi_version=1\nunknown_field='bad'\n",
        )
        .unwrap();
        fs::write(work.join("init.lua"), "return {items={{id='item'}}}").unwrap();
        run(&work, &["add", "."]);
        run(&work, &["commit", "-m", "broken schema"]);
        run(&work, &["branch", "-M", "main"]);
        run(&work, &["push", repo.to_str().unwrap(), "main"]);
        run(
            &root,
            &[
                "--git-dir",
                repo.to_str().unwrap(),
                "symbolic-ref",
                "HEAD",
                "refs/heads/main",
            ],
        );
        let healthy = root.join("healthy");
        fs::create_dir(&healthy).unwrap();
        fs::write(
            healthy.join("plugin.toml"),
            "id='healthy'\nversion='1'\napi_version=1\n",
        )
        .unwrap();
        fs::write(
            healthy.join("init.lua"),
            "return {items={{id='item',content={type='text',text='ok'}}}}",
        )
        .unwrap();
        let config_path = root.join("config.toml");
        fs::write(
            &config_path,
            "packages=['healthy','git:github.com/test/package']\n[layout]\nright=['healthy.item','broken.item']\n",
        )
        .unwrap();
        packages::with_test_rewrite("https://github.com/test/package.git", &repo, || {
            let session = load_startup_session(&config_path).unwrap();
            assert_eq!(session.plugins.len(), 1);
            assert_eq!(session.plugins[0].manifest.id, "healthy");
            assert_eq!(session.groups[2].len(), 1);
            assert_eq!(session.groups[2][0].0, "healthy.item");
            assert!(
                session
                    .diagnostics
                    .iter()
                    .any(|error| error.contains("cannot load manifest")),
                "{:?}",
                session.diagnostics
            );
            assert_eq!(session.failed_plugins.len(), 1);
            assert_eq!(session.failed_plugins[0].1, "failed");
            assert!(root.join(".config.toml.barman.lock").exists());
        });
        let _ = Command::new("chmod")
            .args(["-R", "u+w", root.to_str().unwrap()])
            .status();
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn staged_candidate_accepts_complete_config_and_rejects_any_package_error() {
        let root = env::temp_dir().join(format!("barman-candidate-{}", process::id()));
        let package = root.join("clock");
        std::fs::create_dir_all(&package).unwrap();
        std::fs::write(
            package.join("plugin.toml"),
            "id='clock'\nversion='1'\napi_version=1\n",
        )
        .unwrap();
        std::fs::write(
            package.join("init.lua"),
            "return { items = { { id = 'time', content = { type = 'text', text = 'ok' } } } }",
        )
        .unwrap();
        let config_path = root.join("config.toml");
        std::fs::write(
            &config_path,
            "packages=['clock']\n[layout]\nright=['clock.time']\n",
        )
        .unwrap();
        let candidate = load_candidate(&config_path).unwrap();
        assert_eq!(candidate.groups[2].len(), 1);
        drop(candidate);

        std::fs::write(
            package.join("plugin.toml"),
            "id='clock'\nversion='1'\napi_version=99\n",
        )
        .unwrap();
        let rejected = match load_candidate(&config_path) {
            Ok(candidate) => {
                drop(candidate);
                panic!("invalid candidate accepted");
            }
            Err(error) => error,
        };
        assert!(rejected.contains("unsupported API version"));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn selected_plist_parent_permissions_are_never_changed() {
        use std::os::unix::fs::PermissionsExt;
        let root = env::temp_dir().join(format!("barman-parent-{}", process::id()));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o751)).unwrap();
        let before = std::fs::metadata(&root).unwrap().permissions().mode() & 0o7777;
        let resolved = prepare_launch_agent_parent(&root).unwrap();
        let after = std::fs::metadata(&root).unwrap().permissions().mode() & 0o7777;
        assert_eq!(resolved, root.canonicalize().unwrap());
        assert_eq!(before, after);
        assert_eq!(after, 0o751);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn failed_pre_replace_keeps_existing_plist_and_cleans_staged_file() {
        let root = env::temp_dir().join(format!("barman-atomic-{}", process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let destination = root.join("agent.plist");
        std::fs::write(&destination, b"original plist").unwrap();
        let result = write_launch_agent_before_replace(&destination, b"new plist", || {
            Err("injected pre-replace failure".into())
        });
        assert!(result.unwrap_err().contains("injected pre-replace failure"));
        assert_eq!(std::fs::read(&destination).unwrap(), b"original plist");
        assert_eq!(std::fs::read_dir(&root).unwrap().count(), 1);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn launch_agent_write_is_private_and_refuses_symlink_destination() {
        use std::os::unix::fs::PermissionsExt;
        let root = env::temp_dir().join(format!("barman-launch-write-{}", process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let destination = root.join("agent.plist");
        write_launch_agent(&destination, b"plist").unwrap();
        write_launch_agent(&destination, b"replacement").unwrap();
        assert_eq!(std::fs::read(&destination).unwrap(), b"replacement");
        assert_eq!(
            std::fs::metadata(&destination)
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
        let link = root.join("link.plist");
        std::os::unix::fs::symlink(&destination, &link).unwrap();
        assert!(write_launch_agent(&link, b"unsafe").is_err());
        assert_eq!(std::fs::read(&destination).unwrap(), b"replacement");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn legacy_top_level_commands_are_rejected() {
        for command in ["status", "reload", "stop", "install-launch-agent"] {
            let error = run(vec![command.into()]).unwrap_err();
            assert_eq!(error, format!("unknown command `{command}`"));
        }
    }

    #[test]
    fn render_groups_apply_explicit_placement_order_and_suppress_failed_package() {
        let config: Config = toml::from_str(
            "packages=['p','bad']\n[layout]\nleft=['p.right','bad.missing']\ncenter=['p.left']",
        )
        .unwrap();
        let report = Report {
            packages: vec![
                PackageReport {
                    id: Some("p".into()),
                    path: "p".into(),
                    items: vec![
                        item("right", barman_core::Position::Right),
                        item("left", barman_core::Position::Left),
                    ],
                    error: None,
                },
                PackageReport {
                    id: Some("bad".into()),
                    path: "bad".into(),
                    items: Vec::new(),
                    error: Some("broken package".into()),
                },
            ],
            layout: vec!["p.right".into(), "p.left".into()],
            layout_error: Some("partial layout".into()),
            configuration_errors: Vec::new(),
        };
        let groups = render_groups(&config, &report);
        assert_eq!(
            groups[0]
                .iter()
                .map(|(id, _)| id.as_str())
                .collect::<Vec<_>>(),
            ["p.right"]
        );
        assert_eq!(
            groups[1]
                .iter()
                .map(|(id, _)| id.as_str())
                .collect::<Vec<_>>(),
            ["p.left"]
        );
        assert!(groups[2].is_empty());
    }
}
