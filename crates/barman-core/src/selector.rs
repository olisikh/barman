//! Typed style selectors: parsing, specificity, and target matching.
use serde::Serialize;
use std::fmt;

use crate::Position;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum TargetKind {
    Item,
    Popup,
    Row,
    Column,
    Icon,
    Text,
    Image,
}

impl TargetKind {
    pub fn from_type_name(value: &str) -> Option<Self> {
        match value {
            "item" => Some(Self::Item),
            "popup" => Some(Self::Popup),
            "row" => Some(Self::Row),
            "column" => Some(Self::Column),
            "icon" => Some(Self::Icon),
            "text" => Some(Self::Text),
            "image" => Some(Self::Image),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Item => "item",
            Self::Popup => "popup",
            Self::Row => "row",
            Self::Column => "column",
            Self::Icon => "icon",
            Self::Text => "text",
            Self::Image => "image",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MatchTarget {
    pub plugin: String,
    pub item: String,
    pub id: Option<String>,
    pub kind: TargetKind,
    pub classes: Vec<String>,
    pub states: Vec<String>,
    pub action: Option<String>,
    pub section: Option<Position>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Specificity {
    pub ids: u32,
    pub classes: u32,
    pub types: u32,
}

impl fmt::Display for Specificity {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "({}, {}, {})",
            self.ids, self.classes, self.types
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Combinator {
    Descendant,
    Child,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Attribute {
    Plugin(String),
    Item(String),
    Id(String),
    State(String),
    Action(Option<String>),
    Section(Position),
}

impl Attribute {
    fn matches(&self, target: &MatchTarget) -> bool {
        match self {
            Self::Plugin(value) => target.plugin == *value,
            Self::Item(value) => target.item == *value,
            Self::Id(value) => target.id.as_deref() == Some(value.as_str()),
            Self::State(value) => target.states.iter().any(|state| state == value),
            Self::Action(expected) => match expected {
                Some(value) => target.action.as_deref() == Some(value.as_str()),
                None => target.action.is_some(),
            },
            Self::Section(value) => target.section == Some(*value),
        }
    }

    fn state_rank(&self) -> u8 {
        match self {
            Self::State(value) if value == "hover" => 1,
            Self::State(value) if value == "pressed" => 2,
            Self::State(_) => 3,
            _ => 0,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Compound {
    kind: Option<TargetKind>,
    ids: Vec<String>,
    classes: Vec<String>,
    attributes: Vec<Attribute>,
}

impl Compound {
    fn matches(&self, target: &MatchTarget) -> bool {
        self.kind.is_none_or(|kind| target.kind == kind)
            && self
                .ids
                .iter()
                .all(|id| target.id.as_deref() == Some(id.as_str()))
            && self
                .classes
                .iter()
                .all(|class| target.classes.iter().any(|declared| declared == class))
            && self
                .attributes
                .iter()
                .all(|attribute| attribute.matches(target))
    }

    fn matches_potential(&self, target: &MatchTarget) -> bool {
        self.kind.is_none_or(|kind| target.kind == kind)
            && self
                .ids
                .iter()
                .all(|id| target.id.as_deref() == Some(id.as_str()))
            && self
                .classes
                .iter()
                .all(|class| target.classes.iter().any(|declared| declared == class))
            && self.attributes.iter().all(|attribute| match attribute {
                Attribute::State(_) => true,
                other => other.matches(target),
            })
    }

    fn state_rank(&self) -> u8 {
        self.attributes
            .iter()
            .map(Attribute::state_rank)
            .max()
            .unwrap_or(0)
    }

    fn normalize(&self, output: &mut String) {
        if let Some(kind) = self.kind {
            output.push_str(kind.as_str());
        }
        for id in &self.ids {
            output.push('#');
            output.push_str(id);
        }
        for class in &self.classes {
            output.push('.');
            output.push_str(class);
        }
        for attribute in &self.attributes {
            output.push('[');
            match attribute {
                Attribute::Plugin(value) => {
                    output.push_str("plugin=");
                    push_attribute_value(output, value);
                }
                Attribute::Item(value) => {
                    output.push_str("item=");
                    push_attribute_value(output, value);
                }
                Attribute::Id(value) => {
                    output.push_str("id=");
                    push_attribute_value(output, value);
                }
                Attribute::State(value) => {
                    output.push_str("state=");
                    push_attribute_value(output, value);
                }
                Attribute::Action(Some(value)) => {
                    output.push_str("action=");
                    push_attribute_value(output, value);
                }
                Attribute::Action(None) => output.push_str("action"),
                Attribute::Section(value) => {
                    output.push_str("section=");
                    output.push_str(match value {
                        Position::Left => "left",
                        Position::Center => "center",
                        Position::Right => "right",
                    });
                }
            }
            output.push(']');
        }
    }
}

fn push_attribute_value(output: &mut String, value: &str) {
    if is_identifier(value) {
        output.push_str(value);
        return;
    }
    output.push('"');
    for character in value.chars() {
        match character {
            '\\' => output.push_str("\\\\"),
            '"' => output.push_str("\\\""),
            other => output.push(other),
        }
    }
    output.push('"');
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Selector {
    source: String,
    normalized: String,
    compounds: Vec<Compound>,
    combinators: Vec<Combinator>,
    specificity: Specificity,
}

impl Selector {
    pub fn parse(input: &str) -> Result<Self, String> {
        let parser = Parser::new(input);
        let (compounds, combinators) = parser.parse()?;
        let mut normalized = String::new();
        let mut specificity = Specificity::default();
        for (index, compound) in compounds.iter().enumerate() {
            if index > 0 {
                normalized.push_str(match combinators[index - 1] {
                    Combinator::Descendant => " ",
                    Combinator::Child => " > ",
                });
            }
            compound.normalize(&mut normalized);
            specificity.ids += compound.ids.len() as u32
                + compound
                    .attributes
                    .iter()
                    .filter(|attribute| matches!(attribute, Attribute::Id(_)))
                    .count() as u32;
            specificity.classes += compound.classes.len() as u32
                + compound
                    .attributes
                    .iter()
                    .filter(|attribute| !matches!(attribute, Attribute::Id(_)))
                    .count() as u32;
            specificity.types += u32::from(compound.kind.is_some());
        }
        Ok(Self {
            source: input.to_string(),
            normalized,
            compounds,
            combinators,
            specificity,
        })
    }

    pub fn source(&self) -> &str {
        &self.source
    }

    pub fn normalized(&self) -> &str {
        &self.normalized
    }

    pub fn specificity(&self) -> Specificity {
        self.specificity
    }

    pub fn state_rank(&self) -> u8 {
        self.compounds
            .iter()
            .map(Compound::state_rank)
            .max()
            .unwrap_or(0)
    }

    pub fn matches(&self, chain: &[MatchTarget]) -> bool {
        if self.compounds.is_empty() || chain.is_empty() {
            return false;
        }
        self.matches_at(self.compounds.len() - 1, chain.len() - 1, chain)
    }

    pub fn matches_potential(&self, chain: &[MatchTarget]) -> bool {
        if self.compounds.is_empty() || chain.is_empty() {
            return false;
        }
        self.matches_at_potential(self.compounds.len() - 1, chain.len() - 1, chain)
    }

    pub fn explicitly_targets_plugin(&self, plugin: &str) -> bool {
        self.compounds.iter().any(|compound| {
            compound
                .attributes
                .iter()
                .any(|attribute| matches!(attribute, Attribute::Plugin(value) if value == plugin))
        })
    }

    fn matches_at(&self, selector_index: usize, chain_index: usize, chain: &[MatchTarget]) -> bool {
        if !self.compounds[selector_index].matches(&chain[chain_index]) {
            return false;
        }
        if selector_index == 0 {
            return true;
        }
        match self.combinators[selector_index - 1] {
            Combinator::Child => {
                chain_index > 0 && self.matches_at(selector_index - 1, chain_index - 1, chain)
            }
            Combinator::Descendant => (0..chain_index)
                .rev()
                .any(|ancestor| self.matches_at(selector_index - 1, ancestor, chain)),
        }
    }

    fn matches_at_potential(
        &self,
        selector_index: usize,
        chain_index: usize,
        chain: &[MatchTarget],
    ) -> bool {
        if !self.compounds[selector_index].matches_potential(&chain[chain_index]) {
            return false;
        }
        if selector_index == 0 {
            return true;
        }
        match self.combinators[selector_index - 1] {
            Combinator::Child => {
                chain_index > 0
                    && self.matches_at_potential(selector_index - 1, chain_index - 1, chain)
            }
            Combinator::Descendant => (0..chain_index)
                .rev()
                .any(|ancestor| self.matches_at_potential(selector_index - 1, ancestor, chain)),
        }
    }
}

struct Parser<'a> {
    input: &'a str,
    offset: usize,
}

impl<'a> Parser<'a> {
    fn new(input: &'a str) -> Self {
        Self { input, offset: 0 }
    }

    fn error(&self, offset: usize, message: impl std::fmt::Display) -> String {
        let column = self.input[..offset.min(self.input.len())].chars().count() + 1;
        format!("{message} at column {column} in selector `{}`", self.input)
    }

    fn parse(mut self) -> Result<(Vec<Compound>, Vec<Combinator>), String> {
        let mut compounds = Vec::new();
        let mut combinators = Vec::new();
        self.skip_whitespace();
        if self.peek().is_none() {
            return Err(self.error(0, "selector must not be empty"));
        }
        loop {
            compounds.push(self.parse_compound()?);
            let had_whitespace = self.skip_whitespace();
            let Some(character) = self.peek() else {
                break;
            };
            if character == '>' {
                self.offset += 1;
                self.skip_whitespace();
                if self.peek().is_none() {
                    return Err(self.error(self.offset, "selector ends with `>`"));
                }
                combinators.push(Combinator::Child);
            } else if had_whitespace {
                combinators.push(Combinator::Descendant);
            } else {
                return Err(self.error(self.offset, format!("unexpected character `{character}`")));
            }
        }
        Ok((compounds, combinators))
    }

    fn parse_compound(&mut self) -> Result<Compound, String> {
        let mut compound = Compound {
            kind: None,
            ids: Vec::new(),
            classes: Vec::new(),
            attributes: Vec::new(),
        };
        if self
            .peek()
            .is_some_and(|character| character.is_ascii_alphabetic())
        {
            let start = self.offset;
            let name = self.take_identifier();
            let kind = TargetKind::from_type_name(name).ok_or_else(|| {
                self.error(
                    start,
                    format!(
                        "unknown target type `{name}`; expected item, popup, row, column, icon, text or image"
                    ),
                )
            })?;
            compound.kind = Some(kind);
        }
        loop {
            match self.peek() {
                Some('#') => {
                    let start = self.offset;
                    self.offset += 1;
                    let id = self.take_identifier();
                    if id.is_empty() {
                        return Err(self.error(start, "missing ID after `#`"));
                    }
                    compound.ids.push(id.to_string());
                }
                Some('.') => {
                    let start = self.offset;
                    self.offset += 1;
                    let class = self.take_identifier();
                    if class.is_empty() {
                        return Err(self.error(start, "missing class after `.`"));
                    }
                    compound.classes.push(class.to_string());
                }
                Some('[') => compound.attributes.push(self.parse_attribute()?),
                Some(character) if character.is_whitespace() || character == '>' => break,
                Some(character) => {
                    return Err(
                        self.error(self.offset, format!("unexpected character `{character}`"))
                    );
                }
                None => break,
            }
        }
        if compound.kind.is_none()
            && compound.ids.is_empty()
            && compound.classes.is_empty()
            && compound.attributes.is_empty()
        {
            return Err(self.error(self.offset, "expected a selector component"));
        }
        Ok(compound)
    }

    fn parse_attribute(&mut self) -> Result<Attribute, String> {
        let start = self.offset;
        self.offset += 1;
        self.skip_whitespace();
        let name = self.take_identifier().to_string();
        if name.is_empty() {
            return Err(self.error(start, "missing attribute name"));
        }
        if !matches!(
            name.as_str(),
            "plugin" | "item" | "id" | "state" | "action" | "section"
        ) {
            return Err(self.error(start, format!("unknown attribute `{name}`")));
        }
        self.skip_whitespace();
        let value = if self.peek() == Some('=') {
            self.offset += 1;
            self.skip_whitespace();
            if self.peek().is_none() || self.peek() == Some(']') {
                return Err(
                    self.error(self.offset, format!("missing value for attribute `{name}`"))
                );
            }
            Some(self.take_attribute_value()?)
        } else {
            None
        };
        self.skip_whitespace();
        if self.peek() != Some(']') {
            return Err(self.error(self.offset, "expected `]`"));
        }
        self.offset += 1;
        match (name.as_str(), value) {
            ("action", None) => Ok(Attribute::Action(None)),
            (_, None) => Err(self.error(start, format!("attribute `{name}` requires a value"))),
            ("plugin", Some(value)) => Ok(Attribute::Plugin(value)),
            ("item", Some(value)) => Ok(Attribute::Item(value)),
            ("id", Some(value)) => Ok(Attribute::Id(value)),
            ("state", Some(value)) => Ok(Attribute::State(value)),
            ("action", Some(value)) => Ok(Attribute::Action(Some(value))),
            ("section", Some(value)) => match value.as_str() {
                "left" => Ok(Attribute::Section(Position::Left)),
                "center" => Ok(Attribute::Section(Position::Center)),
                "right" => Ok(Attribute::Section(Position::Right)),
                _ => Err(self.error(
                    start,
                    format!("invalid section `{value}`; expected left, center or right"),
                )),
            },
            _ => Err(self.error(start, format!("invalid attribute `{name}`"))),
        }
    }

    fn take_attribute_value(&mut self) -> Result<String, String> {
        if matches!(self.peek(), Some('"' | '\'')) {
            let quote = self.peek().unwrap_or('"');
            self.offset += 1;
            let mut value = String::new();
            while let Some(character) = self.peek() {
                self.offset += character.len_utf8();
                if character == quote {
                    return Ok(value);
                }
                if character == '\\' {
                    let escaped = self
                        .peek()
                        .ok_or_else(|| self.error(self.offset, "unterminated escape"))?;
                    self.offset += escaped.len_utf8();
                    value.push(escaped);
                } else {
                    value.push(character);
                }
            }
            return Err(self.error(self.offset, "unterminated string"));
        }
        let start = self.offset;
        while let Some(character) = self.peek() {
            if character == ']' || character.is_whitespace() {
                break;
            }
            self.offset += character.len_utf8();
        }
        let value = &self.input[start..self.offset];
        if value.is_empty() {
            return Err(self.error(start, "missing attribute value"));
        }
        if !value.chars().all(|character| {
            character.is_ascii_alphanumeric() || matches!(character, '-' | '_' | '.')
        }) {
            return Err(self.error(
                start,
                format!(
                    "invalid unquoted attribute value `{value}`; quote strings containing punctuation or whitespace"
                ),
            ));
        }
        Ok(value.to_string())
    }

    fn take_identifier(&mut self) -> &'a str {
        let start = self.offset;
        while self.peek().is_some_and(|character| {
            character.is_ascii_alphanumeric() || matches!(character, '-' | '_')
        }) {
            self.offset += 1;
        }
        &self.input[start..self.offset]
    }

    fn skip_whitespace(&mut self) -> bool {
        let start = self.offset;
        while let Some(character) = self.peek() {
            if !character.is_whitespace() {
                break;
            }
            self.offset += character.len_utf8();
        }
        self.offset > start
    }

    fn peek(&self) -> Option<char> {
        self.input[self.offset..].chars().next()
    }
}

fn is_identifier(value: &str) -> bool {
    !value.is_empty()
        && value
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || matches!(character, '-' | '_'))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target(kind: TargetKind, id: Option<&str>) -> MatchTarget {
        MatchTarget {
            plugin: "spotify".into(),
            item: "icon".into(),
            id: id.map(str::to_string),
            kind,
            classes: vec!["control".into()],
            states: vec!["error".into()],
            action: Some("play_pause".into()),
            section: Some(Position::Right),
        }
    }

    #[test]
    fn parses_typical_selectors_and_specificity() {
        let cases = [
            ("icon", (0, 0, 1)),
            (".control", (0, 1, 0)),
            ("#workspace-number", (1, 0, 0)),
            ("item[plugin=spotify]#play", (1, 1, 1)),
            ("item[plugin=spotify][state=error]", (0, 2, 1)),
            ("item > row .control", (0, 1, 2)),
        ];
        for (source, expected) in cases {
            let selector = Selector::parse(source).unwrap();
            assert_eq!(
                (
                    selector.specificity().ids,
                    selector.specificity().classes,
                    selector.specificity().types
                ),
                expected,
                "{source}"
            );
        }
    }

    #[test]
    fn rejects_bad_selector_shapes() {
        for source in [
            "",
            " ",
            "button",
            "item#",
            "item[unknown=x]",
            "item[state]",
            "item[section=top]",
            "item >",
            "> item",
            "item,",
            "item[action='unterminated]",
            "item[plugin==spotify]",
            "item[state=hover,icon]",
        ] {
            assert!(Selector::parse(source).is_err(), "{source}");
        }
    }

    #[test]
    fn matches_kind_id_class_attributes_and_combinators() {
        let icon = target(TargetKind::Icon, Some("play"));
        let row = MatchTarget {
            kind: TargetKind::Row,
            id: Some("controls".into()),
            ..icon.clone()
        };
        let item = MatchTarget {
            kind: TargetKind::Item,
            id: Some("icon".into()),
            ..icon.clone()
        };
        let chain = vec![item.clone(), row, icon.clone()];
        for source in [
            "icon",
            "#play",
            ".control",
            "[plugin=spotify]",
            "[item=icon]",
            "[state=error]",
            "[action]",
            "[action=play_pause]",
            "[section=right]",
            "item > row > icon",
            "item row icon",
            "item > row .control[state=error]",
        ] {
            assert!(Selector::parse(source).unwrap().matches(&chain), "{source}");
        }
        assert!(!Selector::parse("text").unwrap().matches(&chain));
        assert!(!Selector::parse("row > icon")
            .unwrap()
            .matches(&[item, icon]));
        assert!(!Selector::parse("item[plugin=clock] icon")
            .unwrap()
            .matches(&chain));
    }

    #[test]
    fn parse_errors_report_character_columns() {
        let error = Selector::parse("item\u{00a0}button").unwrap_err();
        assert!(error.contains("column 6"), "{error}");
        let error = Selector::parse("item[plugin==spotify]").unwrap_err();
        assert!(error.contains("column 13"), "{error}");
    }

    #[test]
    fn normalizes_whitespace_and_quotes_values() {
        assert_eq!(
            Selector::parse("item  >  row   .control")
                .unwrap()
                .normalized(),
            "item > row .control"
        );
        assert_eq!(
            Selector::parse("item\u{00a0}icon").unwrap().normalized(),
            "item icon"
        );
        assert_eq!(
            Selector::parse("item[plugin=front-app]")
                .unwrap()
                .normalized(),
            "item[plugin=front-app]"
        );
        assert_eq!(
            Selector::parse("text[id=\"hello world\"]")
                .unwrap()
                .normalized(),
            "text[id=\"hello world\"]"
        );
        assert_eq!(
            Selector::parse("[plugin=front-app] item")
                .unwrap()
                .state_rank(),
            0
        );
        assert_eq!(
            Selector::parse("item[state=hover]").unwrap().state_rank(),
            1
        );
        assert_eq!(
            Selector::parse("item[state=pressed]").unwrap().state_rank(),
            2
        );
        assert_eq!(
            Selector::parse("item[state=error]").unwrap().state_rank(),
            3
        );
    }
}
