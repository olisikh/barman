//! Typed item styles, themes, and declarative menus.
use std::collections::{BTreeMap, BTreeSet, HashSet};

use serde::{Deserialize, Serialize};

use crate::{valid_color, Config, Error, Item, Popup};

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

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum Insets {
    /// Compatibility shorthand: apply one value to all four edges.
    Uniform(u32),
    Edges(InsetEdges),
}

impl<'de> Deserialize<'de> for Insets {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        struct InsetsVisitor;
        impl<'de> serde::de::Visitor<'de> for InsetsVisitor {
            type Value = Insets;

            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("a nonnegative integer or a table with left/right/top/bottom")
            }

            fn visit_u64<E>(self, value: u64) -> Result<Self::Value, E>
            where
                E: serde::de::Error,
            {
                u32::try_from(value)
                    .map(Insets::Uniform)
                    .map_err(|_| E::custom("inset value exceeds u32 range"))
            }

            fn visit_i64<E>(self, value: i64) -> Result<Self::Value, E>
            where
                E: serde::de::Error,
            {
                u32::try_from(value)
                    .map(Insets::Uniform)
                    .map_err(|_| E::custom("inset value must be nonnegative and fit in u32"))
            }

            fn visit_map<A>(self, mut map: A) -> Result<Self::Value, A::Error>
            where
                A: serde::de::MapAccess<'de>,
            {
                let mut edges = InsetEdges::default();
                while let Some(key) = map.next_key::<String>()? {
                    let slot = match key.as_str() {
                        "left" => &mut edges.left,
                        "right" => &mut edges.right,
                        "top" => &mut edges.top,
                        "bottom" => &mut edges.bottom,
                        _ => {
                            return Err(serde::de::Error::unknown_field(
                                &key,
                                &["left", "right", "top", "bottom"],
                            ))
                        }
                    };
                    if slot.is_some() {
                        return Err(serde::de::Error::duplicate_field(match key.as_str() {
                            "left" => "left",
                            "right" => "right",
                            "top" => "top",
                            _ => "bottom",
                        }));
                    }
                    *slot = Some(map.next_value()?);
                }
                Ok(Insets::Edges(edges))
            }
        }
        deserializer.deserialize_any(InsetsVisitor)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct InsetEdges {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub left: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub right: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub top: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bottom: Option<u32>,
}

impl Insets {
    fn merge(&mut self, patch: &Insets) {
        match patch {
            Self::Uniform(value) => *self = Self::Uniform(*value),
            Self::Edges(patch) => {
                let edges = match self {
                    Self::Uniform(value) => InsetEdges {
                        left: Some(*value),
                        right: Some(*value),
                        top: Some(*value),
                        bottom: Some(*value),
                    },
                    Self::Edges(edges) => edges.clone(),
                };
                *self = Self::Edges(InsetEdges {
                    left: patch.left.or(edges.left),
                    right: patch.right.or(edges.right),
                    top: patch.top.or(edges.top),
                    bottom: patch.bottom.or(edges.bottom),
                });
            }
        }
    }

    fn apply_to(&self, left: &mut u32, right: &mut u32, top: &mut u32, bottom: &mut u32) {
        match self {
            Self::Uniform(value) => {
                *left = *value;
                *right = *value;
                *top = *value;
                *bottom = *value;
            }
            Self::Edges(edges) => {
                if let Some(value) = edges.left {
                    *left = value;
                }
                if let Some(value) = edges.right {
                    *right = value;
                }
                if let Some(value) = edges.top {
                    *top = value;
                }
                if let Some(value) = edges.bottom {
                    *bottom = value;
                }
            }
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
#[serde(default, deny_unknown_fields)]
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
#[serde(default, deny_unknown_fields)]
pub struct Style {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub font: Option<FontSpec>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon: Option<IconStyle>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub foreground: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub background: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub padding: Option<Insets>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub margin: Option<Insets>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub corner_radius: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub border: Option<Border>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub align: Option<TextAlign>,
    /// Override a row/column container's content-declared gap.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gap: Option<u32>,
}

impl Style {
    pub fn is_empty(&self) -> bool {
        self.font.is_none()
            && self.icon.is_none()
            && self.foreground.is_none()
            && self.background.is_none()
            && self.padding.is_none()
            && self.margin.is_none()
            && self.corner_radius.is_none()
            && self.border.is_none()
            && self.width.is_none()
            && self.height.is_none()
            && self.align.is_none()
            && self.gap.is_none()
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
        if let Some(padding) = &patch.padding {
            if let Some(current) = &mut self.padding {
                current.merge(padding);
            } else {
                self.padding = Some(padding.clone());
            }
        }
        if let Some(margin) = &patch.margin {
            if let Some(current) = &mut self.margin {
                current.merge(margin);
            } else {
                self.margin = Some(margin.clone());
            }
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
        if patch.height.is_some() {
            self.height = patch.height;
        }
        if patch.align.is_some() {
            self.align = patch.align;
        }
        if patch.gap.is_some() {
            self.gap = patch.gap;
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Theme {
    pub font: Option<FontSpec>,
    pub icon_font: Option<FontSpec>,
    pub icon_color: Option<String>,
    pub icon_size: Option<u32>,
    pub foreground: Option<String>,
    pub background: Option<String>,
    pub padding: Option<Insets>,
    pub margin: Option<Insets>,
    pub item_spacing: Option<u32>,
    pub corner_radius: Option<u32>,
    pub border: Option<Border>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct NodeConfig {
    pub style: Style,
    pub states: BTreeMap<String, StateConfig>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PopupConfig {
    pub style: Style,
    pub states: BTreeMap<String, StateConfig>,
    pub nodes: BTreeMap<String, NodeConfig>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ItemConfig {
    pub style: Style,
    pub states: BTreeMap<String, StateConfig>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub nodes: BTreeMap<String, NodeConfig>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub popup: Option<PopupConfig>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct StateConfig {
    pub style: Style,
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
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImageFit {
    #[default]
    Contain,
    Cover,
    Fill,
    None,
    ScaleDown,
}

fn is_false(value: &bool) -> bool {
    !*value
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
pub struct NodeMeta {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub action: Option<String>,
    #[serde(skip_serializing_if = "Style::is_empty")]
    pub style: Style,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub states: BTreeMap<String, Style>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub state: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Content {
    Row {
        #[serde(flatten)]
        meta: NodeMeta,
        #[serde(default)]
        gap: Option<u32>,
        #[serde(default)]
        align: Option<ContentAlign>,
        #[serde(default)]
        children: Vec<Content>,
    },
    Column {
        #[serde(flatten)]
        meta: NodeMeta,
        #[serde(default)]
        gap: Option<u32>,
        #[serde(default)]
        align: Option<ContentAlign>,
        #[serde(default)]
        children: Vec<Content>,
    },
    Text {
        #[serde(flatten)]
        meta: NodeMeta,
        text: String,
    },
    Icon {
        #[serde(flatten)]
        meta: NodeMeta,
        icon: Icon,
    },
    Image {
        #[serde(flatten)]
        meta: NodeMeta,
        source: String,
        width: u32,
        height: u32,
        #[serde(default)]
        fit: ImageFit,
        #[serde(default, skip_serializing_if = "is_false")]
        template: bool,
    },
}

impl Default for Content {
    fn default() -> Self {
        Self::Row {
            meta: NodeMeta::default(),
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
            Self::Text { .. } | Self::Icon { .. } | Self::Image { .. } => 1,
        }
    }

    pub fn meta(&self) -> &NodeMeta {
        match self {
            Self::Row { meta, .. }
            | Self::Column { meta, .. }
            | Self::Text { meta, .. }
            | Self::Icon { meta, .. }
            | Self::Image { meta, .. } => meta,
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
    source: Option<String>,
    #[serde(default)]
    width: Option<u32>,
    #[serde(default)]
    height: Option<u32>,
    #[serde(default)]
    fit: Option<ImageFit>,
    #[serde(default)]
    template: Option<bool>,
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    action: Option<String>,
    #[serde(default)]
    style: Style,
    #[serde(default)]
    states: BTreeMap<String, Style>,
    #[serde(default)]
    state: Option<String>,
}

impl RawContent {
    fn meta(&self) -> NodeMeta {
        NodeMeta {
            id: self.id.clone(),
            action: self.action.clone(),
            style: self.style.clone(),
            states: self.states.clone(),
            state: self.state.clone(),
        }
    }
}

impl<'de> Deserialize<'de> for Content {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        use serde::de::Error as _;
        let raw = RawContent::deserialize(deserializer)?;
        let meta = raw.meta();
        let has_image_fields = raw.source.is_some()
            || raw.width.is_some()
            || raw.height.is_some()
            || raw.fit.is_some()
            || raw.template.is_some();
        match raw.kind.as_str() {
            "row" | "column" => {
                if raw.text.is_some() || raw.icon.is_some() || has_image_fields {
                    return Err(D::Error::custom(format!(
                        "content `{}` only accepts gap, align and children",
                        raw.kind
                    )));
                }
                if raw.kind == "row" {
                    Ok(Content::Row {
                        meta,
                        gap: raw.gap,
                        align: raw.align,
                        children: raw.children,
                    })
                } else {
                    Ok(Content::Column {
                        meta,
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
                    || has_image_fields
                {
                    return Err(D::Error::custom(
                        "content `text` only accepts text and style",
                    ));
                }
                Ok(Content::Text {
                    meta,
                    text: raw.text.ok_or_else(|| content_missing("text", "text"))?,
                })
            }
            "icon" => {
                if raw.gap.is_some()
                    || raw.align.is_some()
                    || !raw.children.is_empty()
                    || raw.text.is_some()
                    || has_image_fields
                {
                    return Err(D::Error::custom(
                        "content `icon` only accepts icon and style",
                    ));
                }
                Ok(Content::Icon {
                    meta,
                    icon: raw.icon.ok_or_else(|| content_missing("icon", "icon"))?,
                })
            }
            "image" => {
                if raw.gap.is_some()
                    || raw.align.is_some()
                    || !raw.children.is_empty()
                    || raw.text.is_some()
                    || raw.icon.is_some()
                {
                    return Err(D::Error::custom(
                        "content `image` only accepts source, width, height, fit, template and style",
                    ));
                }
                Ok(Content::Image {
                    meta,
                    source: raw
                        .source
                        .ok_or_else(|| content_missing("image", "source"))?,
                    width: raw.width.ok_or_else(|| content_missing("image", "width"))?,
                    height: raw
                        .height
                        .ok_or_else(|| content_missing("image", "height"))?,
                    fit: raw.fit.unwrap_or_default(),
                    template: raw.template.unwrap_or(false),
                })
            }
            other => Err(D::Error::custom(format!(
                "unknown content type `{other}`; expected row, column, text, icon or image"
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
    pub padding_left: u32,
    pub padding_right: u32,
    pub padding_top: u32,
    pub padding_bottom: u32,
    pub margin_left: u32,
    pub margin_right: u32,
    pub margin_top: u32,
    pub margin_bottom: u32,
    pub corner_radius: u32,
    pub border: Option<Border>,
    pub item_spacing: u32,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub align: TextAlign,
    /// Node-local row/column gap override; never inherited by descendants.
    pub gap: Option<u32>,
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
/// host defaults and legacy plugin item fields -> user theme -> plugin typed
/// item/current-state styles -> user item style -> user matching state overrides.
pub fn resolve_style(
    config: &Config,
    qualified_id: &str,
    item: &Item,
    active_states: &[&str],
) -> Result<ResolvedStyle, Error> {
    resolve_style_with(
        &config.bar,
        &config.theme,
        &config.items,
        qualified_id,
        item,
        active_states,
    )
}

fn initial_resolved(bar: &crate::BarConfig) -> ResolvedStyle {
    ResolvedStyle {
        font: None,
        icon_font: None,
        icon_color: None,
        icon_size: None,
        foreground: bar.foreground.clone(),
        background: None,
        padding_left: 0,
        padding_right: 0,
        padding_top: 0,
        padding_bottom: 0,
        margin_left: 0,
        margin_right: 0,
        margin_top: 0,
        margin_bottom: 0,
        corner_radius: 0,
        border: None,
        item_spacing: 0,
        width: None,
        height: None,
        align: TextAlign::Left,
        gap: None,
    }
}

pub fn resolve_style_with(
    bar: &crate::BarConfig,
    theme: &Theme,
    item_configs: &BTreeMap<String, ItemConfig>,
    qualified_id: &str,
    item: &Item,
    active_states: &[&str],
) -> Result<ResolvedStyle, Error> {
    let mut resolved = initial_resolved(bar);
    if let Some(foreground) = &item.foreground {
        resolved.foreground = foreground.clone();
    }
    if let Some(background) = &item.background {
        resolved.background = Some(background.clone());
    }
    if item.padding > 0 {
        resolved.padding_left = item.padding;
        resolved.padding_right = item.padding;
        resolved.padding_top = item.padding;
        resolved.padding_bottom = item.padding;
    }
    apply_theme(&mut resolved, theme);
    apply_style(&mut resolved, &item.style);
    for state in active_states {
        if let Some(style) = item.states.get(*state) {
            apply_style(&mut resolved, style);
        }
    }
    if let Some(item_config) = item_configs.get(qualified_id) {
        apply_style(&mut resolved, &item_config.style);
        for state in active_states {
            if let Some(state_config) = item_config.states.get(*state) {
                apply_style(&mut resolved, &state_config.style);
            }
        }
    }
    validate_resolved(&resolved)?;
    Ok(resolved)
}

pub fn resolve_popup_style(
    config: &Config,
    qualified_id: &str,
    item: &Item,
    active_states: &[&str],
) -> Result<ResolvedStyle, Error> {
    resolve_popup_style_with(
        &config.bar,
        &config.theme,
        &config.items,
        qualified_id,
        item,
        active_states,
    )
}

pub fn resolve_popup_style_with(
    bar: &crate::BarConfig,
    theme: &Theme,
    item_configs: &BTreeMap<String, ItemConfig>,
    qualified_id: &str,
    item: &Item,
    active_states: &[&str],
) -> Result<ResolvedStyle, Error> {
    let mut resolved = initial_resolved(bar);
    apply_theme(&mut resolved, theme);
    let user_popup = item_configs
        .get(qualified_id)
        .and_then(|config| config.popup.as_ref());
    if let Some(popup) = &item.popup {
        validate_style(&popup.style)?;
        for style in popup.states.values() {
            validate_style(style)?;
        }
        apply_style(&mut resolved, &popup.style);
        let mut states = active_states.to_vec();
        if let Some(state) = popup.state.as_deref() {
            if !states.contains(&state) {
                states.push(state);
            }
        }
        for state in &states {
            if let Some(style) = popup.states.get(*state) {
                apply_style(&mut resolved, style);
            }
        }
        if let Some(config) = user_popup {
            validate_style(&config.style)?;
            for state_config in config.states.values() {
                validate_style(&state_config.style)?;
            }
            apply_style(&mut resolved, &config.style);
            for state in &states {
                if let Some(state_config) = config.states.get(*state) {
                    apply_style(&mut resolved, &state_config.style);
                }
            }
        }
    }
    validate_resolved(&resolved)?;
    Ok(resolved)
}

pub fn resolve_content_style(
    item_style: &ResolvedStyle,
    style: Option<&Style>,
) -> Result<ResolvedContentStyle, Error> {
    let mut resolved = ResolvedContentStyle {
        font: item_style.font.clone(),
        icon_font: item_style.icon_font.clone(),
        icon_color: item_style.icon_color.clone(),
        icon_size: item_style.icon_size,
        foreground: item_style.foreground.clone(),
    };
    if let Some(style) = style {
        validate_style(style)?;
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedContentNode {
    pub style: ResolvedStyle,
    pub children: Vec<ResolvedContentNode>,
}

fn inherited_resolved(parent: &ResolvedStyle) -> ResolvedStyle {
    ResolvedStyle {
        font: parent.font.clone(),
        icon_font: parent.icon_font.clone(),
        icon_color: parent.icon_color.clone(),
        icon_size: parent.icon_size,
        foreground: parent.foreground.clone(),
        background: None,
        padding_left: 0,
        padding_right: 0,
        padding_top: 0,
        padding_bottom: 0,
        margin_left: 0,
        margin_right: 0,
        margin_top: 0,
        margin_bottom: 0,
        corner_radius: 0,
        border: None,
        item_spacing: 0,
        width: None,
        height: None,
        align: parent.align,
        gap: None,
    }
}

pub fn resolve_node_style(
    parent: &ResolvedStyle,
    meta: &NodeMeta,
    config: Option<&NodeConfig>,
    host_states: &[&str],
) -> Result<ResolvedStyle, Error> {
    validate_style(&meta.style)?;
    for style in meta.states.values() {
        validate_style(style)?;
    }
    if let Some(config) = config {
        validate_style(&config.style)?;
        for state_config in config.states.values() {
            validate_style(&state_config.style)?;
        }
    }
    let mut states = host_states.to_vec();
    if let Some(state) = meta.state.as_deref() {
        if !states.contains(&state) {
            states.push(state);
        }
    }
    let mut resolved = inherited_resolved(parent);
    apply_style(&mut resolved, &meta.style);
    for state in &states {
        if let Some(style) = meta.states.get(*state) {
            apply_style(&mut resolved, style);
        }
    }
    if let Some(config) = config {
        apply_style(&mut resolved, &config.style);
        for state in &states {
            if let Some(state_config) = config.states.get(*state) {
                apply_style(&mut resolved, &state_config.style);
            }
        }
    }
    validate_resolved(&resolved)?;
    Ok(resolved)
}

pub fn resolve_content_styles<'a>(
    parent: &ResolvedStyle,
    content: &Content,
    user_nodes: &BTreeMap<String, NodeConfig>,
    host_states: &'a [&'a str],
) -> Result<ResolvedContentNode, Error> {
    resolve_content_styles_with(parent, content, user_nodes, |_, _| host_states.to_vec())
}

pub fn resolve_content_styles_with<'a, F>(
    parent: &ResolvedStyle,
    content: &Content,
    user_nodes: &BTreeMap<String, NodeConfig>,
    mut states_for: F,
) -> Result<ResolvedContentNode, Error>
where
    F: FnMut(&Content, &[usize]) -> Vec<&'a str>,
{
    fn recurse<'a, F>(
        parent: &ResolvedStyle,
        content: &Content,
        user_nodes: &BTreeMap<String, NodeConfig>,
        path: &mut Vec<usize>,
        states_for: &mut F,
    ) -> Result<ResolvedContentNode, Error>
    where
        F: FnMut(&Content, &[usize]) -> Vec<&'a str>,
    {
        let meta = content.meta();
        let config = meta.id.as_deref().and_then(|id| user_nodes.get(id));
        let host_states = states_for(content, path);
        let style = resolve_node_style(parent, meta, config, &host_states)?;
        let children = match content {
            Content::Row { children, .. } | Content::Column { children, .. } => {
                let mut resolved_children = Vec::with_capacity(children.len());
                for (index, child) in children.iter().enumerate() {
                    path.push(index);
                    let resolved = recurse(&style, child, user_nodes, path, states_for)?;
                    path.pop();
                    resolved_children.push(resolved);
                }
                resolved_children
            }
            Content::Text { .. } | Content::Icon { .. } | Content::Image { .. } => Vec::new(),
        };
        Ok(ResolvedContentNode { style, children })
    }

    let mut path = Vec::new();
    recurse(parent, content, user_nodes, &mut path, &mut states_for)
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
        padding.apply_to(
            &mut resolved.padding_left,
            &mut resolved.padding_right,
            &mut resolved.padding_top,
            &mut resolved.padding_bottom,
        );
    }
    if let Some(margin) = &style.margin {
        margin.apply_to(
            &mut resolved.margin_left,
            &mut resolved.margin_right,
            &mut resolved.margin_top,
            &mut resolved.margin_bottom,
        );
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
    if style.height.is_some() {
        resolved.height = style.height;
    }
    if style.align.is_some() {
        resolved.align = style.align.unwrap_or_default();
    }
    if style.gap.is_some() {
        resolved.gap = style.gap;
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
        padding.apply_to(
            &mut resolved.padding_left,
            &mut resolved.padding_right,
            &mut resolved.padding_top,
            &mut resolved.padding_bottom,
        );
    }
    if let Some(margin) = &theme.margin {
        margin.apply_to(
            &mut resolved.margin_left,
            &mut resolved.margin_right,
            &mut resolved.margin_top,
            &mut resolved.margin_bottom,
        );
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
pub const MAX_CONTENT_NODES: usize = 256;

pub fn validate_content(content: &Content) -> Result<(), Error> {
    let mut ids = HashSet::new();
    validate_content_node(content, 1, &mut 0, &mut 0, &mut ids)
}

fn validate_content_node(
    node: &Content,
    depth: usize,
    leaves: &mut usize,
    nodes: &mut usize,
    ids: &mut HashSet<String>,
) -> Result<(), Error> {
    if depth > MAX_CONTENT_DEPTH {
        return Err(Error::Style(format!(
            "content nesting exceeds maximum depth {MAX_CONTENT_DEPTH}"
        )));
    }
    *nodes += 1;
    if *nodes > MAX_CONTENT_NODES {
        return Err(Error::Style(format!(
            "content has more than {MAX_CONTENT_NODES} nodes"
        )));
    }
    validate_node_meta(node.meta(), ids)?;
    match node {
        Content::Row { children, .. } | Content::Column { children, .. } => {
            for child in children {
                validate_content_node(child, depth + 1, leaves, nodes, ids)?;
            }
        }
        Content::Text { .. } => {
            *leaves += 1;
            if *leaves > MAX_CONTENT_LEAVES {
                return Err(Error::Style(format!(
                    "content has more than {MAX_CONTENT_LEAVES} leaves"
                )));
            }
        }
        Content::Icon { icon, .. } => {
            *leaves += 1;
            if *leaves > MAX_CONTENT_LEAVES {
                return Err(Error::Style(format!(
                    "content has more than {MAX_CONTENT_LEAVES} leaves"
                )));
            }
            if let Icon::Structured(spec) = icon {
                if spec.value.is_empty() {
                    return Err(Error::Style("content icon value is empty".into()));
                }
            }
        }
        Content::Image {
            source,
            width,
            height,
            ..
        } => {
            *leaves += 1;
            if *leaves > MAX_CONTENT_LEAVES {
                return Err(Error::Style(format!(
                    "content has more than {MAX_CONTENT_LEAVES} leaves"
                )));
            }
            if source.trim().is_empty() {
                return Err(Error::Style("content image source is empty".into()));
            }
            if source.contains("://") {
                return Err(Error::Style(
                    "content image source must be a local file path".into(),
                ));
            }
            if *width == 0 {
                return Err(Error::Style(
                    "content image width must be greater than 0".into(),
                ));
            }
            if *height == 0 {
                return Err(Error::Style(
                    "content image height must be greater than 0".into(),
                ));
            }
        }
    }
    Ok(())
}

fn validate_node_meta(meta: &NodeMeta, ids: &mut HashSet<String>) -> Result<(), Error> {
    if let Some(id) = &meta.id {
        if id.trim().is_empty() {
            return Err(Error::Style("node id must not be empty".into()));
        }
        if !ids.insert(id.clone()) {
            return Err(Error::Style(format!("duplicate node id `{id}`")));
        }
    }
    if meta
        .action
        .as_deref()
        .is_some_and(|value| value.trim().is_empty())
    {
        return Err(Error::Style("node action must not be empty".into()));
    }
    if meta
        .state
        .as_deref()
        .is_some_and(|value| value.trim().is_empty())
    {
        return Err(Error::Style("node state must not be empty".into()));
    }
    validate_style(&meta.style)?;
    for (state, style) in &meta.states {
        if state.trim().is_empty() {
            return Err(Error::Style("node state name must not be empty".into()));
        }
        validate_style(style)?;
    }
    Ok(())
}

pub fn content_node_ids(content: &Content) -> BTreeSet<String> {
    let mut ids = BTreeSet::new();
    collect_node_ids(content, &mut ids);
    ids
}

fn collect_node_ids(content: &Content, ids: &mut BTreeSet<String>) {
    if let Some(id) = &content.meta().id {
        ids.insert(id.clone());
    }
    if let Content::Row { children, .. } | Content::Column { children, .. } = content {
        for child in children {
            collect_node_ids(child, ids);
        }
    }
}

pub fn validate_node_config(config: &NodeConfig) -> Result<(), Error> {
    validate_style(&config.style)?;
    for (state, state_config) in &config.states {
        if state.trim().is_empty() {
            return Err(Error::Style("node state name must not be empty".into()));
        }
        validate_style(&state_config.style)?;
    }
    Ok(())
}

pub fn validate_popup_config(config: &PopupConfig) -> Result<(), Error> {
    validate_style(&config.style)?;
    for (state, state_config) in &config.states {
        if state.trim().is_empty() {
            return Err(Error::Style("popup state name must not be empty".into()));
        }
        validate_style(&state_config.style)?;
    }
    for node in config.nodes.values() {
        validate_node_config(node)?;
    }
    Ok(())
}

pub fn validate_popup(popup: &Popup) -> Result<(), Error> {
    validate_style(&popup.style)?;
    for (state, style) in &popup.states {
        if state.trim().is_empty() {
            return Err(Error::Style("popup state name must not be empty".into()));
        }
        validate_style(style)?;
    }
    if popup
        .state
        .as_deref()
        .is_some_and(|value| value.trim().is_empty())
    {
        return Err(Error::Style("popup state must not be empty".into()));
    }
    validate_content(&popup.content)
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
    if style.height == Some(0) {
        return Err(Error::Style("height must be greater than 0".into()));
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
    if style.height == Some(0) {
        return Err(Error::Style("height must be greater than 0".into()));
    }
    Ok(())
}

fn measure_node(content: &Content, leaves: &[ContentMetrics], leaf: &mut usize) -> ContentMetrics {
    match content {
        Content::Text { .. } | Content::Icon { .. } | Content::Image { .. } => {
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
        Content::Text { .. } | Content::Icon { .. } | Content::Image { .. } => {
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
            ..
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
            ..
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

/// AppKit-free rectangle in top-left coordinates, relative to an item's
/// inner content box unless otherwise noted.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LayoutRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl LayoutRect {
    pub fn contains(&self, x: f64, y: f64) -> bool {
        self.width > 0.0
            && self.height > 0.0
            && x >= self.x
            && x < self.x + self.width
            && y >= self.y
            && y < self.y + self.height
    }

    pub fn intersection(&self, other: &Self) -> Self {
        let left = self.x.max(other.x);
        let top = self.y.max(other.y);
        let right = (self.x + self.width).min(other.x + other.width);
        let bottom = (self.y + self.height).min(other.y + other.height);
        Self {
            x: left,
            y: top,
            width: (right - left).max(0.0),
            height: (bottom - top).max(0.0),
        }
    }
}

/// A laid-out content node. Border-box coordinates are in top-left item
/// content coordinates; `outer` includes transparent margins, `content` is
/// the inner box after border and padding, and `clip` is the ancestor clip.
#[derive(Clone, Debug, PartialEq)]
pub struct NodeLayout {
    pub style: ResolvedStyle,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub outer: LayoutRect,
    pub content: LayoutRect,
    pub clip: LayoutRect,
    pub leaf: Option<usize>,
    pub children: Vec<NodeLayout>,
}

struct LayoutPlan<'a> {
    content: &'a Content,
    resolved: &'a ResolvedContentNode,
    leaf: Option<usize>,
    natural_border_width: f64,
    natural_border_height: f64,
    children: Vec<LayoutPlan<'a>>,
}

fn style_border(style: &ResolvedStyle) -> f64 {
    style
        .border
        .as_ref()
        .map_or(0.0, |border| f64::from(border.width))
}

fn style_margins(style: &ResolvedStyle) -> (f64, f64, f64, f64) {
    (
        f64::from(style.margin_left),
        f64::from(style.margin_right),
        f64::from(style.margin_top),
        f64::from(style.margin_bottom),
    )
}

impl<'a> LayoutPlan<'a> {
    fn border_width(&self) -> f64 {
        self.resolved
            .style
            .width
            .map(f64::from)
            .unwrap_or(self.natural_border_width)
            .max(0.0)
    }

    fn border_height(&self) -> f64 {
        self.resolved
            .style
            .height
            .map(f64::from)
            .unwrap_or(self.natural_border_height)
            .max(0.0)
    }

    fn outer_size(&self) -> (f64, f64) {
        let (left, right, top, bottom) = style_margins(&self.resolved.style);
        (
            self.border_width() + left + right,
            self.border_height() + top + bottom,
        )
    }
}

fn layout_plan<'a>(
    content: &'a Content,
    resolved: &'a ResolvedContentNode,
    leaves: &[ContentMetrics],
    leaf_cursor: &mut usize,
) -> LayoutPlan<'a> {
    let style = &resolved.style;
    let border = style_border(style);
    let extra_width = f64::from(style.padding_left) + f64::from(style.padding_right) + border * 2.0;
    let extra_height =
        f64::from(style.padding_top) + f64::from(style.padding_bottom) + border * 2.0;
    match content {
        Content::Text { .. } | Content::Icon { .. } | Content::Image { .. } => {
            let index = *leaf_cursor;
            *leaf_cursor += 1;
            let metrics = leaves.get(index).copied().unwrap_or(ContentMetrics {
                width: 0.0,
                height: 0.0,
            });
            LayoutPlan {
                content,
                resolved,
                leaf: Some(index),
                natural_border_width: metrics.width + extra_width,
                natural_border_height: metrics.height + extra_height,
                children: Vec::new(),
            }
        }
        Content::Row { gap, children, .. } | Content::Column { gap, children, .. } => {
            let child_plans: Vec<_> = children
                .iter()
                .zip(resolved.children.iter())
                .map(|(child, resolved_child)| {
                    layout_plan(child, resolved_child, leaves, leaf_cursor)
                })
                .collect();
            let gap = f64::from(style.gap.or(*gap).unwrap_or(0));
            let is_row = matches!(content, Content::Row { .. });
            let mut content_width = 0.0_f64;
            let mut content_height = 0.0_f64;
            if is_row {
                for (index, child) in child_plans.iter().enumerate() {
                    let (width, height) = child.outer_size();
                    content_width += width;
                    if index + 1 < child_plans.len() {
                        content_width += gap;
                    }
                    content_height = content_height.max(height);
                }
            } else {
                for (index, child) in child_plans.iter().enumerate() {
                    let (width, height) = child.outer_size();
                    content_width = content_width.max(width);
                    content_height += height;
                    if index + 1 < child_plans.len() {
                        content_height += gap;
                    }
                }
            }
            LayoutPlan {
                content,
                resolved,
                leaf: None,
                natural_border_width: content_width + extra_width,
                natural_border_height: content_height + extra_height,
                children: child_plans,
            }
        }
    }
}

/// Natural outer size of a styled content tree, including root margins.
pub fn measure_styled_content(
    content: &Content,
    resolved: &ResolvedContentNode,
    leaves: &[ContentMetrics],
) -> ContentMetrics {
    let plan = layout_plan(content, resolved, leaves, &mut 0);
    let (width, height) = plan.outer_size();
    ContentMetrics { width, height }
}

fn place_layout_plan(
    plan: &LayoutPlan<'_>,
    border_x: f64,
    border_y: f64,
    clip: LayoutRect,
) -> NodeLayout {
    let style = plan.resolved.style.clone();
    let width = plan.border_width();
    let height = plan.border_height();
    let (margin_left, margin_right, margin_top, margin_bottom) = style_margins(&style);
    let outer = LayoutRect {
        x: border_x - margin_left,
        y: border_y - margin_top,
        width: width + margin_left + margin_right,
        height: height + margin_top + margin_bottom,
    };
    let border = style_border(&style);
    let content = LayoutRect {
        x: border_x + border + f64::from(style.padding_left),
        y: border_y + border + f64::from(style.padding_top),
        width: (width
            - f64::from(style.padding_left)
            - f64::from(style.padding_right)
            - border * 2.0)
            .max(0.0),
        height: (height
            - f64::from(style.padding_top)
            - f64::from(style.padding_bottom)
            - border * 2.0)
            .max(0.0),
    };
    let child_clip = clip.intersection(&content);
    let children = match plan.content {
        Content::Row { align, gap, .. } | Content::Column { align, gap, .. } => {
            let gap = f64::from(style.gap.or(*gap).unwrap_or(0));
            let is_row = matches!(plan.content, Content::Row { .. });
            let default_align = if is_row {
                ContentAlign::Center
            } else {
                ContentAlign::Start
            };
            let align = align.unwrap_or(default_align);
            let mut positioned = Vec::with_capacity(plan.children.len());
            if is_row {
                let mut cursor_x = content.x;
                for child in &plan.children {
                    let (outer_width, outer_height) = child.outer_size();
                    let (_, _, child_margin_top, _) = style_margins(&child.resolved.style);
                    let outer_y = content.y
                        + match align {
                            ContentAlign::Start => 0.0,
                            ContentAlign::Center => (content.height - outer_height) / 2.0,
                            ContentAlign::End => content.height - outer_height,
                        };
                    positioned.push(place_layout_plan(
                        child,
                        cursor_x + f64::from(child.resolved.style.margin_left),
                        outer_y + child_margin_top,
                        child_clip,
                    ));
                    cursor_x += outer_width + gap;
                }
            } else {
                let mut cursor_y = content.y;
                for child in &plan.children {
                    let (outer_width, outer_height) = child.outer_size();
                    let (child_margin_left, _, _, _) = style_margins(&child.resolved.style);
                    let outer_x = content.x
                        + match align {
                            ContentAlign::Start => 0.0,
                            ContentAlign::Center => (content.width - outer_width) / 2.0,
                            ContentAlign::End => content.width - outer_width,
                        };
                    positioned.push(place_layout_plan(
                        child,
                        outer_x + child_margin_left,
                        cursor_y + f64::from(child.resolved.style.margin_top),
                        child_clip,
                    ));
                    cursor_y += outer_height + gap;
                }
            }
            positioned
        }
        Content::Text { .. } | Content::Icon { .. } | Content::Image { .. } => Vec::new(),
    };
    NodeLayout {
        style,
        x: border_x,
        y: border_y,
        width,
        height,
        outer,
        content,
        clip,
        leaf: plan.leaf,
        children,
    }
}

/// Lay out a styled content tree inside an item's inner content box. The
/// returned root and descendants use top-left coordinates relative to that
/// inner box; clipping is represented explicitly on every node.
pub fn layout_styled_content(
    content: &Content,
    resolved: &ResolvedContentNode,
    leaves: &[ContentMetrics],
    inner_width: f64,
    inner_height: f64,
    item_align: TextAlign,
) -> NodeLayout {
    let inner_width = inner_width.max(0.0);
    let inner_height = inner_height.max(0.0);
    let plan = layout_plan(content, resolved, leaves, &mut 0);
    let (outer_width, outer_height) = plan.outer_size();
    let (margin_left, _, margin_top, _) = style_margins(&plan.resolved.style);
    let outer_x = match item_align {
        TextAlign::Left => 0.0,
        TextAlign::Center => ((inner_width - outer_width) / 2.0).max(0.0),
        TextAlign::Right => (inner_width - outer_width).max(0.0),
    };
    let outer_y = if outer_height <= inner_height {
        (inner_height - outer_height) / 2.0
    } else {
        0.0
    };
    let clip = LayoutRect {
        x: 0.0,
        y: 0.0,
        width: inner_width,
        height: inner_height,
    };
    place_layout_plan(&plan, outer_x + margin_left, outer_y + margin_top, clip)
}

/// Return the hit path from the content root to the deepest laid-out node
/// whose border box and ancestor clip contain the point. Margins stay
/// transparent; descendants are checked before parents.
pub fn hit_test_content_chain<'a>(
    content: &'a Content,
    layout: &'a NodeLayout,
    x: f64,
    y: f64,
) -> Vec<(Vec<usize>, &'a Content, &'a NodeLayout)> {
    fn visit<'a>(
        content: &'a Content,
        layout: &'a NodeLayout,
        x: f64,
        y: f64,
        path: &mut Vec<usize>,
        out: &mut Vec<(Vec<usize>, &'a Content, &'a NodeLayout)>,
    ) -> bool {
        let border = LayoutRect {
            x: layout.x,
            y: layout.y,
            width: layout.width,
            height: layout.height,
        };
        if !layout.clip.contains(x, y) || !border.contains(x, y) {
            return false;
        }
        if let Content::Row { children, .. } | Content::Column { children, .. } = content {
            for (index, child) in children.iter().enumerate().rev() {
                if let Some(child_layout) = layout.children.get(index) {
                    path.push(index);
                    if visit(child, child_layout, x, y, path, out) {
                        path.pop();
                        out.push((path.clone(), content, layout));
                        return true;
                    }
                    path.pop();
                }
            }
        }
        out.push((path.clone(), content, layout));
        true
    }

    let mut out = Vec::new();
    let mut path = Vec::new();
    if visit(content, layout, x, y, &mut path, &mut out) {
        out.reverse();
        out
    } else {
        Vec::new()
    }
}

/// Return the deepest laid-out node whose border box and ancestor clip contain
/// the point.
pub fn hit_test_content<'a>(
    content: &'a Content,
    layout: &'a NodeLayout,
    x: f64,
    y: f64,
) -> Option<(&'a Content, &'a NodeLayout)> {
    hit_test_content_chain(content, layout, x, y)
        .pop()
        .map(|(_, content, layout)| (content, layout))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{PopupPlacement, PopupTrigger, Position, Style};

    fn item() -> Item {
        Item {
            id: "time".into(),
            position: Position::Right,
            content: Content::default(),
            visible: true,
            padding: 2,
            foreground: Some("#111111".into()),
            background: None,
            display: None,
            style: Style {
                background: Some("#222222".into()),
                ..Style::default()
            },
            states: BTreeMap::new(),
            state: None,
            menu: Vec::new(),
            popup: None,
        }
    }

    #[test]
    fn style_cascade_uses_theme_plugin_item_then_user_item_then_state_override() {
        let config: Config = toml::from_str(
            "packages=[]\n[theme]\nforeground='#aaaaaa'\nbackground='#333333'\nitem_spacing=4\n[theme.font]\nfamily='Menlo'\nsize=12\n[items.\"clock.time\".style]\nforeground='#bbbbbb'\n[items.\"clock.time\".states.hover.style]\nbackground='#444444'\n",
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
        assert_eq!(normal.background.as_deref(), Some("#222222"));
        assert_eq!(normal.item_spacing, 4);
        assert_eq!(normal.font.as_ref().and_then(FontSpec::name), Some("Menlo"));
        let hover = resolve_style(&config, "clock.time", &item, &["hover"]).unwrap();
        assert_eq!(hover.background.as_deref(), Some("#444444"));
    }

    #[test]
    fn plugin_typed_style_overrides_theme_but_user_item_style_still_wins() {
        let config: Config = toml::from_str(
            r#"packages=[]
[theme]
foreground='#aaaaaa'
padding={left=6,right=6,top=2,bottom=2}
[theme.icon_font]
name='sketchybar-app-font'
size=13
[items.'clock.time'.style]
foreground='#abcdef'
"#,
        )
        .unwrap();
        let mut item = item();
        item.foreground = Some("#111111".into());
        item.padding = 2;
        item.style.foreground = Some("#222222".into());
        item.style.padding = Some(Insets::Edges(InsetEdges {
            left: Some(1),
            right: Some(1),
            top: Some(2),
            bottom: Some(2),
        }));
        item.style.icon = Some(IconStyle {
            font: Some(FontSpec::Detailed(FontDetails {
                name: Some("JetBrainsMonoNF-Bold".into()),
                size: Some(16),
                ..Default::default()
            })),
            ..Default::default()
        });
        let resolved = resolve_style(&config, "clock.time", &item, &[]).unwrap();
        assert_eq!(resolved.foreground, "#abcdef");
        assert_eq!(resolved.padding_left, 1);
        assert_eq!(resolved.padding_top, 2);
        assert_eq!(
            resolved.icon_font.as_ref().and_then(FontSpec::name),
            Some("JetBrainsMonoNF-Bold")
        );
        let no_user_override: Config = toml::from_str("packages=[]").unwrap();
        let from_plugin = resolve_style(&no_user_override, "clock.time", &item, &[]).unwrap();
        assert_eq!(from_plugin.foreground, "#222222");
    }

    #[test]
    fn legacy_plugin_item_fields_remain_below_theme_defaults() {
        let config: Config = toml::from_str(
            "packages=[]\n[theme]\nforeground='#aaaaaa'\npadding={left=4,right=4,top=3,bottom=3}\n",
        )
        .unwrap();
        let mut item = item();
        item.foreground = Some("#111111".into());
        item.padding = 6;
        let resolved = resolve_style(&config, "clock.time", &item, &[]).unwrap();
        assert_eq!(resolved.foreground, "#aaaaaa");
        assert_eq!((resolved.padding_left, resolved.padding_top), (4, 3));
    }

    #[test]
    fn normal_item_style_overrides_plugin_state_defaults_but_user_states_win() {
        let config: Config = toml::from_str(
            r#"packages=[]
[items."clock.time".style]
padding={left=20}
foreground='#abcdef'
[items."clock.time".states.active.style]
padding={left=25}
"#,
        )
        .unwrap();
        let mut item = item();
        item.states.insert(
            "active".into(),
            Style {
                padding: Some(Insets::Edges(InsetEdges {
                    left: Some(1),
                    right: Some(2),
                    top: Some(3),
                    bottom: Some(4),
                })),
                foreground: Some("#111111".into()),
                ..Style::default()
            },
        );
        let active = resolve_style(&config, "clock.time", &item, &["active"]).unwrap();
        assert_eq!(active.foreground, "#abcdef");
        assert_eq!(active.padding_left, 25);
        assert_eq!(active.padding_right, 2);
    }

    #[test]
    fn item_configuration_requires_style_blocks_and_rejects_legacy_top_level_style() {
        assert!(toml::from_str::<Config>(
            "packages=[]\n[style.\"clock.time\"]\nforeground='#ffffff'\n"
        )
        .is_err());
        assert!(toml::from_str::<Config>(
            "packages=[]\n[items.\"clock.time\"]\nforeground='#ffffff'\n"
        )
        .is_err());
        assert!(toml::from_str::<Config>(
            "packages=[]\n[items.\"clock.time\".states.hover]\nbackground='#ffffff'\n"
        )
        .is_err());
        let config: Config = toml::from_str(
            "packages=[]\n[items.\"clock.time\".style]\nforeground='#ffffff'\n[items.\"clock.time\".states.hover.style]\nbackground='#222222'\n",
        )
        .unwrap();
        assert_eq!(
            config.items["clock.time"].states["hover"]
                .style
                .background
                .as_deref(),
            Some("#222222")
        );
    }

    #[test]
    fn box_insets_accept_uniform_or_edges_and_reject_axis_aliases() {
        assert_eq!(
            toml::from_str::<Style>("padding = 6").unwrap().padding,
            Some(Insets::Uniform(6))
        );
        assert_eq!(
            toml::from_str::<Style>("padding = { left = 20, right = 0, top = 2, bottom = 3 }")
                .unwrap()
                .padding,
            Some(Insets::Edges(InsetEdges {
                left: Some(20),
                right: Some(0),
                top: Some(2),
                bottom: Some(3),
            }))
        );
        let rejected_x = toml::from_str::<Style>("padding = { x = 6 }")
            .unwrap_err()
            .to_string();
        assert!(rejected_x.contains("unknown field"), "{rejected_x}");
        assert!(toml::from_str::<Style>("margin = { y = 2 }").is_err());
        assert!(toml::from_str::<Style>("padding = { left = 1, horizontal = 2 }").is_err());
    }

    #[test]
    fn inset_styles_serialize_and_roundtrip_in_the_public_shape() {
        for input in [
            "padding = 10\nmargin = 4",
            "padding = { left = 20 }\nmargin = { right = 3 }",
        ] {
            let style: Style = toml::from_str(input).unwrap();
            let serialized = toml::to_string(&style).unwrap();
            assert!(!serialized.contains("Uniform"), "{serialized}");
            assert!(!serialized.contains("Edges"), "{serialized}");
            assert_eq!(toml::from_str::<Style>(&serialized).unwrap(), style);
        }
    }

    #[test]
    fn uniform_padding_and_margin_apply_to_all_four_edges() {
        let config: Config = toml::from_str(
            r#"packages=[]
[items."clock.time".style]
padding=10
margin=4
"#,
        )
        .unwrap();
        let resolved = resolve_style(&config, "clock.time", &item(), &[]).unwrap();
        assert_eq!(
            (
                resolved.padding_left,
                resolved.padding_right,
                resolved.padding_top,
                resolved.padding_bottom
            ),
            (10, 10, 10, 10)
        );
        assert_eq!(
            (
                resolved.margin_left,
                resolved.margin_right,
                resolved.margin_top,
                resolved.margin_bottom
            ),
            (4, 4, 4, 4)
        );
    }

    #[test]
    fn inset_partial_updates_preserve_omitted_edges() {
        let mut style: Style =
            toml::from_str("padding = { left = 20, right = 6, top = 2 }").unwrap();
        style.merge(&toml::from_str("padding = { bottom = 4 }").unwrap());
        let mut resolved = resolve_style_with(
            &crate::BarConfig::default(),
            &Theme::default(),
            &BTreeMap::new(),
            "clock.time",
            &Item { style, ..item() },
            &[],
        )
        .unwrap();
        assert_eq!(resolved.padding_left, 20);
        assert_eq!(resolved.padding_right, 6);
        assert_eq!(resolved.padding_top, 2);
        assert_eq!(resolved.padding_bottom, 4);
        resolved.padding_left = 0;
        assert_eq!(resolved.padding_right, 6);
    }

    #[test]
    fn style_and_icon_unknown_fields_are_rejected() {
        assert!(toml::from_str::<Style>("padding = { left = 1, x = 2 }").is_err());
        assert!(toml::from_str::<Style>("icon = { padding = 2 }").is_err());
        assert!(toml::from_str::<Style>("icon = { color = '#ffffff', size = 14 }").is_ok());
        assert!(toml::from_str::<Style>("corner_radius = 4").is_ok());
        assert!(toml::from_str::<Theme>("item_spacing = 4").is_ok());
        assert!(toml::from_str::<Theme>("padding = 4\nunknown_theme_key = 1").is_err());
        let unknown_style =
            toml::from_str::<Config>("packages=[]\n[items.item.style]\nunknown_style_key=1\n")
                .unwrap_err()
                .to_string();
        assert!(unknown_style.contains("unknown field"), "{unknown_style}");
        let invalid_icon =
            toml::from_str::<Config>("packages=[]\n[items.item.states.active.icon]\npadding=2\n")
                .unwrap_err()
                .to_string();
        assert!(invalid_icon.contains("unknown field"), "{invalid_icon}");
    }

    #[test]
    fn padding_margin_and_state_overrides_cascade_by_edge() {
        let config: Config = toml::from_str(
            r#"packages=[]
[theme]
padding=3
margin=1
[items."clock.time".style]
padding={left=8, top=2}
margin={right=5}
[items."clock.time".states.active.style]
padding={left=10,right=9}
[items."clock.time".states.hover.style]
margin={top=7}
"#,
        )
        .unwrap();
        let item = item();
        let normal = resolve_style(&config, "clock.time", &item, &[]).unwrap();
        assert_eq!((normal.padding_left, normal.padding_right), (8, 3));
        assert_eq!((normal.padding_top, normal.padding_bottom), (2, 3));
        assert_eq!((normal.margin_left, normal.margin_right), (1, 5));
        let mut item = item;
        item.states.insert(
            "active".into(),
            Style {
                padding: Some(Insets::Edges(InsetEdges {
                    left: Some(6),
                    ..Default::default()
                })),
                ..Style::default()
            },
        );
        let active = resolve_style(&config, "clock.time", &item, &["active"]).unwrap();
        assert_eq!((active.padding_left, active.padding_right), (10, 9));
        assert_eq!(active.padding_bottom, 3);
        let hover = resolve_style(&config, "clock.time", &item, &["hover"]).unwrap();
        assert_eq!((hover.margin_top, hover.margin_bottom), (7, 1));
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
        let style = Style {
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
        let style = Style {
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
            meta: NodeMeta::default(),
            gap: Some(2),
            align: Some(ContentAlign::Center),
            children: vec![
                Content::Text {
                    text: "a".into(),
                    meta: NodeMeta::default(),
                },
                Content::Text {
                    text: "b".into(),
                    meta: NodeMeta::default(),
                },
                Content::Text {
                    text: "c".into(),
                    meta: NodeMeta::default(),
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
            meta: NodeMeta::default(),
            gap: Some(4),
            align: Some(ContentAlign::Center),
            children: vec![
                Content::Icon {
                    icon: "I".into(),
                    meta: NodeMeta::default(),
                },
                Content::Column {
                    meta: NodeMeta::default(),
                    gap: Some(1),
                    align: Some(ContentAlign::Start),
                    children: vec![
                        Content::Text {
                            text: "up".into(),
                            meta: NodeMeta::default(),
                        },
                        Content::Text {
                            text: "down".into(),
                            meta: NodeMeta::default(),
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
            meta: NodeMeta::default(),
            gap: Some(2),
            align: None,
            children: vec![
                Content::Text {
                    text: "a".into(),
                    meta: NodeMeta::default(),
                },
                Content::Text {
                    text: "b".into(),
                    meta: NodeMeta::default(),
                },
                Content::Text {
                    text: "c".into(),
                    meta: NodeMeta::default(),
                },
                Content::Text {
                    text: "d".into(),
                    meta: NodeMeta::default(),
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
                meta: NodeMeta::default(),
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

    #[test]
    fn content_node_budget_counts_empty_containers() {
        let row = |count| Content::Row {
            meta: NodeMeta::default(),
            gap: None,
            align: None,
            children: vec![Content::default(); count],
        };
        assert!(validate_content(&row(MAX_CONTENT_NODES - 1)).is_ok());
        assert!(validate_content(&row(MAX_CONTENT_NODES)).is_err());
        let nested = format!(
            "{}{{type='row'}}{}",
            "{type='row',children=[".repeat(32),
            "]}".repeat(32)
        );
        #[derive(serde::Deserialize)]
        struct Wrapper {
            content: Content,
        }
        let input = format!("content = {nested}");
        let decoded = toml::from_str::<Wrapper>(&input)
            .expect("moderately deep content must decode before validation");
        assert!(validate_content(&decoded.content).is_err());
    }

    #[test]
    fn styled_node_tree_validates_ids_actions_styles_and_duplicates() {
        let content = Content::Column {
            meta: NodeMeta {
                id: Some("body".into()),
                style: Style {
                    background: Some("#111111".into()),
                    padding: Some(Insets::Uniform(4)),
                    height: Some(20),
                    ..Default::default()
                },
                states: BTreeMap::from([(
                    "hover".into(),
                    Style {
                        border: Some(Border {
                            color: "#abcdef".into(),
                            width: 1,
                        }),
                        ..Default::default()
                    },
                )]),
                ..Default::default()
            },
            gap: Some(2),
            align: None,
            children: vec![Content::Text {
                meta: NodeMeta {
                    id: Some("label".into()),
                    action: Some("open".into()),
                    style: Style {
                        foreground: Some("#ffffff".into()),
                        ..Default::default()
                    },
                    ..Default::default()
                },
                text: "hello".into(),
            }],
        };
        validate_content(&content).unwrap();
        let ids = content_node_ids(&content);
        assert_eq!(ids.len(), 2);
        assert!(ids.contains("body") && ids.contains("label"));

        let mut duplicate = content.clone();
        if let Content::Column { children, .. } = &mut duplicate {
            children.push(Content::Text {
                meta: NodeMeta {
                    id: Some("label".into()),
                    ..Default::default()
                },
                text: "duplicate".into(),
            });
        }
        assert!(matches!(
            validate_content(&duplicate),
            Err(Error::Style(message)) if message.contains("duplicate node id")
        ));

        let bad_style = Content::Text {
            meta: NodeMeta {
                style: Style {
                    height: Some(0),
                    ..Default::default()
                },
                ..Default::default()
            },
            text: "x".into(),
        };
        assert!(matches!(validate_content(&bad_style), Err(Error::Style(_))));

        let empty_id = Content::Text {
            meta: NodeMeta {
                id: Some("   ".into()),
                ..Default::default()
            },
            text: "x".into(),
        };
        assert!(matches!(validate_content(&empty_id), Err(Error::Style(_))));
    }

    #[test]
    fn node_and_popup_style_cascades_inherit_parent_and_apply_user_overrides() {
        let config: Config = toml::from_str(
            r#"packages=[]
[items."demo.widget".nodes.label.style]
foreground='#abcdef'
[items."demo.widget".nodes.label.states.hover.style]
background='#111111'
[items."demo.widget".popup.style]
background='#202020'
[items."demo.widget".popup.nodes.title.style]
foreground='#fedcba'
"#,
        )
        .unwrap();
        let mut item = item();
        item.content = Content::Column {
            meta: NodeMeta {
                id: Some("body".into()),
                style: Style {
                    foreground: Some("#888888".into()),
                    background: Some("#222222".into()),
                    padding: Some(Insets::Uniform(3)),
                    height: Some(30),
                    ..Default::default()
                },
                states: BTreeMap::from([(
                    "pressed".into(),
                    Style {
                        foreground: Some("#999999".into()),
                        ..Default::default()
                    },
                )]),
                ..Default::default()
            },
            gap: Some(1),
            align: None,
            children: vec![
                Content::Text {
                    meta: NodeMeta {
                        id: Some("label".into()),
                        action: Some("go".into()),
                        style: Style {
                            foreground: Some("#000000".into()),
                            ..Default::default()
                        },
                        states: BTreeMap::from([
                            (
                                "hover".into(),
                                Style {
                                    background: Some("#333333".into()),
                                    ..Default::default()
                                },
                            ),
                            (
                                "error".into(),
                                Style {
                                    foreground: Some("#ff0000".into()),
                                    ..Default::default()
                                },
                            ),
                        ]),
                        state: Some("error".into()),
                    },
                    text: "hi".into(),
                },
                Content::Text {
                    meta: NodeMeta {
                        id: Some("subtitle".into()),
                        ..Default::default()
                    },
                    text: "artist".into(),
                },
            ],
        };
        let item_config = config.items.get("demo.widget").unwrap();
        let base = resolve_style(&config, "demo.widget", &item, &[]).unwrap();
        let tree =
            resolve_content_styles(&base, &item.content, &item_config.nodes, &["hover"]).unwrap();
        assert_eq!(tree.style.background.as_deref(), Some("#222222"));
        assert_eq!(tree.style.padding_left, 3);
        assert_eq!(tree.style.height, Some(30));
        let label = &tree.children[0].style;
        assert_eq!(label.foreground, "#abcdef");
        assert_eq!(label.background.as_deref(), Some("#111111"));
        assert_eq!(label.padding_left, 0);
        let subtitle = &tree.children[1].style;
        assert_eq!(subtitle.foreground, "#888888");
        assert_eq!(subtitle.background, None);
        assert_eq!(subtitle.padding_left, 0);

        item.popup = Some(Popup {
            trigger: PopupTrigger::Click,
            placement: PopupPlacement::Above,
            content: Content::Text {
                meta: NodeMeta {
                    id: Some("title".into()),
                    style: Style {
                        foreground: Some("#111111".into()),
                        ..Default::default()
                    },
                    ..Default::default()
                },
                text: "Song".into(),
            },
            style: Style {
                background: Some("#303030".into()),
                padding: Some(Insets::Uniform(6)),
                ..Default::default()
            },
            ..Default::default()
        });
        let popup_root = resolve_popup_style(&config, "demo.widget", &item, &[]).unwrap();
        assert_eq!(popup_root.background.as_deref(), Some("#202020"));
        assert_eq!(popup_root.padding_left, 6);
        let popup = item.popup.as_ref().unwrap();
        let popup_config = item_config.popup.as_ref().unwrap();
        let popup_tree =
            resolve_content_styles(&popup_root, &popup.content, &popup_config.nodes, &[]).unwrap();
        assert_eq!(popup_tree.style.foreground, "#fedcba");
    }

    #[test]
    fn popup_validation_rejects_invalid_styles_and_duplicate_node_ids() {
        let valid = Popup {
            trigger: PopupTrigger::Hover,
            placement: PopupPlacement::Below,
            content: Content::Text {
                meta: NodeMeta {
                    id: Some("title".into()),
                    ..Default::default()
                },
                text: "Song".into(),
            },
            style: Style {
                background: Some("#202020".into()),
                ..Default::default()
            },
            ..Default::default()
        };
        validate_popup(&valid).unwrap();
        let duplicate = Popup {
            content: Content::Column {
                meta: NodeMeta::default(),
                gap: None,
                align: None,
                children: vec![
                    Content::Text {
                        meta: NodeMeta {
                            id: Some("same".into()),
                            ..Default::default()
                        },
                        text: "one".into(),
                    },
                    Content::Text {
                        meta: NodeMeta {
                            id: Some("same".into()),
                            ..Default::default()
                        },
                        text: "two".into(),
                    },
                ],
            },
            ..Default::default()
        };
        assert!(matches!(validate_popup(&duplicate), Err(Error::Style(_))));
        let bad_style = Popup {
            style: Style {
                foreground: Some("red".into()),
                ..Default::default()
            },
            ..Default::default()
        };
        assert!(matches!(validate_popup(&bad_style), Err(Error::Style(_))));
    }

    #[test]
    fn node_style_gap_overrides_content_fallback_for_measurement_and_positioning() {
        let content = Content::Row {
            meta: NodeMeta {
                id: Some("root".into()),
                style: Style {
                    gap: Some(4),
                    ..Style::default()
                },
                states: BTreeMap::from([(
                    "hover".into(),
                    Style {
                        gap: Some(0),
                        ..Style::default()
                    },
                )]),
                ..NodeMeta::default()
            },
            gap: Some(2),
            align: Some(ContentAlign::Start),
            children: vec![
                Content::Text {
                    meta: NodeMeta::default(),
                    text: "a".into(),
                },
                Content::Text {
                    meta: NodeMeta::default(),
                    text: "b".into(),
                },
            ],
        };
        let config: Config = toml::from_str(
            r#"packages=[]
[items."demo.widget".nodes.root.style]
gap=6
[items."demo.widget".nodes.root.states.hover.style]
gap=0
"#,
        )
        .unwrap();
        let leaves = [
            ContentMetrics {
                width: 10.0,
                height: 8.0,
            },
            ContentMetrics {
                width: 10.0,
                height: 8.0,
            },
        ];
        let base = resolve_style(&config, "demo.widget", &item(), &[]).unwrap();
        let mut fallback_content = content.clone();
        if let Content::Row { meta, .. } = &mut fallback_content {
            meta.style.gap = None;
            meta.states.clear();
        }
        let fallback_nodes =
            resolve_content_styles(&base, &fallback_content, &BTreeMap::new(), &[]).unwrap();
        assert_eq!(
            measure_styled_content(&fallback_content, &fallback_nodes, &leaves).width,
            22.0
        );
        let fallback_layout = layout_styled_content(
            &fallback_content,
            &fallback_nodes,
            &leaves,
            100.0,
            20.0,
            TextAlign::Left,
        );
        assert_eq!(
            fallback_layout.children[1].x - fallback_layout.children[0].x,
            12.0
        );

        let default_nodes = resolve_content_styles(&base, &content, &BTreeMap::new(), &[]).unwrap();
        assert_eq!(
            measure_styled_content(&content, &default_nodes, &leaves).width,
            24.0
        );
        let default_layout = layout_styled_content(
            &content,
            &default_nodes,
            &leaves,
            100.0,
            20.0,
            TextAlign::Left,
        );
        assert_eq!(
            default_layout.children[1].x - default_layout.children[0].x,
            14.0
        );

        let user_nodes = &config.items["demo.widget"].nodes;
        let user_nodes_style = resolve_content_styles(&base, &content, user_nodes, &[]).unwrap();
        assert_eq!(
            measure_styled_content(&content, &user_nodes_style, &leaves).width,
            26.0
        );
        let overridden_layout = layout_styled_content(
            &content,
            &user_nodes_style,
            &leaves,
            100.0,
            20.0,
            TextAlign::Left,
        );
        assert_eq!(
            overridden_layout.children[1].x - overridden_layout.children[0].x,
            16.0
        );

        let hover_nodes = resolve_content_styles(&base, &content, user_nodes, &["hover"]).unwrap();
        assert_eq!(hover_nodes.style.gap, Some(0));
        assert_eq!(
            measure_styled_content(&content, &hover_nodes, &leaves).width,
            20.0
        );
        let hover_layout = layout_styled_content(
            &content,
            &hover_nodes,
            &leaves,
            100.0,
            20.0,
            TextAlign::Left,
        );
        assert_eq!(
            hover_layout.children[1].x - hover_layout.children[0].x,
            10.0
        );

        let serialized = toml::to_string(&config.items["demo.widget"].nodes).unwrap();
        assert!(serialized.contains("gap = 6"));
        let round_trip: BTreeMap<String, NodeConfig> = toml::from_str(&serialized).unwrap();
        assert_eq!(round_trip["root"].style.gap, Some(6));
        assert_eq!(round_trip["root"].states["hover"].style.gap, Some(0));
    }

    #[test]
    fn nested_container_gap_is_resolved_locally_for_measurement_and_positioning() {
        let content = Content::Row {
            meta: NodeMeta {
                style: Style {
                    gap: Some(5),
                    ..Style::default()
                },
                ..NodeMeta::default()
            },
            gap: Some(1),
            align: Some(ContentAlign::Start),
            children: vec![
                Content::Text {
                    meta: NodeMeta::default(),
                    text: "a".into(),
                },
                Content::Column {
                    meta: NodeMeta {
                        style: Style {
                            gap: Some(3),
                            ..Style::default()
                        },
                        ..NodeMeta::default()
                    },
                    gap: Some(1),
                    align: Some(ContentAlign::Start),
                    children: vec![
                        Content::Text {
                            meta: NodeMeta::default(),
                            text: "b".into(),
                        },
                        Content::Text {
                            meta: NodeMeta::default(),
                            text: "c".into(),
                        },
                    ],
                },
            ],
        };
        let config: Config = toml::from_str("packages=[]").unwrap();
        let base = resolve_style(&config, "demo.widget", &item(), &[]).unwrap();
        let resolved = resolve_content_styles(&base, &content, &BTreeMap::new(), &[]).unwrap();
        let leaves = [
            ContentMetrics {
                width: 10.0,
                height: 8.0,
            },
            ContentMetrics {
                width: 10.0,
                height: 8.0,
            },
            ContentMetrics {
                width: 10.0,
                height: 8.0,
            },
        ];
        assert_eq!(
            measure_styled_content(&content, &resolved, &leaves),
            ContentMetrics {
                width: 25.0,
                height: 19.0
            }
        );
        assert_eq!(resolved.children[0].style.gap, None);
        assert_eq!(resolved.children[1].style.gap, Some(3));
        let layout =
            layout_styled_content(&content, &resolved, &leaves, 100.0, 30.0, TextAlign::Left);
        let column = &layout.children[1];
        assert_eq!(column.x - layout.children[0].x, 15.0);
        assert_eq!(column.children[1].y - column.children[0].y, 11.0);
    }

    #[test]
    fn styled_layout_boxes_paint_containers_and_hit_test_nested_nodes() {
        let content = Content::Row {
            meta: NodeMeta {
                id: Some("root".into()),
                style: Style {
                    background: Some("#111111".into()),
                    padding: Some(Insets::Uniform(4)),
                    border: Some(Border {
                        color: "#ffffff".into(),
                        width: 1,
                    }),
                    width: Some(120),
                    height: Some(40),
                    ..Default::default()
                },
                ..Default::default()
            },
            gap: Some(2),
            align: Some(ContentAlign::Center),
            children: vec![
                Content::Column {
                    meta: NodeMeta {
                        id: Some("meta".into()),
                        style: Style {
                            background: Some("#222222".into()),
                            padding: Some(Insets::Uniform(1)),
                            margin: Some(Insets::Uniform(2)),
                            border: Some(Border {
                                color: "#333333".into(),
                                width: 1,
                            }),
                            width: Some(50),
                            height: Some(20),
                            ..Default::default()
                        },
                        ..Default::default()
                    },
                    gap: None,
                    align: Some(ContentAlign::Start),
                    children: vec![Content::Text {
                        meta: NodeMeta {
                            id: Some("title".into()),
                            action: Some("play".into()),
                            ..Default::default()
                        },
                        text: "Song".into(),
                    }],
                },
                Content::Icon {
                    meta: NodeMeta {
                        id: Some("control".into()),
                        action: Some("next".into()),
                        style: Style {
                            padding: Some(Insets::Uniform(2)),
                            ..Default::default()
                        },
                        ..Default::default()
                    },
                    icon: "I".into(),
                },
            ],
        };
        let config: Config = toml::from_str("packages=[]").unwrap();
        let base = resolve_style(&config, "demo.widget", &item(), &[]).unwrap();
        let resolved = resolve_content_styles(&base, &content, &BTreeMap::new(), &[]).unwrap();
        let leaves = [
            ContentMetrics {
                width: 30.0,
                height: 10.0,
            },
            ContentMetrics {
                width: 10.0,
                height: 10.0,
            },
        ];
        let layout =
            layout_styled_content(&content, &resolved, &leaves, 300.0, 100.0, TextAlign::Left);
        assert_eq!(
            (layout.x, layout.y, layout.width, layout.height),
            (0.0, 30.0, 120.0, 40.0)
        );
        assert_eq!(
            (
                layout.content.x,
                layout.content.y,
                layout.content.width,
                layout.content.height
            ),
            (5.0, 35.0, 110.0, 30.0)
        );
        assert_eq!(layout.style.background.as_deref(), Some("#111111"));

        let meta = &layout.children[0];
        assert_eq!(meta.style.background.as_deref(), Some("#222222"));
        assert_eq!(
            (meta.x, meta.y, meta.width, meta.height),
            (7.0, 40.0, 50.0, 20.0)
        );
        assert_eq!(
            meta.outer,
            LayoutRect {
                x: 5.0,
                y: 38.0,
                width: 54.0,
                height: 24.0
            }
        );
        assert_eq!(
            meta.content,
            LayoutRect {
                x: 9.0,
                y: 42.0,
                width: 46.0,
                height: 16.0
            }
        );
        let title = &meta.children[0];
        assert_eq!(
            (title.x, title.y, title.width, title.height),
            (9.0, 42.0, 30.0, 10.0)
        );
        let control = &layout.children[1];
        assert_eq!(
            (control.x, control.y, control.width, control.height),
            (61.0, 43.0, 14.0, 14.0)
        );

        let hit = hit_test_content(&content, &layout, title.x + 1.0, title.y + 1.0).unwrap();
        assert_eq!(hit.0.meta().id.as_deref(), Some("title"));
        let hit = hit_test_content(&content, &layout, meta.x + 0.5, meta.y + 0.5).unwrap();
        assert_eq!(hit.0.meta().id.as_deref(), Some("meta"));
        let hit =
            hit_test_content(&content, &layout, meta.outer.x + 0.5, meta.outer.y + 0.5).unwrap();
        assert_eq!(hit.0.meta().id.as_deref(), Some("root"));
        assert!(hit_test_content(&content, &layout, layout.x - 1.0, layout.y).is_none());
    }

    #[test]
    fn per_node_host_states_follow_pointer_paths_and_hit_chain_reports_paths() {
        let state = |color: &str| Style {
            background: Some(color.into()),
            ..Default::default()
        };
        let content = Content::Column {
            meta: NodeMeta::default(),
            gap: Some(2),
            align: Some(ContentAlign::Start),
            children: vec![
                Content::Text {
                    meta: NodeMeta {
                        id: Some("first".into()),
                        action: Some("a".into()),
                        style: Style {
                            background: Some("#111111".into()),
                            ..Default::default()
                        },
                        states: BTreeMap::from([
                            ("hover".into(), state("#aaaaaa")),
                            ("pressed".into(), state("#bbbbbb")),
                        ]),
                        ..Default::default()
                    },
                    text: "a".into(),
                },
                Content::Text {
                    meta: NodeMeta {
                        id: Some("second".into()),
                        action: Some("b".into()),
                        style: Style {
                            background: Some("#222222".into()),
                            ..Default::default()
                        },
                        states: BTreeMap::from([("hover".into(), state("#cccccc"))]),
                        ..Default::default()
                    },
                    text: "b".into(),
                },
            ],
        };
        let config: Config = toml::from_str("packages=[]").unwrap();
        let base = resolve_style(&config, "demo.widget", &item(), &[]).unwrap();
        let resolved = resolve_content_styles_with(&base, &content, &BTreeMap::new(), |_, path| {
            if path == [0] {
                vec!["pressed"]
            } else if path == [1] {
                vec!["hover"]
            } else {
                Vec::new()
            }
        })
        .unwrap();
        assert_eq!(resolved.style.background, None);
        assert_eq!(
            resolved.children[0].style.background.as_deref(),
            Some("#bbbbbb")
        );
        assert_eq!(
            resolved.children[1].style.background.as_deref(),
            Some("#cccccc")
        );
        let leaves = [
            ContentMetrics {
                width: 10.0,
                height: 10.0,
            },
            ContentMetrics {
                width: 10.0,
                height: 10.0,
            },
        ];
        let layout =
            layout_styled_content(&content, &resolved, &leaves, 100.0, 100.0, TextAlign::Left);
        let second = &layout.children[1];
        let chain = hit_test_content_chain(&content, &layout, second.x + 1.0, second.y + 1.0);
        assert_eq!(chain.len(), 2);
        assert!(chain[0].0.is_empty());
        assert_eq!(chain[1].0, vec![1]);
        assert_eq!(chain[1].1.meta().id.as_deref(), Some("second"));
        assert_eq!(chain[1].1.meta().action.as_deref(), Some("b"));
    }

    #[test]
    fn image_content_parses_validates_fit_modes_and_layout() {
        let content: Content = toml::from_str(
            "type='image'
source='/tmp/art.png'
width=64
height=48
fit='cover'
template=true
",
        )
        .unwrap();
        assert_eq!(content.leaf_count(), 1);
        assert!(matches!(
            content,
            Content::Image {
                ref source,
                width: 64,
                height: 48,
                fit: ImageFit::Cover,
                template: true,
                ..
            } if source == "/tmp/art.png"
        ));
        validate_content(&content).unwrap();
        let serialized = toml::to_string(&content).unwrap();
        assert!(serialized.contains("type = \"image\""));
        assert!(serialized.contains("fit = \"cover\""));
        let roundtrip: Content = toml::from_str(&serialized).unwrap();
        assert_eq!(roundtrip, content);
        let default_fit: Content = toml::from_str(
            "type='image'
source='art.png'
width=8
height=8
",
        )
        .unwrap();
        assert!(matches!(
            default_fit,
            Content::Image {
                fit: ImageFit::Contain,
                template: false,
                ..
            }
        ));
        for value in ["contain", "cover", "fill", "none", "scale_down"] {
            let parsed: Content = toml::from_str(&format!(
                "type='image'
source='art.png'
width=8
height=8
fit='{value}'
"
            ))
            .unwrap();
            assert!(matches!(parsed, Content::Image { .. }));
        }
        for bad in [
            "type='image'
source=''
width=8
height=8
",
            "type='image'
source='https://example.com/a.png'
width=8
height=8
",
            "type='image'
source='art.png'
width=0
height=8
",
            "type='image'
source='art.png'
width=8
height=0
",
            "type='image'
width=8
height=8
",
            "type='image'
source='art.png'
width=8
",
        ] {
            if let Ok(content) = toml::from_str::<Content>(bad) {
                assert!(validate_content(&content).is_err(), "should reject {bad}");
            }
        }
        let icon: Result<Icon, _> = toml::from_str(
            "kind='image'
value='art.png'",
        );
        assert!(icon.is_err(), "icon.kind=image must be rejected");

        let item_style = resolve_style(
            &toml::from_str("packages=[]").unwrap(),
            "demo.widget",
            &item(),
            &[],
        )
        .unwrap();
        let row: Content = toml::from_str(
            "type='row'
gap=4
children=[{type='image',id='art',source='art.png',width=64,height=48,fit='fill',style={corner_radius=6}},{type='text',text='title'}]
",
        )
        .unwrap();
        validate_content(&row).unwrap();
        let resolved = resolve_content_styles(&item_style, &row, &BTreeMap::new(), &[]).unwrap();
        let leaves = [
            ContentMetrics {
                width: 64.0,
                height: 48.0,
            },
            ContentMetrics {
                width: 30.0,
                height: 16.0,
            },
        ];
        let layout = layout_styled_content(&row, &resolved, &leaves, 200.0, 100.0, TextAlign::Left);
        let art = &layout.children[0];
        assert_eq!((art.width, art.height), (64.0, 48.0));
        assert_eq!(art.style.corner_radius, 6);
        let hit = hit_test_content(&row, &layout, art.x + 1.0, art.y + 1.0).unwrap();
        assert_eq!(hit.0.meta().id.as_deref(), Some("art"));
    }
}
