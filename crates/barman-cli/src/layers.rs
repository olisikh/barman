//! Layered configuration: optional sibling `default.toml` defaults with the
//! user's `config.toml` applied on top.
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
};

use barman_core::{Config, LayeredDefaults};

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

pub fn merge(
    user_bytes: &[u8],
    defaults_bytes: Option<&[u8]>,
    config_path: &Path,
) -> Result<Config, String> {
    let user = parse_table(user_bytes, config_path)?;
    let (defaults, default_only_plugins, default_only_items) = match defaults_bytes {
        Some(bytes) => {
            let defaults_path = defaults_path(config_path);
            let mut defaults = parse_table(bytes, &defaults_path)?;
            let default_plugins = table_keys(&defaults, "plugins");
            let default_items = table_keys(&defaults, "items");
            let user_plugins = table_keys(&user, "plugins");
            let user_items = table_keys(&user, "items");
            let default_only_plugins = default_plugins.difference(&user_plugins).cloned().collect();
            let default_only_items = default_items.difference(&user_items).cloned().collect();
            merge_tables(&mut defaults, user);
            (defaults, default_only_plugins, default_only_items)
        }
        None => (user, HashSet::new(), HashSet::new()),
    };
    let mut config: Config = toml::Value::Table(defaults)
        .try_into()
        .map_err(|error| format!("invalid layered configuration: {error}"))?;
    config.layered_defaults = LayeredDefaults {
        plugins: default_only_plugins,
        items: default_only_items,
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
[bar.items]
margin = { left = 2, right = 2 }
border = { radius = 4, color = "#ffffff" }
[bar.items.font]
name = "Default"
size = 10
[plugins.clock]
format = "%H"
[items."clock.time".style]
foreground = "#ffffff"
[layout]
left = ["clock.time"]
right = ["one.item"]
"##;
        let user = br##"
packages = ["two"]
[bar]
padding = 4
[bar.items]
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
        assert_eq!(
            config.bar.items.margin,
            Some(barman_core::Insets::Edges(barman_core::InsetEdges {
                left: Some(2),
                right: Some(3),
                ..Default::default()
            }))
        );
        let border = config.bar.items.border.unwrap();
        assert_eq!(border.radius, Some(4));
        assert_eq!(border.stroke_width(), 0);
        assert_eq!(config.layout.left, ["clock.time"]);
        assert!(config.layout.right.is_empty());
        assert_eq!(config.plugins["clock"]["format"].as_str(), Some("%M"));
        assert!(!config.layered_defaults.plugins.contains("clock"));
        assert!(config.layered_defaults.items.contains("clock.time"));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn missing_defaults_keeps_single_layer_behavior() {
        let dir = std::env::temp_dir().join(format!("barman-layers-none-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let config_path = dir.join("config.toml");
        let config = merge(b"packages = [\"one\"]\n", None, &config_path).unwrap();
        assert_eq!(
            config.packages,
            [barman_core::PackageSpec::Single("one".into())]
        );
        assert!(config.layered_defaults.plugins.is_empty());
        assert!(config.layered_defaults.items.is_empty());
        let _ = fs::remove_dir_all(dir);
    }
}
