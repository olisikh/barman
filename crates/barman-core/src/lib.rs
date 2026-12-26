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
    /// Item configuration tables that came from a lower-priority defaults file.
    pub items: HashSet<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum PackageSpec {
    Single(String),
    Collection {
        source: String,
        plugins: Vec<String>,
    },
}

impl<'de> Deserialize<'de> for PackageSpec {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        struct PackageVisitor;
        impl<'de> serde::de::Visitor<'de> for PackageVisitor {
            type Value = PackageSpec;
            fn expecting(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
                formatter.write_str("a package source string or a table with source and plugins")
            }
            fn visit_str<E>(self, value: &str) -> Result<Self::Value, E>
            where
                E: serde::de::Error,
            {
                Ok(PackageSpec::Single(value.to_string()))
            }
            fn visit_string<E>(self, value: String) -> Result<Self::Value, E>
            where
                E: serde::de::Error,
            {
                Ok(PackageSpec::Single(value))
            }
            fn visit_map<A>(self, mut map: A) -> Result<Self::Value, A::Error>
            where
                A: serde::de::MapAccess<'de>,
            {
                let mut source: Option<String> = None;
                let mut plugins: Option<Vec<String>> = None;
                while let Some(key) = map.next_key::<String>()? {
                    match key.as_str() {
                        "source" => {
                            if source.replace(map.next_value()?).is_some() {
                                return Err(serde::de::Error::duplicate_field("source"));
                            }
                        }
                        "plugins" => {
                            if plugins.replace(map.next_value()?).is_some() {
                                return Err(serde::de::Error::duplicate_field("plugins"));
                            }
                        }
                        other => {
                            return Err(serde::de::Error::unknown_field(
                                other,
                                &["source", "plugins"],
                            ));
                        }
                    }
                }
                let source = source.ok_or_else(|| serde::de::Error::missing_field("source"))?;
                let plugins = plugins.ok_or_else(|| serde::de::Error::missing_field("plugins"))?;
                validate_collection(&source, &plugins).map_err(serde::de::Error::custom)?;
                Ok(PackageSpec::Collection { source, plugins })
            }
        }
        deserializer.deserialize_any(PackageVisitor)
    }
}

fn valid_plugin_component(value: &str) -> bool {
    !value.is_empty()
        && value != "."
        && value != ".."
        && !value.starts_with('-')
        && value.bytes().all(|byte| {
            byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_' || byte == b'.'
        })
}

fn validate_collection(source: &str, plugins: &[String]) -> Result<(), String> {
    if source.trim().is_empty() {
        return Err("collection package source must not be empty".into());
    }
    if plugins.is_empty() {
        return Err(format!(
            "collection package `{source}` must select at least one plugin"
        ));
    }
    let mut seen = HashSet::new();
    for plugin in plugins {
        if !valid_plugin_component(plugin) {
            return Err(format!(
                "collection package `{source}` has invalid plugin ID `{plugin}`"
            ));
        }
        if !seen.insert(plugin.as_str()) {
            return Err(format!(
                "collection package `{source}` selects plugin `{plugin}` more than once"
            ));
        }
    }
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EffectivePackage {
    pub spec_index: usize,
    pub source: String,
    pub plugin_id: Option<String>,
}

impl Config {
    pub fn effective_packages(&self) -> Vec<EffectivePackage> {
        let mut effective = Vec::new();
        for (spec_index, spec) in self.packages.iter().enumerate() {
            match spec {
                PackageSpec::Single(source) => effective.push(EffectivePackage {
                    spec_index,
                    source: source.clone(),
                    plugin_id: None,
                }),
                PackageSpec::Collection { source, plugins } => {
                    let root = source.trim_end_matches('/');
                    for plugin in plugins {
                        effective.push(EffectivePackage {
                            spec_index,
                            source: format!("{root}/{plugin}"),
                            plugin_id: Some(plugin.clone()),
                        });
                    }
                }
            }
        }
        effective
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    #[serde(default)]
    pub packages: Vec<PackageSpec>,
    #[serde(default)]
    pub plugins: BTreeMap<String, toml::Value>,
    #[serde(default)]
    pub layout: Layout,
    #[serde(default)]
    pub theme: Theme,
    #[serde(default)]
    pub items: BTreeMap<String, ItemConfig>,
    #[serde(default)]
    pub bar: BarConfig,
    #[serde(skip)]
    pub layered_defaults: LayeredDefaults,
}

#[derive(Debug, Clone, Copy, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum BarDisplays {
    #[default]
    All,
    Active,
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
    #[serde(default)]
    pub displays: BarDisplays,
}

impl Default for BarConfig {
    fn default() -> Self {
        Self {
            height: default_bar_height(),
            padding: default_bar_padding(),
            background: default_bar_background(),
            foreground: default_bar_foreground(),
            displays: BarDisplays::default(),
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

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PopupTrigger {
    #[default]
    Hover,
    Click,
    RightClick,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PopupPlacement {
    #[default]
    Below,
    Above,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Popup {
    #[serde(default)]
    pub trigger: PopupTrigger,
    #[serde(default)]
    pub placement: PopupPlacement,
    #[serde(default)]
    pub content: Content,
    #[serde(default, skip_serializing_if = "Style::is_empty")]
    pub style: Style,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub states: BTreeMap<String, Style>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Item {
    pub id: String,
    #[serde(default)]
    pub position: Position,
    pub content: Content,
    #[serde(default = "yes")]
    pub visible: bool,
    #[serde(default)]
    pub padding: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub foreground: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display: Option<String>,
    #[serde(default, skip_serializing_if = "Style::is_empty")]
    pub style: Style,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub states: BTreeMap<String, Style>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub menu: Vec<MenuItemSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub popup: Option<Popup>,
}
fn yes() -> bool {
    true
}
impl Item {
    pub fn qualified_id(&self, plugin: &str) -> String {
        format!("{plugin}.{}", self.id)
    }
}

/// A display update either sets a selector or clears the existing scope.
/// An omitted update field remains distinct from an explicit `false`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DisplayUpdate {
    Set(String),
    Clear,
}

impl Serialize for DisplayUpdate {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Set(selector) => serializer.serialize_str(selector),
            Self::Clear => serializer.serialize_bool(false),
        }
    }
}

impl<'de> Deserialize<'de> for DisplayUpdate {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Wire {
            Selector(String),
            Clear(bool),
        }
        match Wire::deserialize(deserializer)? {
            Wire::Selector(selector) => Ok(Self::Set(selector)),
            Wire::Clear(false) => Ok(Self::Clear),
            Wire::Clear(true) => Err(serde::de::Error::custom(
                "display must be a selector or false",
            )),
        }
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
    pub display: Option<DisplayUpdate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub style: Option<Style>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub states: Option<BTreeMap<String, Style>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub menu: Option<Vec<MenuItemSpec>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub popup: Option<Popup>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PluginEvent {
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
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
                target: None,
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
            target: None,
            button: None,
            modifiers: Vec::new(),
            action: None,
        }
    }
    pub fn animation() -> Self {
        Self {
            kind: "animation".into(),
            item: None,
            target: None,
            button: None,
            modifiers: Vec::new(),
            action: None,
        }
    }
    pub fn item(kind: &str, item: &str) -> Self {
        Self {
            kind: kind.into(),
            item: Some(item.into()),
            target: None,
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
    fn collection_package_specs_expand_to_plugin_subpaths() {
        let config: Config = toml::from_str(
            "packages = [\"~/local\", { source = \"github:olisikh/barman-plugins\", plugins = [\"calendar\", \"spotify\"] }]\n",
        )
        .unwrap();
        let effective = config.effective_packages();
        assert_eq!(effective.len(), 3);
        assert_eq!(effective[0].spec_index, 0);
        assert_eq!(effective[0].source, "~/local");
        assert_eq!(effective[1].spec_index, 1);
        assert_eq!(
            effective[1].source,
            "github:olisikh/barman-plugins/calendar"
        );
        assert_eq!(effective[1].plugin_id.as_deref(), Some("calendar"));
        assert_eq!(effective[2].source, "github:olisikh/barman-plugins/spotify");
    }

    #[test]
    fn collection_package_specs_reject_invalid_selections() {
        for input in [
            "packages = [{ source = \"github:x/y\", plugins = [] }]\n",
            "packages = [{ source = \"github:x/y\", plugins = [\"a\", \"a\"] }]\n",
            "packages = [{ source = \"github:x/y\", plugins = [\"../a\"] }]\n",
            "packages = [{ source = \"\", plugins = [\"a\"] }]\n",
            "packages = [{ source = \"github:x/y\", plugins = [\"a\"], extra = 1 }]\n",
        ] {
            assert!(toml::from_str::<Config>(input).is_err(), "{input}");
        }
    }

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
            display: None,
            style: Style::default(),
            states: BTreeMap::new(),
            state: None,
            menu: Vec::new(),
            popup: None,
        }
    }
    #[test]
    fn item_content_is_required_but_empty_row_is_valid() {
        assert!(toml::from_str::<Item>("id='x'").is_err());
        let item: Item = toml::from_str("id='x'\n[content]\ntype='row'").unwrap();
        assert!(validate_content(&item.content).is_ok());
    }

    #[test]
    fn content_validation_rejects_bad_styles_icons_depth_and_leaf_counts() {
        let content = Content::Column {
            meta: NodeMeta::default(),
            gap: Some(1),
            align: None,
            children: vec![
                Content::Text {
                    text: "one".into(),
                    meta: NodeMeta::default(),
                },
                Content::Icon {
                    icon: "●".into(),
                    meta: NodeMeta {
                        style: Style {
                            foreground: Some("#ff0000".into()),
                            ..Default::default()
                        },
                        ..Default::default()
                    },
                },
            ],
        };
        assert!(validate_content(&content).is_ok());
        assert!(matches!(
            validate_content(&Content::Text {
                text: "bad".into(),
                meta: NodeMeta {
                    style: Style {
                        foreground: Some("red".into()),
                        ..Default::default()
                    },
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
                meta: NodeMeta::default(),
            }),
            Err(Error::Style(_))
        ));
        let mut deep = Content::Text {
            text: "x".into(),
            meta: NodeMeta::default(),
        };
        for _ in 0..MAX_CONTENT_DEPTH {
            deep = Content::Row {
                meta: NodeMeta::default(),
                gap: None,
                align: None,
                children: vec![deep],
            };
        }
        assert!(matches!(validate_content(&deep), Err(Error::Style(_))));
        let leaves = Content::Column {
            meta: NodeMeta::default(),
            gap: None,
            align: None,
            children: (0..=MAX_CONTENT_LEAVES)
                .map(|_| Content::Text {
                    text: "x".into(),
                    meta: NodeMeta::default(),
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
        assert_eq!(config.bar.displays, BarDisplays::All);
        let active: Config = toml::from_str("packages=[]\n[bar]\ndisplays='active'").unwrap();
        assert_eq!(active.bar.displays, BarDisplays::Active);
        assert!(toml::from_str::<Config>("packages=[]\n[bar]\ndisplays='pointer'").is_err());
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
