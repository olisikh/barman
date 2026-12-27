//! Resolve plugin declarations and validate the resulting host configuration.
use crate::staged_plugins::StagedPlugins;
use barman_core::{resolve_path, Config, Error, Item, Manifest, Position, StyleSheet};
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
    let style_sheet = match StyleSheet::compile(config) {
        Ok(sheet) => sheet,
        Err(error) => {
            configuration_errors.push(error.to_string());
            StyleSheet::default()
        }
    };
    let sections = layout_sections(&config.layout);
    let mut target_chains = Vec::new();
    for (qualified, item) in &all_items {
        let section = sections.get(qualified).copied();
        let mut warning_item_states = vec!["hover".to_string(), "pressed".to_string()];
        warning_item_states.extend(item.states.keys().cloned());
        if let Some(state) = &item.state {
            warning_item_states.push(state.clone());
        }
        warning_item_states.sort();
        warning_item_states.dedup();
        let warning_refs: Vec<&str> = warning_item_states.iter().map(String::as_str).collect();
        let warning_item = barman_core::item_match_target(item, section, &warning_refs);
        target_chains.push(vec![warning_item.clone()]);
        barman_core::collect_content_match_chains(
            &item.content,
            &[warning_item],
            &["hover", "pressed"],
            &mut target_chains,
        );
        let state_sets = item_state_variants(item);
        for states in &state_sets {
            let label = if states.is_empty() {
                format!("item `{qualified}`")
            } else {
                format!("item `{qualified}` state `{}`", states.join("+"))
            };
            match barman_core::resolve_style_with_sheet(&style_sheet, item, section, states) {
                Ok(resolved) => {
                    let target = barman_core::item_match_target(item, section, states);
                    target_chains.push(vec![target.clone()]);
                    validate_content_variants(
                        &style_sheet,
                        &resolved,
                        &item.content,
                        &[target],
                        &label,
                        &mut configuration_errors,
                    );
                }
                Err(error) => configuration_errors.push(format!("{label}: {error}")),
            }
        }
        if let Some(popup) = &item.popup {
            let item_state_sets = item_state_variants(item);
            let mut warning_popup_states = vec!["hover".to_string(), "pressed".to_string()];
            warning_popup_states.extend(popup.states.keys().cloned());
            if let Some(state) = &popup.state {
                warning_popup_states.push(state.clone());
            }
            warning_popup_states.sort();
            warning_popup_states.dedup();
            let warning_popup_refs: Vec<&str> =
                warning_popup_states.iter().map(String::as_str).collect();
            let warning_popup =
                barman_core::popup_match_target(item, popup, section, &warning_popup_refs);
            let warning_chain = vec![
                barman_core::item_match_target(item, section, &warning_refs),
                warning_popup,
            ];
            target_chains.push(warning_chain.clone());
            barman_core::collect_content_match_chains(
                &popup.content,
                &warning_chain,
                &["hover", "pressed"],
                &mut target_chains,
            );
            let host_combinations: [Vec<&str>; 4] = [
                vec![],
                vec!["hover"],
                vec!["pressed"],
                vec!["hover", "pressed"],
            ];
            let mut popup_state_overrides: Vec<Option<String>> = vec![None];
            for state in popup.states.keys() {
                if popup.state.as_deref() != Some(state.as_str()) {
                    popup_state_overrides.push(Some(state.clone()));
                }
            }
            let mut popup_state_cases = Vec::new();
            for state_override in popup_state_overrides {
                for hosts in &host_combinations {
                    popup_state_cases.push((state_override.clone(), hosts.clone()));
                }
            }
            for item_states in &item_state_sets {
                let parent = match barman_core::resolve_style_with_sheet(
                    &style_sheet,
                    item,
                    section,
                    item_states,
                ) {
                    Ok(parent) => parent,
                    Err(error) => {
                        configuration_errors
                            .push(format!("item `{qualified}` popup parent: {error}"));
                        continue;
                    }
                };
                for (state_override, states) in &popup_state_cases {
                    let mut test_popup = popup.clone();
                    if let Some(state) = state_override {
                        test_popup.state = Some(state.clone());
                    }
                    let item_label = if item_states.is_empty() {
                        qualified.clone()
                    } else {
                        format!("{qualified} state `{}`", item_states.join("+"))
                    };
                    let label = match (&test_popup.state, states.is_empty()) {
                        (Some(state), true) => {
                            format!("item `{item_label}` popup state `{state}`")
                        }
                        (Some(state), false) => format!(
                            "item `{item_label}` popup state `{state}+{}`",
                            states.join("+")
                        ),
                        (None, true) => format!("item `{item_label}` popup"),
                        (None, false) => {
                            format!("item `{item_label}` popup state `{}`", states.join("+"))
                        }
                    };
                    match barman_core::resolve_popup_style_with_sheet(
                        &style_sheet,
                        &parent,
                        item,
                        &test_popup,
                        section,
                        item_states,
                        states,
                    ) {
                        Ok(resolved) => {
                            let item_target =
                                barman_core::item_match_target(item, section, item_states);
                            let popup_target =
                                barman_core::popup_match_target(item, &test_popup, section, states);
                            target_chains.push(vec![item_target.clone(), popup_target.clone()]);
                            validate_content_variants(
                                &style_sheet,
                                &resolved,
                                &test_popup.content,
                                &[item_target, popup_target],
                                &label,
                                &mut configuration_errors,
                            );
                        }
                        Err(error) => configuration_errors.push(format!("{label}: {error}")),
                    }
                }
            }
        }
    }
    for warning in style_sheet.unmatched_selectors(&target_chains) {
        eprintln!("barman: warning: {warning}");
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

fn collect_node_state_variants(
    content: &barman_core::Content,
    path: &mut Vec<usize>,
    variants: &mut Vec<(Vec<usize>, Option<String>)>,
) {
    let meta = content.meta();
    if meta.state.is_some() {
        variants.push((path.clone(), None));
    }
    for state in meta.states.keys() {
        variants.push((path.clone(), Some(state.clone())));
    }
    if let barman_core::Content::Row { children, .. }
    | barman_core::Content::Column { children, .. } = content
    {
        for (index, child) in children.iter().enumerate() {
            path.push(index);
            collect_node_state_variants(child, path, variants);
            path.pop();
        }
    }
}

fn content_node_mut<'a>(
    content: &'a mut barman_core::Content,
    path: &[usize],
) -> Option<&'a mut barman_core::Content> {
    let Some((&index, rest)) = path.split_first() else {
        return Some(content);
    };
    match content {
        barman_core::Content::Row { children, .. }
        | barman_core::Content::Column { children, .. } => {
            content_node_mut(children.get_mut(index)?, rest)
        }
        barman_core::Content::Text { .. }
        | barman_core::Content::Icon { .. }
        | barman_core::Content::Image { .. } => None,
    }
}

fn item_state_variants<'a>(item: &'a barman_core::Item) -> Vec<Vec<&'a str>> {
    let mut semantics: Vec<Option<&'a str>> = vec![item.state.as_deref()];
    for state in item.states.keys() {
        if item.state.as_deref() != Some(state.as_str()) {
            semantics.push(Some(state.as_str()));
        }
    }
    let host_combinations: [&[&str]; 4] = [&[], &["hover"], &["pressed"], &["hover", "pressed"]];
    let mut state_sets = Vec::new();
    for semantic in semantics {
        for host in host_combinations {
            let mut states: Vec<&str> = host.to_vec();
            if let Some(state) = semantic {
                if !states.contains(&state) {
                    states.push(state);
                }
            }
            if !state_sets.iter().any(|existing| existing == &states) {
                state_sets.push(states);
            }
        }
    }
    state_sets
}

fn collect_action_paths(
    content: &barman_core::Content,
    path: &mut Vec<usize>,
    paths: &mut Vec<Vec<usize>>,
) {
    if content.meta().action.is_some() {
        paths.push(path.clone());
    }
    if let barman_core::Content::Row { children, .. }
    | barman_core::Content::Column { children, .. } = content
    {
        for (index, child) in children.iter().enumerate() {
            path.push(index);
            collect_action_paths(child, path, paths);
            path.pop();
        }
    }
}

fn validate_content_variants(
    style_sheet: &StyleSheet,
    resolved: &barman_core::ResolvedStyle,
    content: &barman_core::Content,
    ancestors: &[barman_core::MatchTarget],
    label: &str,
    errors: &mut Vec<String>,
) {
    let mut variants = Vec::new();
    let mut path = Vec::new();
    collect_node_state_variants(content, &mut path, &mut variants);
    let mut action_paths = Vec::new();
    let mut action_path = Vec::new();
    collect_action_paths(content, &mut action_path, &mut action_paths);
    let mut host_variants: Vec<(Option<&[usize]>, Vec<&'static str>)> = vec![(None, Vec::new())];
    for action_path in &action_paths {
        host_variants.push((Some(action_path.as_slice()), vec!["hover"]));
        host_variants.push((Some(action_path.as_slice()), vec!["pressed"]));
        host_variants.push((Some(action_path.as_slice()), vec!["hover", "pressed"]));
    }
    for (host_path, host_states) in &host_variants {
        let validate = |candidate: &barman_core::Content, errors: &mut Vec<String>| {
            if let Err(error) = barman_core::resolve_content_styles_with_sheet(
                style_sheet,
                resolved,
                candidate,
                ancestors,
                |content, path| {
                    if *host_path == Some(path) && content.meta().action.is_some() {
                        host_states.clone()
                    } else {
                        Vec::new()
                    }
                },
            ) {
                errors.push(format!("{label} content: {error}"));
            }
        };
        validate(content, errors);
        for (path, state) in &variants {
            let mut candidate = content.clone();
            if let Some(node) = content_node_mut(&mut candidate, path) {
                node.meta_mut().state = state.clone();
                validate(&candidate, errors);
            }
        }
    }
}

fn layout_sections(layout: &barman_core::Layout) -> BTreeMap<String, Position> {
    let mut sections = BTreeMap::new();
    for (section, items) in [
        (Position::Left, &layout.left),
        (Position::Center, &layout.center),
        (Position::Right, &layout.right),
    ] {
        for id in items {
            sections.insert(id.clone(), section);
        }
    }
    sections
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
