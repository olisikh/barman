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

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ContentAlign {
    Start,
    Center,
    End,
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
pub struct ContentStyle {
    pub font: Option<FontSpec>,
    pub icon: Option<IconStyle>,
    pub foreground: Option<String>,
}

impl ContentStyle {
    pub fn is_empty(&self) -> bool {
        self.font.is_none() && self.icon.is_none() && self.foreground.is_none()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Content {
    Row {
        #[serde(default)]
        gap: Option<u32>,
        #[serde(default)]
        align: Option<ContentAlign>,
        #[serde(default)]
        children: Vec<Content>,
    },
    Column {
        #[serde(default)]
        gap: Option<u32>,
        #[serde(default)]
        align: Option<ContentAlign>,
        #[serde(default)]
        children: Vec<Content>,
    },
    Text {
        text: String,
        #[serde(default, skip_serializing_if = "ContentStyle::is_empty")]
        style: ContentStyle,
    },
    Icon {
        icon: Icon,
        #[serde(default, skip_serializing_if = "ContentStyle::is_empty")]
        style: ContentStyle,
    },
}

impl Default for Content {
    fn default() -> Self {
        Self::Row {
            gap: None,
            align: None,
            children: Vec::new(),
        }
    }
}

impl Content {
    pub fn leaf_count(&self) -> usize {
        match self {
            Self::Row { children, .. } | Self::Column { children, .. } => {
                children.iter().map(Self::leaf_count).sum()
            }
            Self::Text { .. } | Self::Icon { .. } => 1,
        }
    }
}

fn content_missing<E: serde::de::Error>(kind: &str, field: &str) -> E {
    E::custom(format!("content `{kind}` requires `{field}`"))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawContent {
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    gap: Option<u32>,
    #[serde(default)]
    align: Option<ContentAlign>,
    #[serde(default)]
    children: Vec<Content>,
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    icon: Option<Icon>,
    #[serde(default)]
    style: ContentStyle,
}

impl<'de> Deserialize<'de> for Content {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        use serde::de::Error as _;
        let raw = RawContent::deserialize(deserializer)?;
        match raw.kind.as_str() {
            "row" | "column" => {
                if raw.text.is_some() || raw.icon.is_some() || !raw.style.is_empty() {
                    return Err(D::Error::custom(format!(
                        "content `{}` only accepts gap, align and children",
                        raw.kind
                    )));
                }
                if raw.kind == "row" {
                    Ok(Content::Row {
                        gap: raw.gap,
                        align: raw.align,
                        children: raw.children,
                    })
                } else {
                    Ok(Content::Column {
                        gap: raw.gap,
                        align: raw.align,
                        children: raw.children,
                    })
                }
            }
            "text" => {
                if raw.gap.is_some()
                    || raw.align.is_some()
                    || !raw.children.is_empty()
                    || raw.icon.is_some()
                {
                    return Err(D::Error::custom(
                        "content `text` only accepts text and style",
                    ));
                }
                Ok(Content::Text {
                    text: raw.text.ok_or_else(|| content_missing("text", "text"))?,
                    style: raw.style,
                })
            }
            "icon" => {
                if raw.gap.is_some()
                    || raw.align.is_some()
                    || !raw.children.is_empty()
                    || raw.text.is_some()
                {
                    return Err(D::Error::custom(
                        "content `icon` only accepts icon and style",
                    ));
                }
                Ok(Content::Icon {
                    icon: raw.icon.ok_or_else(|| content_missing("icon", "icon"))?,
                    style: raw.style,
                })
            }
            other => Err(D::Error::custom(format!(
                "unknown content type `{other}`; expected row, column, text or icon"
            ))),
        }
    }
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
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedContentStyle {
    pub font: Option<FontSpec>,
    pub icon_font: Option<FontSpec>,
    pub icon_color: Option<String>,
    pub icon_size: Option<u32>,
    pub foreground: String,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ContentMetrics {
    pub width: f64,
    pub height: f64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LeafPlacement {
    pub leaf: usize,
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

pub fn resolve_content_style(
    item_style: &ResolvedStyle,
    style: Option<&ContentStyle>,
) -> Result<ResolvedContentStyle, Error> {
    let mut resolved = ResolvedContentStyle {
        font: item_style.font.clone(),
        icon_font: item_style.icon_font.clone(),
        icon_color: item_style.icon_color.clone(),
        icon_size: item_style.icon_size,
        foreground: item_style.foreground.clone(),
    };
    if let Some(style) = style {
        validate_content_style(style)?;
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
        if let Some(foreground) = &style.foreground {
            resolved.foreground = foreground.clone();
        }
    }
    validate_resolved_content(&resolved)?;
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

pub const MAX_CONTENT_DEPTH: usize = 8;
pub const MAX_CONTENT_LEAVES: usize = 64;

pub fn validate_content(content: &Content) -> Result<(), Error> {
    validate_content_node(content, 1, &mut 0)
}

fn validate_content_node(node: &Content, depth: usize, leaves: &mut usize) -> Result<(), Error> {
    if depth > MAX_CONTENT_DEPTH {
        return Err(Error::Style(format!(
            "content nesting exceeds maximum depth {MAX_CONTENT_DEPTH}"
        )));
    }
    match node {
        Content::Row { children, .. } | Content::Column { children, .. } => {
            for child in children {
                validate_content_node(child, depth + 1, leaves)?;
            }
        }
        Content::Text { style, .. } => {
            *leaves += 1;
            if *leaves > MAX_CONTENT_LEAVES {
                return Err(Error::Style(format!(
                    "content has more than {MAX_CONTENT_LEAVES} leaves"
                )));
            }
            validate_content_style(style)?;
        }
        Content::Icon { icon, style } => {
            *leaves += 1;
            if *leaves > MAX_CONTENT_LEAVES {
                return Err(Error::Style(format!(
                    "content has more than {MAX_CONTENT_LEAVES} leaves"
                )));
            }
            validate_content_style(style)?;
            if let Icon::Structured(spec) = icon {
                if spec.value.is_empty() {
                    return Err(Error::Style("content icon value is empty".into()));
                }
            }
        }
    }
    Ok(())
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

pub fn validate_content_style(style: &ContentStyle) -> Result<(), Error> {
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

fn validate_resolved_content(style: &ResolvedContentStyle) -> Result<(), Error> {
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

fn measure_node(content: &Content, leaves: &[ContentMetrics], leaf: &mut usize) -> ContentMetrics {
    match content {
        Content::Text { .. } | Content::Icon { .. } => {
            let metrics = leaves.get(*leaf).copied().unwrap_or(ContentMetrics {
                width: 0.0,
                height: 0.0,
            });
            *leaf += 1;
            ContentMetrics {
                width: metrics.width.max(0.0),
                height: metrics.height.max(0.0),
            }
        }
        Content::Row { gap, children, .. } => {
            let gap = f64::from(gap.unwrap_or(0));
            let mut width = 0.0;
            let mut height = 0.0_f64;
            for (index, child) in children.iter().enumerate() {
                let size = measure_node(child, leaves, leaf);
                width += size.width;
                if index + 1 < children.len() {
                    width += gap;
                }
                height = height.max(size.height);
            }
            ContentMetrics { width, height }
        }
        Content::Column { gap, children, .. } => {
            let gap = f64::from(gap.unwrap_or(0));
            let mut width = 0.0_f64;
            let mut height = 0.0;
            for (index, child) in children.iter().enumerate() {
                let size = measure_node(child, leaves, leaf);
                width = width.max(size.width);
                height += size.height;
                if index + 1 < children.len() {
                    height += gap;
                }
            }
            ContentMetrics { width, height }
        }
    }
}

/// Natural size of a content tree given leaf sizes in traversal order.
pub fn measure_content(content: &Content, leaves: &[ContentMetrics]) -> ContentMetrics {
    let mut leaf = 0;
    measure_node(content, leaves, &mut leaf)
}

#[allow(clippy::too_many_arguments)]
fn place_node(
    content: &Content,
    leaves: &[ContentMetrics],
    leaf_cursor: &mut usize,
    x: f64,
    top: f64,
    inner_width: f64,
    inner_height: f64,
    placements: &mut Vec<LeafPlacement>,
) -> ContentMetrics {
    let start = *leaf_cursor;
    let size = measure_node(content, leaves, leaf_cursor);
    match content {
        Content::Text { .. } | Content::Icon { .. } => {
            if top < inner_height && x < inner_width {
                let width = size.width.min((inner_width - x).max(0.0));
                let height = size.height.min((inner_height - top).max(0.0));
                if width > 0.0 && height > 0.0 {
                    placements.push(LeafPlacement {
                        leaf: start,
                        x,
                        top,
                        width,
                        height,
                    });
                }
            }
        }
        Content::Row {
            gap,
            align,
            children,
        } => {
            let gap = f64::from(gap.unwrap_or(0));
            let align = align.unwrap_or(ContentAlign::Center);
            let mut cursor = start;
            let mut child_x = x;
            for child in children {
                let mut probe = cursor;
                let child_size = measure_node(child, leaves, &mut probe);
                let child_top = top
                    + match align {
                        ContentAlign::Start => 0.0,
                        ContentAlign::Center => (size.height - child_size.height) / 2.0,
                        ContentAlign::End => size.height - child_size.height,
                    };
                place_node(
                    child,
                    leaves,
                    &mut cursor,
                    child_x,
                    child_top,
                    inner_width,
                    inner_height,
                    placements,
                );
                child_x += child_size.width + gap;
            }
        }
        Content::Column {
            gap,
            align,
            children,
        } => {
            let gap = f64::from(gap.unwrap_or(0));
            let align = align.unwrap_or(ContentAlign::Start);
            let mut cursor = start;
            let mut child_top = top;
            for child in children {
                let mut probe = cursor;
                let child_size = measure_node(child, leaves, &mut probe);
                let child_x = x + match align {
                    ContentAlign::Start => 0.0,
                    ContentAlign::Center => (size.width - child_size.width) / 2.0,
                    ContentAlign::End => size.width - child_size.width,
                };
                place_node(
                    child,
                    leaves,
                    &mut cursor,
                    child_x,
                    child_top,
                    inner_width,
                    inner_height,
                    placements,
                );
                child_top += child_size.height + gap;
            }
        }
    }
    size
}

/// Lay out a content tree inside an item's inner content box using top-left
/// local coordinates. The root is horizontally aligned by item style and
/// vertically centered when it fits; overflowing content is clipped at the
/// right/bottom edges.
pub fn layout_content(
    content: &Content,
    leaves: &[ContentMetrics],
    inner_width: f64,
    inner_height: f64,
    item_align: TextAlign,
) -> Vec<LeafPlacement> {
    let inner_width = inner_width.max(0.0);
    let inner_height = inner_height.max(0.0);
    let root = measure_content(content, leaves);
    let root_x = match item_align {
        TextAlign::Left => 0.0,
        TextAlign::Center => ((inner_width - root.width) / 2.0).max(0.0),
        TextAlign::Right => (inner_width - root.width).max(0.0),
    };
    let root_top = if root.height <= inner_height {
        (inner_height - root.height) / 2.0
    } else {
        0.0
    };
    let mut placements = Vec::new();
    let mut leaf = 0;
    place_node(
        content,
        leaves,
        &mut leaf,
        root_x,
        root_top,
        inner_width,
        inner_height,
        &mut placements,
    );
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
            content: Content::default(),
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

    #[test]
    fn content_style_inherits_item_and_overrides_only_explicit_fields() {
        let config: Config = toml::from_str(
            "packages=[]\n[theme]\nforeground='#aaaaaa'\n[theme.font]\nfamily='Menlo'\nsize=12\n",
        )
        .unwrap();
        let item = item();
        let base = resolve_style(&config, "clock.time", &item, &[]).unwrap();
        let style = ContentStyle {
            foreground: Some("#ff0000".into()),
            icon: Some(IconStyle {
                color: Some("#00ff00".into()),
                font: None,
                size: Some(11),
            }),
            ..Default::default()
        };
        let resolved = resolve_content_style(&base, Some(&style)).unwrap();
        assert_eq!(resolved.foreground, "#ff0000");
        assert_eq!(resolved.icon_color.as_deref(), Some("#00ff00"));
        assert_eq!(resolved.icon_size, Some(11));
        assert_eq!(
            resolved.font.as_ref().and_then(FontSpec::name),
            Some("Menlo")
        );
        let inherited = resolve_content_style(&base, None).unwrap();
        assert_eq!(inherited.foreground, "#aaaaaa");
    }

    #[test]
    fn invalid_content_style_color_is_reported() {
        let config: Config = toml::from_str("packages=[]").unwrap();
        let item = item();
        let base = resolve_style(&config, "clock.time", &item, &[]).unwrap();
        let style = ContentStyle {
            foreground: Some("red".into()),
            ..Default::default()
        };
        assert!(matches!(
            resolve_content_style(&base, Some(&style)),
            Err(Error::Style(_))
        ));
    }

    #[test]
    fn column_layout_centers_stacks_and_supports_child_alignment_and_gap() {
        let content = Content::Column {
            gap: Some(2),
            align: Some(ContentAlign::Center),
            children: vec![
                Content::Text {
                    text: "a".into(),
                    style: ContentStyle::default(),
                },
                Content::Text {
                    text: "b".into(),
                    style: ContentStyle::default(),
                },
                Content::Text {
                    text: "c".into(),
                    style: ContentStyle::default(),
                },
            ],
        };
        let leaves = [
            ContentMetrics {
                width: 20.0,
                height: 10.0,
            },
            ContentMetrics {
                width: 40.0,
                height: 10.0,
            },
            ContentMetrics {
                width: 30.0,
                height: 10.0,
            },
        ];
        let placements = layout_content(&content, &leaves, 100.0, 40.0, TextAlign::Left);
        assert_eq!(placements.len(), 3);
        assert_eq!(placements[0].top, 3.0);
        assert_eq!(placements[0].x, 10.0);
        assert_eq!(placements[1].top, 15.0);
        assert_eq!(placements[1].x, 0.0);
        assert_eq!(placements[2].top, 27.0);
        assert_eq!(placements[2].x, 5.0);
        assert_eq!(placements[2].width, 30.0);
        assert_eq!(placements[2].height, 10.0);
    }

    #[test]
    fn nested_rows_columns_keep_shared_icon_beside_stacked_text() {
        let content = Content::Row {
            gap: Some(4),
            align: Some(ContentAlign::Center),
            children: vec![
                Content::Icon {
                    icon: "I".into(),
                    style: ContentStyle::default(),
                },
                Content::Column {
                    gap: Some(1),
                    align: Some(ContentAlign::Start),
                    children: vec![
                        Content::Text {
                            text: "up".into(),
                            style: ContentStyle::default(),
                        },
                        Content::Text {
                            text: "down".into(),
                            style: ContentStyle::default(),
                        },
                    ],
                },
            ],
        };
        let leaves = [
            ContentMetrics {
                width: 10.0,
                height: 10.0,
            },
            ContentMetrics {
                width: 30.0,
                height: 10.0,
            },
            ContentMetrics {
                width: 20.0,
                height: 10.0,
            },
        ];
        let size = measure_content(&content, &leaves);
        assert_eq!(
            size,
            ContentMetrics {
                width: 44.0,
                height: 21.0
            }
        );
        let placements = layout_content(&content, &leaves, 100.0, 40.0, TextAlign::Center);
        assert_eq!(placements.len(), 3);
        assert_eq!(placements[0].x, 28.0);
        assert_eq!(placements[0].top, 15.0);
        assert_eq!(placements[1].x, 42.0);
        assert_eq!(placements[1].top, 9.5);
        assert_eq!(placements[2].x, 42.0);
        assert_eq!(placements[2].top, 20.5);
    }

    #[test]
    fn content_layout_clips_overflow_at_right_and_bottom() {
        let content = Content::Column {
            gap: Some(2),
            align: None,
            children: vec![
                Content::Text {
                    text: "a".into(),
                    style: ContentStyle::default(),
                },
                Content::Text {
                    text: "b".into(),
                    style: ContentStyle::default(),
                },
                Content::Text {
                    text: "c".into(),
                    style: ContentStyle::default(),
                },
                Content::Text {
                    text: "d".into(),
                    style: ContentStyle::default(),
                },
            ],
        };
        let leaves = [
            ContentMetrics {
                width: 50.0,
                height: 12.0,
            },
            ContentMetrics {
                width: 50.0,
                height: 12.0,
            },
            ContentMetrics {
                width: 50.0,
                height: 12.0,
            },
            ContentMetrics {
                width: 50.0,
                height: 12.0,
            },
        ];
        let placements = layout_content(&content, &leaves, 60.0, 30.0, TextAlign::Left);
        assert_eq!(placements.len(), 3);
        assert_eq!(placements[0].top, 0.0);
        assert_eq!(placements[2].top, 28.0);
        assert_eq!(placements[2].height, 2.0);
        let narrow = layout_content(
            &Content::Text {
                text: "long".into(),
                style: ContentStyle::default(),
            },
            &[ContentMetrics {
                width: 100.0,
                height: 10.0,
            }],
            60.0,
            20.0,
            TextAlign::Right,
        );
        assert_eq!(narrow[0].width, 60.0);
        assert_eq!(narrow[0].x, 0.0);
    }
}
