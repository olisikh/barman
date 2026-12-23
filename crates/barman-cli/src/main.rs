#[cfg(target_os = "macos")]
mod bar;
mod daemon;
mod server;

use barman_core::{load_config, resolve_path, validate_layout, Config, Error, Item, Manifest};
use barman_plugin::{load_parallel, PluginHandle};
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
    layout_error: Option<String>,
    configuration_errors: Vec<String>,
}
#[derive(Serialize)]
struct PackageReport {
    id: Option<String>,
    path: String,
    items: Vec<Item>,
    error: Option<String>,
}
struct Inspection {
    report: Report,
    runtimes: Vec<PluginHandle>,
}

#[cfg(target_os = "macos")]
fn make_session(
    config: Config,
    groups: [Vec<(String, Item)>; 3],
    plugins: Vec<PluginHandle>,
) -> bar::Session {
    bar::Session {
        bar: config.bar,
        groups,
        plugins,
        explicit_layout: config.layout.is_some(),
    }
}

#[cfg(target_os = "macos")]
fn load_candidate(path: &Path) -> Result<bar::Session, String> {
    let config = load_config(path).map_err(|e| e.to_string())?;
    barman_core::validate_bar_config(&config.bar).map_err(|e| e.to_string())?;
    if config.packages.is_empty() {
        return Err(Error::EmptyPackages.to_string());
    }
    let Inspection { report, runtimes } = inspect_config(&config, path);
    let errors = report_errors(&report);
    if !errors.is_empty() {
        for mut runtime in runtimes {
            let _ = runtime.shutdown();
        }
        return Err(errors.join("; "));
    }
    let groups = render_groups(&config, &report);
    Ok(make_session(config, groups, runtimes))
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
        return Err("usage: barman <check|inspect|run|server> [options]".into());
    }
    let command = &args[0];
    if command == "server" {
        let output = server::run(&args[1..])?;
        if !output.is_empty() {
            println!("{output}");
        }
        return Ok(());
    }
    if command != "check" && command != "inspect" && command != "run" {
        return Err(format!("unknown command `{command}`"));
    }
    let mut path = None;
    let mut json = false;
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--config" | "-c" => {
                i += 1;
                path = Some(PathBuf::from(
                    args.get(i).ok_or("--config requires a path")?,
                ));
            }
            "--json" => json = true,
            other => return Err(format!("unknown argument `{other}`")),
        }
        i += 1;
    }
    let path = path.map(Ok).unwrap_or_else(default_config)?;
    // Claim the per-user host slot before evaluating any Lua package code.
    let runtime = if command == "run" {
        Some(daemon::HostRuntime::acquire()?)
    } else {
        None
    };
    let config = load_config(&path).map_err(|e| e.to_string())?;
    barman_core::validate_bar_config(&config.bar).map_err(|e| e.to_string())?;
    if config.packages.is_empty() {
        return Err(Error::EmptyPackages.to_string());
    }
    let Inspection { report, runtimes } = inspect_config(&config, &path);
    let errors = report_errors(&report);
    if command == "run" {
        for error in &errors {
            eprintln!("barman: {error}");
        }
        let runtime = runtime.expect("run command acquired host runtime");
        let groups = render_groups(&config, &report);
        let session = make_session(config, groups, runtimes);
        #[cfg(target_os = "macos")]
        return bar::run_host(session, runtime, path, Arc::new(load_candidate));
        #[cfg(not(target_os = "macos"))]
        {
            let _ = runtime;
            Err("barman run currently requires macOS and AppKit".into())
        }
    }
    if command == "check" {
        if !errors.is_empty() {
            return Err(errors.join("; "));
        }
        println!(
            "configuration OK: {} package(s), {} visible item(s)",
            report.packages.len(),
            report.layout.len()
        );
    } else {
        if json {
            println!(
                "{}",
                serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?
            );
        } else {
            for package in &report.packages {
                let label = package.id.as_deref().unwrap_or("<manifest unavailable>");
                match &package.error {
                    Some(error) => println!("{label} ({}): ERROR: {error}", package.path),
                    None => println!(
                        "{label} ({}): {} item(s)",
                        package.path,
                        package.items.len()
                    ),
                }
            }
            println!("layout: {}", report.layout.join(", "));
            if let Some(error) = &report.layout_error {
                println!("layout error: {error}");
            }
            for error in &report.configuration_errors {
                println!("configuration error: {error}");
            }
        }
        if !errors.is_empty() {
            return Err(errors.join("; "));
        }
    }
    for mut runtime in runtimes {
        let _ = runtime.shutdown();
    }
    Ok(())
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
    let mut groups: [Vec<(String, Item)>; 3] = std::array::from_fn(|_| Vec::new());
    if let Some(layout) = &config.layout {
        for (index, group) in [&layout.left, &layout.center, &layout.right]
            .into_iter()
            .enumerate()
        {
            for id in group {
                if let Some(item) = items.remove(id) {
                    groups[index].push((id.clone(), item));
                }
            }
        }
    } else {
        let position_index = |position: &barman_core::Position| match position {
            barman_core::Position::Left => 0,
            barman_core::Position::Center => 1,
            barman_core::Position::Right => 2,
        };
        for id in &report.layout {
            if let Some(item) = items.remove(id) {
                groups[position_index(&item.position)].push((id.clone(), item));
            }
        }
    }
    groups
}

struct PackageSlot {
    id: Option<String>,
    path: String,
    local_path: Option<PathBuf>,
    manifest: Option<Manifest>,
    error: Option<String>,
    items: Vec<Item>,
}

fn inspect_config(config: &Config, config_path: &Path) -> Inspection {
    let mut slots: Vec<_> = config
        .packages
        .iter()
        .map(
            |configured_path| match resolve_path(config_path, configured_path) {
                Err(error) => PackageSlot {
                    id: None,
                    path: configured_path.clone(),
                    local_path: None,
                    manifest: None,
                    error: Some(error.to_string()),
                    items: Vec::new(),
                },
                Ok(local_path) => match barman_core::load_manifest(&local_path.join("plugin.toml"))
                {
                    Ok(manifest) => PackageSlot {
                        id: Some(manifest.id.clone()),
                        path: local_path.display().to_string(),
                        local_path: Some(local_path),
                        manifest: Some(manifest),
                        error: None,
                        items: Vec::new(),
                    },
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
            },
        )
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
        for id in config.plugins.keys().filter(|id| !known_ids.contains(*id)) {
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
    let results = load_parallel(
        inputs,
        std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(1),
    );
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
    let failed_ids: HashSet<_> = slots
        .iter()
        .filter(|slot| slot.error.is_some())
        .filter_map(|slot| slot.id.clone())
        .collect();
    let known_ids: HashSet<_> = slots.iter().filter_map(|slot| slot.id.clone()).collect();
    let unknown_manifest_failure = slots.iter().any(|slot| slot.manifest.is_none());
    let (layout, layout_error) = inspection_layout(
        config.layout.as_ref(),
        &all_items,
        &failed_ids,
        &known_ids,
        unknown_manifest_failure,
        package_failed,
    );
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
    layout: Option<&barman_core::Layout>,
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
    if let Some(layout) = layout {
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
    } else {
        resolved = validate_layout(None, items).unwrap_or_default();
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
            text: id.into(),
            icon: String::new(),
            visible: true,
            padding: 0,
            foreground: None,
            background: None,
        }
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
            "return { items = { { id = 'time', text = 'ok' } } }",
        )
        .unwrap();
        let config_path = root.join("config.toml");
        std::fs::write(&config_path, "packages=['clock']\n").unwrap();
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
        for command in [
            "status",
            "plugins",
            "reload",
            "stop",
            "install-launch-agent",
        ] {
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
