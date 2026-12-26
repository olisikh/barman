//! Resolve plugin declarations and validate the resulting host configuration.
use crate::staged_plugins::StagedPlugins;
use barman_core::{resolve_path, Config, Error, Item, Manifest};
#[cfg(not(test))]
use barman_plugin::load_parallel;
use serde::Serialize;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::{Path, PathBuf},
};

#[derive(Serialize)]
pub(crate) struct Report {
    pub(crate) packages: Vec<PackageReport>,
    pub(crate) layout: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) layout_error: Option<String>,
    pub(crate) configuration_errors: Vec<String>,
}
#[derive(Serialize)]
pub(crate) struct PackageReport {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) id: Option<String>,
    pub(crate) path: String,
    pub(crate) items: Vec<Item>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) error: Option<String>,
}
pub(crate) struct Inspection {
    pub(crate) report: Report,
    pub(crate) runtimes: StagedPlugins,
    pub(crate) font_dirs: Vec<PathBuf>,
    pub(crate) ambiguous_items: HashSet<String>,
}

#[cfg(any(target_os = "macos", test))]
pub(crate) fn render_groups(config: &Config, report: &Report) -> [Vec<String>; 3] {
    let selected: HashSet<_> = report.layout.iter().map(String::as_str).collect();
    [
        &config.layout.left,
        &config.layout.center,
        &config.layout.right,
    ]
    .map(|group| {
        group
            .iter()
            .filter(|id| selected.contains(id.as_str()))
            .cloned()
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
pub(crate) fn inspect_config(config: &Config, config_path: &Path) -> Inspection {
    inspect_config_with_paths(config, config_path, None)
}

pub(crate) fn inspect_config_with_paths(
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

    let (indices, inputs): (Vec<_>, Vec<_>) = slots
        .iter()
        .enumerate()
        .filter_map(|(index, slot)| {
            let path = slot.local_path.as_ref()?;
            let manifest = slot.manifest.as_ref()?;
            if slot.error.is_some() {
                return None;
            }
            Some((
                index,
                (path.clone(), config.plugins.get(&manifest.id).cloned()),
            ))
        })
        .unzip();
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
    let mut started = Vec::new();
    for (slot_index, result) in indices.into_iter().zip(results) {
        match result {
            Ok(runtime) => started.push((slot_index, runtime)),
            Err(error) => {
                let label = slots[slot_index].id.as_deref().unwrap_or("unknown");
                slots[slot_index].error = Some(format!("plugin `{label}` failed: {error}"));
            }
        }
    }
    // Qualified IDs are serialized as strings. If two declared items map to the
    // same string, suppress both packages instead of letting insertion order select one.
    let mut declared_by_id = BTreeMap::<_, Vec<usize>>::new();
    for (slot, runtime) in &started {
        for item in &runtime.items {
            declared_by_id
                .entry(item.qualified_id(&runtime.manifest.id))
                .or_default()
                .push(*slot);
        }
    }
    let mut ambiguous_items = HashSet::new();
    for (id, owners) in declared_by_id
        .into_iter()
        .filter(|(_, owners)| owners.len() > 1)
    {
        ambiguous_items.insert(id.clone());
        for index in owners {
            let error = format!("ambiguous qualified item ID `{id}` declared by multiple packages");
            if let Some(previous) = &mut slots[index].error {
                previous.push_str("; ");
                previous.push_str(&error);
            } else {
                slots[index].error = Some(error);
            }
        }
    }
    let mut runtimes = StagedPlugins::default();
    let mut rejected = StagedPlugins::default();
    for (index, runtime) in started {
        if slots[index].error.is_some() {
            rejected.push(runtime);
        } else {
            slots[index].items.clone_from(&runtime.items);
            runtimes.push(runtime);
        }
    }
    drop(rejected);
    let all_items: BTreeMap<_, _> = runtimes
        .iter()
        .flat_map(|runtime| {
            runtime
                .items
                .iter()
                .map(|item| (item.qualified_id(&runtime.manifest.id), item))
        })
        .collect();

    let package_failed = slots.iter().any(|slot| slot.error.is_some());
    for (qualified, item) in &all_items {
        if let Err(error) = barman_core::resolve_style(config, qualified, item, &[]) {
            configuration_errors.push(format!("item `{qualified}`: {error}"));
        }
        for state in item.states.keys() {
            if let Err(error) =
                barman_core::resolve_style(config, qualified, item, &[state.as_str()])
            {
                configuration_errors.push(format!("item `{qualified}` state `{state}`: {error}"));
            }
        }
    }
    for (key, item_config) in &config.items {
        let matching_item = all_items.get(key).copied();
        let matching_node_ids =
            matching_item.map(|item| barman_core::content_node_ids(&item.content));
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
            if let Some(ids) = &matching_node_ids {
                if !ids.contains(node_id) {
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
    let font_dirs = slots
        .iter()
        .filter(|slot| slot.error.is_none())
        .filter_map(|slot| slot.local_path.clone())
        .collect();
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
        font_dirs,
        ambiguous_items,
    }
}

#[cfg(target_os = "macos")]
pub(crate) fn collect_font_files(directory: &Path, output: &mut Vec<PathBuf>) {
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

pub(crate) fn report_errors(report: &Report) -> Vec<String> {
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
    items: &BTreeMap<String, &Item>,
    failed_ids: &HashSet<String>,
    known_ids: &HashSet<String>,
    unknown_manifest_failure: bool,
    package_failed: bool,
) -> (Vec<String>, Option<String>) {
    let mut errors = Vec::new();
    let mut resolved = Vec::new();
    let mut seen = HashSet::new();
    let mut uncertain = false;
    for id in layout
        .left
        .iter()
        .chain(&layout.center)
        .chain(&layout.right)
    {
        if !items.contains_key(id) {
            // Missing items have no declared owner to consult. For diagnostic purposes
            // only, resolve the longest known package prefix (package IDs can contain dots).
            let package_id = known_ids
                .iter()
                .filter(|package| {
                    id.strip_prefix(package.as_str())
                        .is_some_and(|tail| tail.starts_with('.'))
                })
                .max_by_key(|package| package.len());
            if package_id.is_some_and(|package| failed_ids.contains(package)) {
                continue;
            }
            let package_is_unknown = package_id.is_none();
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_keeps_exact_declarations_before_considering_failed_prefixes() {
        let item = Item::default();
        let items = BTreeMap::from([("music.extra.visible".into(), &item)]);
        let layout = barman_core::Layout {
            left: vec!["music.extra.visible".into(), "broken.dotted.hidden".into()],
            ..Default::default()
        };
        let failed = HashSet::from(["music".into(), "broken.dotted".into()]);
        let known = HashSet::from(["music".into(), "music.extra".into(), "broken.dotted".into()]);
        let (resolved, error) = inspection_layout(&layout, &items, &failed, &known, false, true);
        assert_eq!(resolved, ["music.extra.visible"]);
        assert_eq!(
            error.as_deref(),
            Some("layout is partial because one or more packages failed")
        );
    }

    #[test]
    fn conflicting_qualified_ids_suppress_both_declaring_plugins() {
        let root = std::env::temp_dir().join(format!(
            "barman-ids-{}-{:?}",
            std::process::id(),
            std::time::SystemTime::now()
        ));
        for (dir, plugin, item) in [
            ("a", "music", "extra.widget"),
            ("b", "music.extra", "widget"),
        ] {
            let dir = root.join(dir);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(
                dir.join("plugin.toml"),
                format!("id = '{plugin}'\nversion = '1'\napi_version = 1\n"),
            )
            .unwrap();
            std::fs::write(dir.join("init.lua"), format!("return {{ items = {{{{ id = '{item}', content = {{ type = 'text', text = 'fixture' }} }}}} }}")).unwrap();
        }
        let cfg =
            toml::from_str("packages=['a','b']\n[layout]\nleft=['music.extra.widget']").unwrap();
        let inspection = inspect_config(&cfg, &root.join("config.toml"));
        assert!(inspection.runtimes.is_empty());
        assert!(inspection.report.layout.is_empty());
        assert!(inspection.report.packages.iter().all(|p| p
            .error
            .as_deref()
            .is_some_and(|e| e.contains("ambiguous qualified item ID `music.extra.widget`"))));
        std::fs::remove_dir_all(root).unwrap();
    }
}
