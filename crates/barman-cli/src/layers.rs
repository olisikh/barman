//! Layered configuration: optional sibling `default.toml` defaults with the
//! user's `config.toml` applied on top. Style tables stay separate so each
//! configuration source is its own cascade layer.
use std::{
    collections::{BTreeMap, HashSet},
    path::{Path, PathBuf},
};

use barman_core::{Config, LayeredDefaults, Style};

use crate::packages;

pub fn defaults_path(config_path: &Path) -> PathBuf {
    let parent = config_path
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    parent.join("default.toml")
}

pub fn read_defaults(config_path: &Path) -> Result<Option<Vec<u8>>, String> {
    let path = defaults_path(config_path);
    match std::fs::symlink_metadata(&path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!("inspect defaults {}: {error}", path.display())),
        Ok(_) => {
            let metadata = std::fs::metadata(&path)
                .map_err(|error| format!("inspect defaults {}: {error}", path.display()))?;
            if !metadata.is_file() {
                return Err(format!("defaults path {} is not a file", path.display()));
            }
            std::fs::read(&path)
                .map(Some)
                .map_err(|error| format!("read defaults {}: {error}", path.display()))
        }
    }
}

fn parse_table(bytes: &[u8], path: &Path) -> Result<toml::Table, String> {
    let text = std::str::from_utf8(bytes)
        .map_err(|error| format!("invalid TOML encoding in {}: {error}", path.display()))?;
    let value: toml::Value = toml::from_str(text)
        .map_err(|error| format!("invalid TOML in {}: {error}", path.display()))?;
    match value {
        toml::Value::Table(table) => Ok(table),
        _ => Err(format!("{} must contain a TOML table", path.display())),
    }
}

fn merge_tables(base: &mut toml::Table, overlay: toml::Table) {
    for (key, value) in overlay {
        match (base.get_mut(&key), value) {
            (Some(toml::Value::Table(base_table)), toml::Value::Table(overlay_table)) => {
                merge_tables(base_table, overlay_table);
            }
            (_, value) => {
                base.insert(key, value);
            }
        }
    }
}

fn table_keys(table: &toml::Table, key: &str) -> HashSet<String> {
    table
        .get(key)
        .and_then(toml::Value::as_table)
        .map(|table| table.keys().cloned().collect())
        .unwrap_or_default()
}

fn style_table(table: &mut toml::Table, path: &Path) -> Result<BTreeMap<String, Style>, String> {
    let Some(value) = table.remove("style") else {
        return Ok(BTreeMap::new());
    };
    value
        .try_into::<BTreeMap<String, Style>>()
        .map_err(|error| format!("invalid style table in {}: {error}", path.display()))
}

pub fn merge(
    user_bytes: &[u8],
    defaults_bytes: Option<&[u8]>,
    config_path: &Path,
) -> Result<Config, String> {
    let mut user = parse_table(user_bytes, config_path)?;
    let user_style = style_table(&mut user, config_path)?;
    let (mut merged, default_style, default_only_plugins) = match defaults_bytes {
        Some(bytes) => {
            let defaults_path = defaults_path(config_path);
            let mut defaults = parse_table(bytes, &defaults_path)?;
            let default_style = style_table(&mut defaults, &defaults_path)?;
            let default_plugins = table_keys(&defaults, "plugins");
            let user_plugins = table_keys(&user, "plugins");
            let default_only_plugins = default_plugins.difference(&user_plugins).cloned().collect();
            merge_tables(&mut defaults, user);
            (defaults, default_style, default_only_plugins)
        }
        None => (user, BTreeMap::new(), HashSet::new()),
    };
    let mut config: Config = toml::Value::Table(std::mem::take(&mut merged))
        .try_into()
        .map_err(|error| format!("invalid layered configuration: {error}"))?;
    config.style = user_style;
    config.default_style = default_style;
    config.layered_defaults = LayeredDefaults {
        plugins: default_only_plugins,
    };
    Ok(config)
}

pub fn load(config_path: &Path) -> Result<Config, String> {
    let user = packages::snapshot(config_path)?;
    let defaults = read_defaults(config_path)?;
    merge(&user, defaults.as_deref(), config_path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use barman_core::{InsetEdges, Insets};
    use std::fs;

    #[test]
    fn merges_tables_deeply_and_replaces_arrays_and_scalars() {
        let dir = std::env::temp_dir().join(format!("barman-layers-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let config_path = dir.join("config.toml");
        let defaults = br##"
packages = ["one"]
[bar]
height = 31
background = "#111111"
[style."item"]
margin = { left = 2, right = 2 }
border = { radius = 4, color = "#ffffff" }
[style."item".font]
name = "Default"
size = 10
[plugins.clock]
format = "%H"
[layout]
left = ["clock.time"]
right = ["one.item"]
"##;
        let user = br##"
packages = ["two"]
[bar]
padding = 4
[style."item"]
margin = { right = 3 }
border = { width = 0 }
[plugins.clock]
format = "%M"
[layout]
right = []
"##;
        let config = merge(user, Some(defaults), &config_path).unwrap();
        assert_eq!(
            config.packages,
            [barman_core::PackageSpec::Single("two".into())]
        );
        assert_eq!(config.bar.height, 31);
        assert_eq!(config.bar.padding, 4);
        assert_eq!(config.layout.left, ["clock.time"]);
        assert!(config.layout.right.is_empty());
        assert_eq!(config.plugins["clock"]["format"].as_str(), Some("%M"));
        assert!(!config.layered_defaults.plugins.contains("clock"));
        let default_item = &config.default_style["item"];
        assert_eq!(
            default_item.margin,
            Some(Insets::Edges(InsetEdges {
                left: Some(2),
                right: Some(2),
                ..Default::default()
            }))
        );
        let border = default_item.border.as_ref().unwrap();
        assert_eq!(border.radius, Some(4));
        assert_eq!(border.stroke_width(), 1);
        let user_item = &config.style["item"];
        assert_eq!(
            user_item.margin,
            Some(Insets::Edges(InsetEdges {
                right: Some(3),
                ..Default::default()
            }))
        );
        assert_eq!(user_item.border.as_ref().unwrap().stroke_width(), 0);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn keeps_default_and_user_styles_as_separate_layers() {
        let dir = std::env::temp_dir().join(format!("barman-layers-style-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let config_path = dir.join("config.toml");
        let defaults = br##"
[style."item"]
foreground = "#111111"
padding = 4
"##;
        let user = br##"
[style."item"]
foreground = "#222222"
"##;
        let config = merge(user, Some(defaults), &config_path).unwrap();
        assert_eq!(
            config.default_style["item"].foreground.as_deref(),
            Some("#111111")
        );
        assert_eq!(config.style["item"].foreground.as_deref(), Some("#222222"));
        assert!(config.default_style["item"].padding.is_some());
        assert!(config.style["item"].padding.is_none());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn missing_defaults_keeps_single_layer_behavior() {
        let dir = std::env::temp_dir().join(format!("barman-layers-none-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let config_path = dir.join("config.toml");
        let config = merge(
            b"packages = [\"one\"]\n[style.\"#status\"]\nforeground = \"#ffffff\"\n",
            None,
            &config_path,
        )
        .unwrap();
        assert_eq!(
            config.packages,
            [barman_core::PackageSpec::Single("one".into())]
        );
        assert!(config.layered_defaults.plugins.is_empty());
        assert!(config.default_style.is_empty());
        assert_eq!(config.style.len(), 1);
        let _ = fs::remove_dir_all(dir);
    }
}
