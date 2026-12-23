use barman_core::{load_manifest, Item, ItemUpdate, Manifest};
use mlua::{Function, HookTriggers, Lua, LuaSerdeExt, Value, VmState};
use std::{
    fs,
    path::{Path, PathBuf},
};
use thiserror::Error;

pub const API_VERSION: u32 = 1;
#[derive(Debug, Error)]
pub enum PluginError {
    #[error(transparent)]
    Core(#[from] barman_core::Error),
    #[error("plugin `{package}`: {message}")]
    Lua { package: String, message: String },
    #[error("plugin `{package}` has invalid declaration: {message}")]
    Declaration { package: String, message: String },
}
#[derive(Debug)]
pub struct PluginRuntime {
    pub manifest: Manifest,
    pub items: Vec<Item>,
    lua: Lua,
    on_event: Option<Function>,
    on_shutdown: Option<Function>,
    instruction_counter: std::sync::Arc<std::sync::atomic::AtomicUsize>,
}

pub fn load(path: &Path, settings: Option<&toml::Value>) -> Result<PluginRuntime, PluginError> {
    let manifest = load_manifest(&path.join("plugin.toml"))?;
    if manifest.id.is_empty() {
        return Err(PluginError::Declaration {
            package: "<manifest>".into(),
            message: "package ID must not be empty".into(),
        });
    }
    if manifest.api_version != API_VERSION {
        return Err(barman_core::Error::ApiVersion {
            package: manifest.id,
            found: manifest.api_version,
            supported: API_VERSION,
        }
        .into());
    }
    let entry = path.join(&manifest.entrypoint);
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
        init.call::<()>(lua.to_value(&config).map_err(|e| decl(&manifest.id, e))?)
            .map_err(|e| PluginError::Lua {
                package: manifest.id.clone(),
                message: e.to_string(),
            })?;
    }
    let raw_items: Value = exported
        .raw_get("items")
        .map_err(|e| decl(&manifest.id, e))?;
    let items: Vec<Item> = lua
        .from_value(raw_items)
        .map_err(|e| decl(&manifest.id, e))?;
    validate_items(&manifest.id, &items)?;
    let on_event = exported
        .raw_get::<Option<Function>>("on_event")
        .map_err(|e| decl(&manifest.id, e))?;
    let on_shutdown = exported
        .raw_get::<Option<Function>>("shutdown")
        .map_err(|e| decl(&manifest.id, e))?;
    Ok(PluginRuntime {
        manifest,
        items,
        lua,
        on_event,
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
    if let Some(toml::Value::Table(overrides)) = supplied {
        if let toml::Value::Table(base) = &mut defaults {
            for (k, v) in overrides {
                base.insert(k.clone(), v.clone());
            }
        } else {
            defaults = toml::Value::Table(overrides.clone());
        }
    }
    defaults
}
impl PluginRuntime {
    pub fn event(&mut self, event: &str) -> Result<Vec<ItemUpdate>, PluginError> {
        self.instruction_counter
            .store(0, std::sync::atomic::Ordering::Relaxed);
        let Some(callback) = &self.on_event else {
            return Ok(Vec::new());
        };
        let result: Value = callback.call(event).map_err(|e| PluginError::Lua {
            package: self.manifest.id.clone(),
            message: e.to_string(),
        })?;
        let updates: Vec<ItemUpdate> = self
            .lua
            .from_value(result)
            .map_err(|e| decl(&self.manifest.id, e))?;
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
fn validate_items(package: &str, items: &[Item]) -> Result<(), PluginError> {
    let mut ids = std::collections::HashSet::new();
    for item in items {
        if item.id.is_empty() || !ids.insert(&item.id) {
            return Err(decl(
                package,
                format!("empty or duplicate item ID `{}`", item.id),
            ));
        }
        for (field, color) in [
            ("foreground", item.foreground.as_deref()),
            ("background", item.background.as_deref()),
        ] {
            if color.is_some_and(|value| !barman_core::valid_color(value)) {
                return Err(decl(
                    package,
                    format!(
                        "item `{}` {field} must be a #RRGGBB or #RRGGBBAA color",
                        item.id
                    ),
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
        for (field, color) in [
            ("foreground", item.foreground.as_deref()),
            ("background", item.background.as_deref()),
        ] {
            if color.is_some_and(|value| !barman_core::valid_color(value)) {
                return Err(decl(
                    package,
                    format!(
                        "event update `{}` {field} must be a #RRGGBB or #RRGGBBAA color",
                        item.id
                    ),
                ));
            }
        }
    }
    Ok(())
}

enum Command {
    Event(
        String,
        std::sync::mpsc::Sender<Result<Vec<ItemUpdate>, String>>,
    ),
    Shutdown(Option<std::sync::mpsc::Sender<Result<(), String>>>),
}
/// A control handle; its Lua state stays on the dedicated worker that initialized it.
pub struct PluginHandle {
    pub manifest: Manifest,
    pub items: Vec<Item>,
    commands: std::sync::mpsc::Sender<Command>,
    worker: Option<std::thread::JoinHandle<()>>,
}
impl PluginHandle {
    pub fn event(&self, event: &str) -> Result<Vec<ItemUpdate>, String> {
        let (reply, result) = std::sync::mpsc::channel();
        self.commands
            .send(Command::Event(event.into(), reply))
            .map_err(|e| e.to_string())?;
        result.recv().map_err(|e| e.to_string())?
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
            let _ = self.commands.send(Command::Shutdown(None));
            self.worker.take(); // Dropping JoinHandle detaches instead of joining.
        }
    }
}

/// Initialize independent packages in bounded parallel batches. Results retain input order.
pub fn load_parallel(
    inputs: Vec<(PathBuf, Option<toml::Value>)>,
    workers: usize,
) -> Vec<Result<PluginHandle, PluginError>> {
    let workers = workers.max(1);
    let mut output = Vec::with_capacity(inputs.len());
    for batch in inputs.chunks(workers) {
        let started: Vec<_> = batch
            .iter()
            .map(|(path, settings)| {
                let path = path.clone();
                let settings = settings.clone();
                let (ready_tx, ready_rx) = std::sync::mpsc::channel();
                let (command_tx, command_rx) = std::sync::mpsc::channel();
                let worker = std::thread::spawn(move || match load(&path, settings.as_ref()) {
                    Err(error) => {
                        let _ = ready_tx.send(Err(error));
                    }
                    Ok(mut runtime) => {
                        if ready_tx
                            .send(Ok((runtime.manifest.clone(), runtime.items.clone())))
                            .is_err()
                        {
                            return;
                        }
                        while let Ok(command) = command_rx.recv() {
                            match command {
                                Command::Event(event, reply) => {
                                    let result = runtime.event(&event).map_err(|e| e.to_string());
                                    let _ = reply.send(result);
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
                    }
                });
                (ready_rx, command_tx, worker)
            })
            .collect();
        for (ready, commands, worker) in started {
            match ready.recv() {
                Ok(Ok((manifest, items))) => output.push(Ok(PluginHandle {
                    manifest,
                    items,
                    commands,
                    worker: Some(worker),
                })),
                Ok(Err(error)) => {
                    let _ = worker.join();
                    output.push(Err(error));
                }
                Err(_) => {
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
    use std::time::{SystemTime, UNIX_EPOCH};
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
    fn load_items_and_event_updates() {
        let p=package("return {items={{id='x', text='hello'}}, on_event=function(e) return {{id='x', text=e}} end}");
        let mut r = load(&p, None).unwrap();
        assert_eq!(r.items[0].text, "hello");
        assert_eq!(r.event("tick").unwrap()[0].text.as_deref(), Some("tick"));
        let _ = fs::remove_dir_all(p);
    }
    #[test]
    fn unsupported_api_version_is_rejected() {
        let p = package("return {items={}}");
        fs::write(
            p.join("plugin.toml"),
            "id='test'\nversion='1.0'\napi_version=2\n",
        )
        .unwrap();
        assert!(load(&p, None)
            .err()
            .unwrap()
            .to_string()
            .contains("unsupported API version"));
        let _ = fs::remove_dir_all(p);
    }
    #[test]
    fn lua_failure_is_local_error() {
        let p = package("error('bad')");
        assert!(load(&p, None).is_err());
        let _ = fs::remove_dir_all(p);
    }
    #[test]
    fn user_settings_override_manifest_defaults() {
        let p = package(
            "local item={id='x'}; return {init=function(s) item.text=s.format end, items={item}}",
        );
        let settings: toml::Value = toml::from_str("format='user'").unwrap();
        let runtime = load(&p, Some(&settings)).unwrap();
        assert_eq!(runtime.items[0].text, "user");
        let _ = fs::remove_dir_all(p);
    }
    #[test]
    fn drop_does_not_wait_for_shutdown_to_finish() {
        let (commands_tx, commands_rx) = std::sync::mpsc::channel();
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
        let p = package("local mt={__index=function() while true do end end}; local item=setmetatable({id='x'}, mt); local items=setmetatable({item}, mt); return setmetatable({items=items}, mt)");
        let runtime = load(&p, None).unwrap();
        assert_eq!(runtime.items.len(), 1);
        drop(runtime);
        let _ = fs::remove_dir_all(p);
    }
    #[test]
    fn instruction_hook_stops_lua_loop() {
        let p = package("while true do end");
        let error = load(&p, None).err().unwrap().to_string();
        assert!(error.contains("instruction budget exceeded"), "{error}");
        let _ = fs::remove_dir_all(p);
    }
    #[test]
    fn worker_owns_runtime_and_dispatches_event() {
        let p = package(
            "return {items={{id='x'}}, on_event=function(e) return {{id='x', text=e}} end}",
        );
        let mut results = load_parallel(vec![(p.clone(), None)], 1);
        let mut handle = results.remove(0).unwrap();
        assert_eq!(
            handle.event("refresh").unwrap()[0].text.as_deref(),
            Some("refresh")
        );
        handle.shutdown().unwrap();
        let _ = fs::remove_dir_all(p);
    }
    #[test]
    fn invalid_item_color_is_rejected_before_rendering() {
        let p = package("return {items={{id='x', foreground='not-a-color'}}}");
        let error = load(&p, None).unwrap_err().to_string();
        assert!(error.contains("foreground must be a #RRGGBB"), "{error}");
        let _ = fs::remove_dir_all(p);
    }

    #[test]
    fn duplicate_item_declarations_are_rejected() {
        let p = package("return {items={{id='x'}, {id='x'}}}");
        assert!(load(&p, None)
            .unwrap_err()
            .to_string()
            .contains("duplicate item ID"));
        let _ = fs::remove_dir_all(p);
    }
}
