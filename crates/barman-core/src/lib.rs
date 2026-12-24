use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashSet},
    fs,
    path::{Path, PathBuf},
};
use thiserror::Error;

pub mod style;
pub use style::*;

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
    pub text: String,
    #[serde(default)]
    pub icon: Icon,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rows: Option<Vec<Row>>,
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
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default)]
    pub icon: Option<Icon>,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rows: Option<Vec<Row>>,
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
fn icon_is_empty(icon: &Icon) -> bool {
    match icon {
        Icon::Text(value) => value.is_empty(),
        Icon::Structured(spec) => spec.value.is_empty(),
    }
}

fn validate_row_list(item_id: &str, rows: &[Row]) -> Result<(), Error> {
    for (index, row) in rows.iter().enumerate() {
        validate_row_style(&row.style)
            .map_err(|error| Error::Item(format!("item `{item_id}` row {index}: {error}")))?;
        if let Icon::Structured(spec) = &row.icon {
            if spec.value.is_empty() {
                return Err(Error::Item(format!(
                    "item `{item_id}` row {index} icon value is empty"
                )));
            }
        }
    }
    Ok(())
}

pub fn validate_rows(item: &Item) -> Result<(), Error> {
    let Some(rows) = &item.rows else {
        return Ok(());
    };
    if !item.text.is_empty() || !icon_is_empty(&item.icon) {
        return Err(Error::Item(format!(
            "item `{}` cannot combine rows with flat text or icon",
            item.id
        )));
    }
    validate_row_list(&item.id, rows)
}

pub fn validate_item_update(item: &Item, update: &ItemUpdate) -> Result<(), Error> {
    if update.rows.is_some() && (update.text.is_some() || update.icon.is_some()) {
        return Err(Error::Item(format!(
            "event update `{}` cannot combine rows with flat text or icon",
            update.id
        )));
    }
    if let Some(rows) = &update.rows {
        if item.rows.is_none() {
            return Err(Error::Item(format!(
                "event update `{}` cannot set rows on a flat item",
                update.id
            )));
        }
        validate_row_list(&update.id, rows)?;
    }
    if item.rows.is_some() && (update.text.is_some() || update.icon.is_some()) {
        return Err(Error::Item(format!(
            "event update `{}` cannot update flat text/icon on a rows item",
            update.id
        )));
    }
    Ok(())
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
    fn item(id: &str) -> Item {
        Item {
            id: id.into(),
            position: Position::Right,
            text: String::new(),
            icon: Icon::default(),
            visible: true,
            padding: 0,
            foreground: None,
            background: None,
            style: Style::default(),
            states: BTreeMap::new(),
            state: None,
            menu: Vec::new(),
            rows: None,
        }
    }
    #[test]
    fn rows_validate_mutual_exclusivity_styles_and_update_modes() {
        let mut flat = item("flat");
        flat.text = "flat".into();
        assert!(validate_rows(&flat).is_ok());

        let mut mixed = item("mixed");
        mixed.text = "flat".into();
        mixed.rows = Some(vec![Row::default()]);
        assert!(matches!(validate_rows(&mixed), Err(Error::Item(_))));

        let mut bad_row = item("bad");
        bad_row.rows = Some(vec![Row {
            style: RowStyle {
                foreground: Some("red".into()),
                ..Default::default()
            },
            ..Default::default()
        }]);
        assert!(matches!(validate_rows(&bad_row), Err(Error::Item(_))));

        let mut rows_item = item("rows");
        rows_item.rows = Some(vec![Row {
            text: "one".into(),
            ..Default::default()
        }]);
        let good = ItemUpdate {
            id: "rows".into(),
            rows: Some(vec![Row {
                text: "two".into(),
                ..Default::default()
            }]),
            ..Default::default()
        };
        assert!(validate_item_update(&rows_item, &good).is_ok());
        let mixed_update = ItemUpdate {
            id: "rows".into(),
            text: Some("flat".into()),
            rows: Some(vec![Row::default()]),
            ..Default::default()
        };
        assert!(matches!(
            validate_item_update(&rows_item, &mixed_update),
            Err(Error::Item(_))
        ));
        let flat_to_rows = ItemUpdate {
            id: "flat".into(),
            rows: Some(vec![Row::default()]),
            ..Default::default()
        };
        assert!(matches!(
            validate_item_update(&flat, &flat_to_rows),
            Err(Error::Item(_))
        ));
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
