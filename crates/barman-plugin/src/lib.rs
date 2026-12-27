pub mod seed;

use barman_core::{load_manifest, Item, ItemUpdate, Manifest, PluginEvent};
use mlua::{Function, HookTriggers, Lua, LuaSerdeExt, Value, VmState};
use std::{
    env, fs,
    os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt},
    path::{Component, Path, PathBuf},
};
use thiserror::Error;

pub const API_VERSION: u32 = 1;
const MAX_OUTSTANDING_STARTUPS: usize = 16;
const STARTUP_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);
const EVENT_QUEUE_CAPACITY: usize = 8;

type StartupGate = std::sync::Arc<std::sync::atomic::AtomicUsize>;
struct StartupPermit(StartupGate);
impl Drop for StartupPermit {
    fn drop(&mut self) {
        self.0.fetch_sub(1, std::sync::atomic::Ordering::AcqRel);
    }
}
fn acquire_startup_permit(gate: &StartupGate) -> Option<StartupPermit> {
    use std::sync::atomic::Ordering;
    let mut count = gate.load(Ordering::Acquire);
    loop {
        if count >= MAX_OUTSTANDING_STARTUPS {
            return None;
        }
        match gate.compare_exchange_weak(count, count + 1, Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) => return Some(StartupPermit(std::sync::Arc::clone(gate))),
            Err(actual) => count = actual,
        }
    }
}
fn process_startup_gate() -> StartupGate {
    static GATE: std::sync::OnceLock<StartupGate> = std::sync::OnceLock::new();
    std::sync::Arc::clone(
        GATE.get_or_init(|| std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0))),
    )
}
#[derive(Debug, Error)]
pub enum PluginError {
    #[error(transparent)]
    Core(#[from] barman_core::Error),
    #[error("plugin `{package}`: {message}")]
    Lua { package: String, message: String },
    #[error("plugin `{package}` has invalid declaration: {message}")]
    Declaration { package: String, message: String },
    #[error("plugin cache directory: {0}")]
    Cache(String),
    #[error("plugin `{package}` context error: {message}")]
    Context { package: String, message: String },
}
#[derive(Clone, Debug)]
pub struct PluginContext {
    pub plugin_id: String,
    pub package_dir: PathBuf,
    pub cache_dir: PathBuf,
}

#[derive(Debug)]
pub struct PluginRuntime {
    pub manifest: Manifest,
    pub items: Vec<Item>,
    pub context: PluginContext,
    lua: Lua,
    on_event: Option<Function>,
    handlers: std::collections::BTreeMap<String, std::collections::BTreeMap<String, Function>>,
    on_shutdown: Option<Function>,
    instruction_counter: std::sync::Arc<std::sync::atomic::AtomicUsize>,
}

fn cache_root_from(
    xdg_cache_home: Option<&std::ffi::OsStr>,
    home: Option<&std::ffi::OsStr>,
) -> Result<PathBuf, String> {
    if let Some(xdg) = xdg_cache_home {
        let path = PathBuf::from(xdg);
        if path.is_absolute() {
            return Ok(path.join("barman"));
        }
    }
    let home = home.ok_or("HOME is not set")?;
    Ok(PathBuf::from(home).join(".cache").join("barman"))
}

fn cache_root_from_env() -> Result<PathBuf, String> {
    let xdg = env::var_os("XDG_CACHE_HOME");
    let home = env::var_os("HOME");
    cache_root_from(xdg.as_deref(), home.as_deref())
}

pub fn default_cache_root() -> Result<PathBuf, PluginError> {
    cache_root_from_env().map_err(PluginError::Cache)
}

fn validate_cache_component(plugin_id: &str) -> Result<(), String> {
    if plugin_id.is_empty()
        || plugin_id == "."
        || plugin_id == ".."
        || plugin_id.starts_with('.')
        || plugin_id
            .chars()
            .any(|c| c == '/' || c == '\\' || c == '\0')
    {
        return Err(format!(
            "unsafe package ID `{plugin_id}` cannot be used as a cache directory name"
        ));
    }
    Ok(())
}

fn ensure_private_dir(path: &Path, owner_uid: u32, label: &str) -> Result<(), String> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            let mut builder = fs::DirBuilder::new();
            builder.recursive(true);
            builder.mode(0o700);
            builder
                .create(path)
                .map_err(|error| format!("cannot create {label} {}: {error}", path.display()))?;
            fs::symlink_metadata(path)
                .map_err(|error| format!("cannot inspect {label} {}: {error}", path.display()))?
        }
        Err(error) => {
            return Err(format!(
                "cannot inspect {label} {}: {error}",
                path.display()
            ))
        }
    };
    if metadata.file_type().is_symlink() {
        return Err(format!("{label} {} must not be a symlink", path.display()));
    }
    if !metadata.is_dir() {
        return Err(format!("{label} {} must be a directory", path.display()));
    }
    if metadata.uid() != owner_uid {
        return Err(format!(
            "{label} {} is not owned by the current user",
            path.display()
        ));
    }
    fs::set_permissions(path, fs::Permissions::from_mode(0o700))
        .map_err(|error| format!("cannot secure {label} {}: {error}", path.display()))?;
    Ok(())
}

fn prepare_cache_dir(cache_root: &Path, plugin_id: &str) -> Result<PathBuf, String> {
    validate_cache_component(plugin_id)?;
    if !cache_root.is_absolute() {
        return Err(format!(
            "cache root {} must be an absolute path",
            cache_root.display()
        ));
    }
    let owner_uid = unsafe { libc::geteuid() };
    ensure_private_dir(cache_root, owner_uid, "plugin cache root")?;
    let root = fs::canonicalize(cache_root).map_err(|error| {
        format!(
            "cannot resolve cache root {}: {error}",
            cache_root.display()
        )
    })?;
    let cache_dir = root.join(plugin_id);
    ensure_private_dir(&cache_dir, owner_uid, "plugin cache directory")?;
    let cache_dir = fs::canonicalize(&cache_dir).map_err(|error| {
        format!(
            "cannot resolve plugin cache directory {}: {error}",
            cache_dir.display()
        )
    })?;
    if !cache_dir.starts_with(&root) {
        return Err(format!(
            "plugin cache directory {} escapes cache root {}",
            cache_dir.display(),
            root.display()
        ));
    }
    Ok(cache_dir)
}

fn entrypoint_is_safe(entrypoint: &str) -> bool {
    if entrypoint.is_empty() {
        return false;
    }
    let path = Path::new(entrypoint);
    if path.is_absolute() {
        return false;
    }
    path.components()
        .all(|component| matches!(component, Component::Normal(_) | Component::CurDir))
}

pub fn load(path: &Path, settings: Option<&toml::Value>) -> Result<PluginRuntime, PluginError> {
    let cache_root = default_cache_root()?;
    load_with_cache_root(path, settings, &cache_root)
}

pub fn load_with_cache_root(
    path: &Path,
    settings: Option<&toml::Value>,
    cache_root: &Path,
) -> Result<PluginRuntime, PluginError> {
    let package_dir = fs::canonicalize(path).map_err(|error| PluginError::Declaration {
        package: "<package>".into(),
        message: format!(
            "cannot resolve package directory {}: {error}",
            path.display()
        ),
    })?;
    let manifest = load_manifest(&package_dir.join("plugin.toml"))?;
    if manifest.id.is_empty() {
        return Err(PluginError::Declaration {
            package: "<manifest>".into(),
            message: "package ID must not be empty".into(),
        });
    }
    manifest
        .animation_interval_ms()
        .map_err(|message| decl(&manifest.id, message))?;
    if manifest.api_version != API_VERSION {
        return Err(barman_core::Error::ApiVersion {
            package: manifest.id,
            found: manifest.api_version,
            supported: API_VERSION,
        }
        .into());
    }
    if !entrypoint_is_safe(&manifest.entrypoint) {
        return Err(decl(
            &manifest.id,
            format!(
                "entrypoint `{}` must stay inside the package directory",
                manifest.entrypoint
            ),
        ));
    }
    let cache_dir =
        prepare_cache_dir(cache_root, &manifest.id).map_err(|message| PluginError::Context {
            package: manifest.id.clone(),
            message,
        })?;
    let context = PluginContext {
        plugin_id: manifest.id.clone(),
        package_dir: package_dir.clone(),
        cache_dir,
    };
    let entry = package_dir.join(&manifest.entrypoint);
    let source = fs::read_to_string(&entry).map_err(|e| PluginError::Declaration {
        package: manifest.id.clone(),
        message: format!("cannot read {}: {e}", entry.display()),
    })?;
    let lua = Lua::new();
    // Cooperative instruction budget. It does not bound blocking native calls or
    // Lua coroutines that install/use a separate thread hook.
    let instructions = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let hook_counter = instructions.clone();
    lua.set_hook(
        HookTriggers::new().every_nth_instruction(10_000),
        move |_, _| {
            let count =
                hook_counter.fetch_add(10_000, std::sync::atomic::Ordering::Relaxed) + 10_000;
            if count > 1_000_000 {
                return Err(mlua::Error::RuntimeError(
                    "plugin instruction budget exceeded (1,000,000)".into(),
                ));
            }
            Ok(VmState::Continue)
        },
    );
    let chunk = lua.load(&source).set_name(entry.display().to_string());
    let exported: mlua::Table = chunk.eval().map_err(|e| PluginError::Lua {
        package: manifest.id.clone(),
        message: e.to_string(),
    })?;
    // Raw lookups avoid invoking package-defined `__index` metamethods while decoding the contract.
    let init: Option<Function> = exported
        .raw_get("init")
        .map_err(|e| decl(&manifest.id, e))?;
    instructions.store(0, std::sync::atomic::Ordering::Relaxed);
    let config = merge_settings(&manifest, settings);
    if let Some(init) = init {
        let lua_context = lua.create_table().map_err(|e| decl(&manifest.id, e))?;
        lua_context
            .set("plugin_id", context.plugin_id.as_str())
            .map_err(|e| decl(&manifest.id, e))?;
        lua_context
            .set(
                "package_dir",
                context.package_dir.to_string_lossy().as_ref(),
            )
            .map_err(|e| decl(&manifest.id, e))?;
        lua_context
            .set("cache_dir", context.cache_dir.to_string_lossy().as_ref())
            .map_err(|e| decl(&manifest.id, e))?;
        // A plugin can keep using name selectors when the host lacks stable IDs
        // and the explicit display-scope clearing operation.
        lua_context
            .set("display_scope_version", 2)
            .map_err(|e| decl(&manifest.id, e))?;
        let run_command = lua
            .create_function(|_, command: String| {
                let output = std::process::Command::new("/bin/sh")
                    .arg("-c")
                    .arg(&command)
                    .output();
                match output {
                    Ok(output) => Ok((
                        String::from_utf8_lossy(&output.stdout).into_owned(),
                        output.status.success(),
                    )),
                    Err(_) => Ok((String::new(), false)),
                }
            })
            .map_err(|e| decl(&manifest.id, e))?;
        lua_context
            .set("run", run_command)
            .map_err(|e| decl(&manifest.id, e))?;
        let monotonic = lua
            .create_function(|_, ()| {
                static ORIGIN: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
                Ok(ORIGIN
                    .get_or_init(std::time::Instant::now)
                    .elapsed()
                    .as_secs_f64())
            })
            .map_err(|e| decl(&manifest.id, e))?;
        lua_context
            .set("monotonic", monotonic)
            .map_err(|e| decl(&manifest.id, e))?;
        init.call::<()>((
            lua.to_value(&config).map_err(|e| decl(&manifest.id, e))?,
            lua_context,
        ))
        .map_err(|e| PluginError::Lua {
            package: manifest.id.clone(),
            message: e.to_string(),
        })?;
    }
    let raw_items: Value = exported
        .raw_get("items")
        .map_err(|e| decl(&manifest.id, e))?;
    let mut items: Vec<Item> = lua
        .from_value(raw_items)
        .map_err(|e| decl(&manifest.id, e))?;
    for item in &mut items {
        item.plugin_id = manifest.id.clone();
    }
    validate_items(&manifest.id, &items)?;
    let on_event = exported
        .raw_get::<Option<Function>>("on_event")
        .map_err(|e| decl(&manifest.id, e))?;
    let raw_handlers: Option<Value> = exported
        .raw_get("handlers")
        .map_err(|e| decl(&manifest.id, e))?;
    let mut handlers = std::collections::BTreeMap::new();
    if let Some(raw_handlers) = raw_handlers {
        let table = match raw_handlers {
            Value::Table(table) => table,
            _ => return Err(decl(&manifest.id, "`handlers` must be a table")),
        };
        for pair in table.pairs::<String, Value>() {
            let (item_id, value) = pair.map_err(|e| decl(&manifest.id, e))?;
            if !items.iter().any(|item| item.id == item_id) {
                return Err(decl(
                    &manifest.id,
                    format!("handlers reference undeclared item `{item_id}`"),
                ));
            }
            let event_table = match value {
                Value::Table(table) => table,
                _ => return Err(decl(&manifest.id, "item handlers must be a table")),
            };
            let mut event_handlers = std::collections::BTreeMap::new();
            for event_pair in event_table.pairs::<String, Value>() {
                let (kind, callback) = event_pair.map_err(|e| decl(&manifest.id, e))?;
                let callback = match callback {
                    Value::Function(function) => function,
                    _ => {
                        return Err(decl(
                            &manifest.id,
                            format!("handler `{item_id}.{kind}` must be a function"),
                        ))
                    }
                };
                event_handlers.insert(kind, callback);
            }
            handlers.insert(item_id, event_handlers);
        }
    }
    let on_shutdown = exported
        .raw_get::<Option<Function>>("shutdown")
        .map_err(|e| decl(&manifest.id, e))?;
    Ok(PluginRuntime {
        manifest,
        items,
        context,
        lua,
        on_event,
        handlers,
        on_shutdown,
        instruction_counter: instructions,
    })
}
fn decl(id: &str, e: impl std::fmt::Display) -> PluginError {
    PluginError::Declaration {
        package: id.into(),
        message: e.to_string(),
    }
}
fn merge_settings(manifest: &Manifest, supplied: Option<&toml::Value>) -> toml::Value {
    let mut defaults = manifest
        .defaults
        .clone()
        .unwrap_or_else(|| toml::Value::Table(Default::default()));
    if let Some(overrides @ toml::Value::Table(_)) = supplied {
        merge_setting_values(&mut defaults, overrides);
    }
    defaults
}

fn merge_setting_values(base: &mut toml::Value, overrides: &toml::Value) {
    match (base, overrides) {
        (toml::Value::Table(base), toml::Value::Table(overrides)) => {
            for (key, value) in overrides {
                if let Some(existing) = base.get_mut(key) {
                    merge_setting_values(existing, value);
                } else {
                    base.insert(key.clone(), value.clone());
                }
            }
        }
        (base, value) => *base = value.clone(),
    }
}
impl PluginRuntime {
    pub fn event(&mut self, event: &PluginEvent) -> Result<Vec<ItemUpdate>, PluginError> {
        self.instruction_counter
            .store(0, std::sync::atomic::Ordering::Relaxed);
        let callback = if let Some(item_id) = &event.item {
            self.handlers
                .get(item_id)
                .and_then(|handlers| handlers.get(&event.kind))
        } else {
            self.on_event.as_ref()
        };
        let Some(callback) = callback else {
            return Ok(Vec::new());
        };
        let event_value = self
            .lua
            .to_value(event)
            .map_err(|e| decl(&self.manifest.id, e))?;
        let result: Value = callback.call(event_value).map_err(|e| PluginError::Lua {
            package: self.manifest.id.clone(),
            message: e.to_string(),
        })?;
        let updates: Vec<ItemUpdate> = match result {
            Value::Nil => Vec::new(),
            result => self
                .lua
                .from_value(result)
                .map_err(|e| decl(&self.manifest.id, e))?,
        };
        validate_updates(&self.manifest.id, &self.items, &updates)?;
        Ok(updates)
    }
    pub fn shutdown(&mut self) -> Result<(), PluginError> {
        self.instruction_counter
            .store(0, std::sync::atomic::Ordering::Relaxed);
        if let Some(callback) = self.on_shutdown.take() {
            callback.call::<()>(()).map_err(|e| PluginError::Lua {
                package: self.manifest.id.clone(),
                message: e.to_string(),
            })?;
        }
        Ok(())
    }
}
impl Drop for PluginRuntime {
    fn drop(&mut self) {
        let _ = self.shutdown();
    }
}
fn missing_text(value: Option<&str>) -> bool {
    match value {
        Some(value) => value.is_empty(),
        None => true,
    }
}

fn validate_items(package: &str, items: &[Item]) -> Result<(), PluginError> {
    let mut ids = std::collections::HashSet::new();
    for item in items {
        if item.id.is_empty() || !ids.insert(&item.id) {
            return Err(decl(
                package,
                format!("empty or duplicate item ID `{}`", item.id),
            ));
        }
        if let Err(error) = barman_core::validate_classes(&item.classes) {
            return Err(decl(package, format!("item `{}` {error}", item.id)));
        }
        if let Err(error) = barman_core::validate_style(&item.style) {
            return Err(decl(package, format!("item `{}` {error}", item.id)));
        }
        if item
            .display
            .as_deref()
            .is_some_and(|display| display.trim().is_empty())
        {
            return Err(decl(
                package,
                format!("item `{}` display must be non-empty", item.id),
            ));
        }
        if let Err(error) = barman_core::validate_content(&item.content) {
            return Err(decl(package, format!("item `{}` {error}", item.id)));
        }
        if let Some(popup) = &item.popup {
            if let Err(error) = barman_core::validate_popup(popup) {
                return Err(decl(package, format!("item `{}` popup {error}", item.id)));
            }
        }
        for (state, style) in &item.states {
            if let Err(error) = barman_core::validate_style(style) {
                return Err(decl(
                    package,
                    format!("item `{}` state `{state}` {error}", item.id),
                ));
            }
        }
        for menu in &item.menu {
            if menu.separator {
                if menu.id.is_some() || menu.title.is_some() {
                    return Err(decl(
                        package,
                        format!("item `{}` separator must not have an id or title", item.id),
                    ));
                }
            } else if missing_text(menu.id.as_deref()) || missing_text(menu.title.as_deref()) {
                return Err(decl(
                    package,
                    format!("item `{}` menu entries need id and title", item.id),
                ));
            }
        }
    }
    Ok(())
}
fn validate_updates(
    package: &str,
    items: &[Item],
    updates: &[ItemUpdate],
) -> Result<(), PluginError> {
    let declared: std::collections::HashSet<_> =
        items.iter().map(|item| item.id.as_str()).collect();
    let mut seen = std::collections::HashSet::new();
    for item in updates {
        if item.id.is_empty()
            || !declared.contains(item.id.as_str())
            || !seen.insert(item.id.as_str())
        {
            return Err(decl(
                package,
                format!("invalid or repeated event update item ID `{}`", item.id),
            ));
        }
        if matches!(&item.display, Some(barman_core::DisplayUpdate::Set(display)) if display.trim().is_empty())
        {
            return Err(decl(
                package,
                format!("event update `{}` display must be non-empty", item.id),
            ));
        }
        if let Some(content) = &item.content {
            if let Err(error) = barman_core::validate_content(content) {
                return Err(decl(package, format!("event update `{}` {error}", item.id)));
            }
        }
        if let Some(popup) = &item.popup {
            if let Err(error) = barman_core::validate_popup(popup) {
                return Err(decl(
                    package,
                    format!("event update `{}` popup {error}", item.id),
                ));
            }
        }
        if let Some(classes) = &item.classes {
            if let Err(error) = barman_core::validate_classes(classes) {
                return Err(decl(package, format!("event update `{}` {error}", item.id)));
            }
        }
        if let Some(style) = &item.style {
            if let Err(error) = barman_core::validate_style(style) {
                return Err(decl(package, format!("event update `{}` {error}", item.id)));
            }
        }
        if let Some(states) = &item.states {
            for style in states.values() {
                if let Err(error) = barman_core::validate_style(style) {
                    return Err(decl(package, format!("event update `{}` {error}", item.id)));
                }
            }
        }
        if let Some(menu) = &item.menu {
            for entry in menu {
                if entry.separator && (entry.id.is_some() || entry.title.is_some()) {
                    return Err(decl(
                        package,
                        format!(
                            "event update `{}` separator must not have id or title",
                            item.id
                        ),
                    ));
                }
                if !entry.separator
                    && (missing_text(entry.id.as_deref()) || missing_text(entry.title.as_deref()))
                {
                    return Err(decl(
                        package,
                        format!("event update `{}` menu entries need id and title", item.id),
                    ));
                }
            }
        }
    }
    Ok(())
}

fn merge_updates(mut previous: Vec<ItemUpdate>, next: Vec<ItemUpdate>) -> Vec<ItemUpdate> {
    for update in next {
        if let Some(existing) = previous.iter_mut().find(|item| item.id == update.id) {
            if update.position.is_some() {
                existing.position = update.position;
            }
            if update.content.is_some() {
                existing.content = update.content;
            }
            if update.visible.is_some() {
                existing.visible = update.visible;
            }
            if update.display.is_some() {
                existing.display = update.display;
            }
            if update.classes.is_some() {
                existing.classes = update.classes;
            }
            if let Some(style) = &update.style {
                let target = existing.style.get_or_insert_with(Default::default);
                target.merge(style);
            }
            if let Some(states) = &update.states {
                let target = existing.states.get_or_insert_with(Default::default);
                for (state, style) in states {
                    target.entry(state.clone()).or_default().merge(style);
                }
            }
            if update.state.is_some() {
                existing.state = update.state;
            }
            if update.menu.is_some() {
                existing.menu = update.menu;
            }
            if update.popup.is_some() {
                existing.popup = update.popup;
            }
        } else {
            previous.push(update);
        }
    }
    previous
}

enum Command {
    Event(PluginEvent),
    SyncEvent(
        PluginEvent,
        std::sync::mpsc::Sender<Result<Vec<ItemUpdate>, String>>,
    ),
    Shutdown(Option<std::sync::mpsc::Sender<Result<(), String>>>),
}

fn mark_event_dequeued(event: &PluginEvent, animation_queued: &std::sync::atomic::AtomicBool) {
    if event.kind == "animation" {
        animation_queued.store(false, std::sync::atomic::Ordering::Release);
    }
}

fn try_enqueue_event(
    commands: &std::sync::mpsc::SyncSender<Command>,
    animation_queued: &std::sync::atomic::AtomicBool,
    event: PluginEvent,
    package: &str,
) -> Result<bool, String> {
    let is_animation = event.kind == "animation";
    if is_animation
        && animation_queued
            .compare_exchange(
                false,
                true,
                std::sync::atomic::Ordering::AcqRel,
                std::sync::atomic::Ordering::Acquire,
            )
            .is_err()
    {
        return Ok(false);
    }
    match commands.try_send(Command::Event(event)) {
        Ok(()) => Ok(true),
        Err(std::sync::mpsc::TrySendError::Full(_)) => {
            if is_animation {
                animation_queued.store(false, std::sync::atomic::Ordering::Release);
            }
            Ok(false)
        }
        Err(std::sync::mpsc::TrySendError::Disconnected(_)) => {
            if is_animation {
                animation_queued.store(false, std::sync::atomic::Ordering::Release);
            }
            Err(format!("plugin `{package}` worker stopped"))
        }
    }
}

/// The worker overwrites this single slot instead of accumulating results if
/// the UI is temporarily busy. Item updates are partial; the renderer applies
/// each result to its own complete item snapshot before the next redraw.
type EventResult = std::sync::Arc<std::sync::Mutex<Option<Result<Vec<ItemUpdate>, String>>>>;
/// A control handle; its Lua state stays on the dedicated worker that initialized it.
pub struct PluginHandle {
    pub manifest: Manifest,
    pub items: Vec<Item>,
    commands: std::sync::mpsc::SyncSender<Command>,
    animation_queued: std::sync::Arc<std::sync::atomic::AtomicBool>,
    event_result: EventResult,
    discard_on_disconnect: std::sync::Arc<std::sync::atomic::AtomicBool>,
    worker: Option<std::thread::JoinHandle<()>>,
}
impl PluginHandle {
    /// Queue an event without blocking. Animation events are coalesced to at most
    /// one queued event per plugin; other event types retain the shared queue policy.
    pub fn try_event(&self, event: impl Into<PluginEvent>) -> Result<bool, String> {
        try_enqueue_event(
            &self.commands,
            &self.animation_queued,
            event.into(),
            &self.manifest.id,
        )
    }

    /// Take the most recently completed event result, if any.
    pub fn take_event_result(&self) -> Option<Result<Vec<ItemUpdate>, String>> {
        self.event_result.lock().ok()?.take()
    }

    /// Synchronous convenience for headless callers/tests; never use on the UI thread.
    pub fn event(&self, event: impl Into<PluginEvent>) -> Result<Vec<ItemUpdate>, String> {
        self.event_with_timeout(event.into(), std::time::Duration::from_secs(30))
    }

    fn event_with_timeout(
        &self,
        event: PluginEvent,
        timeout: std::time::Duration,
    ) -> Result<Vec<ItemUpdate>, String> {
        let (reply, result) = std::sync::mpsc::channel();
        match self.commands.try_send(Command::SyncEvent(event, reply)) {
            Ok(()) => {}
            Err(std::sync::mpsc::TrySendError::Full(_)) => {
                return Err(format!("plugin `{}` event queue is full", self.manifest.id))
            }
            Err(std::sync::mpsc::TrySendError::Disconnected(_)) => {
                return Err(format!("plugin `{}` worker stopped", self.manifest.id))
            }
        }
        match result.recv_timeout(timeout) {
            Ok(result) => result,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                Err(format!("plugin `{}` event timed out", self.manifest.id))
            }
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                Err(format!("plugin `{}` worker stopped", self.manifest.id))
            }
        }
    }

    /// Discard an unpublished, idle candidate without invoking its shutdown hook.
    /// Never use this for an active handle; queued callbacks are not cancelled.
    /// The worker is detached and exits after the command channel closes.
    pub fn discard_unpublished(mut self) {
        self.discard_on_disconnect
            .store(true, std::sync::atomic::Ordering::Release);
        self.worker.take();
    }

    pub fn shutdown(&mut self) -> Result<(), String> {
        if self.worker.is_none() {
            return Ok(());
        }
        let (reply, result) = std::sync::mpsc::channel();
        self.commands
            .send(Command::Shutdown(Some(reply)))
            .map_err(|e| e.to_string())?;
        let outcome = result.recv().map_err(|e| e.to_string())?;
        if let Some(worker) = self.worker.take() {
            worker
                .join()
                .map_err(|_| "plugin worker panicked".to_string())?;
        }
        outcome
    }
}
impl Drop for PluginHandle {
    fn drop(&mut self) {
        // Request cleanup but never wait here: shutdown hooks can call blocking native code.
        if self.worker.is_some() {
            let _ = self.commands.try_send(Command::Shutdown(None));
            self.worker.take(); // Dropping JoinHandle detaches instead of joining.
        }
    }
}

/// Initialize independent packages in bounded parallel batches. Results retain input order.
pub fn load_parallel(
    inputs: Vec<(PathBuf, Option<toml::Value>)>,
    workers: usize,
) -> Vec<Result<PluginHandle, PluginError>> {
    match cache_root_from_env() {
        Ok(root) => load_parallel_with_cache_root(inputs, workers, &root),
        Err(message) => inputs
            .into_iter()
            .map(|_| Err(PluginError::Cache(message.clone())))
            .collect(),
    }
}

pub fn load_parallel_with_cache_root(
    inputs: Vec<(PathBuf, Option<toml::Value>)>,
    workers: usize,
    cache_root: &Path,
) -> Vec<Result<PluginHandle, PluginError>> {
    load_parallel_with_limits(
        inputs,
        workers,
        cache_root,
        process_startup_gate(),
        STARTUP_TIMEOUT,
    )
}

fn load_parallel_with_limits(
    inputs: Vec<(PathBuf, Option<toml::Value>)>,
    workers: usize,
    cache_root: &Path,
    startup_gate: StartupGate,
    startup_timeout: std::time::Duration,
) -> Vec<Result<PluginHandle, PluginError>> {
    let workers = workers.clamp(1, MAX_OUTSTANDING_STARTUPS);
    let cache_root = cache_root.to_path_buf();
    let mut output = Vec::with_capacity(inputs.len());
    let mut inputs = inputs.into_iter().peekable();
    while inputs.peek().is_some() {
        let mut started = Vec::new();
        while started.len() < workers && inputs.peek().is_some() {
            let Some(permit) = acquire_startup_permit(&startup_gate) else {
                break;
            };
            let Some((path, settings)) = inputs.next() else {
                break;
            };
            let cache_root = cache_root.clone();
            let (ready_tx, ready_rx) = std::sync::mpsc::sync_channel(0);
            let (command_tx, command_rx) = std::sync::mpsc::sync_channel(EVENT_QUEUE_CAPACITY);
            let animation_queued = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let worker_animation_queued = animation_queued.clone();
            let event_result: EventResult = std::sync::Arc::default();
            let worker_result = event_result.clone();
            let discard_on_disconnect =
                std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let worker_discard = std::sync::Arc::clone(&discard_on_disconnect);
            let worker = std::thread::spawn(move || {
                let loaded = load_with_cache_root(&path, settings.as_ref(), &cache_root);
                match loaded {
                    Err(error) => {
                        let _ = ready_tx.send(Err(error));
                    }
                    Ok(mut runtime) => {
                        // An unbuffered handoff succeeds only when the caller receives it.
                        // A timed-out startup never runs the shutdown hook and holds its
                        // permit until its unpublished runtime has been disposed of.
                        if let Err(undelivered) = ready_tx.send(Ok((
                            runtime.manifest.clone(),
                            runtime.items.clone(),
                            permit,
                        ))) {
                            runtime.on_shutdown.take();
                            drop(runtime);
                            drop(undelivered); // Release the startup permit after Lua teardown.
                            return;
                        }
                        while let Ok(command) = command_rx.recv() {
                            match command {
                                Command::Event(event) => {
                                    mark_event_dequeued(&event, &worker_animation_queued);
                                    let result = runtime.event(&event).map_err(|e| e.to_string());
                                    let failed = result.is_err();
                                    if let Ok(mut slot) = worker_result.lock() {
                                        let previous = slot.take();
                                        *slot = Some(match (previous, result) {
                                            (Some(Ok(previous)), Ok(next)) => {
                                                Ok(merge_updates(previous, next))
                                            }
                                            (Some(Err(error)), _) => Err(error),
                                            (_, Err(error)) => Err(error),
                                            (None, Ok(updates)) => Ok(updates),
                                        });
                                    }
                                    if failed {
                                        break;
                                    }
                                }
                                Command::SyncEvent(event, reply) => {
                                    let result = runtime.event(&event).map_err(|e| e.to_string());
                                    let failed = result.is_err();
                                    let _ = reply.send(result);
                                    if failed {
                                        break;
                                    }
                                }
                                Command::Shutdown(reply) => {
                                    let result = runtime.shutdown().map_err(|e| e.to_string());
                                    if let Some(reply) = reply {
                                        let _ = reply.send(result);
                                    }
                                    break;
                                }
                            }
                        }
                        if worker_discard.load(std::sync::atomic::Ordering::Acquire) {
                            runtime.on_shutdown.take();
                        }
                    }
                }
            });
            started.push((
                ready_rx,
                command_tx,
                animation_queued,
                event_result,
                discard_on_disconnect,
                worker,
            ));
        }
        if started.is_empty() {
            inputs.next();
            output.push(Err(PluginError::Declaration {
                package: "<startup>".into(),
                message: format!("refusing startup: {MAX_OUTSTANDING_STARTUPS} previous plugin startup workers remain blocked"),
            }));
            continue;
        }
        let startup_deadline = std::time::Instant::now() + startup_timeout;
        for started in started {
            let (ready, commands, animation_queued, event_result, discard_on_disconnect, worker) =
                started;
            match ready
                .recv_timeout(startup_deadline.saturating_duration_since(std::time::Instant::now()))
            {
                Ok(Ok((manifest, items, permit))) => {
                    drop(permit);
                    output.push(Ok(PluginHandle {
                        manifest,
                        items,
                        commands,
                        animation_queued,
                        event_result,
                        discard_on_disconnect,
                        worker: Some(worker),
                    }));
                }
                Ok(Err(error)) => {
                    let _ = worker.join();
                    output.push(Err(error));
                }
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                    // A blocked package must not hold up the UI or healthy packages.
                    // Detach it; Lua/native calls cannot be safely terminated.
                    drop(worker);
                    output.push(Err(PluginError::Declaration {
                        package: "<startup>".into(),
                        message: format!(
                            "plugin startup exceeded {} seconds; worker detached (not terminated)",
                            startup_timeout.as_secs()
                        ),
                    }));
                }
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                    let _ = worker.join();
                    output.push(Err(PluginError::Declaration {
                        package: "<worker>".into(),
                        message: "plugin worker panicked during startup".into(),
                    }));
                }
            }
        }
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn animation_queue_coalesces_while_worker_is_busy_and_does_not_block_interaction() {
        let (sender, receiver) = std::sync::mpsc::sync_channel(EVENT_QUEUE_CAPACITY);
        let animation_queued = std::sync::atomic::AtomicBool::new(false);

        // The worker is deliberately not receiving: model a callback blocked in Lua/native code.
        assert!(
            try_enqueue_event(&sender, &animation_queued, PluginEvent::animation(), "test")
                .unwrap()
        );
        for _ in 0..100 {
            assert!(!try_enqueue_event(
                &sender,
                &animation_queued,
                PluginEvent::animation(),
                "test"
            )
            .unwrap());
        }
        assert!(try_enqueue_event(
            &sender,
            &animation_queued,
            PluginEvent::item("click", "x"),
            "test"
        )
        .unwrap());
        assert_eq!(receiver.try_iter().count(), 2);

        let animation_queued = std::sync::atomic::AtomicBool::new(false);
        let (sender, receiver) = std::sync::mpsc::sync_channel(EVENT_QUEUE_CAPACITY);
        assert!(
            try_enqueue_event(&sender, &animation_queued, PluginEvent::animation(), "test")
                .unwrap()
        );
        let Command::Event(dequeued) = receiver.try_recv().unwrap() else {
            panic!("expected animation event")
        };
        mark_event_dequeued(&dequeued, &animation_queued);
        assert!(!animation_queued.load(std::sync::atomic::Ordering::Acquire));
        assert!(
            try_enqueue_event(&sender, &animation_queued, PluginEvent::animation(), "test")
                .unwrap()
        );

        let animation_queued = std::sync::atomic::AtomicBool::new(false);
        let (sender, receiver) = std::sync::mpsc::sync_channel(EVENT_QUEUE_CAPACITY);
        for _ in 0..EVENT_QUEUE_CAPACITY {
            assert!(
                try_enqueue_event(&sender, &animation_queued, PluginEvent::tick(), "test").unwrap()
            );
        }
        assert!(
            !try_enqueue_event(&sender, &animation_queued, PluginEvent::animation(), "test")
                .unwrap()
        );
        assert!(!animation_queued.load(std::sync::atomic::Ordering::Acquire));
        drop(receiver);
        let (sender, receiver) = std::sync::mpsc::sync_channel(EVENT_QUEUE_CAPACITY);
        drop(receiver);
        assert!(
            try_enqueue_event(&sender, &animation_queued, PluginEvent::animation(), "test")
                .is_err()
        );
        assert!(!animation_queued.load(std::sync::atomic::Ordering::Acquire));
    }

    fn text_content(text: &str) -> barman_core::Content {
        barman_core::Content::Text {
            text: text.into(),
            meta: barman_core::NodeMeta::default(),
        }
    }

    fn content_text(item: &ItemUpdate) -> Option<&str> {
        match item.content.as_ref()? {
            barman_core::Content::Text { text, .. } => Some(text),
            _ => None,
        }
    }

    fn test_cache_root(path: &Path) -> PathBuf {
        path.join(".test-cache")
    }

    fn test_load(
        path: &Path,
        settings: Option<&toml::Value>,
    ) -> Result<PluginRuntime, PluginError> {
        crate::load_with_cache_root(path, settings, &test_cache_root(path))
    }

    fn test_load_parallel(
        inputs: Vec<(PathBuf, Option<toml::Value>)>,
        workers: usize,
    ) -> Vec<Result<PluginHandle, PluginError>> {
        let root = inputs
            .first()
            .map(|(path, _)| test_cache_root(path))
            .unwrap_or_else(|| std::env::temp_dir().join("barman-plugin-test-cache"));
        crate::load_parallel_with_cache_root(inputs, workers, &root)
    }
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn outstanding_startup_gate_caps_abandoned_workers_and_releases_completed_slots() {
        let gate = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let permits: Vec<_> = (0..MAX_OUTSTANDING_STARTUPS)
            .map(|_| acquire_startup_permit(&gate).expect("available startup permit"))
            .collect();
        assert!(acquire_startup_permit(&gate).is_none());
        drop(permits);
        assert_eq!(gate.load(std::sync::atomic::Ordering::Acquire), 0);
        assert!(acquire_startup_permit(&gate).is_some());
    }

    #[test]
    fn startup_over_capacity_keeps_input_order() {
        let paths: Vec<_> = (0..20)
            .map(|i| {
                let path =
                    package("return {init=function(_,ctx) ctx.run('sleep 0.1') end, items={}} ");
                fs::write(
                    path.join("plugin.toml"),
                    format!("id='test-{i}'\nversion='1'\napi_version=1\n"),
                )
                .unwrap();
                path
            })
            .collect();
        let handles = test_load_parallel(paths.iter().cloned().map(|p| (p, None)).collect(), 32);
        for (i, result) in handles.into_iter().enumerate() {
            assert_eq!(result.unwrap().manifest.id, format!("test-{i}"));
        }
        for path in paths {
            let _ = fs::remove_dir_all(path);
        }
    }

    #[test]
    fn synchronous_events_are_correlated_and_leave_async_results_untouched() {
        let p = package("return {items={{id='x',content={type='row'}}}, on_event=function(e) return {{id='x',content={type='text',text=e.type}}} end}");
        let handle = test_load_parallel(vec![(p.clone(), None)], 1)
            .pop()
            .unwrap()
            .unwrap();
        assert!(handle.try_event("old").unwrap());
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while handle.event_result.lock().unwrap().is_none() {
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        std::thread::scope(|scope| {
            let a = scope.spawn(|| handle.event("first").unwrap());
            let b = scope.spawn(|| handle.event("second").unwrap());
            assert_eq!(content_text(&a.join().unwrap()[0]), Some("first"));
            assert_eq!(content_text(&b.join().unwrap()[0]), Some("second"));
        });
        assert_eq!(
            content_text(&handle.take_event_result().unwrap().unwrap()[0]),
            Some("old")
        );
        drop(handle);
        let _ = fs::remove_dir_all(p);
    }

    #[test]
    fn timed_out_event_cannot_reply_to_later_call_and_disconnect_is_reported() {
        let p = package("return {items={{id='x',content={type='row'}}}, init=function(_,c) ctx=c end, on_event=function(e) if e.type=='slow' then ctx.run('sleep 0.1') end; return {{id='x',content={type='text',text=e.type}}} end}");
        let mut handle = test_load_parallel(vec![(p.clone(), None)], 1)
            .pop()
            .unwrap()
            .unwrap();
        assert!(handle
            .event_with_timeout("slow".into(), std::time::Duration::from_millis(10))
            .unwrap_err()
            .contains("timed out"));
        assert_eq!(
            content_text(&handle.event("next").unwrap()[0]),
            Some("next")
        );
        assert!(handle.take_event_result().is_none());
        handle.shutdown().unwrap();
        assert!(handle
            .event("after")
            .unwrap_err()
            .contains("worker stopped"));
        let _ = fs::remove_dir_all(p);
    }

    #[test]
    fn discard_unpublished_skips_shutdown_hook() {
        let p = package("return {items={}, shutdown=function() local f=io.open('shutdown-ran','w'); f:close() end}");
        let marker = p.join("marker");
        fs::write(p.join("init.lua"), format!("return {{items={{}}, shutdown=function() local f=io.open({:?},'w'); f:close() end}}", marker.to_str().unwrap())).unwrap();
        let handle = test_load_parallel(vec![(p.clone(), None)], 1)
            .pop()
            .unwrap()
            .unwrap();
        handle.discard_unpublished();
        std::thread::sleep(std::time::Duration::from_millis(50));
        assert!(!marker.exists());
        let _ = fs::remove_dir_all(p);
    }

    #[test]
    fn late_startup_releases_permit_without_invoking_shutdown() {
        use std::{
            sync::atomic::Ordering,
            time::{Duration, Instant},
        };
        let path = package(
            r#"
            local context
            return {
                init = function(_, c)
                    context = c
                    c.run('/bin/sleep 0.1')
                end,
                items = {},
                shutdown = function()
                    local f = assert(io.open(context.package_dir .. '/shutdown-ran', 'w'))
                    f:close()
                end
            }
        "#,
        );
        let gate: StartupGate = Default::default();
        let result = load_parallel_with_limits(
            vec![(path.clone(), None)],
            1,
            &test_cache_root(&path),
            gate.clone(),
            Duration::from_millis(5),
        );
        assert!(result[0]
            .as_ref()
            .err()
            .unwrap()
            .to_string()
            .contains("worker detached"));
        let deadline = Instant::now() + Duration::from_secs(3);
        while gate.load(Ordering::Acquire) != 0 {
            assert!(
                Instant::now() < deadline,
                "late startup must release its permit"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(!path.join("shutdown-ran").exists());
        fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn invalid_animation_interval_rejects_plugin_before_lua_execution() {
        let path = package("return { items = {} }");
        fs::write(
            path.join("plugin.toml"),
            "id='test'\nversion='1'\napi_version=1\n[defaults]\nanimation_interval_ms=49\n",
        )
        .unwrap();
        let result = crate::load_with_cache_root(&path, None, &path.join("cache"));
        assert!(result
            .unwrap_err()
            .to_string()
            .contains("animation_interval_ms"));
        let _ = fs::remove_dir_all(path);
    }

    fn package(lua: &str) -> PathBuf {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "barman-test-{}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        fs::create_dir_all(&path).unwrap();
        fs::write(
            path.join("plugin.toml"),
            "id='test'\nversion='1.0'\napi_version=1\n[defaults]\nformat='default'\n",
        )
        .unwrap();
        fs::write(path.join("init.lua"), lua).unwrap();
        path
    }
    #[test]
    fn plugin_init_receives_recursively_merged_settings() {
        let path = package(
            r#"return {
                init = function(config)
                    assert(config.refresh_interval == 5)
                    assert(config.workspaces.show_empty == true)
                    assert(config.workspaces.show_names == true)
                    assert(config.workspaces.style.color == 'blue')
                    assert(config.workspaces.style.size == 12)
                    assert(config.workspaces.extra == 'user')
                    assert(#config.tags == 1 and config.tags[1] == 'user')
                    assert(config.table_to_scalar == 'override')
                    assert(config.scalar_to_table.value == 'override')
                end,
                items = {{id = 'x', content={type='row'}}}
            }"#,
        );
        fs::write(
            path.join("plugin.toml"),
            r#"
                id = 'test'
                version = '1.0'
                api_version = 1
                [defaults]
                refresh_interval = 5
                tags = ['one', 'two']
                table_to_scalar = { old = 'value' }
                scalar_to_table = 1
                [defaults.workspaces]
                show_empty = false
                show_names = true
                [defaults.workspaces.style]
                color = 'red'
                size = 12
            "#,
        )
        .unwrap();
        let settings: toml::Value = toml::from_str(
            r#"
                tags = ['user']
                table_to_scalar = 'override'
                scalar_to_table = { value = 'override' }
                [workspaces]
                show_empty = true
                extra = 'user'
                [workspaces.style]
                color = 'blue'
            "#,
        )
        .unwrap();
        let result = test_load(&path, Some(&settings));
        let _ = fs::remove_dir_all(path);
        result.unwrap();
    }

    #[test]
    fn settings_merge_keeps_defaults_and_supports_empty_overrides() {
        let path = package("return {items={{id='x', content={type='row'}}}}");
        fs::write(
            path.join("plugin.toml"),
            "id='test'\nversion='1.0'\napi_version=1\n[defaults]\ntags=['one']\n[defaults.nested]\nkeep=true\n",
        )
        .unwrap();
        let manifest = load_manifest(&path.join("plugin.toml")).unwrap();
        let untouched = merge_settings(&manifest, None);
        assert_eq!(untouched["nested"]["keep"].as_bool(), Some(true));
        let overrides: toml::Value = toml::from_str("tags=[]\n[nested]\n").unwrap();
        let merged = merge_settings(&manifest, Some(&overrides));
        assert_eq!(merged["nested"]["keep"].as_bool(), Some(true));
        assert!(merged["tags"].as_array().unwrap().is_empty());
        assert_eq!(manifest.defaults.as_ref().unwrap(), &untouched);
        assert!(overrides["nested"].as_table().unwrap().is_empty());
        let _ = fs::remove_dir_all(path);
    }

    #[test]
    fn settings_merge_accepts_packages_without_defaults() {
        let path = package("return {items={{id='x', content={type='row'}}}}");
        fs::write(
            path.join("plugin.toml"),
            "id='test'\nversion='1.0'\napi_version=1\n",
        )
        .unwrap();
        let manifest = load_manifest(&path.join("plugin.toml")).unwrap();
        assert!(merge_settings(&manifest, None)
            .as_table()
            .unwrap()
            .is_empty());
        let overrides: toml::Value = toml::from_str("[nested]\nvalue=7\n").unwrap();
        assert_eq!(merge_settings(&manifest, Some(&overrides)), overrides);
        let _ = fs::remove_dir_all(path);
    }

    #[test]
    fn load_items_structured_events_and_handlers() {
        let p = package(
            r#"return {
            items={{id='x', content={type='text', text='hello'}}, {id='y', content={type='text', text='world'}}},
            on_event=function(e) if e.type == 'tick' then return {{id='x', content={type='text', text='tick'}}} end return {} end,
            handlers={ x={ click=function(e) return {{id='x', content={type='text', text=e.type}}} end } }
        }"#,
        );
        let mut r = test_load(&p, None).unwrap();
        assert_eq!(
            r.items[0].content,
            barman_core::Content::Text {
                text: "hello".into(),
                meta: Default::default()
            }
        );
        assert_eq!(
            content_text(&r.event(&PluginEvent::tick()).unwrap()[0]),
            Some("tick")
        );
        assert_eq!(
            content_text(&r.event(&PluginEvent::item("click", "x")).unwrap()[0]),
            Some("click")
        );
        assert!(r
            .event(&PluginEvent::item("click", "y"))
            .unwrap()
            .is_empty());
        let _ = fs::remove_dir_all(p);
    }
    #[test]
    fn content_trees_declare_nested_layouts_and_replace_full_tree() {
        let p = package(
            r#"local item = {
                id = 'stats',
                content = {
                    type = 'column',
                    gap = 1,
                    align = 'center',
                    children = {
                        { type = 'row', gap = 2, children = {
                            { type = 'icon', icon = 'a' },
                            { type = 'text', text = 'one', style = { foreground = '#ff0000' } },
                        } },
                        { type = 'text', text = 'two' },
                        { type = 'text', text = 'three' },
                    },
                },
                style = { width = 58, align = 'left' },
            }
            return {
                items = { item },
                on_event = function(e)
                    if e.type == 'replace' then
                        return { { id = 'stats', content = { type = 'column', gap = 0, children = {
                            { type = 'text', text = 'new' },
                            { type = 'text', text = 'second' },
                            { type = 'text', text = 'third' },
                            { type = 'text', text = 'fourth' },
                        } } } }
                    end
                    return {}
                end,
            }"#,
        );
        let mut runtime = test_load(&p, None).unwrap();
        let stats = &runtime.items[0];
        assert_eq!(stats.content.leaf_count(), 4);
        assert_eq!(stats.style.width, Some(58));
        match &stats.content {
            barman_core::Content::Column {
                children,
                gap,
                align,
                ..
            } => {
                assert_eq!(*gap, Some(1));
                assert_eq!(*align, Some(barman_core::ContentAlign::Center));
                assert_eq!(children.len(), 3);
                match &children[0] {
                    barman_core::Content::Row { children, gap, .. } => {
                        assert_eq!(*gap, Some(2));
                        assert!(matches!(
                            &children[1],
                            barman_core::Content::Text { meta, .. }
                                if meta.style.foreground.as_deref() == Some("#ff0000")
                        ));
                    }
                    other => panic!("unexpected first child: {other:?}"),
                }
            }
            other => panic!("unexpected content: {other:?}"),
        }
        let replacement = runtime.event(&PluginEvent::from("replace")).unwrap();
        match replacement[0].content.as_ref().unwrap() {
            barman_core::Content::Column { children, .. } => assert_eq!(children.len(), 4),
            other => panic!("unexpected replacement: {other:?}"),
        }
        let _ = fs::remove_dir_all(p);
    }

    #[test]
    fn styled_nodes_and_popups_parse_validate_and_replace() {
        let p = package(
            r#"return {
                items = {{
                    id = 'widget',
                    content = {
                        type = 'column',
                        id = 'body',
                        style = { background = '#111111', padding = 4 },
                        children = {
                            {
                                type = 'text',
                                id = 'label',
                                action = 'open',
                                text = 'hello',
                                style = { foreground = '#ffffff' },
                                states = { hover = { background = '#222222' } },
                            },
                        },
                    },
                    popup = {
                        trigger = 'hover',
                        placement = 'below',
                        style = { background = '#333333' },
                        content = { type = 'text', id = 'title', text = 'Song' },
                    },
                }},
                on_event = function(e)
                    if e.type == 'replace' then
                        return { { id = 'widget', popup = {
                            trigger = 'click',
                            content = { type = 'text', id = 'new', text = 'Next' },
                        } } }
                    end
                    return {}
                end,
            }"#,
        );
        let mut runtime = test_load(&p, None).unwrap();
        let item = &runtime.items[0];
        assert_eq!(item.content.meta().id.as_deref(), Some("body"));
        assert_eq!(
            item.content.meta().style.background.as_deref(),
            Some("#111111")
        );
        let barman_core::Content::Column { children, .. } = &item.content else {
            panic!("expected column")
        };
        let label = children[0].meta();
        assert_eq!(label.id.as_deref(), Some("label"));
        assert_eq!(label.action.as_deref(), Some("open"));
        assert!(label.states.contains_key("hover"));
        let popup = item.popup.as_ref().unwrap();
        assert_eq!(popup.trigger, barman_core::PopupTrigger::Hover);
        assert_eq!(popup.placement, barman_core::PopupPlacement::Below);
        assert_eq!(popup.style.background.as_deref(), Some("#333333"));
        assert_eq!(popup.content.meta().id.as_deref(), Some("title"));

        let replacement = runtime.event(&PluginEvent::from("replace")).unwrap();
        let updated = replacement[0].popup.as_ref().unwrap();
        assert_eq!(updated.trigger, barman_core::PopupTrigger::Click);
        assert_eq!(updated.content.meta().id.as_deref(), Some("new"));
        let _ = fs::remove_dir_all(p);
    }

    #[test]
    fn invalid_node_and_popup_declarations_are_rejected() {
        for declaration in [
            "{ id = 'x', content = { type = 'column', children = { { type = 'text', id = 'same', text = 'a' }, { type = 'text', id = 'same', text = 'b' } } } }",
            "{ id = 'x', content = { type = 'column', id = '', children = {} } }",
            "{ id = 'x', content = { type = 'text', id = 'ok', text = 'a', action = '' } }",
            "{ id = 'x', content = { type = 'text', id = 'ok', text = 'a', style = { height = 0 } } }",
            "{ id = 'x', popup = { trigger = 'manual', content = { type = 'text', text = 'a' } } }",
            "{ id = 'x', popup = { content = { type = 'text', id = 'dup', text = 'a' }, style = { foreground = 'red' } } }",
        ] {
            let p = package(&format!("return {{ items = {{ {declaration} }} }}"));
            assert!(test_load(&p, None).is_err(), "should reject {declaration}");
            let _ = fs::remove_dir_all(p);
        }
    }

    #[test]
    fn invalid_popup_update_is_rejected() {
        let p = package(
            r#"return {
                items = { { id = 'x', content={type='row'} } },
                on_event = function()
                    return { { id = 'x', popup = { content = { type = 'text', id = 'a', text = 'a' }, style = { background = 'red' } } } }
                end,
            }"#,
        );
        let mut runtime = test_load(&p, None).unwrap();
        assert!(runtime.event(&PluginEvent::from("replace")).is_err());
        let _ = fs::remove_dir_all(p);
    }

    #[test]
    fn item_display_is_validated_and_updates_merge() {
        for declaration in [
            "{ id = 'x', display = '', content = { type = 'row' } }",
            "{ id = 'x', display = '   ', content = { type = 'row' } }",
        ] {
            let p = package(&format!("return {{ items = {{ {declaration} }} }}"));
            assert!(test_load(&p, None).is_err(), "should reject {declaration}");
            let _ = fs::remove_dir_all(p);
        }
        let p = package(
            r#"return {
                items = { { id = 'x', display = 'Main Display', content = { type = 'row' } } },
                on_event = function()
                    return { { id = 'x', display = 'Secondary Display' } }
                end,
            }"#,
        );
        let mut runtime = test_load(&p, None).unwrap();
        assert_eq!(runtime.items[0].display.as_deref(), Some("Main Display"));
        let updates = runtime.event(&PluginEvent::from("replace")).unwrap();
        assert_eq!(
            updates[0].display,
            Some(barman_core::DisplayUpdate::Set("Secondary Display".into()))
        );
        let merged = merge_updates(
            vec![ItemUpdate {
                id: "x".into(),
                display: Some(barman_core::DisplayUpdate::Set("Main Display".into())),
                ..empty_update("x")
            }],
            vec![ItemUpdate {
                id: "x".into(),
                display: Some(barman_core::DisplayUpdate::Set("Secondary Display".into())),
                ..empty_update("x")
            }],
        );
        assert_eq!(
            merged[0].display,
            Some(barman_core::DisplayUpdate::Set("Secondary Display".into()))
        );
        let _ = fs::remove_dir_all(p);
    }

    #[test]
    fn display_scope_can_clear_and_survives_coalescing() {
        use barman_core::DisplayUpdate::{Clear, Set};
        let path = package(
            r#"
            return {
                init = function(_, context) assert(context.display_scope_version == 2) end,
                items = {{ id = 'x', content = { type = 'row' }, display = 'id:77' }},
                on_event = function(event)
                    if event.type == 'clear' then return {{id = 'x', display = false}} end
                    if event.type == 'invalid' then return {{id = 'x', display = true}} end
                    return {{id = 'x', display = 'id:99'}}
                end,
            }
        "#,
        );
        let mut runtime = test_load(&path, None).unwrap();
        assert_eq!(runtime.items[0].display.as_deref(), Some("id:77"));
        let set = runtime.event(&"set".into()).unwrap();
        let clear = runtime.event(&"clear".into()).unwrap();
        assert_eq!(clear[0].display, Some(Clear));
        assert_eq!(
            merge_updates(set.clone(), clear.clone())[0].display,
            Some(Clear)
        );
        assert_eq!(
            merge_updates(clear, set)[0].display,
            Some(Set("id:99".into()))
        );
        assert!(runtime.event(&"invalid".into()).is_err());
        fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn popup_updates_replace_the_complete_declaration_when_merged() {
        let first = barman_core::Popup {
            trigger: barman_core::PopupTrigger::Hover,
            ..Default::default()
        };
        let second = barman_core::Popup {
            trigger: barman_core::PopupTrigger::Click,
            ..Default::default()
        };
        let merged = merge_updates(
            vec![ItemUpdate {
                id: "a".into(),
                popup: Some(first),
                ..empty_update("a")
            }],
            vec![ItemUpdate {
                id: "a".into(),
                popup: Some(second.clone()),
                ..empty_update("a")
            }],
        );
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].popup, Some(second));
    }

    #[test]
    fn image_leaves_parse_fit_modes_and_reject_removed_icon_image_kind() {
        let p = package(
            r#"return {
                items = { {
                    id = 'art',
                    content = {
                        type = 'image',
                        id = 'cover',
                        source = '/tmp/art.png',
                        width = 64,
                        height = 48,
                        fit = 'cover',
                        template = true,
                        style = { border = { radius = 8 } },
                    },
                } },
            }"#,
        );
        let runtime = test_load(&p, None).unwrap();
        assert!(matches!(
            &runtime.items[0].content,
            barman_core::Content::Image {
                source,
                width: 64,
                height: 48,
                fit: barman_core::ImageFit::Cover,
                template: true,
                meta,
            } if source == "/tmp/art.png"
                && meta.id.as_deref() == Some("cover")
                && meta.style.border.as_ref().and_then(|border| border.radius) == Some(8)
        ));
        let _ = fs::remove_dir_all(p);

        for declaration in [
            "{ id = 'x', content = { type = 'image', width = 8, height = 8 } }",
            "{ id = 'x', content = { type = 'image', source = '', width = 8, height = 8 } }",
            "{ id = 'x', content = { type = 'image', source = 'https://example.com/a.png', width = 8, height = 8 } }",
            "{ id = 'x', content = { type = 'image', source = 'a.png', width = 0, height = 8 } }",
            "{ id = 'x', content = { type = 'image', source = 'a.png', width = 8, height = 8, fit = 'crop' } }",
            "{ id = 'x', content = { type = 'icon', style = { foreground = '#ffffff' }, icon = { kind = 'image', value = '/tmp/art.png' } } }",
        ] {
            let p = package(&format!("return {{ items = {{ {declaration} }} }}"));
            assert!(test_load(&p, None).is_err(), "should reject {declaration}");
            let _ = fs::remove_dir_all(p);
        }
    }

    #[test]
    fn invalid_content_declarations_are_rejected() {
        for declaration in [
            "{ id = 'x', content = { type = 'text', text = 'row', style = { foreground = 'red' } } }",
            "{ id = 'x', content = { type = 'row', children = { { type = 'icon', icon = { kind = 'glyph', value = '' } } } } }",
            "{ id = 'x', content = { type = 'unknown' } }",
        ] {
            let p = package(&format!("return {{ items = {{ {declaration} }} }}"));
            assert!(test_load(&p, None).is_err(), "should reject {declaration}");
            let _ = fs::remove_dir_all(p);
        }
    }

    #[test]
    fn coalescing_partial_updates_preserves_fields_and_distinct_items() {
        let merged = merge_updates(
            vec![ItemUpdate {
                id: "a".into(),
                content: Some(text_content("first")),
                ..empty_update("a")
            }],
            vec![
                ItemUpdate {
                    id: "a".into(),
                    visible: Some(true),
                    ..empty_update("a")
                },
                ItemUpdate {
                    id: "b".into(),
                    visible: Some(false),
                    ..empty_update("b")
                },
            ],
        );
        assert_eq!(merged.len(), 2);
        assert_eq!(content_text(&merged[0]), Some("first"));
        assert_eq!(merged[0].visible, Some(true));
        assert_eq!(merged[1].visible, Some(false));
    }

    fn empty_update(id: &str) -> ItemUpdate {
        ItemUpdate {
            id: id.into(),
            position: None,
            content: None,
            visible: None,
            display: None,
            classes: None,
            style: None,
            states: None,
            state: None,
            menu: None,
            popup: None,
        }
    }

    #[test]
    fn bounded_async_event_delivery_returns_updates_without_blocking_callers() {
        let p = package(
            r#"return {
                items = { { id = 'x', content = { type = 'text', text = 'start' } } },
                on_event = function(e)
                    return { { id = 'x', content = { type = 'text', text = e.type } } }
                end,
            }"#,
        );
        let mut handles = test_load_parallel(vec![(p.clone(), None)], 1);
        let handle = handles.pop().unwrap().unwrap();
        assert!(handle.try_event("tick").unwrap());
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        let result = loop {
            if let Some(result) = handle.take_event_result() {
                break result.unwrap();
            }
            assert!(
                std::time::Instant::now() < deadline,
                "worker did not return event result"
            );
            std::thread::sleep(std::time::Duration::from_millis(1));
        };
        assert_eq!(content_text(&result[0]), Some("tick"));
        drop(handle);
        let _ = fs::remove_dir_all(p);
    }

    #[test]
    fn item_handler_dispatches_structured_event() {
        let p = package(
            r#"return {
                items = { { id = 'count', content = { type = 'text', text = 'click me' } } },
                handlers = {
                    count = {
                        click = function(e)
                            return { { id = 'count', content = { type = 'text', text = 'clicks ' .. e.button .. ' ' .. tostring(e.target) .. ' ' .. tostring(e.action) .. ' ' .. e.type } } }
                        end,
                    },
                },
            }"#,
        );
        let mut handles = test_load_parallel(vec![(p.clone(), None)], 1);
        let handle = handles.pop().unwrap().unwrap();
        let event = PluginEvent {
            kind: "click".into(),
            item: Some("count".into()),
            target: Some("play".into()),
            button: Some(1),
            modifiers: Vec::new(),
            action: Some("toggle".into()),
        };
        assert!(handle.try_event(event).unwrap());
        let updates = wait_event(&handle).unwrap();
        assert_eq!(
            content_text(&updates[0]),
            Some("clicks 1 play toggle click")
        );
        drop(handle);
        let _ = fs::remove_dir_all(p);
    }

    #[test]
    fn failing_event_does_not_block_healthy_plugin_worker() {
        let bad_path =
            package("return {items={{id='x', content={type='row'}}}, on_event=function() error('event broke') end}");
        let good_path = package(
            r#"return {
                items = { { id = 'y', content={type='row'} } },
                on_event = function()
                    return { { id = 'y', content = { type = 'text', text = 'alive' } } }
                end,
            }"#,
        );
        let mut handles =
            test_load_parallel(vec![(bad_path.clone(), None), (good_path.clone(), None)], 2);
        let bad = handles.remove(0).unwrap();
        let good = handles.remove(0).unwrap();
        assert!(bad.try_event("tick").unwrap());
        assert!(good.try_event("tick").unwrap());
        let bad_result = wait_event(&bad);
        let good_result = wait_event(&good);
        assert!(bad_result.is_err());
        assert_eq!(content_text(&good_result.unwrap()[0]), Some("alive"));
        drop((bad, good));
        let _ = fs::remove_dir_all(bad_path);
        let _ = fs::remove_dir_all(good_path);
    }

    fn wait_event(handle: &PluginHandle) -> Result<Vec<ItemUpdate>, String> {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        loop {
            if let Some(result) = handle.take_event_result() {
                return result;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "worker did not return event result"
            );
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }

    #[test]
    fn unsupported_api_version_is_rejected() {
        let p = package("return {items={}}");
        fs::write(
            p.join("plugin.toml"),
            "id='test'\nversion='1.0'\napi_version=2\n",
        )
        .unwrap();
        assert!(test_load(&p, None)
            .err()
            .unwrap()
            .to_string()
            .contains("unsupported API version"));
        let _ = fs::remove_dir_all(p);
    }
    #[test]
    fn lua_failure_is_local_error() {
        let p = package("error('bad')");
        assert!(test_load(&p, None).is_err());
        let _ = fs::remove_dir_all(p);
    }
    #[test]
    fn user_settings_override_manifest_defaults() {
        let p = package(
            "local item={id='x', content={type='row'}}; return {init=function(s) item.content={type='text', text=s.format} end, items={item}}",
        );
        let settings: toml::Value = toml::from_str("format='user'").unwrap();
        let runtime = test_load(&p, Some(&settings)).unwrap();
        assert_eq!(
            runtime.items[0].content,
            barman_core::Content::Text {
                text: "user".into(),
                meta: Default::default()
            }
        );
        let _ = fs::remove_dir_all(p);
    }
    #[test]
    fn drop_does_not_wait_for_shutdown_to_finish() {
        let (commands_tx, commands_rx) = std::sync::mpsc::sync_channel(1);
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            if let Ok(Command::Shutdown(reply)) = commands_rx.recv() {
                let _ = entered_tx.send(());
                let _ = release_rx.recv();
                if let Some(reply) = reply {
                    let _ = reply.send(Ok(()));
                }
            }
        });
        let handle = PluginHandle {
            manifest: Manifest {
                id: "blocked".into(),
                version: "0".into(),
                api_version: API_VERSION,
                entrypoint: "init.lua".into(),
                defaults: None,
            },
            items: Vec::new(),
            commands: commands_tx,
            animation_queued: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            event_result: std::sync::Arc::default(),
            discard_on_disconnect: std::sync::Arc::default(),
            worker: Some(worker),
        };
        let (dropped_tx, dropped_rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            drop(handle);
            let _ = dropped_tx.send(());
        });
        entered_rx
            .recv_timeout(std::time::Duration::from_secs(1))
            .unwrap();
        let returned_without_waiting = dropped_rx
            .recv_timeout(std::time::Duration::from_millis(100))
            .is_ok();
        let _ = release_tx.send(());
        assert!(returned_without_waiting, "Drop waited for worker shutdown");
    }

    #[test]
    fn declaration_decode_uses_raw_tables_not_metatables() {
        let p = package("local mt={__index=function() while true do end end}; local item=setmetatable({id='x', content={type='row'}}, mt); local items=setmetatable({item}, mt); return setmetatable({items=items}, mt)");
        let runtime = test_load(&p, None).unwrap();
        assert_eq!(runtime.items.len(), 1);
        drop(runtime);
        let _ = fs::remove_dir_all(p);
    }
    #[test]
    fn instruction_hook_stops_lua_loop() {
        let p = package("while true do end");
        let error = test_load(&p, None).err().unwrap().to_string();
        assert!(error.contains("instruction budget exceeded"), "{error}");
        let _ = fs::remove_dir_all(p);
    }
    #[test]
    fn worker_owns_runtime_and_dispatches_event() {
        let p = package(
            r#"return {
                items = { { id = 'x', content={type='row'} } },
                on_event = function(e)
                    return { { id = 'x', content = { type = 'text', text = e.type } } }
                end,
            }"#,
        );
        let mut results = test_load_parallel(vec![(p.clone(), None)], 1);
        let mut handle = results.remove(0).unwrap();
        assert_eq!(
            content_text(&handle.event("refresh").unwrap()[0]),
            Some("refresh")
        );
        handle.shutdown().unwrap();
        let _ = fs::remove_dir_all(p);
    }
    fn temp_fixture(name: &str) -> PathBuf {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "barman-plugin-{name}-{}-{:?}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        fs::create_dir_all(&path).unwrap();
        path
    }

    #[test]
    fn cache_root_resolution_honors_absolute_xdg_then_home() {
        use std::ffi::OsStr;
        assert_eq!(
            cache_root_from(Some(OsStr::new("/tmp/xdg")), Some(OsStr::new("/home/u"))).unwrap(),
            PathBuf::from("/tmp/xdg/barman")
        );
        assert_eq!(
            cache_root_from(Some(OsStr::new("relative")), Some(OsStr::new("/home/u"))).unwrap(),
            PathBuf::from("/home/u/.cache/barman")
        );
        assert_eq!(
            cache_root_from(None, Some(OsStr::new("/home/u"))).unwrap(),
            PathBuf::from("/home/u/.cache/barman")
        );
        assert!(cache_root_from(Some(OsStr::new("relative")), None).is_err());
        assert!(cache_root_from(None, None).is_err());
    }

    #[test]
    fn cache_directory_rejects_unsafe_ids_symlinks_files_and_foreign_owners() {
        let root = temp_fixture("cache-security");
        for id in ["", ".", "..", ".hidden", "a/b", "a\\b", "a\0b"] {
            let error = prepare_cache_dir(&root, id).unwrap_err();
            assert!(error.contains("unsafe package ID"), "{id}: {error}");
        }

        let target = root.join("target");
        fs::create_dir_all(&target).unwrap();
        let root_link = root.join("root-link");
        std::os::unix::fs::symlink(&target, &root_link).unwrap();
        let error = prepare_cache_dir(&root_link, "demo").unwrap_err();
        assert!(error.contains("symlink"), "{error}");

        let cache_root = root.join("cache");
        fs::create_dir_all(&cache_root).unwrap();
        let plugin_link = cache_root.join("demo");
        std::os::unix::fs::symlink(&target, &plugin_link).unwrap();
        let error = prepare_cache_dir(&cache_root, "demo").unwrap_err();
        assert!(error.contains("symlink"), "{error}");
        fs::remove_file(&plugin_link).unwrap();

        fs::write(&plugin_link, "not a directory").unwrap();
        let error = prepare_cache_dir(&cache_root, "demo").unwrap_err();
        assert!(error.contains("must be a directory"), "{error}");
        fs::remove_file(&plugin_link).unwrap();

        let current_uid = unsafe { libc::geteuid() };
        let foreign = cache_root.join("foreign");
        fs::create_dir_all(&foreign).unwrap();
        let error = ensure_private_dir(&foreign, current_uid.wrapping_add(1), "test directory")
            .unwrap_err();
        assert!(error.contains("not owned by the current user"), "{error}");

        fs::set_permissions(&foreign, fs::Permissions::from_mode(0o755)).unwrap();
        ensure_private_dir(&foreign, current_uid, "test directory").unwrap();
        let mode = fs::metadata(&foreign).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o700);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn init_receives_canonical_package_and_cache_context_and_callbacks_capture_it() {
        let path = package(
            r#"local ctx
            local function copy(src, dst)
                local input = assert(io.open(src, 'rb'))
                local content = input:read('*a')
                input:close()
                local output = assert(io.open(dst, 'wb'))
                output:write(content)
                output:close()
            end
            return {
                init = function(config, context)
                    ctx = context
                    assert(context.plugin_id == 'test')
                    assert(type(context.package_dir) == 'string')
                    assert(type(context.cache_dir) == 'string')
                    assert(context.package_dir:sub(1, 1) == '/')
                    assert(context.cache_dir:sub(1, 1) == '/')
                    assert(type(context.run) == 'function')
                    assert(type(context.monotonic) == 'function')
                    local first = context.monotonic()
                    local second = context.monotonic()
                    assert(type(first) == 'number' and second >= first)
                    local out, ok = context.run('printf barman-ctx')
                    assert(ok and out == 'barman-ctx')
                    copy(context.package_dir .. '/assets/info.txt', context.cache_dir .. '/info-copy.txt')
                end,
                items = {{ id = 'x', content={type='row'} }},
                on_event = function(event)
                    return {{ id = 'x', content = { type = 'text', text = ctx.package_dir .. '|' .. ctx.cache_dir .. '|' .. ctx.plugin_id } }}
                end,
                handlers = {
                    x = {
                        click = function(event)
                            return {{ id = 'x', content = { type = 'text', text = ctx.cache_dir } }}
                        end,
                    },
                },
            }"#,
        );
        let assets = path.join("assets");
        fs::create_dir_all(&assets).unwrap();
        fs::write(assets.join("info.txt"), "bundled").unwrap();
        let cache_root = path.parent().unwrap().join(format!(
            "barman-context-cache-{}-{}",
            std::process::id(),
            path.file_name().unwrap().to_string_lossy()
        ));
        let mut runtime = crate::load_with_cache_root(&path, None, &cache_root).unwrap();
        let context = runtime.context.clone();
        assert_eq!(context.plugin_id, "test");
        assert_eq!(context.package_dir, path.canonicalize().unwrap());
        assert_eq!(
            context.cache_dir,
            cache_root.canonicalize().unwrap().join("test")
        );
        assert_eq!(
            fs::read_to_string(context.cache_dir.join("info-copy.txt")).unwrap(),
            "bundled"
        );
        let update = runtime.event(&PluginEvent::tick()).unwrap();
        let expected = format!(
            "{}|{}|test",
            context.package_dir.display(),
            context.cache_dir.display()
        );
        assert_eq!(content_text(&update[0]), Some(expected.as_str()));
        let clicked = runtime.event(&PluginEvent::item("click", "x")).unwrap();
        assert_eq!(
            content_text(&clicked[0]),
            Some(context.cache_dir.to_string_lossy().as_ref())
        );
        let mode = fs::metadata(&context.cache_dir)
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o700);
        drop(runtime);
        let _ = fs::remove_dir_all(&path);
        let _ = fs::remove_dir_all(&cache_root);
    }

    #[test]
    fn bundled_asset_cache_reuse_and_nonblocking_command_workflow() {
        let root = temp_fixture("assets-workflow");
        let plugin_dir = root.join("plugin");
        let assets = plugin_dir.join("assets");
        fs::create_dir_all(&assets).unwrap();
        fs::write(
            plugin_dir.join("plugin.toml"),
            "id='asset-demo'\nversion='1'\napi_version=1\n",
        )
        .unwrap();
        fs::write(assets.join("asset.txt"), "v1").unwrap();
        let lua = r#"
            local ctx
            local function read_file(path)
                local input = assert(io.open(path, 'rb'))
                local content = input:read('*a')
                input:close()
                return content
            end
            local function write_file(path, content)
                local output = assert(io.open(path, 'wb'))
                output:write(content)
                output:close()
            end
            return {
                init = function(settings, context)
                    ctx = context
                    local cached = context.cache_dir .. '/asset.txt'
                    local probe = io.open(cached, 'rb')
                    if probe then
                        probe:close()
                    else
                        write_file(cached, read_file(context.package_dir .. '/assets/asset.txt'))
                    end
                    local script = context.cache_dir .. '/play.sh'
                    write_file(script, '#!/bin/sh\nsleep 0.2\nprintf done > ' .. context.cache_dir .. '/played.marker\n')
                    os.execute('nohup /bin/sh "' .. script .. '" >/dev/null 2>&1 &')
                end,
                items = {{ id = 'status', content={type='row'} }},
                on_event = function(event)
                    return {{ id = 'status', content = { type = 'text', text = read_file(ctx.cache_dir .. '/asset.txt') } }}
                end,
            }
        "#;
        fs::write(plugin_dir.join("init.lua"), lua).unwrap();
        let before = snapshot_tree(&plugin_dir);
        let cache_root = root.join("cache");
        let runtime = crate::load_with_cache_root(&plugin_dir, None, &cache_root).unwrap();
        let cache_dir = runtime.context.cache_dir.clone();
        assert_eq!(
            cache_dir,
            cache_root.canonicalize().unwrap().join("asset-demo")
        );
        assert_eq!(
            fs::read_to_string(cache_dir.join("asset.txt")).unwrap(),
            "v1"
        );
        assert_eq!(
            snapshot_tree(&plugin_dir),
            before,
            "package must remain untouched"
        );
        assert!(
            !cache_dir.join("played.marker").exists(),
            "command should return before the background marker is written"
        );
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        loop {
            if fs::read_to_string(cache_dir.join("played.marker"))
                .ok()
                .as_deref()
                == Some("done")
            {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "nonblocking background command did not complete"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }

        // Simulate an updated package revision: the cached download is reused offline.
        fs::write(assets.join("asset.txt"), "v2").unwrap();
        let mut reloaded = crate::load_with_cache_root(&plugin_dir, None, &cache_root).unwrap();
        assert_eq!(reloaded.context.cache_dir, cache_dir);
        assert_eq!(
            content_text(&reloaded.event(&PluginEvent::tick()).unwrap()[0]),
            Some("v1")
        );
        assert_eq!(
            fs::read_to_string(cache_dir.join("asset.txt")).unwrap(),
            "v1"
        );
        drop(runtime);
        let _ = fs::remove_dir_all(&root);
    }

    fn snapshot_tree(root: &Path) -> std::collections::BTreeMap<PathBuf, Vec<u8>> {
        fn collect(
            root: &Path,
            dir: &Path,
            out: &mut std::collections::BTreeMap<PathBuf, Vec<u8>>,
        ) {
            for entry in fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    collect(root, &path, out);
                } else {
                    out.insert(
                        path.strip_prefix(root).unwrap().to_path_buf(),
                        fs::read(&path).unwrap(),
                    );
                }
            }
        }
        let mut out = std::collections::BTreeMap::new();
        collect(root, root, &mut out);
        out
    }

    #[test]
    fn item_node_and_popup_classes_parse_validate_and_reject_bad_names() {
        let p = package(
            r#"
            return {
              items = {
                {
                  id = 'x',
                  classes = { 'control' },
                  content = {
                    type = 'row',
                    classes = { 'metric' },
                    children = { { type = 'text', text = 'hi', classes = { 'label' } } },
                  },
                  popup = {
                    classes = { 'panel' },
                    content = { type = 'text', text = 'p' },
                  },
                },
              },
            }
            "#,
        );
        let runtime = test_load(&p, None).unwrap();
        assert_eq!(runtime.items[0].classes, ["control"]);
        assert_eq!(runtime.items[0].content.meta().classes, ["metric"]);
        let row = &runtime.items[0].content;
        let child = match row {
            barman_core::Content::Row { children, .. } => &children[0],
            _ => panic!("expected row"),
        };
        assert_eq!(child.meta().classes, ["label"]);
        assert_eq!(runtime.items[0].popup.as_ref().unwrap().classes, ["panel"]);
        let _ = fs::remove_dir_all(p);

        let bad = package(
            r#"
            return {
              items = {
                { id = 'x', classes = { 'bad class' }, content = { type = 'row' } },
              },
            }
            "#,
        );
        let error = test_load(&bad, None).unwrap_err().to_string();
        assert!(error.contains("invalid class"), "{error}");
        let _ = fs::remove_dir_all(bad);
    }

    #[test]
    fn invalid_item_color_is_rejected_before_rendering() {
        let p = package(
            "return {items={{id='x', content={type='row'}, style={foreground='not-a-color'}}}}",
        );
        let error = test_load(&p, None).unwrap_err().to_string();
        assert!(error.contains("foreground must be a #RRGGBB"), "{error}");
        let _ = fs::remove_dir_all(p);
    }

    #[test]
    fn duplicate_item_declarations_are_rejected() {
        let p = package(
            "return {items={{id='x', content={type='row'}}, {id='x', content={type='row'}}}}",
        );
        assert!(test_load(&p, None)
            .unwrap_err()
            .to_string()
            .contains("duplicate item ID"));
        let _ = fs::remove_dir_all(p);
    }
}
