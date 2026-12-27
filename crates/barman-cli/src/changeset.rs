use barman_core::{Layout, PackageSpec, Selector};
use serde::{Deserialize, Serialize};
use toml_edit::{Array, DocumentMut, InlineTable, Item, Table, Value};

/// A formatting-preserving, in-memory edit to Barman's configuration.
///
/// This type deliberately has no filesystem or host side effects. Callers are responsible for
/// validating and publishing the rendered candidate.
#[derive(Clone, Debug)]
pub(crate) struct Changeset {
    document: DocumentMut,
}

impl Changeset {
    pub(crate) fn parse(input: &str) -> Result<Self, String> {
        let document = input
            .parse::<DocumentMut>()
            .map_err(|error| format!("invalid TOML: {error}"))?;
        Ok(Self { document })
    }

    #[cfg(test)]
    pub(crate) fn add_package(&mut self, source: &str) -> Result<(), String> {
        let packages = self.package_array_mut(true)?;
        if packages
            .iter()
            .any(|value| validate_package_value(value).is_err())
        {
            return Err("`packages` contains an invalid package entry".to_owned());
        }
        if packages.iter().any(|value| value.as_str() == Some(source)) {
            return Err(format!("package `{source}` is already declared"));
        }
        packages.push(source);
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn remove_package(&mut self, source: &str) -> Result<(), String> {
        let packages = self.package_array_mut(false)?;
        if packages
            .iter()
            .any(|value| validate_package_value(value).is_err())
        {
            return Err("`packages` contains an invalid package entry".to_owned());
        }
        let Some(index) = packages
            .iter()
            .position(|value| value.as_str() == Some(source))
        else {
            return Err(format!("package `{source}` is not declared"));
        };
        packages.remove(index);
        Ok(())
    }

    /// Replace the user's package list with the effective package specs.
    pub(crate) fn set_packages(&mut self, packages: &[PackageSpec]) -> Result<(), String> {
        if let Some(tables) = self
            .document
            .get_mut("packages")
            .and_then(Item::as_array_of_tables_mut)
        {
            // Preserve [[packages]] where the new list is still representable as it stands.
            // Mixed arrays require inline tables; inline values cannot carry all table decor.
            let mut last_position = 0;
            let ordered = packages.iter().all(|package| {
                let PackageSpec::Collection { source, .. } = package else {
                    return false;
                };
                let position = tables
                    .iter()
                    .position(|table| {
                        table.get("source").and_then(Item::as_str) == Some(source.as_str())
                    })
                    .unwrap_or(usize::MAX);
                let in_order = position >= last_position;
                last_position = position;
                in_order
            });
            if !packages.is_empty() && ordered {
                let mut old: Vec<_> = std::mem::take(tables).into_iter().collect();
                for package in packages {
                    let PackageSpec::Collection { source, plugins } = package else {
                        continue;
                    };
                    let position = old.iter().position(|table| {
                        table.get("source").and_then(Item::as_str) == Some(source.as_str())
                    });
                    let mut table = position.map(|index| old.remove(index)).unwrap_or_default();
                    if position.is_none() {
                        table.insert("source", toml_edit::value(source.as_str()));
                        table.insert("plugins", Item::Value(Value::Array(Array::new())));
                    }
                    if let Some(array) = table.get_mut("plugins").and_then(Item::as_array_mut) {
                        update_package_selection(array, plugins);
                    }
                    tables.push(table);
                }
                return Ok(());
            }
        }
        let array = self.package_array_mut(true)?;
        let same = array.len() == packages.len()
            && array
                .iter()
                .zip(packages.iter())
                .all(|(value, expected)| package_from_value(value).as_ref() == Some(expected));
        if !same {
            let mut existing: Vec<Value> = array.iter().cloned().collect();
            let mut result = Vec::with_capacity(packages.len());
            for package in packages {
                let exact = existing
                    .iter()
                    .position(|value| package_from_value(value).as_ref() == Some(package));
                let collection =
                    existing
                        .iter()
                        .position(|value| match (package_from_value(value), package) {
                            (
                                Some(PackageSpec::Collection { source: a, .. }),
                                PackageSpec::Collection { source: b, .. },
                            ) => a == *b,
                            _ => false,
                        });
                if let Some(index) = exact {
                    result.push(existing.remove(index));
                } else if let Some(index) = collection {
                    let mut value = existing.remove(index);
                    if let (Some(table), PackageSpec::Collection { plugins, .. }) =
                        (value.as_inline_table_mut(), package)
                    {
                        if let Some(selected) =
                            table.get_mut("plugins").and_then(Value::as_array_mut)
                        {
                            update_package_selection(selected, plugins);
                        }
                    }
                    result.push(value);
                } else {
                    result.push(package_spec_value(package));
                }
            }
            array.clear();
            for value in result {
                array.push_formatted(value);
            }
        }
        Ok(())
    }

    /// Replace the user's layout with an effective layout materialized from an
    /// inherited defaults layer.
    pub(crate) fn set_layout(&mut self, layout: &Layout) -> Result<(), String> {
        match self.document.get_mut("layout") {
            None => {
                let mut table = Table::new();
                for (section, items) in [
                    ("left", &layout.left),
                    ("center", &layout.center),
                    ("right", &layout.right),
                ] {
                    let mut array = Array::new();
                    for item in items {
                        array.push(item.as_str());
                    }
                    table.insert(section, Item::Value(Value::Array(array)));
                }
                self.document.insert("layout", Item::Table(table));
            }
            Some(Item::Table(table)) => {
                for (section, items) in [
                    ("left", &layout.left),
                    ("center", &layout.center),
                    ("right", &layout.right),
                ] {
                    set_layout_array_item(table, section, items)?;
                }
            }
            Some(Item::Value(Value::InlineTable(table))) => {
                for (section, items) in [
                    ("left", &layout.left),
                    ("center", &layout.center),
                    ("right", &layout.right),
                ] {
                    set_layout_array_value(table, section, items)?;
                }
            }
            Some(_) => return Err("`layout` must be a table".into()),
        }
        Ok(())
    }

    /// Add values that are missing from the target plugin settings. Existing values, including
    /// tables, arrays and values of a different type, are never replaced.
    pub(crate) fn seed_settings(
        &mut self,
        id: &str,
        effective_settings: &toml::Value,
    ) -> Result<(), String> {
        let settings = effective_settings
            .as_table()
            .ok_or_else(|| "seed settings must be a TOML table".to_owned())?;
        let root = self.document.as_table_mut();
        if !root.contains_key("plugins") {
            root.insert("plugins", Item::Table(Table::new()));
        }
        match root.get_mut("plugins") {
            Some(Item::Table(plugins)) => {
                let plugin = match plugins.get_mut(id) {
                    Some(Item::Table(table)) => SettingsTable::Table(table),
                    Some(Item::Value(Value::InlineTable(table))) => SettingsTable::Inline(table),
                    Some(_) => return Err(format!("`plugins.{id}` must be a table")),
                    None => {
                        plugins.insert(id, Item::Table(Table::new()));
                        match plugins.get_mut(id) {
                            Some(Item::Table(table)) => SettingsTable::Table(table),
                            _ => unreachable!("inserted a table"),
                        }
                    }
                };
                seed_table(settings, plugin);
            }
            Some(Item::Value(Value::InlineTable(plugins))) => {
                let plugin = match plugins.get_mut(id) {
                    Some(Value::InlineTable(table)) => SettingsTable::Inline(table),
                    Some(_) => return Err(format!("`plugins.{id}` must be a table")),
                    None => {
                        plugins.insert(id, Value::InlineTable(InlineTable::new()));
                        match plugins.get_mut(id) {
                            Some(Value::InlineTable(table)) => SettingsTable::Inline(table),
                            _ => unreachable!("inserted an inline table"),
                        }
                    }
                };
                seed_table(settings, plugin);
            }
            Some(_) => return Err("`plugins` must be a table".to_owned()),
            None => unreachable!("plugins table was created above"),
        }
        Ok(())
    }

    /// Remove only this plugin's settings and the caller-confirmed owned item IDs from explicit
    /// layout groups. `owned_items` must contain fully qualified IDs known to belong to `id`;
    /// the caller must reject ambiguous ownership before calling this method.
    pub(crate) fn remove_plugin(&mut self, id: &str, owned_items: &[String]) -> Result<(), String> {
        // Validate first so malformed layout data cannot leave a partially edited document.
        let mut owned = std::collections::HashSet::with_capacity(owned_items.len());
        let prefix = format!("{id}.");
        for item_id in owned_items {
            if !item_id.starts_with(&prefix) {
                return Err(format!(
                    "item `{item_id}` is not qualified for plugin `{id}`"
                ));
            }
            if !owned.insert(item_id.as_str()) {
                return Err(format!("duplicate owned item ID `{item_id}`"));
            }
        }

        match self.document.get("layout") {
            None => {}
            Some(Item::Table(table)) => {
                for section in ["left", "center", "right"] {
                    if let Some(item) = table.get(section) {
                        validate_layout_array(item.as_array(), section)?;
                    }
                }
            }
            Some(Item::Value(Value::InlineTable(table))) => {
                for section in ["left", "center", "right"] {
                    if let Some(value) = table.get(section) {
                        validate_layout_array(value.as_array(), section)?;
                    }
                }
            }
            Some(_) => return Err("`layout` must be a table".to_owned()),
        }
        match self.document.get("plugins") {
            None | Some(Item::Table(_)) | Some(Item::Value(Value::InlineTable(_))) => {}
            Some(_) => return Err("`plugins` must be a table".to_owned()),
        }
        match self.document.get("style") {
            None | Some(Item::Table(_)) | Some(Item::Value(Value::InlineTable(_))) => {}
            Some(_) => return Err("`style` must be a table".to_owned()),
        }

        if let Some(plugins_item) = self.document.get_mut("plugins") {
            match plugins_item {
                Item::Table(plugins) => {
                    plugins.remove(id);
                }
                Item::Value(Value::InlineTable(plugins)) => {
                    plugins.remove(id);
                }
                _ => unreachable!("plugins shape was checked above"),
            }
        }

        if let Some(style_item) = self.document.get_mut("style") {
            match style_item {
                Item::Table(style) => {
                    let keys: Vec<String> = style
                        .iter()
                        .filter_map(|(selector, _)| {
                            Selector::parse(selector)
                                .ok()
                                .filter(|parsed| parsed.explicitly_targets_plugin(id))
                                .map(|_| selector.to_string())
                        })
                        .collect();
                    for selector in keys {
                        style.remove(&selector);
                    }
                }
                Item::Value(Value::InlineTable(style)) => {
                    let keys: Vec<String> = style
                        .iter()
                        .filter_map(|(selector, _)| {
                            Selector::parse(selector)
                                .ok()
                                .filter(|parsed| parsed.explicitly_targets_plugin(id))
                                .map(|_| selector.to_string())
                        })
                        .collect();
                    for selector in keys {
                        style.remove(&selector);
                    }
                }
                _ => unreachable!("style shape was checked above"),
            }
        }

        if let Some(layout_item) = self.document.get_mut("layout") {
            match layout_item {
                Item::Table(layout) => {
                    for section in ["left", "center", "right"] {
                        if let Some(array) = layout.get_mut(section).and_then(Item::as_array_mut) {
                            remove_layout_ids(array, &owned);
                        }
                    }
                }
                Item::Value(Value::InlineTable(layout)) => {
                    for section in ["left", "center", "right"] {
                        if let Some(Value::Array(array)) = layout.get_mut(section) {
                            remove_layout_ids(array, &owned);
                        }
                    }
                }
                _ => unreachable!("layout shape was checked above"),
            }
        }
        Ok(())
    }

    /// Replace this plugin's explicit widget selection. Existing entries for
    /// other plugins keep their order; new placements are appended per group.
    pub(crate) fn replace_layout(
        &mut self,
        owned_items: &[String],
        placements: &[(String, String)],
    ) -> Result<(), String> {
        let owned: std::collections::HashSet<_> = owned_items.iter().map(String::as_str).collect();
        let mut selected = std::collections::HashSet::new();
        for (item, section) in placements {
            if !owned.contains(item.as_str()) {
                return Err(format!("widget `{item}` does not belong to the plugin"));
            }
            if !matches!(section.as_str(), "left" | "center" | "right") {
                return Err(format!("invalid layout section `{section}`"));
            }
            if !selected.insert(item) {
                return Err(format!("widget `{item}` was selected more than once"));
            }
        }
        if self.document.get("layout").is_none() {
            let mut table = Table::new();
            for section in ["left", "center", "right"] {
                table.insert(section, Item::Value(Value::Array(Array::new())));
            }
            self.document["layout"] = Item::Table(table);
        }
        match self.document.get_mut("layout") {
            Some(Item::Table(layout)) => {
                for section in ["left", "center", "right"] {
                    if let Some(item) = layout.get(section) {
                        validate_layout_array(item.as_array(), section)?;
                    }
                }
                for section in ["left", "center", "right"] {
                    let additions: Vec<_> = placements
                        .iter()
                        .filter(|(_, position)| position == section)
                        .collect();
                    if !layout.contains_key(section) && !additions.is_empty() {
                        layout.insert(section, Item::Value(Value::Array(Array::new())));
                    }
                    if let Some(array) = layout.get_mut(section).and_then(Item::as_array_mut) {
                        remove_layout_ids(array, &owned);
                        for (item, _) in additions {
                            array.push(item.as_str());
                        }
                    }
                }
            }
            Some(Item::Value(Value::InlineTable(layout))) => {
                for section in ["left", "center", "right"] {
                    if let Some(value) = layout.get(section) {
                        validate_layout_array(value.as_array(), section)?;
                    }
                }
                for section in ["left", "center", "right"] {
                    let additions: Vec<_> = placements
                        .iter()
                        .filter(|(_, position)| position == section)
                        .collect();
                    if !layout.contains_key(section) && !additions.is_empty() {
                        layout.insert(section, Value::Array(Array::new()));
                    }
                    if let Some(Value::Array(array)) = layout.get_mut(section) {
                        remove_layout_ids(array, &owned);
                        for (item, _) in additions {
                            array.push(item.as_str());
                        }
                    }
                }
            }
            _ => return Err("`layout` must be a table".into()),
        }
        Ok(())
    }

    /// Move one configured layout item relative to an anchor or to the end of
    /// a section. Existing order of other items is preserved.
    pub(crate) fn move_layout_item(
        &mut self,
        current: &Layout,
        item: &str,
        target: &LayoutMoveTarget,
    ) -> Result<(), String> {
        let sections = [
            ("left", &current.left),
            ("center", &current.center),
            ("right", &current.right),
        ];
        let find = |id: &str| -> Result<(&'static str, usize), String> {
            sections
                .iter()
                .find_map(|(section, ids)| {
                    ids.iter()
                        .position(|candidate| candidate == id)
                        .map(|index| (*section, index))
                })
                .ok_or_else(|| format!("layout item `{id}` is not configured"))
        };
        let (source_section, source_index) = find(item)?;
        let (target_section, target_index) = match target {
            LayoutMoveTarget::Section { section } => {
                if !matches!(section.as_str(), "left" | "center" | "right") {
                    return Err(format!("invalid layout section `{section}`"));
                }
                (section.as_str(), None)
            }
            LayoutMoveTarget::Before { anchor } | LayoutMoveTarget::After { anchor } => {
                if anchor == item {
                    return Err("cannot move a layout item relative to itself".into());
                }
                let (section, mut index) = find(anchor)?;
                if section == source_section && source_index < index {
                    index -= 1;
                }
                if matches!(target, LayoutMoveTarget::After { .. }) {
                    index += 1;
                }
                (section, Some(index))
            }
        };
        edit_layout_array(&mut self.document, source_section, false, |array| {
            let index = array
                .iter()
                .position(|value| value.as_str() == Some(item))
                .ok_or_else(|| {
                    format!("layout item `{item}` is not configured in `{source_section}`")
                })?;
            array.remove(index);
            Ok(())
        })?;
        edit_layout_array(&mut self.document, target_section, true, |array| {
            match target_index {
                Some(index) if index <= array.len() => {
                    array.insert(index, item);
                }
                _ => array.push(item),
            }
            Ok(())
        })
    }

    pub(crate) fn render(&self) -> String {
        self.document.to_string()
    }

    fn package_array_mut(&mut self, create: bool) -> Result<&mut Array, String> {
        if !self.document.contains_key("packages") {
            if !create {
                return Err("`packages` is not declared".to_owned());
            }
            self.document["packages"] = Item::Value(Value::Array(Array::new()));
        }
        let item = self
            .document
            .get_mut("packages")
            .ok_or_else(|| "`packages` is not declared".to_owned())?;
        if let Some(tables) = item.as_array_of_tables() {
            let mut array = Array::new();
            for table in tables.iter() {
                array.push(Value::InlineTable(table.clone().into_inline_table()));
            }
            *item = Item::Value(Value::Array(array));
        }
        item.as_array_mut()
            .ok_or_else(|| "`packages` must be an array".to_owned())
    }
}

fn update_package_selection(array: &mut Array, plugins: &[String]) {
    if array
        .iter()
        .map(Value::as_str)
        .eq(plugins.iter().map(|plugin| Some(plugin.as_str())))
    {
        return;
    }
    let mut existing: Vec<_> = array.iter().cloned().collect();
    array.clear();
    for plugin in plugins {
        if let Some(index) = existing
            .iter()
            .position(|value| value.as_str() == Some(plugin.as_str()))
        {
            array.push_formatted(existing.remove(index));
        } else {
            array.push(plugin.as_str());
        }
    }
}

fn package_spec_value(spec: &PackageSpec) -> Value {
    match spec {
        PackageSpec::Single(source) => Value::from(source.as_str()),
        PackageSpec::Collection { source, plugins } => {
            let mut table = InlineTable::new();
            table.insert("source", Value::from(source.as_str()));
            let mut array = Array::new();
            for plugin in plugins {
                array.push(plugin.as_str());
            }
            table.insert("plugins", Value::Array(array));
            Value::InlineTable(table)
        }
    }
}

fn package_from_value(value: &Value) -> Option<PackageSpec> {
    if let Some(source) = value.as_str() {
        return Some(PackageSpec::Single(source.to_string()));
    }
    let table = value.as_inline_table()?;
    let source = table.get("source")?.as_str()?.to_string();
    let plugins = table
        .get("plugins")?
        .as_array()?
        .iter()
        .map(|value| value.as_str().map(str::to_string))
        .collect::<Option<Vec<_>>>()?;
    Some(PackageSpec::Collection { source, plugins })
}

#[cfg(test)]
fn validate_package_value(value: &Value) -> Result<(), String> {
    if value.as_str().is_some() || value.is_inline_table() {
        Ok(())
    } else {
        Err("package entry must be a string or inline table".into())
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "mode", rename_all = "snake_case", deny_unknown_fields)]
pub enum LayoutMoveTarget {
    Before { anchor: String },
    After { anchor: String },
    Section { section: String },
}

fn edit_layout_array<T>(
    document: &mut DocumentMut,
    section: &str,
    create: bool,
    edit: impl FnOnce(&mut Array) -> Result<T, String>,
) -> Result<T, String> {
    match document.get_mut("layout") {
        Some(Item::Table(table)) => {
            if !table.contains_key(section) {
                if !create {
                    return Err(format!("layout section `{section}` is missing"));
                }
                table.insert(section, Item::Value(Value::Array(Array::new())));
            }
            let array = table
                .get_mut(section)
                .and_then(Item::as_array_mut)
                .ok_or_else(|| format!("`layout.{section}` must be an array"))?;
            edit(array)
        }
        Some(Item::Value(Value::InlineTable(table))) => {
            if !table.contains_key(section) {
                if !create {
                    return Err(format!("layout section `{section}` is missing"));
                }
                table.insert(section, Value::Array(Array::new()));
            }
            match table.get_mut(section) {
                Some(Value::Array(array)) => edit(array),
                _ => Err(format!("`layout.{section}` must be an array")),
            }
        }
        Some(_) => Err("`layout` must be a table".into()),
        None => Err("`layout` is not present".into()),
    }
}

fn validate_layout_array(array: Option<&Array>, section: &str) -> Result<(), String> {
    let array = array.ok_or_else(|| format!("`layout.{section}` must be an array"))?;
    if array.iter().any(|value| value.as_str().is_none()) {
        return Err(format!("`layout.{section}` must contain only strings"));
    }
    Ok(())
}

fn remove_layout_ids(array: &mut Array, owned: &std::collections::HashSet<&str>) {
    for index in (0..array.len()).rev() {
        if array
            .get(index)
            .and_then(Value::as_str)
            .is_some_and(|entry| owned.contains(entry))
        {
            array.remove(index);
        }
    }
}

fn set_layout_array_item(table: &mut Table, section: &str, items: &[String]) -> Result<(), String> {
    if let Some(existing) = table.get(section) {
        validate_layout_array(existing.as_array(), section)?;
    }
    match table.get_mut(section).and_then(Item::as_array_mut) {
        Some(array)
            if array.len() == items.len()
                && array
                    .iter()
                    .zip(items.iter())
                    .all(|(value, expected)| value.as_str() == Some(expected.as_str())) => {}
        Some(array) => {
            array.clear();
            for item in items {
                array.push(item.as_str());
            }
        }
        None => {
            let mut array = Array::new();
            for item in items {
                array.push(item.as_str());
            }
            table.insert(section, Item::Value(Value::Array(array)));
        }
    }
    Ok(())
}

fn set_layout_array_value(
    table: &mut InlineTable,
    section: &str,
    items: &[String],
) -> Result<(), String> {
    if let Some(value) = table.get(section) {
        validate_layout_array(value.as_array(), section)?;
    }
    match table.get_mut(section) {
        Some(Value::Array(array))
            if array.len() == items.len()
                && array
                    .iter()
                    .zip(items.iter())
                    .all(|(value, expected)| value.as_str() == Some(expected.as_str())) => {}
        Some(Value::Array(array)) => {
            array.clear();
            for item in items {
                array.push(item.as_str());
            }
        }
        Some(_) => return Err(format!("`layout.{section}` must be an array")),
        None => {
            let mut array = Array::new();
            for item in items {
                array.push(item.as_str());
            }
            table.insert(section, Value::Array(array));
        }
    }
    Ok(())
}

enum SettingsTable<'a> {
    Table(&'a mut Table),
    Inline(&'a mut InlineTable),
}

fn seed_table(suggestions: &toml::map::Map<String, toml::Value>, target: SettingsTable<'_>) {
    match target {
        SettingsTable::Table(table) => {
            for (key, suggested) in suggestions {
                match table.get_mut(key) {
                    Some(Item::Table(existing)) => {
                        if let toml::Value::Table(nested) = suggested {
                            seed_table(nested, SettingsTable::Table(existing));
                        }
                    }
                    Some(Item::Value(Value::InlineTable(existing))) => {
                        if let toml::Value::Table(nested) = suggested {
                            seed_table(nested, SettingsTable::Inline(existing));
                        }
                    }
                    Some(_) => {}
                    None => {
                        table.insert(key, item_from_toml(suggested));
                    }
                }
            }
        }
        SettingsTable::Inline(table) => {
            for (key, suggested) in suggestions {
                match table.get_mut(key) {
                    Some(Value::InlineTable(existing)) => {
                        if let toml::Value::Table(nested) = suggested {
                            seed_table(nested, SettingsTable::Inline(existing));
                        }
                    }
                    Some(_) => {}
                    None => {
                        table.insert(key, value_from_toml(suggested));
                    }
                }
            }
        }
    }
}

fn item_from_toml(value: &toml::Value) -> Item {
    match value {
        toml::Value::Table(table) => {
            let mut result = Table::new();
            for (key, value) in table {
                result.insert(key, item_from_toml(value));
            }
            Item::Table(result)
        }
        _ => Item::Value(value_from_toml(value)),
    }
}

fn value_from_toml(value: &toml::Value) -> Value {
    match value {
        toml::Value::String(value) => Value::from(value.as_str()),
        toml::Value::Integer(value) => Value::from(*value),
        toml::Value::Float(value) => Value::from(*value),
        toml::Value::Boolean(value) => Value::from(*value),
        toml::Value::Datetime(value) => Value::from(*value),
        toml::Value::Array(values) => {
            let mut result = Array::new();
            for value in values {
                result.push(value_from_toml(value));
            }
            Value::Array(result)
        }
        // TOML tables are represented as tables when inserted under a normal table and as
        // inline tables when nested into an existing inline table.
        toml::Value::Table(table) => {
            let mut result = InlineTable::new();
            for (key, value) in table {
                result.insert(key, value_from_toml(value));
            }
            Value::InlineTable(result)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings(input: &str) -> toml::Value {
        toml::from_str(input).expect("valid settings")
    }

    #[test]
    fn seeds_standard_tables_recursively_without_replacing_user_values() {
        let mut changes = Changeset::parse(
            "# keep this comment\n[plugins.clock]\nformat = 'user' # keep inline comment\n[plugins.clock.nested]\nchosen = 9\n",
        )
        .unwrap();
        changes
            .seed_settings(
                "clock",
                &settings("format = 'seed'\n[unused]\narray = [1, 2]\n[ nested ]\nchosen = 1\nadded = true\n"),
            )
            .unwrap();
        let rendered = changes.render();
        assert!(rendered.contains("# keep this comment"));
        assert!(rendered.contains("format = 'user' # keep inline comment"));
        assert!(rendered.contains("chosen = 9"));
        assert!(rendered.contains("added = true"));
        assert!(rendered.contains("array = [1, 2]"));
    }

    #[test]
    fn seeds_inline_tables_and_preserves_inline_style_and_existing_comments() {
        let mut changes = Changeset::parse(
            "plugins = { clock = { nested = { chosen = 7 }, list = [1, 2] } } # user table\n",
        )
        .unwrap();
        changes
            .seed_settings(
                "clock",
                &settings("[nested]\nchosen = 1\nadded = 'yes'\n[list]\nignored = true\n[other]\nnew = 3\n"),
            )
            .unwrap();
        let rendered = changes.render();
        assert!(rendered.contains("user table"));
        let parsed: toml::Value = toml::from_str(&rendered).unwrap();
        assert_eq!(
            parsed["plugins"]["clock"]["nested"]["chosen"].as_integer(),
            Some(7)
        );
        assert_eq!(
            parsed["plugins"]["clock"]["nested"]["added"].as_str(),
            Some("yes")
        );
        assert_eq!(
            parsed["plugins"]["clock"]["list"].as_array().unwrap().len(),
            2
        );
        assert_eq!(
            parsed["plugins"]["clock"]["other"]["new"].as_integer(),
            Some(3)
        );
    }

    #[test]
    fn quoted_plugin_id_and_existing_type_conflicts_are_preserved() {
        let mut changes = Changeset::parse(
            "plugins = { \"plugin.with-dot\" = { value = 'mine', array = [9], conflict = 42 } }\n",
        )
        .unwrap();
        changes
            .seed_settings(
                "plugin.with-dot",
                &settings(
                    "value = 'seed'\narray = [1, 2]\nconflict = { nested = true }\nnew = 'added'\n",
                ),
            )
            .unwrap();
        let rendered = changes.render();
        assert!(rendered.contains("plugin.with-dot"));
        let parsed: toml::Value = toml::from_str(&rendered).unwrap();
        let plugin = &parsed["plugins"]["plugin.with-dot"];
        assert_eq!(plugin["value"].as_str(), Some("mine"));
        assert_eq!(plugin["array"].as_array().unwrap()[0].as_integer(), Some(9));
        assert_eq!(plugin["conflict"].as_integer(), Some(42));
        assert_eq!(plugin["new"].as_str(), Some("added"));
    }

    #[test]
    fn removes_only_exact_plugin_layout_references_and_its_settings() {
        let mut changes = Changeset::parse(
            "packages = ['git:example/clock', 'local']\n[plugins]\nclock = { enabled = true }\nclock-extra = { enabled = true }\n[style.\"item[plugin=clock]\"]\nforeground = '#ffffff'\n[style.\"item[plugin=clock-extra]\"]\nforeground = '#000000'\n[style.\"#time\"]\nforeground = '#abcdef'\n[layout]\nleft = ['clock.time', 'clock-extra.time', 'other.item']\ncenter = ['clock.center']\nright = ['other.right']\n",
        )
        .unwrap();
        changes
            .remove_plugin("clock", &["clock.time".into(), "clock.center".into()])
            .unwrap();
        let rendered = changes.render();
        assert!(!rendered.contains("clock = {"));
        assert!(rendered.contains("clock-extra = { enabled = true }"));
        let parsed: toml::Value = toml::from_str(&rendered).unwrap();
        assert!(parsed["style"].get("item[plugin=clock]").is_none());
        assert_eq!(
            parsed["style"]["item[plugin=clock-extra]"]["foreground"].as_str(),
            Some("#000000")
        );
        assert_eq!(
            parsed["style"]["#time"]["foreground"].as_str(),
            Some("#abcdef")
        );
        let layout = parsed.get("layout").unwrap();
        assert_eq!(
            layout["left"],
            toml::Value::Array(vec!["clock-extra.time".into(), "other.item".into()])
        );
        assert_eq!(layout["center"], toml::Value::Array(vec![]));
        assert_eq!(
            layout["right"],
            toml::Value::Array(vec!["other.right".into()])
        );
        assert!(rendered.contains("packages = ['git:example/clock', 'local']"));
    }

    #[test]
    fn plugin_removal_keeps_widgets_of_a_dot_prefixed_plugin() {
        let mut changes = Changeset::parse(
            "[plugins]\n\"a\" = { enabled = true }\n\"a.b\" = { enabled = true }\n[layout]\nleft = ['a.widget', 'a.b.widget', 'a.b.other']\n",
        )
        .unwrap();
        changes.remove_plugin("a", &["a.widget".into()]).unwrap();
        let rendered = changes.render();
        let parsed: toml::Value = toml::from_str(&rendered).unwrap();
        assert!(parsed["plugins"].get("a").is_none());
        assert!(parsed["plugins"].get("a.b").is_some());
        assert_eq!(
            parsed["layout"]["left"],
            toml::Value::Array(vec!["a.b.widget".into(), "a.b.other".into()])
        );
    }

    #[test]
    fn adding_first_package_keeps_existing_tables_at_their_paths() {
        let mut changes = Changeset::parse("# header\n[bar]\nheight=30 # height\n").unwrap();
        changes.add_package("clock").unwrap();
        let text = changes.render();
        let config: barman_core::Config = toml::from_str(&text).unwrap();
        assert_eq!(config.packages, [PackageSpec::Single("clock".into())]);
        assert_eq!(config.bar.height, 30);
        assert!(text.contains("# header") && text.contains("# height"));
    }

    #[test]
    fn package_operations_preserve_comments_and_reject_duplicates_or_absence() {
        let mut changes = Changeset::parse(
            "packages = [\n  'one', # retain\n]\n# unrelated\nbar = { enabled = true }\n",
        )
        .unwrap();
        assert!(changes.add_package("one").is_err());
        changes.add_package("two").unwrap();
        assert!(changes.remove_package("missing").is_err());
        let rendered = changes.render();
        assert!(rendered.contains("retain"));
        assert!(rendered.contains("\"two\""));
        assert!(rendered.contains("# unrelated"));
        changes.remove_package("one").unwrap();
        let rendered = changes.render();
        assert!(rendered.contains("# retain"));
        assert!(rendered.contains("\"two\""));
        assert!(rendered.contains("bar = { enabled = true }"));
    }

    #[test]
    fn rejects_invalid_shapes_without_destroying_document() {
        let mut changes = Changeset::parse(
            "packages = 'bad'\n[plugins]\nclock = false\n[layout]\nleft = 'bad'\n",
        )
        .unwrap();
        let before = changes.render();
        assert!(changes.add_package("new").is_err());
        assert!(changes.seed_settings("clock", &settings("x = 1")).is_err());
        assert!(changes.remove_plugin("clock", &[]).is_err());
        assert_eq!(changes.render(), before);
    }
    #[test]
    fn moves_layout_items_explicitly_and_preserves_unrelated_config() {
        let current = barman_core::Layout {
            left: vec!["a.x".into(), "b.y".into()],
            center: vec![],
            right: vec!["c.z".into()],
        };
        let mut changes = Changeset::parse(
            "# keep header\n[layout]\nleft = ['a.x', 'b.y'] # keep comment\nright = ['c.z']\n",
        )
        .unwrap();
        changes
            .move_layout_item(
                &current,
                "b.y",
                &LayoutMoveTarget::Before {
                    anchor: "a.x".into(),
                },
            )
            .unwrap();
        let rendered = changes.render();
        assert!(rendered.contains("# keep header") && rendered.contains("# keep comment"));
        let parsed: barman_core::Config = toml::from_str(&rendered).unwrap();
        assert_eq!(parsed.layout.left, ["b.y", "a.x"]);
        assert_eq!(parsed.layout.right, ["c.z"]);

        let mut changes =
            Changeset::parse("layout = { left = ['a.x', 'b.y'], right = ['c.z'] }\n").unwrap();
        changes
            .move_layout_item(
                &current,
                "a.x",
                &LayoutMoveTarget::After {
                    anchor: "b.y".into(),
                },
            )
            .unwrap();
        let parsed: toml::Value = toml::from_str(&changes.render()).unwrap();
        assert_eq!(
            parsed["layout"]["left"],
            toml::Value::Array(vec!["b.y".into(), "a.x".into()])
        );
        changes
            .move_layout_item(
                &current,
                "c.z",
                &LayoutMoveTarget::Section {
                    section: "center".into(),
                },
            )
            .unwrap();
        let parsed: toml::Value = toml::from_str(&changes.render()).unwrap();
        assert_eq!(
            parsed["layout"]["center"],
            toml::Value::Array(vec!["c.z".into()])
        );
    }
    #[test]
    fn package_edits_keep_surviving_entry_and_trailing_comments() {
        let mut changes = Changeset::parse(
            "packages = [\n  'one', # one comment\n  'two', # two comment\n] # trailing\n",
        )
        .unwrap();
        changes
            .set_packages(&[
                PackageSpec::Single("one".into()),
                PackageSpec::Single("two".into()),
                PackageSpec::Single("three".into()),
            ])
            .unwrap();
        let rendered = changes.render();
        assert!(rendered.contains("# one comment"), "{rendered}");
        assert!(rendered.contains("# two comment"), "{rendered}");
        assert!(rendered.contains("# trailing"), "{rendered}");
        let _: toml::Value = toml::from_str(&rendered).unwrap();
    }

    #[test]
    fn collection_only_edit_preserves_array_of_tables_and_comments() {
        let mut changes = Changeset::parse(
            "# collection header
[[packages]]
source = 'github:org/repo' # source
plugins = ['a'] # selected
",
        )
        .unwrap();
        let specs = vec![PackageSpec::Collection {
            source: "github:org/repo".into(),
            plugins: vec!["a".into(), "b".into()],
        }];
        changes.set_packages(&specs).unwrap();
        let rendered = changes.render();
        for expected in [
            "[[packages]]",
            "# collection header",
            "# source",
            "# selected",
        ] {
            assert!(rendered.contains(expected), "{rendered}");
        }
        assert_eq!(
            toml::from_str::<barman_core::Config>(&rendered)
                .unwrap()
                .packages,
            specs
        );
    }

    #[test]
    fn packages_accept_array_of_tables_and_collection_specs() {
        let mut changes = Changeset::parse(
            "[[packages]]\nsource = 'github:olisikh/barman-plugins'\nplugins = ['calendar']\n",
        )
        .unwrap();
        let specs = vec![
            PackageSpec::Single("local".into()),
            PackageSpec::Collection {
                source: "github:olisikh/barman-plugins".into(),
                plugins: vec!["calendar".into(), "spotify".into()],
            },
        ];
        changes.set_packages(&specs).unwrap();
        let rendered = changes.render();
        let parsed: barman_core::Config = toml::from_str(&rendered).unwrap();
        assert_eq!(parsed.packages, specs);
    }
}
