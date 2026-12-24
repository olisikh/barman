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

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TextAlign {
    #[default]
    Left,
    Center,
    Right,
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
    pub width: Option<u32>,
    pub align: Option<TextAlign>,
    pub row_gap: Option<u32>,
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
            && self.width.is_none()
            && self.align.is_none()
            && self.row_gap.is_none()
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
        if patch.width.is_some() {
            self.width = patch.width;
        }
        if patch.align.is_some() {
            self.align = patch.align;
        }
        if patch.row_gap.is_some() {
            self.row_gap = patch.row_gap;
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
#[serde(default, deny_unknown_fields)]
pub struct RowStyle {
    pub font: Option<FontSpec>,
    pub icon: Option<IconStyle>,
    pub foreground: Option<String>,
}

impl RowStyle {
    pub fn is_empty(&self) -> bool {
        self.font.is_none() && self.icon.is_none() && self.foreground.is_none()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Row {
    #[serde(default)]
    pub icon: Icon,
    #[serde(default)]
    pub text: String,
    #[serde(default, skip_serializing_if = "RowStyle::is_empty")]
    pub style: RowStyle,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub align: Option<TextAlign>,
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
    pub width: Option<u32>,
    pub align: TextAlign,
    pub row_gap: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedRowStyle {
    pub font: Option<FontSpec>,
    pub icon_font: Option<FontSpec>,
    pub icon_color: Option<String>,
    pub icon_size: Option<u32>,
    pub foreground: String,
    pub align: TextAlign,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RowMetrics {
    pub width: f64,
    pub height: f64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RowPlacement {
    pub index: usize,
    pub x: f64,
    pub top: f64,
    pub width: f64,
    pub height: f64,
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
        width: None,
        align: TextAlign::Left,
        row_gap: 0,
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

pub fn resolve_row_style(
    item_style: &ResolvedStyle,
    row: Option<&Row>,
) -> Result<ResolvedRowStyle, Error> {
    resolve_row_style_with(
        item_style,
        row.map(|row| &row.style),
        row.and_then(|row| row.align),
    )
}

pub fn resolve_row_style_with(
    item_style: &ResolvedStyle,
    row_style: Option<&RowStyle>,
    align: Option<TextAlign>,
) -> Result<ResolvedRowStyle, Error> {
    let mut resolved = ResolvedRowStyle {
        font: item_style.font.clone(),
        icon_font: item_style.icon_font.clone(),
        icon_color: item_style.icon_color.clone(),
        icon_size: item_style.icon_size,
        foreground: item_style.foreground.clone(),
        align: align.unwrap_or(item_style.align),
    };
    if let Some(row_style) = row_style {
        validate_row_style(row_style)?;
        if row_style.font.is_some() {
            resolved.font = row_style.font.clone();
        }
        if let Some(icon) = &row_style.icon {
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
        if let Some(foreground) = &row_style.foreground {
            resolved.foreground = foreground.clone();
        }
    }
    validate_resolved_row(&resolved)?;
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
    if style.width.is_some() {
        resolved.width = style.width;
    }
    if style.align.is_some() {
        resolved.align = style.align.unwrap_or_default();
    }
    if style.row_gap.is_some() {
        resolved.row_gap = style.row_gap.unwrap_or_default();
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
    if style.width == Some(0) {
        return Err(Error::Style("width must be greater than 0".into()));
    }
    Ok(())
}

pub fn validate_row_style(style: &RowStyle) -> Result<(), Error> {
    for (name, color) in [
        ("foreground", style.foreground.as_deref()),
        (
            "icon.color",
            style.icon.as_ref().and_then(|icon| icon.color.as_deref()),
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
    Ok(())
}

fn validate_resolved_row(style: &ResolvedRowStyle) -> Result<(), Error> {
    for (name, color) in [
        ("foreground", Some(style.foreground.as_str())),
        ("icon.color", style.icon_color.as_deref()),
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
    if style.width == Some(0) {
        return Err(Error::Style("width must be greater than 0".into()));
    }
    Ok(())
}

/// Lay out measured rows inside an item's inner content box using top-left
/// local coordinates. When content fits it is vertically centered; when it
/// overflows, rows are anchored to the top and clipped at the bottom.
pub fn layout_rows(
    metrics: &[RowMetrics],
    inner_width: f64,
    inner_height: f64,
    row_gap: f64,
    item_align: TextAlign,
    row_aligns: &[TextAlign],
) -> Vec<RowPlacement> {
    let inner_width = inner_width.max(0.0);
    let inner_height = inner_height.max(0.0);
    let row_gap = row_gap.max(0.0);
    let heights: Vec<f64> = metrics.iter().map(|row| row.height.max(0.0)).collect();
    let total_height =
        heights.iter().sum::<f64>() + row_gap * metrics.len().saturating_sub(1) as f64;
    let mut cursor = if total_height <= inner_height {
        (inner_height - total_height) / 2.0
    } else {
        0.0
    };
    let mut placements = Vec::new();
    for (index, row) in metrics.iter().enumerate() {
        if cursor >= inner_height {
            break;
        }
        let row_height = heights[index];
        let visible_height = row_height.min(inner_height - cursor);
        if visible_height > 0.0 {
            let width = row.width.max(0.0).min(inner_width);
            let align = row_aligns.get(index).copied().unwrap_or(item_align);
            let x = match align {
                TextAlign::Left => 0.0,
                TextAlign::Center => (inner_width - width) / 2.0,
                TextAlign::Right => inner_width - width,
            };
            placements.push(RowPlacement {
                index,
                x,
                top: cursor,
                width,
                height: visible_height,
            });
        }
        cursor += row_height;
        if index + 1 < metrics.len() {
            cursor += row_gap;
        }
    }
    placements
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
            rows: None,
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

    #[test]
    fn row_style_inherits_item_and_overrides_only_explicit_fields() {
        let config: Config = toml::from_str(
            "packages=[]\n[theme]\nforeground='#aaaaaa'\n[theme.font]\nfamily='Menlo'\nsize=12\n",
        )
        .unwrap();
        let item = item();
        let base = resolve_style(&config, "clock.time", &item, &[]).unwrap();
        let row = Row {
            icon: "x".into(),
            text: "73%".into(),
            style: RowStyle {
                foreground: Some("#ff0000".into()),
                icon: Some(IconStyle {
                    color: Some("#00ff00".into()),
                    font: None,
                    size: Some(11),
                }),
                ..Default::default()
            },
            align: Some(TextAlign::Right),
        };
        let resolved = resolve_row_style(&base, Some(&row)).unwrap();
        assert_eq!(resolved.foreground, "#ff0000");
        assert_eq!(resolved.icon_color.as_deref(), Some("#00ff00"));
        assert_eq!(resolved.icon_size, Some(11));
        assert_eq!(
            resolved.font.as_ref().and_then(FontSpec::name),
            Some("Menlo")
        );
        assert_eq!(resolved.align, TextAlign::Right);
        let inherited = resolve_row_style(&base, None).unwrap();
        assert_eq!(inherited.align, TextAlign::Left);
    }

    #[test]
    fn invalid_row_style_color_is_reported() {
        let config: Config = toml::from_str("packages=[]").unwrap();
        let item = item();
        let base = resolve_style(&config, "clock.time", &item, &[]).unwrap();
        let row = Row {
            style: RowStyle {
                foreground: Some("red".into()),
                ..Default::default()
            },
            ..Default::default()
        };
        assert!(matches!(
            resolve_row_style(&base, Some(&row)),
            Err(Error::Style(_))
        ));
    }

    #[test]
    fn row_layout_centers_stacks_and_supports_alignment_and_gap() {
        let metrics = [
            RowMetrics {
                width: 20.0,
                height: 10.0,
            },
            RowMetrics {
                width: 40.0,
                height: 10.0,
            },
            RowMetrics {
                width: 30.0,
                height: 10.0,
            },
        ];
        let placements = layout_rows(
            &metrics,
            100.0,
            40.0,
            2.0,
            TextAlign::Left,
            &[TextAlign::Left, TextAlign::Center, TextAlign::Right],
        );
        assert_eq!(placements.len(), 3);
        assert_eq!(placements[0].top, 3.0);
        assert_eq!(placements[0].x, 0.0);
        assert_eq!(placements[1].top, 15.0);
        assert_eq!(placements[1].x, 30.0);
        assert_eq!(placements[2].top, 27.0);
        assert_eq!(placements[2].x, 70.0);
        assert_eq!(placements[2].width, 30.0);
        assert_eq!(placements[2].height, 10.0);
    }

    #[test]
    fn row_layout_clips_overflow_from_the_bottom() {
        let metrics = [
            RowMetrics {
                width: 50.0,
                height: 12.0,
            },
            RowMetrics {
                width: 50.0,
                height: 12.0,
            },
            RowMetrics {
                width: 50.0,
                height: 12.0,
            },
            RowMetrics {
                width: 50.0,
                height: 12.0,
            },
        ];
        let placements = layout_rows(&metrics, 60.0, 30.0, 2.0, TextAlign::Left, &[]);
        assert_eq!(placements.len(), 3);
        assert_eq!(placements[0].top, 0.0);
        assert_eq!(placements[2].top, 28.0);
        assert_eq!(placements[2].height, 2.0);
        let narrow = layout_rows(
            &[RowMetrics {
                width: 100.0,
                height: 10.0,
            }],
            60.0,
            20.0,
            0.0,
            TextAlign::Right,
            &[],
        );
        assert_eq!(narrow[0].width, 60.0);
        assert_eq!(narrow[0].x, 0.0);
    }
}
