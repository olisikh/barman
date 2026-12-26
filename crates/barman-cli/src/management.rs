//! Validated package-management candidates. Publication is owned by the host
//! when running, or by the caller while it holds the host slot when stopped.
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};

pub use crate::changeset::LayoutMoveTarget;
use crate::{changeset::Changeset, packages, Config, Inspection};
use barman_core::PackageSpec;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum Operation {
    Install {
        source: String,
        widgets: Vec<Widget>,
    },
    Remove {
        id: String,
    },
    Update {
        id: String,
    },
    UpdateAll,
    Select {
        id: String,
        widgets: Vec<Widget>,
    },
    LayoutMove {
        item: String,
        target: LayoutMoveTarget,
    },
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Widget {
    pub id: String,
    pub section: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub config_path: String,
    pub operation: Operation,
    #[serde(default)]
    pub verbose: bool,
}

pub struct Candidate {
    pub config: Config,
    pub inspection: Inspection,
    pub publication: packages::Prepared,
}

#[cfg(test)]
pub fn prepare(path: &Path, operation: &Operation) -> Result<Candidate, String> {
    prepare_with_progress(path, operation, None, false)
}

pub fn prepare_with_progress(
    path: &Path,
    operation: &Operation,
    progress: Option<packages::ProgressHandler>,
    verbose: bool,
) -> Result<Candidate, String> {
    packages::with_progress(progress, verbose, || {
        if matches!(operation, Operation::UpdateAll) {
            packages::with_update_deadline(std::time::Duration::from_secs(38), || {
                prepare_candidate(path, operation)
            })
        } else {
            prepare_candidate(path, operation)
        }
    })
}

fn prepare_candidate(path: &Path, operation: &Operation) -> Result<Candidate, String> {
    let original_snapshot = packages::snapshot_optional(path)?;
    let original = original_snapshot.as_deref().unwrap_or_default();
    let defaults = crate::layers::read_defaults(path)?;
    let old_config = crate::layers::merge(original, defaults.as_deref(), path)?;
    let text =
        std::str::from_utf8(original).map_err(|e| format!("invalid config encoding: {e}"))?;
    let updating = matches!(operation, Operation::Update { .. } | Operation::UpdateAll);
    if updating {
        packages::progress_message("Preparing plugin update...");
    }
    let mut changes = Changeset::parse(text)?;
    let mut install_plan: Option<(usize, Option<String>)> = None;
    match operation {
        Operation::Install { source, .. } => {
            if source.is_empty() {
                return Err("package source must not be empty".into());
            }
            changes.set_layout(&old_config.layout)?;
            let mut package_specs = old_config.packages.clone();
            let target = match packages::classify_install_source(source)? {
                packages::InstallSource::Single(single) => {
                    if package_specs.iter().any(
                        |spec| matches!(spec, PackageSpec::Single(existing) if existing == &single),
                    ) {
                        return Err(format!("package `{single}` is already declared"));
                    }
                    package_specs.push(PackageSpec::Single(single));
                    (package_specs.len() - 1, None)
                }
                packages::InstallSource::Collection { source, plugin_id } => {
                    let repo_key = packages::repo_key_of_source(&source)?;
                    let existing = package_specs.iter().position(|spec| match spec {
                        PackageSpec::Collection {
                            source: existing, ..
                        } => {
                            existing.trim_end_matches('/') == source.trim_end_matches('/')
                                || (repo_key.is_some()
                                    && packages::repo_key_of_source(existing).ok().flatten()
                                        == repo_key)
                        }
                        _ => false,
                    });
                    let spec_index = match existing {
                        Some(index) => {
                            match &mut package_specs[index] {
                                PackageSpec::Collection { plugins, .. } => {
                                    if plugins.contains(&plugin_id) {
                                        return Err(format!(
                                            "collection `{source}` already selects plugin `{plugin_id}`"
                                        ));
                                    }
                                    plugins.push(plugin_id.clone());
                                }
                                _ => unreachable!("existing spec was a collection"),
                            }
                            index
                        }
                        None => {
                            package_specs.push(PackageSpec::Collection {
                                source,
                                plugins: vec![plugin_id.clone()],
                            });
                            package_specs.len() - 1
                        }
                    };
                    (spec_index, Some(plugin_id))
                }
            };
            changes.set_packages(&package_specs)?;
            install_plan = Some(target);
        }
        Operation::LayoutMove { item, target } => {
            changes.set_layout(&old_config.layout)?;
            changes.move_layout_item(&old_config.layout, item, target)?;
        }
        Operation::Select { .. } => {
            changes.set_layout(&old_config.layout)?;
        }
        Operation::Remove { .. } => {
            changes.set_packages(&old_config.packages)?;
            changes.set_layout(&old_config.layout)?;
        }
        _ => {}
    }
    let proposed_text = changes.render();
    let proposed = crate::layers::merge(proposed_text.as_bytes(), defaults.as_deref(), path)?;
    let proposed_sources: Vec<String> = proposed
        .effective_packages()
        .into_iter()
        .map(|package| package.source)
        .collect();
    let refresh_repositories = if updating {
        update_refresh_repositories(operation, &proposed, &proposed_sources)?
    } else {
        std::collections::BTreeSet::new()
    };
    let mut publication = if updating {
        packages::prepare_for_update(path, &proposed_sources, &refresh_repositories)?
    } else {
        packages::prepare(path, &proposed_sources, packages::Mode::Install)?
    };
    if !publication.matches_config(original_snapshot.as_deref(), defaults.as_deref()) {
        return Err("config changed while the candidate was being prepared".into());
    }
    let baseline_errors: std::collections::HashSet<String> = if updating {
        let old_inspection =
            crate::inspect_config_with_paths(&old_config, path, Some(&publication.paths));
        report_error_fragments(&old_inspection.report)
            .into_iter()
            .collect()
    } else {
        std::collections::HashSet::new()
    };
    let mut updated_indices = Vec::new();
    let seed = match operation {
        Operation::Install { .. } => {
            let (target_spec, target_plugin) =
                install_plan.as_ref().ok_or("install target is missing")?;
            let effective = proposed.effective_packages();
            let target_index = effective
                .iter()
                .position(|package| {
                    package.spec_index == *target_spec
                        && package.plugin_id.as_deref() == target_plugin.as_deref()
                })
                .ok_or("new package path is missing")?;
            let added_path = publication
                .paths
                .get(target_index)
                .ok_or("new package path is missing")?;
            let manifest = barman_core::load_manifest(&added_path.join("plugin.toml"))
                .map_err(|e| format!("cannot load new plugin manifest: {e}"))?;
            let seed =
                barman_plugin::seed::prepare(added_path, old_config.plugins.get(&manifest.id))
                    .map_err(|e| format!("invalid plugin suggestions: {e}"))?;
            changes.seed_settings(&seed.plugin_id, &seed.settings)?;
            Some(seed)
        }
        Operation::Select { .. } | Operation::LayoutMove { .. } => None,
        Operation::Update { id } => {
            let index = find_update_index(&proposed, &publication, id)?;
            let previous = publication.locked_revision(index);
            packages::progress_message(format!("Updating plugin `{id}`..."));
            let siblings = publication
                .git_repositories()?
                .into_iter()
                .find(|(_, indices)| indices.contains(&index))
                .map(|(_, indices)| indices)
                .ok_or_else(|| format!("package `{id}` is local and cannot be Git-updated"))?;
            let effective = proposed.effective_packages();
            let expected: Vec<_> = siblings
                .iter()
                .map(|&i| {
                    let expected =
                        effective
                            .get(i)
                            .and_then(|p| p.plugin_id.clone())
                            .or_else(|| {
                                barman_core::load_manifest(
                                    &publication.paths[i].join("plugin.toml"),
                                )
                                .ok()
                                .map(|m| m.id)
                            });
                    (i, expected)
                })
                .collect();
            updated_indices.extend(publication.update_at(index)?);
            let current = publication.locked_revision(index);
            report_update_progress(id, previous.as_deref(), current.as_deref());
            for (i, expected) in expected {
                let manifest =
                    barman_core::load_manifest(&publication.paths[i].join("plugin.toml"))
                        .map_err(|e| format!("cannot load updated plugin manifest: {e}"))?;
                if let Some(expected) = expected {
                    if manifest.id != expected {
                        return Err(format!(
                            "updated plugin ID changed from `{expected}` to `{}`",
                            manifest.id
                        ));
                    }
                }
            }
            None
        }
        Operation::UpdateAll => {
            let repositories = publication.git_repositories()?;
            if repositories.is_empty() {
                packages::progress_message("No Git plugins to update; reloading configuration...");
            }
            let effective = proposed.effective_packages();
            let total = repositories.len();
            for (position, (repo_key, indices)) in repositories.into_iter().enumerate() {
                let expected: Vec<_> = indices
                    .iter()
                    .map(|&index| {
                        let expected_id = effective
                            .get(index)
                            .and_then(|package| package.plugin_id.clone())
                            .or_else(|| {
                                barman_core::load_manifest(
                                    &publication.paths[index].join("plugin.toml"),
                                )
                                .ok()
                                .map(|manifest| manifest.id)
                            });
                        let label = expected_id
                            .clone()
                            .unwrap_or_else(|| format!("package {}", index + 1));
                        (index, expected_id, label)
                    })
                    .collect();
                let first = indices[0];
                let previous = publication.locked_revision(first);
                if expected.len() == 1 {
                    packages::progress_message(format!(
                        "[{}/{}] Updating plugin `{}`...",
                        position + 1,
                        total,
                        expected[0].2
                    ));
                } else {
                    packages::progress_message(format!(
                        "[{}/{}] Updating source `{repo_key}` ({} plugins)...",
                        position + 1,
                        total,
                        expected.len()
                    ));
                }
                updated_indices.extend(publication.update_at(first)?);
                let current = publication.locked_revision(first);
                for (_, _, label) in &expected {
                    report_update_progress(label, previous.as_deref(), current.as_deref());
                }
                for (index, expected_id, label) in expected {
                    let manifest =
                        barman_core::load_manifest(&publication.paths[index].join("plugin.toml"))
                            .map_err(|e| {
                            format!("cannot load updated plugin manifest for `{label}`: {e}")
                        })?;
                    if let Some(expected) = expected_id {
                        if manifest.id != expected {
                            return Err(format!(
                                "updated plugin ID changed from `{expected}` to `{}`",
                                manifest.id
                            ));
                        }
                    }
                }
            }
            None
        }
        Operation::Remove { id } => {
            let (index, manifests) = find_manifest(&publication, id)?;
            let old_inspection =
                crate::inspect_config_with_paths(&old_config, path, Some(&publication.paths));
            let owned = owned_layout_items(id, &old_config, &manifests, &old_inspection)?;
            let effective = old_config.effective_packages();
            let package = effective
                .get(index)
                .ok_or("removed plugin is missing from the package plan")?;
            let mut package_specs = old_config.packages.clone();
            let remove_spec = match package_specs.get_mut(package.spec_index) {
                Some(PackageSpec::Single(_)) => true,
                Some(PackageSpec::Collection { plugins, .. }) => {
                    let selected = package
                        .plugin_id
                        .as_deref()
                        .ok_or("collection plugin selection is missing")?;
                    plugins.retain(|plugin| plugin != selected);
                    plugins.is_empty()
                }
                None => return Err("removed plugin package spec is missing".into()),
            };
            if remove_spec {
                package_specs.remove(package.spec_index);
            }
            changes.set_packages(&package_specs)?;
            changes.remove_plugin(id, &owned)?;
            publication.remove_package(index);
            None
        }
    };
    let mut candidate_text = changes.render();
    let mut config = crate::layers::merge(candidate_text.as_bytes(), defaults.as_deref(), path)?;
    barman_core::validate_bar_config(&config.bar).map_err(|e| e.to_string())?;
    if updating {
        packages::progress_message("Validating updated configuration...");
    }
    let mut inspection = crate::inspect_config_with_paths(&config, path, Some(&publication.paths));
    let errors = crate::report_errors(&inspection.report);
    if updating {
        validate_updated_candidate(&inspection, &updated_indices, &baseline_errors)?;
    } else if !errors.is_empty() {
        return Err(errors.join("; "));
    }
    if let Some(seed) = &seed {
        let runtime = inspection
            .runtimes
            .iter()
            .find(|runtime| runtime.manifest.id == seed.plugin_id)
            .ok_or("new plugin did not initialize")?;
        seed.validate_layout(&runtime.items)
            .map_err(|e| format!("invalid suggested layout: {e}"))?;
    }
    let selection = match operation {
        Operation::Install { widgets, .. } => Some((
            seed.as_ref()
                .ok_or("missing seed for package install")?
                .plugin_id
                .as_str(),
            widgets.as_slice(),
            seed.as_ref()
                .and_then(|value| value.suggested_layout.as_ref()),
        )),
        Operation::Select { id, widgets } => Some((id.as_str(), widgets.as_slice(), None)),
        _ => None,
    };
    if let Some((id, widgets, suggestions)) = selection {
        let placements = compute_placements(&inspection, id, widgets, suggestions)?;
        apply_widget_selection(&mut changes, &inspection, id, &placements)?;
        candidate_text = changes.render();
        config = crate::layers::merge(candidate_text.as_bytes(), defaults.as_deref(), path)?;
        drop(inspection);
        inspection = crate::inspect_config_with_paths(&config, path, Some(&publication.paths));
        let errors = crate::report_errors(&inspection.report);
        if !errors.is_empty() {
            return Err(errors.join("; "));
        }
        if let Some(seed) = &seed {
            let runtime = inspection
                .runtimes
                .iter()
                .find(|runtime| runtime.manifest.id == seed.plugin_id)
                .ok_or("new plugin did not initialize")?;
            seed.validate_layout(&runtime.items)
                .map_err(|e| format!("invalid suggested layout: {e}"))?;
        }
    }
    if original_snapshot.is_none()
        || !matches!(operation, Operation::Update { .. } | Operation::UpdateAll)
    {
        if updating && publication.git_indices()?.is_empty() {
            publication.set_config_only_update(candidate_text.into_bytes());
        } else {
            publication.set_config(candidate_text.into_bytes());
        }
    }
    if updating {
        packages::progress_message("Publishing updated plugin state...");
    }
    Ok(Candidate {
        config,
        inspection,
        publication,
    })
}

fn load_manifests(publication: &packages::Prepared) -> Result<Vec<barman_core::Manifest>, String> {
    let manifests: Vec<_> = publication
        .paths
        .iter()
        .map(|directory| {
            barman_core::load_manifest(&directory.join("plugin.toml")).map_err(|e| {
                format!(
                    "cannot resolve package manifest {}: {e}",
                    directory.display()
                )
            })
        })
        .collect::<Result<_, _>>()?;
    let mut ids = std::collections::HashSet::new();
    for manifest in &manifests {
        if !ids.insert(manifest.id.as_str()) {
            return Err(format!(
                "duplicate plugin ID `{}` prevents safe package management",
                manifest.id
            ));
        }
    }
    Ok(manifests)
}

fn find_manifest(
    publication: &packages::Prepared,
    id: &str,
) -> Result<(usize, Vec<barman_core::Manifest>), String> {
    let manifests = load_manifests(publication)?;
    let index = manifests
        .iter()
        .position(|manifest| manifest.id == id)
        .ok_or_else(|| format!("plugin `{id}` is not declared"))?;
    Ok((index, manifests))
}

fn update_refresh_repositories(
    operation: &Operation,
    config: &Config,
    sources: &[String],
) -> Result<std::collections::BTreeSet<String>, String> {
    let mut repositories = std::collections::BTreeSet::new();
    match operation {
        Operation::UpdateAll => {
            for source in sources {
                if let Some(repo_key) = packages::repo_key_of_source(source)? {
                    repositories.insert(repo_key);
                }
            }
        }
        Operation::Update { id } => {
            for package in config.effective_packages() {
                if package.plugin_id.as_deref() == Some(id.as_str()) {
                    if let Some(repo_key) = packages::repo_key_of_source(&package.source)? {
                        repositories.insert(repo_key);
                    }
                }
            }
        }
        _ => {}
    }
    Ok(repositories)
}

fn find_update_index(
    config: &Config,
    publication: &packages::Prepared,
    id: &str,
) -> Result<usize, String> {
    let effective = config.effective_packages();
    for (index, path) in publication.paths.iter().enumerate() {
        if effective
            .get(index)
            .and_then(|package| package.plugin_id.as_deref())
            == Some(id)
        {
            return Ok(index);
        }
        if let Ok(manifest) = barman_core::load_manifest(&path.join("plugin.toml")) {
            if manifest.id == id {
                return Ok(index);
            }
        }
    }
    Err(format!(
        "plugin `{id}` is not declared or its manifest cannot be read; run `barman plugin update` to refresh all Git packages"
    ))
}

fn report_error_fragments(report: &crate::Report) -> Vec<String> {
    report
        .packages
        .iter()
        .filter_map(|package| package.error.clone())
        .chain(report.configuration_errors.iter().cloned())
        .chain(
            report
                .layout_error
                .iter()
                .flat_map(|error| error.split("; ").map(str::to_owned)),
        )
        .collect()
}

fn validate_updated_candidate(
    inspection: &Inspection,
    updated_indices: &[usize],
    baseline_errors: &std::collections::HashSet<String>,
) -> Result<(), String> {
    for index in updated_indices {
        let package =
            inspection.report.packages.get(*index).ok_or_else(|| {
                format!("updated package index {index} is missing from inspection")
            })?;
        if let Some(error) = &package.error {
            let label = package.id.as_deref().unwrap_or(&package.path);
            return Err(format!("updated plugin `{label}` failed: {error}"));
        }
    }
    let new_errors: Vec<String> = report_error_fragments(&inspection.report)
        .into_iter()
        .filter(|error| !baseline_errors.contains(error))
        .collect();
    if !new_errors.is_empty() {
        return Err(new_errors.join("; "));
    }
    Ok(())
}

fn compute_placements(
    inspection: &Inspection,
    id: &str,
    widgets: &[Widget],
    suggestions: Option<&barman_core::Layout>,
) -> Result<Vec<(String, String)>, String> {
    let target = inspection
        .runtimes
        .iter()
        .find(|runtime| runtime.manifest.id == id)
        .ok_or_else(|| format!("plugin `{id}` is not declared or did not initialize"))?;
    let prefix = format!("{id}.");
    let mut placements = Vec::new();
    if !widgets.is_empty() {
        for widget in widgets {
            let qualified = widget_qualified_id(&prefix, widget)?;
            placements.push((qualified, widget.section.clone()));
        }
    } else if let Some(layout) = suggestions {
        for (section, items) in [
            ("left", &layout.left),
            ("center", &layout.center),
            ("right", &layout.right),
        ] {
            placements.extend(
                items
                    .iter()
                    .cloned()
                    .map(|item| (item, section.to_string())),
            );
        }
    } else {
        for item in &target.items {
            let section = match item.position {
                barman_core::Position::Left => "left",
                barman_core::Position::Center => "center",
                barman_core::Position::Right => "right",
            };
            placements.push((item.qualified_id(id), section.to_string()));
        }
    }
    Ok(placements)
}

fn widget_qualified_id(prefix: &str, widget: &Widget) -> Result<String, String> {
    if widget.id.is_empty() {
        return Err("widget ID must not be empty".into());
    }
    if !matches!(widget.section.as_str(), "left" | "center" | "right") {
        return Err("widget section must be left, center, or right".into());
    }
    if let Some(rest) = widget.id.strip_prefix(prefix) {
        if rest.is_empty() {
            return Err("widget ID must not be empty".into());
        }
        Ok(widget.id.clone())
    } else {
        Ok(format!("{prefix}{}", widget.id))
    }
}

fn apply_widget_selection(
    changes: &mut Changeset,
    inspection: &Inspection,
    id: &str,
    placements: &[(String, String)],
) -> Result<(), String> {
    let target = inspection
        .runtimes
        .iter()
        .find(|runtime| runtime.manifest.id == id)
        .ok_or_else(|| format!("plugin `{id}` is not declared or did not initialize"))?;
    let owned: Vec<_> = target
        .items
        .iter()
        .map(|item| item.qualified_id(id))
        .collect();
    let owned_set: std::collections::HashSet<_> = owned.iter().map(String::as_str).collect();
    let mut selected = std::collections::HashSet::new();
    for (item, section) in placements {
        if !owned_set.contains(item.as_str()) {
            return Err(format!("widget `{item}` does not belong to plugin `{id}`"));
        }
        if !matches!(section.as_str(), "left" | "center" | "right") {
            return Err(format!("invalid layout section `{section}`"));
        }
        if !selected.insert(item.as_str()) {
            return Err(format!("widget `{item}` was selected more than once"));
        }
    }
    for other in inspection
        .runtimes
        .iter()
        .filter(|runtime| runtime.manifest.id != id)
    {
        if let Some(collision) = other
            .items
            .iter()
            .map(|item| item.qualified_id(&other.manifest.id))
            .find(|item| owned_set.contains(item.as_str()))
        {
            return Err(format!(
                "layout item `{collision}` has ambiguous plugin ownership"
            ));
        }
    }
    changes.replace_layout(&owned, placements)
}

fn owned_layout_items(
    id: &str,
    config: &Config,
    manifests: &[barman_core::Manifest],
    inspection: &Inspection,
) -> Result<Vec<String>, String> {
    let layout = &config.layout;
    let prefix = format!("{id}.");
    let mut owned = Vec::new();
    for item in layout
        .left
        .iter()
        .chain(&layout.center)
        .chain(&layout.right)
    {
        if !item.starts_with(&prefix) {
            continue;
        }
        if inspection.ambiguous_items.contains(item) {
            return Err(format!(
                "layout item `{item}` has ambiguous plugin ownership"
            ));
        }
        let owners: Vec<_> = inspection
            .runtimes
            .iter()
            .filter(|runtime| {
                runtime
                    .items
                    .iter()
                    .any(|declared| declared.qualified_id(&runtime.manifest.id) == *item)
            })
            .map(|runtime| runtime.manifest.id.as_str())
            .collect();
        if owners.contains(&id) && owners.iter().any(|owner| *owner != id) {
            return Err(format!(
                "layout item `{item}` has ambiguous plugin ownership"
            ));
        }
        if owners.contains(&id) {
            owned.push(item.clone());
        } else if owners.is_empty() {
            if manifests
                .iter()
                .any(|manifest| manifest.id != id && item.starts_with(&format!("{}.", manifest.id)))
            {
                return Err(format!(
                    "cannot safely determine ownership of layout item `{item}`"
                ));
            }
            owned.push(item.clone());
        }
    }
    Ok(owned)
}

pub fn canonical_config(path: &Path) -> Result<PathBuf, String> {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    match std::fs::symlink_metadata(path) {
        Ok(metadata) => {
            if !metadata.file_type().is_file() || metadata.uid() != unsafe { libc::geteuid() } {
                return Err(format!(
                    "refusing non-regular, symlink, or foreign-owned config {}",
                    path.display()
                ));
            }
            path.canonicalize()
                .map_err(|e| format!("resolve config {}: {e}", path.display()))
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            // A fresh installation has no user file. Resolve and prepare its
            // parent so the first CLI mutation can create the config safely.
            let parent = path
                .parent()
                .filter(|parent| !parent.as_os_str().is_empty())
                .unwrap_or(Path::new("."));
            use std::os::unix::fs::DirBuilderExt;
            std::fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(parent)
                .map_err(|e| format!("create config directory {}: {e}", parent.display()))?;
            let resolved = parent
                .canonicalize()
                .map_err(|e| format!("resolve config directory {}: {e}", parent.display()))?;
            let parent_metadata = std::fs::metadata(&resolved)
                .map_err(|e| format!("inspect config directory {}: {e}", resolved.display()))?;
            if !parent_metadata.is_dir()
                || parent_metadata.uid() != unsafe { libc::geteuid() }
                || parent_metadata.permissions().mode() & 0o022 != 0
            {
                return Err(format!(
                    "refusing unsafe config directory {}",
                    resolved.display()
                ));
            }
            let name = path
                .file_name()
                .ok_or_else(|| format!("config path {} has no file name", path.display()))?;
            Ok(resolved.join(name))
        }
        Err(error) => Err(format!("inspect config {}: {error}", path.display())),
    }
}

pub(crate) fn parse_widget_value(value: &str) -> Result<Widget, String> {
    let (id, section) = value
        .rsplit_once('=')
        .ok_or("--widget requires ITEM=SECTION")?;
    if id.is_empty() || !matches!(section, "left" | "center" | "right") {
        return Err("--widget requires a nonempty ITEM and left, center, or right SECTION".into());
    }
    Ok(Widget {
        id: id.into(),
        section: section.into(),
    })
}

fn report_update_progress(id: &str, previous: Option<&str>, current: Option<&str>) {
    fn short(revision: &str) -> &str {
        &revision[..revision.len().min(7)]
    }
    match (previous, current) {
        (Some(before), Some(after)) if before == after => {
            packages::progress_message(format!("  `{id}` is up to date ({})", short(after)));
        }
        (Some(before), Some(after)) => {
            packages::progress_message(format!(
                "  `{id}` updated {} -> {}",
                short(before),
                short(after)
            ));
        }
        (None, Some(after)) => {
            packages::progress_message(format!("  `{id}` pinned at {}", short(after)));
        }
        _ => {}
    }
}

fn print_progress(line: &str) {
    use std::io::Write;
    let mut stdout = std::io::stdout().lock();
    let _ = stdout.write_all(line.as_bytes());
    let _ = stdout.flush();
}

pub(crate) fn apply_operation(
    config: Option<PathBuf>,
    operation: Operation,
    message: &str,
) -> Result<String, String> {
    apply_operation_with_progress(config, operation, message, false)
}

fn apply_operation_with_progress(
    config: Option<PathBuf>,
    operation: Operation,
    message: &str,
    verbose: bool,
) -> Result<String, String> {
    let updating = matches!(operation, Operation::Update { .. } | Operation::UpdateAll);
    let path = canonical_config(&config.map(Ok).unwrap_or_else(crate::default_config)?)?;
    match crate::daemon::HostSlot::try_acquire()? {
        Some(_slot) => {
            let progress = updating.then(|| {
                Arc::new(|line: String| print_progress(&line)) as packages::ProgressHandler
            });
            let candidate = prepare_with_progress(&path, &operation, progress, verbose)?;
            candidate.publication.commit()?;
            Ok(format!("{message}; Barman is not running"))
        }
        None => {
            let request = Request {
                config_path: path.to_str().ok_or("config path is not UTF-8")?.into(),
                operation,
                verbose,
            };
            if updating {
                crate::daemon::request_management_with_progress(request, |line| {
                    print_progress(&line)
                })?;
            } else {
                crate::daemon::request_management(request)?;
            }
            Ok(format!("{message} and active host reloaded"))
        }
    }
}

fn format_plugin_updates(updates: &[packages::PluginUpdate]) -> String {
    if updates.is_empty() {
        return "all Git plugins are up to date\n".into();
    }
    let mut output = String::new();
    for update in updates {
        let latest = &update.latest[..update.latest.len().min(7)];
        match &update.locked {
            Some(locked) => {
                let locked = &locked[..locked.len().min(7)];
                output.push_str(&format!(
                    "{}: update available ({} -> {})\n",
                    update.source, locked, latest
                ));
            }
            None => {
                output.push_str(&format!(
                    "{}: not pinned (remote {})\n",
                    update.source, latest
                ));
            }
        }
    }
    output.push_str(
        "hint: run `barman plugin update` or `barman plugin update <plugin-id>` to update\n",
    );
    output
}

pub fn run(args: &[String]) -> Result<String, String> {
    let action = args.first().ok_or(
        "usage: barman plugin <install SOURCE|remove ID|update [ID] [--verbose]|check> [options]",
    )?;
    let mut argument = None;
    let mut config = None;
    let mut widgets = Vec::new();
    let mut verbose = false;
    let mut index = 1;
    let mut positional_only = false;
    while index < args.len() {
        let value = args[index].as_str();
        match value {
            "--" if !positional_only => positional_only = true,
            "--config" | "-c" if !positional_only => {
                index += 1;
                config = Some(PathBuf::from(
                    args.get(index).ok_or("--config requires a path")?,
                ));
            }
            "--widget" if !positional_only => {
                index += 1;
                widgets.push(parse_widget_value(
                    args.get(index).ok_or("--widget requires ITEM=SECTION")?,
                )?);
            }
            "--verbose" if !positional_only => verbose = true,
            value if (!value.starts_with('-') || positional_only) && argument.is_none() => {
                argument = Some(value.to_string())
            }
            value => return Err(format!("unknown argument `{value}`")),
        }
        index += 1;
    }
    if verbose && action != "update" {
        return Err("--verbose is only supported for `plugin update`".into());
    }
    if action == "check" {
        if argument.is_some() || !widgets.is_empty() {
            return Err("plugin check does not accept an ID or --widget".into());
        }
        let path = config.map(Ok).unwrap_or_else(crate::default_config)?;
        let config = crate::layers::load(&path)?;
        let sources: Vec<String> = config
            .effective_packages()
            .into_iter()
            .map(|package| package.source)
            .collect();
        let updates = packages::check_updates(&path, &sources)?;
        return Ok(format_plugin_updates(&updates));
    }
    let (operation, message) = match action.as_str() {
        "install" => (
            Operation::Install {
                source: argument.ok_or("plugin command requires a source or ID")?,
                widgets,
            },
            "plugin installed".to_string(),
        ),
        "remove" if widgets.is_empty() => (
            Operation::Remove {
                id: argument.ok_or("plugin command requires a source or ID")?,
            },
            "plugin removed".to_string(),
        ),
        "update" if widgets.is_empty() => {
            let all = argument.is_none();
            (
                argument.map_or(Operation::UpdateAll, |id| Operation::Update { id }),
                if all {
                    "plugin update sweep completed".to_string()
                } else {
                    "plugin updated".to_string()
                },
            )
        }
        _ => return Err("invalid plugin action or options".into()),
    };
    apply_operation_with_progress(config, operation, &message, verbose)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs,
        sync::atomic::{AtomicUsize, Ordering},
    };

    fn item_text(item: &barman_core::Item) -> &str {
        match &item.content {
            barman_core::Content::Text { text, .. } => text,
            other => panic!("expected text content, got {other:?}"),
        }
    }

    struct Fixture(PathBuf);
    impl Fixture {
        fn new() -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let path = std::env::temp_dir().join(format!(
                "barman-management-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir(&path).unwrap();
            fs::write(
                path.join("config.toml"),
                "# retain\npackages = [] # packages\n",
            )
            .unwrap();
            let plugin = path.join("clock");
            fs::create_dir(&plugin).unwrap();
            fs::write(
                plugin.join("plugin.toml"),
                "id='clock'\nversion='1'\napi_version=1\n[defaults]\nformat='base'\n",
            )
            .unwrap();
            fs::write(
                plugin.join("config.toml"),
                "[plugins.clock]\nformat='suggested'\n[layout]\nright=['clock.time']\n",
            )
            .unwrap();
            fs::write(
                plugin.join("init.lua"),
                "return {init=function(c) assert(c.format=='suggested') end,items={{id='time',content={type='row'}}}}",
            )
            .unwrap();
            Self(path)
        }
        fn config(&self) -> PathBuf {
            self.0.join("config.toml")
        }
        fn operation(&self) -> Operation {
            Operation::Install {
                source: "clock".into(),
                widgets: Vec::new(),
            }
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::process::Command::new("chmod")
                .args(["-R", "u+w"])
                .arg(&self.0)
                .status();
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    #[test]
    fn add_validates_then_seeds_without_writing_until_publication() {
        let fixture = Fixture::new();
        let path = fixture.config();
        let before = fs::read(&path).unwrap();
        let candidate = prepare(&path, &fixture.operation()).unwrap();
        assert_eq!(fs::read(&path).unwrap(), before);
        assert_eq!(candidate.config.layout.right, ["clock.time"]);
        candidate.publication.commit().unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("# retain"));
        assert!(text.contains("# packages"));
        let config: Config = toml::from_str(&text).unwrap();
        assert_eq!(config.packages, [PackageSpec::Single("clock".into())]);
        assert_eq!(
            config.plugins["clock"]["format"].as_str(),
            Some("suggested")
        );
        assert_eq!(config.layout.right, ["clock.time"]);
    }
    #[test]
    fn install_selection_is_explicit_and_preserves_other_widgets() {
        let fixture = Fixture::new();
        let other = fixture.0.join("other");
        fs::create_dir(&other).unwrap();
        fs::write(
            other.join("plugin.toml"),
            "id='other'\nversion='1'\napi_version=1\n",
        )
        .unwrap();
        fs::write(
            other.join("init.lua"),
            "return {items={{id='one',position='left',content={type='row'}}}}",
        )
        .unwrap();
        let original = "# preserve\npackages=['other']\n[layout]\nleft=['other.one']\n";
        fs::write(fixture.config(), original).unwrap();
        let candidate = prepare(
            &fixture.config(),
            &Operation::Install {
                source: "clock".into(),
                widgets: vec![Widget {
                    id: "time".into(),
                    section: "right".into(),
                }],
            },
        )
        .unwrap();
        let layout = &candidate.config.layout;
        assert_eq!(layout.left, ["other.one"]);
        assert_eq!(layout.right, ["clock.time"]);
        candidate.publication.commit().unwrap();
        let candidate = prepare(
            &fixture.config(),
            &Operation::Select {
                id: "clock".into(),
                widgets: vec![Widget {
                    id: "time".into(),
                    section: "center".into(),
                }],
            },
        )
        .unwrap();
        let layout = &candidate.config.layout;
        assert_eq!(layout.left, ["other.one"]);
        assert_eq!(layout.center, ["clock.time"]);
        assert!(layout.right.is_empty());
        candidate.publication.commit().unwrap();
        let candidate = prepare(
            &fixture.config(),
            &Operation::Select {
                id: "clock".into(),
                widgets: Vec::new(),
            },
        )
        .unwrap();
        let layout = &candidate.config.layout;
        assert_eq!(layout.left, ["other.one"]);
        assert!(layout.center.is_empty());
    }

    #[test]
    fn install_uses_suggested_layout_by_default_and_preserves_explicit_other_widgets() {
        let fixture = Fixture::new();
        let other = fixture.0.join("other");
        fs::create_dir(&other).unwrap();
        fs::write(
            other.join("plugin.toml"),
            "id='other'\nversion='1'\napi_version=1\n",
        )
        .unwrap();
        fs::write(
            other.join("init.lua"),
            "return {items={{id='one',content={type='row'}}}}",
        )
        .unwrap();
        fs::write(
            fixture.config(),
            "packages=['other']\n[layout]\nleft=['other.one'] # unrelated\nright=[]\n",
        )
        .unwrap();
        let candidate = prepare(
            &fixture.config(),
            &Operation::Install {
                source: "clock".into(),
                widgets: Vec::new(),
            },
        )
        .unwrap();
        let layout = &candidate.config.layout;
        assert_eq!(layout.left, ["other.one"]);
        assert_eq!(layout.right, ["clock.time"]);
        candidate.publication.commit().unwrap();
        assert!(fs::read_to_string(fixture.config())
            .unwrap()
            .contains("# unrelated"));
        let error = match prepare(
            &fixture.config(),
            &Operation::Select {
                id: "clock".into(),
                widgets: vec![Widget {
                    id: "missing".into(),
                    section: "left".into(),
                }],
            },
        ) {
            Err(error) => error,
            Ok(_) => panic!("accepted unknown widget"),
        };
        assert!(error.contains("does not belong"));
    }

    #[test]
    fn layout_move_reorders_explicitly_and_rejects_invalid_targets() {
        let fixture = Fixture::new();
        fs::write(
            fixture.0.join("clock/init.lua"),
            "return {items={{id='time',content={type='row'}},{id='other',content={type='row'}}}}",
        )
        .unwrap();
        fs::write(
            fixture.config(),
            "packages=['clock']\n[layout]\nleft=['clock.time']\nright=['clock.other']\n",
        )
        .unwrap();
        let moved = prepare(
            &fixture.config(),
            &Operation::LayoutMove {
                item: "clock.other".into(),
                target: LayoutMoveTarget::Before {
                    anchor: "clock.time".into(),
                },
            },
        )
        .unwrap();
        assert_eq!(moved.config.layout.left, ["clock.other", "clock.time"]);
        assert!(moved.config.layout.right.is_empty());
        moved.publication.commit().unwrap();
        let moved = prepare(
            &fixture.config(),
            &Operation::LayoutMove {
                item: "clock.time".into(),
                target: LayoutMoveTarget::After {
                    anchor: "clock.other".into(),
                },
            },
        )
        .unwrap();
        assert_eq!(moved.config.layout.left, ["clock.other", "clock.time"]);
        drop(moved);
        let moved = prepare(
            &fixture.config(),
            &Operation::LayoutMove {
                item: "clock.time".into(),
                target: LayoutMoveTarget::Section {
                    section: "right".into(),
                },
            },
        )
        .unwrap();
        assert_eq!(moved.config.layout.left, ["clock.other"]);
        assert_eq!(moved.config.layout.right, ["clock.time"]);
        drop(moved);
        let error = match prepare(
            &fixture.config(),
            &Operation::LayoutMove {
                item: "clock.time".into(),
                target: LayoutMoveTarget::Before {
                    anchor: "clock.time".into(),
                },
            },
        ) {
            Err(error) => error,
            Ok(_) => panic!("accepted self-relative move"),
        };
        assert!(error.contains("itself"));
    }

    #[test]
    fn layered_defaults_materialize_for_cli_mutations_and_removal() {
        let fixture = Fixture::new();
        let path = fixture.config();
        let defaults = fixture.0.join("default.toml");
        std::fs::write(
            &defaults,
            "packages = ['clock']\n[plugins.clock]\nformat = 'suggested'\n[items.'clock.time'.style]\nforeground = '#ffffff'\n[layout]\nleft = ['clock.time']\n",
        )
        .unwrap();
        std::fs::write(&path, "# retain\n").unwrap();

        let inherited = crate::layers::load(&path).unwrap();
        assert_eq!(inherited.packages, [PackageSpec::Single("clock".into())]);
        assert_eq!(inherited.layout.left, ["clock.time"]);
        assert!(inherited.layered_defaults.items.contains("clock.time"));

        let moved = prepare(
            &path,
            &Operation::LayoutMove {
                item: "clock.time".into(),
                target: LayoutMoveTarget::Section {
                    section: "right".into(),
                },
            },
        )
        .unwrap();
        assert_eq!(moved.config.packages, [PackageSpec::Single("clock".into())]);
        assert_eq!(moved.config.layout.left, Vec::<String>::new());
        assert_eq!(moved.config.layout.right, ["clock.time"]);
        moved.publication.commit().unwrap();
        let user = std::fs::read_to_string(&path).unwrap();
        assert!(user.contains("# retain"));
        assert!(std::fs::read_to_string(&defaults)
            .unwrap()
            .contains("left = ['clock.time']"));

        let other = fixture.0.join("other");
        std::fs::create_dir(&other).unwrap();
        std::fs::write(
            other.join("plugin.toml"),
            "id='other'\nversion='1'\napi_version=1\n",
        )
        .unwrap();
        std::fs::write(
            other.join("init.lua"),
            "return {items={{id='one',content={type='row'}}}}",
        )
        .unwrap();
        let installed = prepare(
            &path,
            &Operation::Install {
                source: "other".into(),
                widgets: vec![Widget {
                    id: "one".into(),
                    section: "left".into(),
                }],
            },
        )
        .unwrap();
        assert_eq!(
            installed.config.packages,
            [
                PackageSpec::Single("clock".into()),
                PackageSpec::Single("other".into())
            ]
        );
        assert_eq!(installed.config.layout.left, ["other.one"]);
        assert_eq!(installed.config.layout.right, ["clock.time"]);
        installed.publication.commit().unwrap();
        let user_value: toml::Value =
            toml::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        let packages: Vec<_> = user_value["packages"]
            .as_array()
            .unwrap()
            .iter()
            .map(|value| value.as_str().unwrap())
            .collect();
        assert_eq!(packages, ["clock", "other"]);

        let removed = prepare(&path, &Operation::Remove { id: "clock".into() }).unwrap();
        assert_eq!(
            removed.config.packages,
            [PackageSpec::Single("other".into())]
        );
        assert_eq!(removed.config.layout.left, ["other.one"]);
        assert!(removed.config.layout.right.is_empty());
        removed.publication.commit().unwrap();

        let (config, prepared) =
            crate::load_resolved_config(&path, packages::Mode::ReadOnly).unwrap();
        let inspection = crate::inspect_config_with_paths(
            &config,
            &path,
            prepared
                .as_ref()
                .map(|candidate| candidate.paths.as_slice()),
        );
        assert!(crate::report_errors(&inspection.report).is_empty());
    }

    #[test]
    fn removal_preserves_other_plugin_and_overlapping_names() {
        let fixture = Fixture::new();
        let other = fixture.0.join("other");
        fs::create_dir(&other).unwrap();
        fs::write(
            other.join("plugin.toml"),
            "id='clock.extra'\nversion='1'\napi_version=1\n",
        )
        .unwrap();
        fs::write(
            other.join("init.lua"),
            "return {items={{id='widget',content={type='row'}}}}",
        )
        .unwrap();
        fs::write(fixture.config(), "# keep\npackages=['clock', 'other']\n[plugins.clock]\nformat='suggested'\n[plugins.\"clock.extra\"]\nkeep=true\n[layout]\nleft=['clock.time','clock.extra.widget']\n").unwrap();
        let candidate =
            prepare(&fixture.config(), &Operation::Remove { id: "clock".into() }).unwrap();
        candidate.publication.commit().unwrap();
        let output = fs::read_to_string(fixture.config()).unwrap();
        let parsed: Config = toml::from_str(&output).unwrap();
        assert_eq!(parsed.packages, [PackageSpec::Single("other".into())]);
        assert!(!parsed.plugins.contains_key("clock"));
        assert_eq!(parsed.plugins["clock.extra"]["keep"].as_bool(), Some(true));
        assert_eq!(parsed.layout.left, ["clock.extra.widget"]);
        assert!(output.contains("# keep"));
        assert!(fixture.0.join("clock/plugin.toml").exists());
    }

    #[test]
    fn removal_rejects_ambiguous_widget_ownership() {
        let fixture = Fixture::new();
        let other = fixture.0.join("other");
        fs::create_dir(&other).unwrap();
        fs::write(
            other.join("plugin.toml"),
            "id='clock.extra'\nversion='1'\napi_version=1\n",
        )
        .unwrap();
        fs::write(
            other.join("init.lua"),
            "return {items={{id='widget',content={type='row'}}}}",
        )
        .unwrap();
        fs::write(
            fixture.0.join("clock/init.lua"),
            "return {items={{id='extra.widget',content={type='row'}}}}",
        )
        .unwrap();
        let config = "packages=['clock', 'other']\n[layout]\nleft=['clock.extra.widget']\n";
        fs::write(fixture.config(), config).unwrap();
        let result = prepare(&fixture.config(), &Operation::Remove { id: "clock".into() });
        let error = match result {
            Err(error) => error,
            Ok(_) => panic!("accepted ambiguous ownership"),
        };
        assert!(error.contains("ambiguous"));
        assert_eq!(fs::read_to_string(fixture.config()).unwrap(), config);
    }

    #[test]
    fn removing_last_even_broken_plugin_leaves_valid_empty_config() {
        let fixture = Fixture::new();
        fs::write(
            fixture.config(),
            "packages=['clock']\n[layout]\nright=['clock.time']\n",
        )
        .unwrap();
        fs::write(fixture.0.join("clock/init.lua"), "error('broken')").unwrap();
        let candidate =
            prepare(&fixture.config(), &Operation::Remove { id: "clock".into() }).unwrap();
        candidate.publication.commit().unwrap();
        let (config, _) =
            crate::load_resolved_config(&fixture.config(), packages::Mode::ReadOnly).unwrap();
        assert!(config.packages.is_empty());
        assert!(config.layout.right.is_empty());
        assert!(fixture.0.join("clock/plugin.toml").exists());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn git_update_is_staged_validated_and_preserves_user_settings() {
        use std::process::Command;
        let fixture = Fixture::new();
        let repo = fixture.0.join("remote.git");
        let work = fixture.0.join("work");
        fs::create_dir(&work).unwrap();
        let run = |cwd: &Path, args: &[&str]| {
            let output = Command::new("git")
                .current_dir(cwd)
                .args(args)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "git {args:?}: {}",
                String::from_utf8_lossy(&output.stderr)
            );
        };
        run(&fixture.0, &["init", "--bare", repo.to_str().unwrap()]);
        run(&work, &["init"]);
        run(&work, &["config", "user.email", "test@example.com"]);
        run(&work, &["config", "user.name", "Test"]);
        run(&work, &["branch", "-M", "main"]);
        run(&work, &["remote", "add", "origin", repo.to_str().unwrap()]);
        fs::write(
            work.join("plugin.toml"),
            "id='gitclock'\nversion='1'\napi_version=1\n",
        )
        .unwrap();
        fs::write(
            work.join("config.toml"),
            "[plugins.gitclock]\nlabel='first'\n",
        )
        .unwrap();
        fs::write(
            work.join("init.lua"),
            "return {items={{id='time',content={type='text',text='v1'}}}}",
        )
        .unwrap();
        let push = |message: &str| {
            run(&work, &["add", "."]);
            run(&work, &["commit", "-m", message]);
            run(&work, &["push", "-u", "origin", "main"]);
        };
        push("v1");
        run(
            &fixture.0,
            &[
                "--git-dir",
                repo.to_str().unwrap(),
                "symbolic-ref",
                "HEAD",
                "refs/heads/main",
            ],
        );
        packages::with_test_rewrite("https://github.com/test/package.git", &repo, || {
            let source = "git:github.com/test/package";
            let add = Operation::Install {
                source: source.into(),
                widgets: vec![Widget {
                    id: "time".into(),
                    section: "left".into(),
                }],
            };
            prepare(&fixture.config(), &add)
                .unwrap()
                .publication
                .commit()
                .unwrap();
            let config = fs::read(fixture.config()).unwrap();
            let lock_path = fixture.0.join(".config.toml.barman.lock");
            let lock_v1 = fs::read(&lock_path).unwrap();
            fs::write(
                work.join("config.toml"),
                "[plugins.gitclock]\nlabel='second'\n",
            )
            .unwrap();
            fs::write(
                work.join("init.lua"),
                "return {items={{id='time',content={type='text',text='v2'}}}}",
            )
            .unwrap();
            push("v2");
            let progress_lines = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
            let sink = std::sync::Arc::clone(&progress_lines);
            let candidate = prepare_with_progress(
                &fixture.config(),
                &Operation::Update {
                    id: "gitclock".into(),
                },
                Some(std::sync::Arc::new(move |line: String| {
                    sink.lock().unwrap().push(line);
                })),
                true,
            )
            .unwrap();
            let progress = progress_lines.lock().unwrap().join("");
            assert!(progress.contains("Preparing plugin update"), "{progress}");
            assert!(
                progress.contains("Updating plugin `gitclock`"),
                "{progress}"
            );
            assert!(progress.contains("updated"), "{progress}");
            assert!(progress.contains("$ git"), "{progress}");
            assert!(
                progress.contains("git version")
                    || progress.contains("ls-remote")
                    || progress.contains("rev-parse"),
                "{progress}"
            );
            assert_eq!(
                item_text(&candidate.inspection.report.packages[0].items[0]),
                "v2"
            );
            assert_eq!(fs::read(&lock_path).unwrap(), lock_v1);
            candidate.publication.commit().unwrap();
            assert_eq!(fs::read(fixture.config()).unwrap(), config);
            let lock_v2 = fs::read(&lock_path).unwrap();
            assert_ne!(lock_v2, lock_v1);
            assert_eq!(
                toml::from_str::<Config>(std::str::from_utf8(&config).unwrap())
                    .unwrap()
                    .plugins["gitclock"]["label"]
                    .as_str(),
                Some("first")
            );
            fs::write(
                work.join("init.lua"),
                "return {items={{id='wrong',content={type='row'}}}}",
            )
            .unwrap();
            push("v3-bad-layout");
            let error = match prepare(
                &fixture.config(),
                &Operation::Update {
                    id: "gitclock".into(),
                },
            ) {
                Err(error) => error,
                Ok(_) => panic!("accepted broken update"),
            };
            assert!(error.contains("gitclock.time"), "{error}");
            assert_eq!(fs::read(&lock_path).unwrap(), lock_v2);
            assert_eq!(fs::read(fixture.config()).unwrap(), config);
            fs::write(
                work.join("plugin.toml"),
                "id='renamed'\nversion='1'\napi_version=1\n",
            )
            .unwrap();
            fs::write(
                work.join("init.lua"),
                "return {items={{id='time',content={type='row'}}}}",
            )
            .unwrap();
            push("v4-changed-id");
            let error = match prepare(
                &fixture.config(),
                &Operation::Update {
                    id: "gitclock".into(),
                },
            ) {
                Err(error) => error,
                Ok(_) => panic!("accepted changed plugin ID"),
            };
            assert!(error.contains("ID changed"), "{error}");
            assert_eq!(fs::read(&lock_path).unwrap(), lock_v2);
            fs::rename(&repo, fixture.0.join("offline.git")).unwrap();
            let (_, locked) =
                crate::load_resolved_config(&fixture.config(), packages::Mode::ReadOnly).unwrap();
            assert!(
                fs::read_to_string(locked.unwrap().paths[0].join("init.lua"))
                    .unwrap()
                    .contains("v2")
            );
        });
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn update_all_recovers_broken_git_manifest_with_unrelated_broken_local() {
        use std::process::Command;
        let fixture = Fixture::new();
        let remotes = fixture.0.join("remotes");
        fs::create_dir(&remotes).unwrap();
        let remote = remotes.join("package.git");
        let work = fixture.0.join("work-package");
        fs::create_dir(&work).unwrap();
        let run = |cwd: &Path, args: &[&str]| {
            let result = Command::new("git")
                .current_dir(cwd)
                .args(args)
                .output()
                .unwrap();
            assert!(
                result.status.success(),
                "git {args:?}: {}",
                String::from_utf8_lossy(&result.stderr)
            );
        };
        run(&fixture.0, &["init", "--bare", remote.to_str().unwrap()]);
        run(&work, &["init"]);
        run(&work, &["config", "user.email", "test@example.com"]);
        run(&work, &["config", "user.name", "Test"]);
        run(&work, &["branch", "-M", "main"]);
        run(
            &work,
            &["remote", "add", "origin", remote.to_str().unwrap()],
        );
        fs::write(
            work.join("plugin.toml"),
            "id='gitbroken'\nversion='1'\napi_version=1\nunknown_field='bad'\n",
        )
        .unwrap();
        fs::write(
            work.join("init.lua"),
            "return {items={{id='time',content={type='row'}}}}",
        )
        .unwrap();
        run(&work, &["add", "."]);
        run(&work, &["commit", "-m", "broken v1"]);
        run(&work, &["push", "-u", "origin", "main"]);
        run(
            &fixture.0,
            &[
                "--git-dir",
                remote.to_str().unwrap(),
                "symbolic-ref",
                "HEAD",
                "refs/heads/main",
            ],
        );
        let broken_local = fixture.0.join("brokenlocal");
        fs::create_dir(&broken_local).unwrap();
        fs::write(
            broken_local.join("plugin.toml"),
            "id='brokenlocal'\nversion='1'\napi_version=1\n",
        )
        .unwrap();
        fs::write(
            broken_local.join("init.lua"),
            "error('expected local plugin failure')",
        )
        .unwrap();
        let config = "# keep\npackages=['clock','brokenlocal','git:github.com/test/package']\n[plugins.clock]\nformat='suggested'\n[layout]\nright=['clock.time','gitbroken.time']\n";
        fs::write(fixture.config(), config).unwrap();
        let rewrite_path = PathBuf::from(format!("{}/", remotes.display()));
        packages::with_test_rewrite("https://github.com/test/", &rewrite_path, || {
            let sources = [
                "clock".to_string(),
                "brokenlocal".to_string(),
                "git:github.com/test/package".to_string(),
            ];
            let pinned =
                packages::prepare(&fixture.config(), &sources, packages::Mode::Update).unwrap();
            pinned.commit().unwrap();
            let lock_path = fixture.0.join(".config.toml.barman.lock");
            let broken_lock = fs::read(&lock_path).unwrap();
            let error = match prepare(&fixture.config(), &Operation::UpdateAll) {
                Ok(_) => panic!("accepted still-broken upstream plugin"),
                Err(error) => error,
            };
            assert!(
                error.contains("cannot load updated plugin manifest"),
                "{error}"
            );
            assert_eq!(fs::read(&lock_path).unwrap(), broken_lock);

            fs::write(
                work.join("plugin.toml"),
                "id='gitbroken'\nversion='1'\napi_version=1\n",
            )
            .unwrap();
            fs::write(
                work.join("init.lua"),
                "return {items={{id='time',content={type='text',text='fixed'}}}}",
            )
            .unwrap();
            run(&work, &["add", "."]);
            run(&work, &["commit", "-m", "fixed v2"]);
            run(&work, &["push"]);
            let candidate = prepare(&fixture.config(), &Operation::UpdateAll).unwrap();
            let fixed = candidate
                .inspection
                .report
                .packages
                .iter()
                .find(|p| p.id.as_deref() == Some("gitbroken"))
                .unwrap();
            assert_eq!(item_text(&fixed.items[0]), "fixed");
            let unrelated = candidate
                .inspection
                .report
                .packages
                .iter()
                .find(|p| p.id.as_deref() == Some("brokenlocal"))
                .unwrap();
            assert!(unrelated.error.is_some());
            assert!(candidate
                .inspection
                .report
                .layout_error
                .as_deref()
                .is_some_and(|error| error.contains("partial")));
            candidate.publication.commit().unwrap();
            assert_ne!(fs::read(&lock_path).unwrap(), broken_lock);
            assert_eq!(fs::read_to_string(fixture.config()).unwrap(), config);
        });
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn update_all_stages_multiple_git_plugins_as_one_candidate() {
        use std::process::Command;
        let fixture = Fixture::new();
        let remotes = fixture.0.join("remotes");
        fs::create_dir(&remotes).unwrap();
        let run = |cwd: &Path, args: &[&str]| {
            let result = Command::new("git")
                .current_dir(cwd)
                .args(args)
                .output()
                .unwrap();
            assert!(
                result.status.success(),
                "git {args:?}: {}",
                String::from_utf8_lossy(&result.stderr)
            );
        };
        for name in ["one", "two"] {
            let remote = remotes.join(format!("{name}.git"));
            let work = fixture.0.join(format!("work-{name}"));
            fs::create_dir(&work).unwrap();
            run(&fixture.0, &["init", "--bare", remote.to_str().unwrap()]);
            run(&work, &["init"]);
            run(&work, &["config", "user.email", "test@example.com"]);
            run(&work, &["config", "user.name", "Test"]);
            run(&work, &["branch", "-M", "main"]);
            run(
                &work,
                &["remote", "add", "origin", remote.to_str().unwrap()],
            );
            fs::write(
                work.join("plugin.toml"),
                format!("id='{name}'\nversion='1'\napi_version=1\n"),
            )
            .unwrap();
            fs::write(
                work.join("init.lua"),
                "return {items={{id='item',content={type='text',text='v1'}}}}",
            )
            .unwrap();
            run(&work, &["add", "."]);
            run(&work, &["commit", "-m", "v1"]);
            run(&work, &["push", "-u", "origin", "main"]);
            run(
                &fixture.0,
                &[
                    "--git-dir",
                    remote.to_str().unwrap(),
                    "symbolic-ref",
                    "HEAD",
                    "refs/heads/main",
                ],
            );
        }
        fs::write(fixture.config(), "# keep\npackages=['clock','git:github.com/test/one','git:github.com/test/two']\n[plugins.clock]\nformat='suggested' # user\n[layout]\nleft=['one.item','two.item','clock.time']\n").unwrap();
        let rewrite_path = PathBuf::from(format!("{}/", remotes.display()));
        packages::with_test_rewrite("https://github.com/test/", &rewrite_path, || {
            let initial = prepare(&fixture.config(), &Operation::UpdateAll).unwrap();
            initial.publication.commit().unwrap();
            let config = fs::read(fixture.config()).unwrap();
            let lock_path = fixture.0.join(".config.toml.barman.lock");
            let lock_v1 = fs::read(&lock_path).unwrap();
            for name in ["one", "two"] {
                let work = fixture.0.join(format!("work-{name}"));
                fs::write(
                    work.join("init.lua"),
                    "return {items={{id='item',content={type='text',text='v2'}}}}",
                )
                .unwrap();
                run(&work, &["add", "."]);
                run(&work, &["commit", "-m", "v2"]);
                run(&work, &["push"]);
            }
            let candidate = prepare(&fixture.config(), &Operation::UpdateAll).unwrap();
            assert_eq!(fs::read(&lock_path).unwrap(), lock_v1);
            for name in ["one", "two"] {
                let package = candidate
                    .inspection
                    .report
                    .packages
                    .iter()
                    .find(|p| p.id.as_deref() == Some(name))
                    .unwrap();
                assert_eq!(item_text(&package.items[0]), "v2");
            }
            candidate.publication.commit().unwrap();
            let lock_v2 = fs::read(&lock_path).unwrap();
            assert_ne!(lock_v2, lock_v1);
            assert_eq!(fs::read(fixture.config()).unwrap(), config);
            for (name, body) in [
                (
                    "one",
                    "return {items={{id='item',content={type='text',text='v3'}}}}",
                ),
                ("two", "return {items={{id='wrong',content={type='row'}}}}"),
            ] {
                let work = fixture.0.join(format!("work-{name}"));
                fs::write(work.join("init.lua"), body).unwrap();
                run(&work, &["add", "."]);
                run(&work, &["commit", "-m", "v3"]);
                run(&work, &["push"]);
            }
            let error = match prepare(&fixture.config(), &Operation::UpdateAll) {
                Ok(_) => panic!("accepted invalid multi-plugin update"),
                Err(error) => error,
            };
            assert!(error.contains("two.item"), "{error}");
            assert_eq!(fs::read(&lock_path).unwrap(), lock_v2);
            assert_eq!(fs::read(fixture.config()).unwrap(), config);
            assert!(fixture.0.join("clock/plugin.toml").exists());

            let work = fixture.0.join("work-two");
            fs::write(
                work.join("plugin.toml"),
                "id='renamed'\nversion='1'\napi_version=1\n",
            )
            .unwrap();
            run(&work, &["add", "."]);
            run(&work, &["commit", "-m", "renamed"]);
            run(&work, &["push"]);
            let error = match prepare(&fixture.config(), &Operation::UpdateAll) {
                Ok(_) => panic!("accepted changed plugin ID"),
                Err(error) => error,
            };
            assert!(error.contains("ID changed"), "{error}");
            assert_eq!(fs::read(&lock_path).unwrap(), lock_v2);
            fs::rename(remotes.join("two.git"), remotes.join("offline.git")).unwrap();
            let error = match prepare(&fixture.config(), &Operation::UpdateAll) {
                Ok(_) => panic!("accepted missing remote"),
                Err(error) => error,
            };
            assert!(error.contains("fetch"), "{error}");
            assert_eq!(fs::read(&lock_path).unwrap(), lock_v2);
            let (_, locked) =
                crate::load_resolved_config(&fixture.config(), packages::Mode::ReadOnly).unwrap();
            for path in &locked.unwrap().paths[1..] {
                assert!(fs::read_to_string(path.join("init.lua"))
                    .unwrap()
                    .contains("v2"));
            }
        });
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn update_all_fetches_each_monorepo_source_once() {
        use std::process::Command;
        let fixture = Fixture::new();
        let remotes = fixture.0.join("remotes");
        fs::create_dir(&remotes).unwrap();
        let run = |cwd: &Path, args: &[&str]| {
            let result = Command::new("git")
                .current_dir(cwd)
                .args(args)
                .output()
                .unwrap();
            assert!(
                result.status.success(),
                "git {args:?}: {}",
                String::from_utf8_lossy(&result.stderr)
            );
        };
        let remote = remotes.join("mono.git");
        let work = fixture.0.join("work-mono");
        fs::create_dir(&work).unwrap();
        run(&fixture.0, &["init", "--bare", remote.to_str().unwrap()]);
        run(&work, &["init"]);
        run(&work, &["config", "user.email", "test@example.com"]);
        run(&work, &["config", "user.name", "Test"]);
        run(&work, &["branch", "-M", "main"]);
        run(
            &work,
            &["remote", "add", "origin", remote.to_str().unwrap()],
        );
        for name in ["one", "two"] {
            let plugin = work.join(name);
            fs::create_dir_all(&plugin).unwrap();
            fs::write(
                plugin.join("plugin.toml"),
                format!("id='{name}'\nversion='1'\napi_version=1\n"),
            )
            .unwrap();
            fs::write(
                plugin.join("init.lua"),
                "return {items={{id='item',content={type='text',text='v1'}}}}",
            )
            .unwrap();
        }
        run(&work, &["add", "."]);
        run(&work, &["commit", "-m", "v1"]);
        run(&work, &["push", "-u", "origin", "main"]);
        run(
            &fixture.0,
            &[
                "--git-dir",
                remote.to_str().unwrap(),
                "symbolic-ref",
                "HEAD",
                "refs/heads/main",
            ],
        );
        fs::write(
            fixture.config(),
            "packages=[{source='git:github.com/test/mono',plugins=['one','two']}]\n[layout]\nleft=['one.item','two.item']\n",
        )
        .unwrap();
        let rewrite_path = PathBuf::from(format!("{}/", remotes.display()));
        packages::with_test_rewrite("https://github.com/test/", &rewrite_path, || {
            prepare(&fixture.config(), &Operation::UpdateAll)
                .unwrap()
                .publication
                .commit()
                .unwrap();
            let lock_path = fixture.0.join(".config.toml.barman.lock");
            let old_lock = fs::read(&lock_path).unwrap();
            fs::write(
                work.join("two/plugin.toml"),
                "id='renamed'\nversion='1'\napi_version=1\n",
            )
            .unwrap();
            run(&work, &["add", "."]);
            run(&work, &["commit", "-m", "rename sibling"]);
            run(&work, &["push"]);
            let error = match prepare(&fixture.config(), &Operation::Update { id: "one".into() }) {
                Ok(_) => panic!("sibling identity change was accepted"),
                Err(error) => error,
            };
            assert!(error.contains("updated plugin ID changed"), "{error}");
            assert_eq!(fs::read(&lock_path).unwrap(), old_lock);
            fs::write(
                work.join("two/plugin.toml"),
                "id='two'\nversion='1'\napi_version=1\n",
            )
            .unwrap();
            for name in ["one", "two"] {
                fs::write(
                    work.join(name).join("init.lua"),
                    "return {items={{id='item',content={type='text',text='v2'}}}}",
                )
                .unwrap();
            }
            run(&work, &["add", "."]);
            run(&work, &["commit", "-m", "v2"]);
            run(&work, &["push"]);
            let progress_lines = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
            let sink = std::sync::Arc::clone(&progress_lines);
            let candidate = prepare_with_progress(
                &fixture.config(),
                &Operation::UpdateAll,
                Some(std::sync::Arc::new(move |line: String| {
                    sink.lock().unwrap().push(line);
                })),
                true,
            )
            .unwrap();
            let progress = progress_lines.lock().unwrap().join("");
            assert_eq!(progress.matches("Cloning ").count(), 1, "{progress}");
            assert_eq!(progress.matches("$ git clone").count(), 1, "{progress}");
            assert_eq!(progress.matches("$ git ls-remote").count(), 1, "{progress}");
            assert!(
                progress.contains("Updating source `git:github.com/test/mono` (2 plugins)"),
                "{progress}"
            );
            for name in ["one", "two"] {
                let package = candidate
                    .inspection
                    .report
                    .packages
                    .iter()
                    .find(|p| p.id.as_deref() == Some(name))
                    .unwrap();
                assert_eq!(item_text(&package.items[0]), "v2");
            }
            candidate.publication.commit().unwrap();
        });
    }

    #[cfg(target_os = "macos")]
    fn legacy_monorepo_fixture() -> (Fixture, PathBuf) {
        use std::process::Command;
        let fixture = Fixture::new();
        let remotes = fixture.0.join("remotes");
        fs::create_dir(&remotes).unwrap();
        let run = |cwd: &Path, args: &[&str]| {
            let result = Command::new("git")
                .current_dir(cwd)
                .args(args)
                .output()
                .unwrap();
            assert!(
                result.status.success(),
                "git {args:?}: {}",
                String::from_utf8_lossy(&result.stderr)
            );
        };
        let remote = remotes.join("mono.git");
        let work = fixture.0.join("work-mono");
        fs::create_dir(&work).unwrap();
        run(&fixture.0, &["init", "--bare", remote.to_str().unwrap()]);
        run(&work, &["init"]);
        run(&work, &["config", "user.email", "test@example.com"]);
        run(&work, &["config", "user.name", "Test"]);
        run(&work, &["branch", "-M", "main"]);
        run(
            &work,
            &["remote", "add", "origin", remote.to_str().unwrap()],
        );
        for name in ["one", "two"] {
            let plugin = work.join("plugins").join(name);
            fs::create_dir_all(&plugin).unwrap();
            fs::write(
                plugin.join("plugin.toml"),
                format!("id='{name}'\nversion='1'\napi_version=1\n"),
            )
            .unwrap();
            fs::write(
                plugin.join("init.lua"),
                "return {items={{id='item',content={type='text',text='v1'}}}}",
            )
            .unwrap();
        }
        run(&work, &["add", "."]);
        run(&work, &["commit", "-m", "v1"]);
        run(&work, &["push", "-u", "origin", "main"]);
        run(
            &fixture.0,
            &[
                "--git-dir",
                remote.to_str().unwrap(),
                "symbolic-ref",
                "HEAD",
                "refs/heads/main",
            ],
        );
        let rewrite_path = PathBuf::from(format!("{}/", remotes.display()));
        packages::with_test_rewrite("https://github.com/test/", &rewrite_path, || {
            let old_sources = [
                "git:github.com/test/mono/plugins/one".to_string(),
                "git:github.com/test/mono/plugins/two".to_string(),
            ];
            packages::prepare(&fixture.config(), &old_sources, packages::Mode::Install)
                .unwrap()
                .commit()
                .unwrap();
        });
        fs::write(
            fixture.config(),
            "packages=[{source='git:github.com/test/mono',plugins=['one','two']}]\n[layout]\nleft=['one.item','two.item']\n",
        )
        .unwrap();
        (fixture, work)
    }

    #[cfg(target_os = "macos")]
    fn push_root_layout_v2(work: &Path) {
        use std::process::Command;
        fs::remove_dir_all(work.join("plugins")).unwrap();
        for name in ["one", "two"] {
            let plugin = work.join(name);
            fs::create_dir_all(&plugin).unwrap();
            fs::write(
                plugin.join("plugin.toml"),
                format!("id='{name}'\nversion='1'\napi_version=1\n"),
            )
            .unwrap();
            fs::write(
                plugin.join("init.lua"),
                "return {items={{id='item',content={type='text',text='v2'}}}}",
            )
            .unwrap();
        }
        for args in [vec!["add", "-A"], vec!["commit", "-m", "v2"], vec!["push"]] {
            let result = Command::new("git")
                .current_dir(work)
                .args(&args)
                .output()
                .unwrap();
            assert!(
                result.status.success(),
                "git {args:?}: {}",
                String::from_utf8_lossy(&result.stderr)
            );
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn update_all_recovers_from_legacy_plugins_layout_pin() {
        let (fixture, work) = legacy_monorepo_fixture();
        push_root_layout_v2(&work);
        let rewrite_path = PathBuf::from(format!("{}/", fixture.0.join("remotes").display()));
        packages::with_test_rewrite("https://github.com/test/", &rewrite_path, || {
            let lock_path = fixture.0.join(".config.toml.barman.lock");
            let before = fs::read(&lock_path).unwrap();
            let candidate = prepare(&fixture.config(), &Operation::UpdateAll).unwrap();
            for name in ["one", "two"] {
                let package = candidate
                    .inspection
                    .report
                    .packages
                    .iter()
                    .find(|p| p.id.as_deref() == Some(name))
                    .unwrap();
                assert_eq!(item_text(&package.items[0]), "v2");
            }
            candidate.publication.commit().unwrap();
            assert_ne!(fs::read(&lock_path).unwrap(), before);
        });
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn update_one_recovers_from_legacy_plugins_layout_pin() {
        let (fixture, work) = legacy_monorepo_fixture();
        push_root_layout_v2(&work);
        let rewrite_path = PathBuf::from(format!("{}/", fixture.0.join("remotes").display()));
        packages::with_test_rewrite("https://github.com/test/", &rewrite_path, || {
            let candidate =
                prepare(&fixture.config(), &Operation::Update { id: "one".into() }).unwrap();
            for name in ["one", "two"] {
                let package = candidate
                    .inspection
                    .report
                    .packages
                    .iter()
                    .find(|p| p.id.as_deref() == Some(name))
                    .unwrap();
                assert_eq!(item_text(&package.items[0]), "v2");
            }
            candidate.publication.commit().unwrap();
        });
    }

    #[test]
    fn update_all_keeps_absent_or_unchanged_lock_for_local_packages() {
        let fixture = Fixture::new();
        fs::write(
            fixture.config(),
            "packages=['clock']\n[plugins.clock]\nformat='suggested'\n",
        )
        .unwrap();
        let original = fs::read(fixture.config()).unwrap();
        let lock = fixture.0.join(".config.toml.barman.lock");
        prepare(&fixture.config(), &Operation::UpdateAll)
            .unwrap()
            .publication
            .commit()
            .unwrap();
        assert!(!lock.exists());
        assert_eq!(fs::read(fixture.config()).unwrap(), original);
        let lock_bytes = b"version=1\n[packages]\n# retain formatting\n";
        fs::write(&lock, lock_bytes).unwrap();
        prepare(&fixture.config(), &Operation::UpdateAll)
            .unwrap()
            .publication
            .commit()
            .unwrap();
        assert_eq!(fs::read(&lock).unwrap(), lock_bytes);
    }

    #[test]
    fn defaults_only_local_update_does_not_create_lock() {
        let fixture = Fixture::new();
        fs::remove_file(fixture.config()).unwrap();
        fs::write(
            fixture.0.join("default.toml"),
            "packages=['clock']\n[plugins.clock]\nformat='suggested'\n",
        )
        .unwrap();
        prepare(&fixture.config(), &Operation::UpdateAll)
            .unwrap()
            .publication
            .commit()
            .unwrap();
        assert!(fixture.config().exists());
        assert!(!fixture.0.join(".config.toml.barman.lock").exists());
    }

    #[test]
    fn update_rejects_local_source() {
        let fixture = Fixture::new();
        fs::write(
            fixture.config(),
            "packages=['clock']\n[plugins.clock]\nformat='suggested'\n",
        )
        .unwrap();
        let error = match prepare(&fixture.config(), &Operation::Update { id: "clock".into() }) {
            Err(error) => error,
            Ok(_) => panic!("updated local source"),
        };
        assert!(error.contains("local"));
    }

    #[test]
    fn add_preserves_existing_user_values_when_seeding() {
        let fixture = Fixture::new();
        fs::write(fixture.config(), "packages=[]\n[plugins.clock]\nformat='user' # keep\n[plugins.clock.nested]\nchosen=9\n").unwrap();
        fs::write(
            fixture.0.join("clock/config.toml"),
            "[plugins.clock]\nformat='suggested'\n[plugins.clock.nested]\nchosen=1\nadded=true\n",
        )
        .unwrap();
        fs::write(fixture.0.join("clock/init.lua"), "return {init=function(c) assert(c.format=='user' and c.nested.chosen==9 and c.nested.added==true) end,items={{id='time',content={type='row'}}}}").unwrap();
        let candidate = prepare(&fixture.config(), &fixture.operation()).unwrap();
        candidate.publication.commit().unwrap();
        let text = fs::read_to_string(fixture.config()).unwrap();
        assert!(text.contains("format='user' # keep"));
        let config: Config = toml::from_str(&text).unwrap();
        assert_eq!(
            config.plugins["clock"]["nested"]["chosen"].as_integer(),
            Some(9)
        );
        assert_eq!(
            config.plugins["clock"]["nested"]["added"].as_bool(),
            Some(true)
        );
    }

    #[test]
    fn add_rejects_bad_suggested_layout_without_publication() {
        let fixture = Fixture::new();
        fs::write(
            fixture.0.join("clock/config.toml"),
            "[layout]\nright=['clock.missing']\n",
        )
        .unwrap();
        fs::write(
            fixture.0.join("clock/init.lua"),
            "return {items={{id='time',content={type='row'}}}}",
        )
        .unwrap();
        let before = fs::read(fixture.config()).unwrap();
        let error = match prepare(&fixture.config(), &fixture.operation()) {
            Ok(_) => panic!("accepted invalid layout"),
            Err(error) => error,
        };
        assert!(error.contains("clock.missing"), "{error}");
        assert_eq!(fs::read(fixture.config()).unwrap(), before);
        assert!(!fixture.0.join(".config.toml.barman.lock").exists());
    }
    #[test]
    fn install_without_suggestions_uses_declared_positions_and_appends() {
        let fixture = Fixture::new();
        fs::remove_file(fixture.0.join("clock/config.toml")).unwrap();
        let other = fixture.0.join("other");
        fs::create_dir(&other).unwrap();
        fs::write(
            other.join("plugin.toml"),
            "id='other'\nversion='1'\napi_version=1\n",
        )
        .unwrap();
        fs::write(
            other.join("init.lua"),
            "return {items={{id='one',content={type='row'}}}}",
        )
        .unwrap();
        fs::write(
            fixture.0.join("clock/init.lua"),
            "return {items={{id='time',position='right',content={type='row'}},{id='hidden',position='center',visible=false,content={type='row'}}}}",
        )
        .unwrap();
        fs::write(
            fixture.config(),
            "packages=['other']\n[layout]\nleft=['other.one']\n",
        )
        .unwrap();
        let candidate = prepare(&fixture.config(), &fixture.operation()).unwrap();
        assert_eq!(candidate.config.layout.left, ["other.one"]);
        assert_eq!(candidate.config.layout.center, ["clock.hidden"]);
        assert_eq!(candidate.config.layout.right, ["clock.time"]);
    }
    #[test]
    fn remove_keeps_plugin_cache_directory() {
        let fixture = Fixture::new();
        let candidate = prepare(&fixture.config(), &fixture.operation()).unwrap();
        candidate.publication.commit().unwrap();
        let cache_dir = fixture.0.join(".barman-test-cache/clock");
        fs::create_dir_all(&cache_dir).unwrap();
        fs::write(cache_dir.join("downloaded.aiff"), b"cached audio").unwrap();

        let removal =
            prepare(&fixture.config(), &Operation::Remove { id: "clock".into() }).unwrap();
        removal.publication.commit().unwrap();
        assert_eq!(
            fs::read(cache_dir.join("downloaded.aiff")).unwrap(),
            b"cached audio",
            "plugin removal must not delete the plugin cache directory"
        );
    }
    #[cfg(target_os = "macos")]
    #[test]
    fn monorepo_collection_installs_updates_and_removes_selected_plugins() {
        use std::process::Command;
        let fixture = Fixture::new();
        let repo = fixture.0.join("monorepo.git");
        let work = fixture.0.join("monorepo-work");
        fs::create_dir(&work).unwrap();
        let run = |cwd: &Path, args: &[&str]| {
            let output = Command::new("git")
                .current_dir(cwd)
                .args(args)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "git {args:?}: {}",
                String::from_utf8_lossy(&output.stderr)
            );
        };
        run(&fixture.0, &["init", "--bare", repo.to_str().unwrap()]);
        run(&work, &["init"]);
        run(&work, &["config", "user.email", "test@example.com"]);
        run(&work, &["config", "user.name", "Test"]);
        run(&work, &["branch", "-M", "main"]);
        run(&work, &["remote", "add", "origin", repo.to_str().unwrap()]);
        for (id, text) in [("one", "v1-one"), ("two", "v1-two")] {
            let dir = work.join(id);
            fs::create_dir_all(&dir).unwrap();
            fs::write(
                dir.join("plugin.toml"),
                format!("id='{id}'\nversion='1'\napi_version=1\n"),
            )
            .unwrap();
            fs::write(
                dir.join("init.lua"),
                format!("return {{items={{{{id='item',content={{type='text',text='{text}'}}}}}}}}"),
            )
            .unwrap();
        }
        let push = |message: &str| {
            run(&work, &["add", "."]);
            run(&work, &["commit", "-m", message]);
            run(&work, &["push", "-u", "origin", "main"]);
        };
        push("v1");
        run(
            &fixture.0,
            &[
                "--git-dir",
                repo.to_str().unwrap(),
                "symbolic-ref",
                "HEAD",
                "refs/heads/main",
            ],
        );
        packages::with_test_rewrite("https://github.com/test/monorepo.git", &repo, || {
            let first = Operation::Install {
                source: "github:test/monorepo/one".into(),
                widgets: Vec::new(),
            };
            let candidate = prepare(&fixture.config(), &first).unwrap();
            candidate.publication.commit().unwrap();
            let config = fs::read_to_string(fixture.config()).unwrap();
            let parsed: Config = toml::from_str(&config).unwrap();
            assert_eq!(
                parsed.packages,
                [PackageSpec::Collection {
                    source: "github:test/monorepo".into(),
                    plugins: vec!["one".into()],
                }]
            );
            let lock_path = fixture.0.join(".config.toml.barman.lock");
            let lock = fs::read_to_string(&lock_path).unwrap();
            assert!(
                lock.contains("[packages.\"git:github.com/test/monorepo\"]"),
                "{lock}"
            );

            let second = Operation::Install {
                source: "github:test/monorepo/two".into(),
                widgets: Vec::new(),
            };
            let candidate = prepare(&fixture.config(), &second).unwrap();
            assert_eq!(
                candidate.config.packages,
                [PackageSpec::Collection {
                    source: "github:test/monorepo".into(),
                    plugins: vec!["one".into(), "two".into()],
                }]
            );
            candidate.publication.commit().unwrap();
            let lock = fs::read_to_string(&lock_path).unwrap();
            assert_eq!(lock.matches("[packages.").count(), 1, "{lock}");

            for (id, text) in [("one", "v2-one"), ("two", "v2-two")] {
                let dir = work.join(id);
                fs::write(
                    dir.join("init.lua"),
                    format!(
                        "return {{items={{{{id='item',content={{type='text',text='{text}'}}}}}}}}"
                    ),
                )
                .unwrap();
            }
            push("v2");
            let candidate =
                prepare(&fixture.config(), &Operation::Update { id: "one".into() }).unwrap();
            let texts: Vec<_> = candidate
                .inspection
                .report
                .packages
                .iter()
                .map(|package| item_text(&package.items[0]))
                .collect();
            assert_eq!(texts, ["v2-one", "v2-two"]);
            candidate.publication.commit().unwrap();
            let lock_v2 = fs::read_to_string(&lock_path).unwrap();
            assert_ne!(lock_v2, lock);

            let removed =
                prepare(&fixture.config(), &Operation::Remove { id: "one".into() }).unwrap();
            assert_eq!(
                removed.config.packages,
                [PackageSpec::Collection {
                    source: "github:test/monorepo".into(),
                    plugins: vec!["two".into()],
                }]
            );
            assert_eq!(removed.config.layout.right, ["two.item"]);
            assert_eq!(removed.inspection.report.packages.len(), 1);
            removed.publication.commit().unwrap();
            let parsed: Config =
                toml::from_str(&fs::read_to_string(fixture.config()).unwrap()).unwrap();
            assert_eq!(
                parsed.packages,
                [PackageSpec::Collection {
                    source: "github:test/monorepo".into(),
                    plugins: vec!["two".into()],
                }]
            );

            let last = prepare(&fixture.config(), &Operation::Remove { id: "two".into() }).unwrap();
            assert!(last.config.packages.is_empty());
            last.publication.commit().unwrap();
        });
    }
}
