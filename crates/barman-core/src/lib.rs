use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashSet},
    fs,
    path::{Path, PathBuf},
};
use thiserror::Error;

pub mod style;
pub use style::*;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LayeredDefaults {
    /// Plugin settings that came from a lower-priority defaults file and
    /// therefore may be ignored if the user overrides packages to remove them.
    pub plugins: HashSet<String>,
    /// Style overrides that came from a lower-priority defaults file.
    pub style: HashSet<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    #[serde(default)]
    pub packages: Vec<String>,
    #[serde(default)]
    pub plugins: BTreeMap<String, toml::Value>,
    #[serde(default)]
    pub layout: Layout,
    #[serde(default)]
    pub theme: Theme,
    #[serde(default)]
    pub style: BTreeMap<String, ItemStyleOverride>,
    #[serde(default)]
    pub bar: BarConfig,
    #[serde(skip)]
    pub layered_defaults: LayeredDefaults,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct BarConfig {
    #[serde(default = "default_bar_height")]
    pub height: u32,
    #[serde(default = "default_bar_padding")]
    pub padding: u32,
    #[serde(default = "default_bar_background")]
    pub background: String,
    #[serde(default = "default_bar_foreground")]
    pub foreground: String,
}

impl Default for BarConfig {
    fn default() -> Self {
        Self {
            height: default_bar_height(),
            padding: default_bar_padding(),
            background: default_bar_background(),
            foreground: default_bar_foreground(),
        }
    }
}

fn default_bar_height() -> u32 {
    26
}
fn default_bar_padding() -> u32 {
    8
}
fn default_bar_background() -> String {
    "#1e1e1e".into()
}
fn default_bar_foreground() -> String {
    "#ffffff".into()
}

pub fn validate_bar_config(bar: &BarConfig) -> Result<(), Error> {
    if !(1..=512).contains(&bar.height) {
        return Err(Error::Bar(
            "bar.height must be between 1 and 512 points".into(),
        ));
    }
    if bar.padding > 256 {
        return Err(Error::Bar("bar.padding must not exceed 256 points".into()));
    }
    for (name, value) in [
        ("bar.background", &bar.background),
        ("bar.foreground", &bar.foreground),
    ] {
        if !valid_color(value) {
            return Err(Error::Bar(format!(
                "{name} must be a #RRGGBB or #RRGGBBAA color"
            )));
        }
    }
    Ok(())
}

pub fn valid_color(value: &str) -> bool {
    let hex = value.strip_prefix('#').unwrap_or("");
    matches!(hex.len(), 6 | 8) && hex.bytes().all(|byte| byte.is_ascii_hexdigit())
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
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
impl Manifest {
    /// Reserved plugin-default setting for opt-in animation event delivery.
    /// Invalid values are rejected by plugin loading; absent values disable it.
    pub fn animation_interval_ms(&self) -> Result<Option<u64>, String> {
        let Some(defaults) = self.defaults.as_ref() else {
            return Ok(None);
        };
        let Some(value) = defaults
            .as_table()
            .and_then(|table| table.get("animation_interval_ms"))
        else {
            return Ok(None);
        };
        let Some(interval) = value.as_integer() else {
            return Err(
                "defaults.animation_interval_ms must be an integer between 50 and 3600000".into(),
            );
        };
        if !(50..=3_600_000).contains(&interval) {
            return Err(
                "defaults.animation_interval_ms must be an integer between 50 and 3600000".into(),
            );
        }
        Ok(Some(interval as u64))
    }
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

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Item {
    pub id: String,
    #[serde(default)]
    pub position: Position,
    #[serde(default)]
    pub content: Content,
    #[serde(default = "yes")]
    pub visible: bool,
    #[serde(default)]
    pub padding: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub foreground: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background: Option<String>,
    #[serde(default, skip_serializing_if = "Style::is_empty")]
    pub style: Style,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub states: BTreeMap<String, Style>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub menu: Vec<MenuItemSpec>,
}
fn yes() -> bool {
    true
}
impl Item {
    pub fn qualified_id(&self, plugin: &str) -> String {
        format!("{plugin}.{}", self.id)
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ItemUpdate {
    pub id: String,
    #[serde(default)]
    pub position: Option<Position>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content: Option<Content>,
    #[serde(default)]
    pub visible: Option<bool>,
    #[serde(default)]
    pub padding: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub foreground: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub style: Option<Style>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub states: Option<BTreeMap<String, Style>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub menu: Option<Vec<MenuItemSpec>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PluginEvent {
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub button: Option<u32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub modifiers: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<String>,
}

impl From<&str> for PluginEvent {
    fn from(value: &str) -> Self {
        if value == "tick" {
            Self::tick()
        } else {
            Self {
                kind: value.into(),
                item: None,
                button: None,
                modifiers: Vec::new(),
                action: None,
            }
        }
    }
}

impl From<&String> for PluginEvent {
    fn from(value: &String) -> Self {
        value.as_str().into()
    }
}

impl From<String> for PluginEvent {
    fn from(value: String) -> Self {
        value.as_str().into()
    }
}

impl PluginEvent {
    pub fn tick() -> Self {
        Self {
            kind: "tick".into(),
            item: None,
            button: None,
            modifiers: Vec::new(),
            action: None,
        }
    }
    pub fn animation() -> Self {
        Self {
            kind: "animation".into(),
            item: None,
            button: None,
            modifiers: Vec::new(),
            action: None,
        }
    }
    pub fn item(kind: &str, item: &str) -> Self {
        Self {
            kind: kind.into(),
            item: Some(item.into()),
            button: None,
            modifiers: Vec::new(),
            action: None,
        }
    }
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
    #[error("invalid bar configuration: {0}")]
    Bar(String),
    #[error("invalid style: {0}")]
    Style(String),
    #[error("layout references unknown item `{0}`")]
    UnknownItem(String),
    #[error("layout contains duplicate item `{0}`")]
    DuplicateItem(String),
    #[error("invalid item: {0}")]
    Item(String),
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
pub fn validate_layout_groups(
    layout: &Layout,
    items: &[(String, Item)],
) -> Result<[Vec<String>; 3], Error> {
    let mut ids = HashSet::new();
    for (plugin, item) in items {
        ids.insert(item.qualified_id(plugin));
    }
    let mut groups: [Vec<String>; 3] = std::array::from_fn(|_| Vec::new());
    let source = [&layout.left, &layout.center, &layout.right];
    let mut seen = HashSet::new();
    for (index, group) in source.into_iter().enumerate() {
        for id in group {
            if !ids.contains(id) {
                return Err(Error::UnknownItem(id.clone()));
            }
            if !seen.insert(id.clone()) {
                return Err(Error::DuplicateItem(id.clone()));
            }
            groups[index].push(id.clone());
        }
    }
    Ok(groups)
}

pub fn validate_layout(layout: &Layout, items: &[(String, Item)]) -> Result<Vec<String>, Error> {
    Ok(validate_layout_groups(layout, items)?
        .into_iter()
        .flatten()
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn animation_interval_is_reserved_in_defaults_and_requires_minimum_integer() {
        let manifest = |defaults: &str| Manifest {
            id: "test".into(),
            version: "1".into(),
            api_version: 1,
            entrypoint: "init.lua".into(),
            defaults: Some(toml::from_str(defaults).unwrap()),
        };
        assert_eq!(manifest("x = 1").animation_interval_ms().unwrap(), None);
        assert_eq!(
            manifest("animation_interval_ms = 50")
                .animation_interval_ms()
                .unwrap(),
            Some(50)
        );
        assert_eq!(
            manifest("animation_interval_ms = 3")
                .animation_interval_ms()
                .unwrap_err(),
            "defaults.animation_interval_ms must be an integer between 50 and 3600000"
        );
        assert!(manifest("animation_interval_ms = 9223372036854775807")
            .animation_interval_ms()
            .is_err());
        assert!(manifest("animation_interval_ms = '50'")
            .animation_interval_ms()
            .is_err());
    }
    fn item(id: &str) -> Item {
        Item {
            id: id.into(),
            position: Position::Right,
            content: Content::default(),
            visible: true,
            padding: 0,
            foreground: None,
            background: None,
            style: Style::default(),
            states: BTreeMap::new(),
            state: None,
            menu: Vec::new(),
        }
    }
    #[test]
    fn content_validation_rejects_bad_styles_icons_depth_and_leaf_counts() {
        let content = Content::Column {
            gap: Some(1),
            align: None,
            children: vec![
                Content::Text {
                    text: "one".into(),
                    style: ContentStyle::default(),
                },
                Content::Icon {
                    icon: "●".into(),
                    style: ContentStyle {
                        foreground: Some("#ff0000".into()),
                        ..Default::default()
                    },
                },
            ],
        };
        assert!(validate_content(&content).is_ok());
        assert!(matches!(
            validate_content(&Content::Text {
                text: "bad".into(),
                style: ContentStyle {
                    foreground: Some("red".into()),
                    ..Default::default()
                },
            }),
            Err(Error::Style(_))
        ));
        assert!(matches!(
            validate_content(&Content::Icon {
                icon: Icon::Structured(IconSpec {
                    kind: IconKind::Glyph,
                    value: String::new(),
                }),
                style: ContentStyle::default(),
            }),
            Err(Error::Style(_))
        ));
        let mut deep = Content::Text {
            text: "x".into(),
            style: ContentStyle::default(),
        };
        for _ in 0..MAX_CONTENT_DEPTH {
            deep = Content::Row {
                gap: None,
                align: None,
                children: vec![deep],
            };
        }
        assert!(matches!(validate_content(&deep), Err(Error::Style(_))));
        let leaves = Content::Column {
            gap: None,
            align: None,
            children: (0..=MAX_CONTENT_LEAVES)
                .map(|_| Content::Text {
                    text: "x".into(),
                    style: ContentStyle::default(),
                })
                .collect(),
        };
        assert!(matches!(validate_content(&leaves), Err(Error::Style(_))));
    }

    #[test]
    fn explicit_layout_keeps_configured_order() {
        let layout = Layout {
            right: vec!["a.x".into(), "b.y".into()],
            ..Layout::default()
        };
        let got =
            validate_layout(&layout, &[("a".into(), item("x")), ("b".into(), item("y"))]).unwrap();
        assert_eq!(got, ["a.x", "b.y"]);
    }
    #[test]
    fn missing_layout_is_empty() {
        assert_eq!(
            validate_layout(&Layout::default(), &[("a".into(), item("x"))]).unwrap(),
            Vec::<String>::new()
        );
    }
    #[test]
    fn explicit_layout_rejects_unknown_and_duplicates() {
        let items = vec![("a".into(), item("x"))];
        let l = Layout {
            left: vec!["a.x".into(), "a.x".into()],
            ..Layout::default()
        };
        assert!(matches!(
            validate_layout(&l, &items),
            Err(Error::DuplicateItem(_))
        ));
    }
    #[test]
    fn explicit_layout_overrides_default_positions_and_preserves_group_order() {
        let mut a = item("a");
        a.position = Position::Right;
        let mut b = item("b");
        b.position = Position::Left;
        let items = vec![("p".into(), a), ("p".into(), b)];
        let layout = Layout {
            left: vec!["p.a".into(), "p.b".into()],
            ..Layout::default()
        };
        assert_eq!(
            validate_layout_groups(&layout, &items).unwrap()[0],
            ["p.a", "p.b"]
        );
    }

    #[test]
    fn bar_config_defaults_and_boundaries_are_validated() {
        let config: Config = toml::from_str("packages=['p']").unwrap();
        assert_eq!(config.bar.height, 26);
        assert_eq!(config.bar.padding, 8);
        validate_bar_config(&config.bar).unwrap();
        assert!(valid_color("#1e2Fff"));
        assert!(valid_color("#1e2Fff80"));
        assert!(!valid_color("#xyzxyz"));
        let mut invalid = config.bar;
        invalid.height = 0;
        assert!(validate_bar_config(&invalid).is_err());
        invalid.height = 513;
        assert!(validate_bar_config(&invalid).is_err());
        invalid.height = 24;
        invalid.padding = 257;
        assert!(validate_bar_config(&invalid).is_err());
        invalid.padding = 8;
        invalid.background = "red".into();
        assert!(validate_bar_config(&invalid).is_err());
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
