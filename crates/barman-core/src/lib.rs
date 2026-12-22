use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashSet},
    fs,
    path::{Path, PathBuf},
};
use thiserror::Error;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    #[serde(default)]
    pub packages: Vec<String>,
    #[serde(default)]
    pub plugins: BTreeMap<String, toml::Value>,
    pub layout: Option<Layout>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Layout {
    #[serde(default)]
    pub left: Vec<String>,
    #[serde(default)]
    pub center: Vec<String>,
    #[serde(default)]
    pub right: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub id: String,
    pub version: String,
    pub api_version: u32,
    #[serde(default = "default_entrypoint")]
    pub entrypoint: String,
    #[serde(default)]
    pub defaults: Option<toml::Value>,
}
fn default_entrypoint() -> String {
    "init.lua".into()
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Position {
    Left,
    Center,
    #[default]
    Right,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Item {
    pub id: String,
    #[serde(default)]
    pub position: Position,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub icon: String,
    #[serde(default = "yes")]
    pub visible: bool,
    #[serde(default)]
    pub padding: u32,
    #[serde(default)]
    pub foreground: Option<String>,
    #[serde(default)]
    pub background: Option<String>,
}
fn yes() -> bool {
    true
}
impl Item {
    pub fn qualified_id(&self, plugin: &str) -> String {
        format!("{plugin}.{}", self.id)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ItemUpdate {
    pub id: String,
    #[serde(default)]
    pub position: Option<Position>,
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default)]
    pub visible: Option<bool>,
    #[serde(default)]
    pub padding: Option<u32>,
    #[serde(default)]
    pub foreground: Option<String>,
    #[serde(default)]
    pub background: Option<String>,
}

#[derive(Debug, Error)]
pub enum Error {
    #[error("cannot read {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("invalid TOML in {path}: {source}")]
    Toml {
        path: PathBuf,
        #[source]
        source: toml::de::Error,
    },
    #[error("configuration must list at least one package")]
    EmptyPackages,
    #[error("cannot expand `~` because HOME is not set")]
    HomeUnavailable,
    #[error("duplicate package ID `{0}` in configuration")]
    DuplicatePackage(String),
    #[error(
        "package `{package}` uses unsupported API version {found} (host supports {supported})"
    )]
    ApiVersion {
        package: String,
        found: u32,
        supported: u32,
    },
    #[error("invalid plugin declaration: {0}")]
    Plugin(String),
    #[error("layout references unknown item `{0}`")]
    UnknownItem(String),
    #[error("layout contains duplicate item `{0}`")]
    DuplicateItem(String),
}

pub fn load_config(path: &Path) -> Result<Config, Error> {
    let content = fs::read_to_string(path).map_err(|source| Error::Io {
        path: path.into(),
        source,
    })?;
    toml::from_str(&content).map_err(|source| Error::Toml {
        path: path.into(),
        source,
    })
}
pub fn load_manifest(path: &Path) -> Result<Manifest, Error> {
    let content = fs::read_to_string(path).map_err(|source| Error::Io {
        path: path.into(),
        source,
    })?;
    toml::from_str(&content).map_err(|source| Error::Toml {
        path: path.into(),
        source,
    })
}
pub fn resolve_path(config_path: &Path, package: &str) -> Result<PathBuf, Error> {
    let expanded = if package == "~" {
        PathBuf::from(std::env::var_os("HOME").ok_or(Error::HomeUnavailable)?)
    } else if let Some(rest) = package.strip_prefix("~/") {
        PathBuf::from(std::env::var_os("HOME").ok_or(Error::HomeUnavailable)?).join(rest)
    } else {
        PathBuf::from(package)
    };
    Ok(if expanded.is_absolute() {
        expanded
    } else {
        config_path
            .parent()
            .unwrap_or(Path::new("."))
            .join(expanded)
    })
}
pub fn settings_for<'a>(config: &'a Config, id: &str) -> Option<&'a toml::Value> {
    config.plugins.get(id)
}
pub fn validate_layout(
    layout: Option<&Layout>,
    items: &[(String, Item)],
) -> Result<Vec<String>, Error> {
    let mut ids = HashSet::new();
    for (plugin, item) in items {
        ids.insert(item.qualified_id(plugin));
    }
    let Some(layout) = layout else {
        let mut result = Vec::new();
        for position in [Position::Left, Position::Center, Position::Right] {
            result.extend(
                items
                    .iter()
                    .filter(|(_, item)| item.visible && item.position == position)
                    .map(|(plugin, item)| item.qualified_id(plugin)),
            );
        }
        return Ok(result);
    };
    let mut result = Vec::new();
    let mut seen = HashSet::new();
    for id in layout
        .left
        .iter()
        .chain(&layout.center)
        .chain(&layout.right)
    {
        if !ids.contains(id) {
            return Err(Error::UnknownItem(id.clone()));
        }
        if !seen.insert(id.clone()) {
            return Err(Error::DuplicateItem(id.clone()));
        }
        result.push(id.clone());
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn item(id: &str) -> Item {
        Item {
            id: id.into(),
            position: Position::Right,
            text: String::new(),
            icon: String::new(),
            visible: true,
            padding: 0,
            foreground: None,
            background: None,
        }
    }
    #[test]
    fn default_layout_keeps_declaration_order() {
        let got =
            validate_layout(None, &[("a".into(), item("x")), ("b".into(), item("y"))]).unwrap();
        assert_eq!(got, ["a.x", "b.y"]);
    }
    #[test]
    fn default_layout_groups_by_position_and_preserves_declaration_order() {
        let mut left = item("first");
        left.position = Position::Left;
        let mut center = item("middle");
        center.position = Position::Center;
        let got = validate_layout(
            None,
            &[
                ("p".into(), item("right")),
                ("p".into(), left),
                ("p".into(), center),
            ],
        )
        .unwrap();
        assert_eq!(got, ["p.first", "p.middle", "p.right"]);
    }
    #[test]
    fn explicit_layout_rejects_unknown_and_duplicates() {
        let items = vec![("a".into(), item("x"))];
        let l = Layout {
            left: vec!["a.x".into(), "a.x".into()],
            ..Layout::default()
        };
        assert!(matches!(
            validate_layout(Some(&l), &items),
            Err(Error::DuplicateItem(_))
        ));
    }
    #[test]
    fn config_shape_is_concise() {
        let c: Config = toml::from_str(
            "packages=['~/p']\n[plugins.clock]\nformat='%H'\n[layout]\nright=['clock.time']",
        )
        .unwrap();
        assert_eq!(c.packages.len(), 1);
        assert!(c.plugins.contains_key("clock"));
    }
}
