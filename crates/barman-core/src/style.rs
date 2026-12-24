//! Typed item styles, themes, and declarative menus.
use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::{valid_color, Config, Error, Item};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum FontSpec {
    Name(String),
    Detailed(FontDetails),
}

impl FontSpec {
    pub fn name(&self) -> Option<&str> {
        match self {
            Self::Name(name) => Some(name),
            Self::Detailed(details) => details.name.as_deref().or(details.family.as_deref()),
        }
    }

    pub fn size(&self) -> Option<u32> {
        match self {
            Self::Name(_) => None,
            Self::Detailed(details) => details.size,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FontDetails {
    #[serde(default)]
    pub family: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub size: Option<u32>,
    #[serde(default)]
    pub weight: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Insets {
    Uniform(u32),
    Axes {
        #[serde(default)]
        x: Option<u32>,
        #[serde(default)]
        y: Option<u32>,
    },
}

impl Insets {
    pub fn x(&self) -> Option<u32> {
        match self {
            Self::Uniform(value) => Some(*value),
            Self::Axes { x, .. } => *x,
        }
    }

    pub fn y(&self) -> Option<u32> {
        match self {
            Self::Uniform(value) => Some(*value),
            Self::Axes { y, .. } => *y,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Border {
    pub color: String,
    #[serde(default = "default_border_width")]
    pub width: u32,
}

fn default_border_width() -> u32 {
    1
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct IconStyle {
    pub color: Option<String>,
    pub font: Option<FontSpec>,
    pub size: Option<u32>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Style {
    pub font: Option<FontSpec>,
    pub icon: Option<IconStyle>,
    pub foreground: Option<String>,
    pub background: Option<String>,
    pub padding: Option<Insets>,
    pub corner_radius: Option<u32>,
    pub border: Option<Border>,
}

impl Style {
    pub fn is_empty(&self) -> bool {
        self.font.is_none()
            && self.icon.is_none()
            && self.foreground.is_none()
            && self.background.is_none()
            && self.padding.is_none()
            && self.corner_radius.is_none()
            && self.border.is_none()
    }

    pub fn merge(&mut self, patch: &Style) {
        if patch.font.is_some() {
            self.font = patch.font.clone();
        }
        if let Some(icon) = &patch.icon {
            let target = self.icon.get_or_insert_with(IconStyle::default);
            if icon.color.is_some() {
                target.color = icon.color.clone();
            }
            if icon.font.is_some() {
                target.font = icon.font.clone();
            }
            if icon.size.is_some() {
                target.size = icon.size;
            }
        }
        if patch.foreground.is_some() {
            self.foreground = patch.foreground.clone();
        }
        if patch.background.is_some() {
            self.background = patch.background.clone();
        }
        if patch.padding.is_some() {
            self.padding = patch.padding.clone();
        }
        if patch.corner_radius.is_some() {
            self.corner_radius = patch.corner_radius;
        }
        if patch.border.is_some() {
            self.border = patch.border.clone();
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Theme {
    pub font: Option<FontSpec>,
    pub icon_font: Option<FontSpec>,
    pub icon_color: Option<String>,
    pub icon_size: Option<u32>,
    pub foreground: Option<String>,
    pub background: Option<String>,
    pub padding: Option<Insets>,
    pub item_spacing: Option<u32>,
    pub corner_radius: Option<u32>,
    pub border: Option<Border>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ItemStyleOverride {
    #[serde(flatten)]
    pub style: Style,
    pub states: BTreeMap<String, Style>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Icon {
    Text(String),
    Structured(IconSpec),
}

impl Default for Icon {
    fn default() -> Self {
        Self::Text(String::new())
    }
}

impl From<&str> for Icon {
    fn from(value: &str) -> Self {
        Self::Text(value.to_owned())
    }
}

impl From<String> for Icon {
    fn from(value: String) -> Self {
        Self::Text(value)
    }
}

impl Icon {
    pub fn text(&self) -> Option<&str> {
        match self {
            Self::Text(value) => Some(value),
            Self::Structured(_) => None,
        }
    }
}

impl std::fmt::Display for Icon {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Text(value) => formatter.write_str(value),
            Self::Structured(spec) => formatter.write_str(&spec.value),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IconKind {
    #[default]
    Glyph,
    SfSymbol,
    Image,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IconSpec {
    #[serde(default)]
    pub kind: IconKind,
    pub value: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MenuItemSpec {
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub separator: bool,
    #[serde(default)]
    pub disabled: bool,
    #[serde(default)]
    pub checked: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedStyle {
    pub font: Option<FontSpec>,
    pub icon_font: Option<FontSpec>,
    pub icon_color: Option<String>,
    pub icon_size: Option<u32>,
    pub foreground: String,
    pub background: Option<String>,
    pub padding_x: u32,
    pub padding_y: u32,
    pub corner_radius: u32,
    pub border: Option<Border>,
    pub item_spacing: u32,
}

/// Resolve the visual style for one item using the documented cascade:
/// host defaults -> plugin item defaults -> user theme -> user per-item
/// overrides -> runtime named states (plugin state then user state).
pub fn resolve_style(
    config: &Config,
    qualified_id: &str,
    item: &Item,
    active_states: &[&str],
) -> Result<ResolvedStyle, Error> {
    resolve_style_with(
        &config.bar,
        &config.theme,
        &config.style,
        qualified_id,
        item,
        active_states,
    )
}

pub fn resolve_style_with(
    bar: &crate::BarConfig,
    theme: &Theme,
    style_overrides: &BTreeMap<String, ItemStyleOverride>,
    qualified_id: &str,
    item: &Item,
    active_states: &[&str],
) -> Result<ResolvedStyle, Error> {
    let mut resolved = ResolvedStyle {
        font: None,
        icon_font: None,
        icon_color: None,
        icon_size: None,
        foreground: bar.foreground.clone(),
        background: None,
        padding_x: 0,
        padding_y: 0,
        corner_radius: 0,
        border: None,
        item_spacing: 0,
    };
    if let Some(foreground) = &item.foreground {
        resolved.foreground = foreground.clone();
    }
    if let Some(background) = &item.background {
        resolved.background = Some(background.clone());
    }
    if item.padding > 0 {
        resolved.padding_x = item.padding;
        resolved.padding_y = item.padding;
    }
    apply_style(&mut resolved, &item.style);
    apply_theme(&mut resolved, theme);
    if let Some(overrides) = style_overrides.get(qualified_id) {
        apply_style(&mut resolved, &overrides.style);
    }
    for state in active_states {
        if let Some(style) = item.states.get(*state) {
            apply_style(&mut resolved, style);
        }
    }
    for state in active_states {
        if let Some(overrides) = style_overrides.get(qualified_id) {
            if let Some(style) = overrides.states.get(*state) {
                apply_style(&mut resolved, style);
            }
        }
    }
    validate_resolved(&resolved)?;
    Ok(resolved)
}

fn apply_style(resolved: &mut ResolvedStyle, style: &Style) {
    if style.font.is_some() {
        resolved.font = style.font.clone();
    }
    if let Some(icon) = &style.icon {
        if icon.color.is_some() {
            resolved.icon_color = icon.color.clone();
        }
        if icon.font.is_some() {
            resolved.icon_font = icon.font.clone();
        }
        if icon.size.is_some() {
            resolved.icon_size = icon.size;
        }
    }
    if style.foreground.is_some() {
        resolved.foreground = style.foreground.clone().unwrap_or_default();
    }
    if style.background.is_some() {
        resolved.background = style.background.clone();
    }
    if let Some(padding) = &style.padding {
        if let Some(x) = padding.x() {
            resolved.padding_x = x;
        }
        if let Some(y) = padding.y() {
            resolved.padding_y = y;
        }
    }
    if let Some(radius) = style.corner_radius {
        resolved.corner_radius = radius;
    }
    if style.border.is_some() {
        resolved.border = style.border.clone();
    }
}

fn apply_theme(resolved: &mut ResolvedStyle, theme: &Theme) {
    if theme.font.is_some() {
        resolved.font = theme.font.clone();
    }
    if theme.icon_font.is_some() {
        resolved.icon_font = theme.icon_font.clone();
    }
    if theme.icon_color.is_some() {
        resolved.icon_color = theme.icon_color.clone();
    }
    if theme.icon_size.is_some() {
        resolved.icon_size = theme.icon_size;
    }
    if theme.foreground.is_some() {
        resolved.foreground = theme.foreground.clone().unwrap_or_default();
    }
    if theme.background.is_some() {
        resolved.background = theme.background.clone();
    }
    if let Some(padding) = &theme.padding {
        if let Some(x) = padding.x() {
            resolved.padding_x = x;
        }
        if let Some(y) = padding.y() {
            resolved.padding_y = y;
        }
    }
    if let Some(spacing) = theme.item_spacing {
        resolved.item_spacing = spacing;
    }
    if let Some(radius) = theme.corner_radius {
        resolved.corner_radius = radius;
    }
    if theme.border.is_some() {
        resolved.border = theme.border.clone();
    }
}

pub fn validate_style(style: &Style) -> Result<(), Error> {
    for (name, color) in [
        ("foreground", style.foreground.as_deref()),
        ("background", style.background.as_deref()),
        (
            "icon.color",
            style.icon.as_ref().and_then(|icon| icon.color.as_deref()),
        ),
        (
            "border.color",
            style.border.as_ref().map(|border| border.color.as_str()),
        ),
    ] {
        if let Some(color) = color {
            if !valid_color(color) {
                return Err(Error::Style(format!(
                    "{name} must be a #RRGGBB or #RRGGBBAA color"
                )));
            }
        }
    }
    if style.font.as_ref().and_then(FontSpec::size) == Some(0) {
        return Err(Error::Style("font.size must be greater than 0".into()));
    }
    if style.icon.as_ref().and_then(|icon| icon.size) == Some(0) {
        return Err(Error::Style("icon.size must be greater than 0".into()));
    }
    if let Some(border) = &style.border {
        if border.width == 0 {
            return Err(Error::Style("border.width must be greater than 0".into()));
        }
    }
    Ok(())
}

fn validate_resolved(style: &ResolvedStyle) -> Result<(), Error> {
    for (name, color) in [
        ("foreground", Some(style.foreground.as_str())),
        ("background", style.background.as_deref()),
        ("icon.color", style.icon_color.as_deref()),
        (
            "border.color",
            style.border.as_ref().map(|border| border.color.as_str()),
        ),
    ] {
        if let Some(color) = color {
            if !valid_color(color) {
                return Err(Error::Style(format!(
                    "{name} must be a #RRGGBB or #RRGGBBAA color"
                )));
            }
        }
    }
    if style.font.as_ref().and_then(FontSpec::size) == Some(0) {
        return Err(Error::Style("font.size must be greater than 0".into()));
    }
    if style.icon_size == Some(0) {
        return Err(Error::Style("icon.size must be greater than 0".into()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Position, Style};

    fn item() -> Item {
        Item {
            id: "time".into(),
            position: Position::Right,
            text: "12:00".into(),
            icon: "◷".into(),
            visible: true,
            padding: 2,
            foreground: Some("#111111".into()),
            background: None,
            style: Style {
                background: Some("#222222".into()),
                ..Style::default()
            },
            states: BTreeMap::new(),
            state: None,
            menu: Vec::new(),
        }
    }

    #[test]
    fn style_cascade_uses_theme_then_user_item_then_state_override() {
        let config: Config = toml::from_str(
            "packages=[]\n[theme]\nforeground='#aaaaaa'\nbackground='#333333'\nitem_spacing=4\n[theme.font]\nfamily='Menlo'\nsize=12\n[style.\"clock.time\"]\nforeground='#bbbbbb'\n[style.\"clock.time\".states.hover]\nbackground='#444444'\n",
        )
        .unwrap();
        let mut item = item();
        item.states.insert(
            "hover".into(),
            Style {
                background: Some("#555555".into()),
                ..Style::default()
            },
        );
        let normal = resolve_style(&config, "clock.time", &item, &[]).unwrap();
        assert_eq!(normal.foreground, "#bbbbbb");
        assert_eq!(normal.background.as_deref(), Some("#333333"));
        assert_eq!(normal.item_spacing, 4);
        assert_eq!(normal.font.as_ref().and_then(FontSpec::name), Some("Menlo"));
        let hover = resolve_style(&config, "clock.time", &item, &["hover"]).unwrap();
        assert_eq!(hover.background.as_deref(), Some("#444444"));
    }

    #[test]
    fn invalid_resolved_color_is_reported() {
        let config: Config = toml::from_str("packages=[]").unwrap();
        let mut item = item();
        item.foreground = Some("red".into());
        assert!(matches!(
            resolve_style(&config, "clock.time", &item, &[]),
            Err(Error::Style(_))
        ));
    }
}
