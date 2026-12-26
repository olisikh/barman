//! Plugin-provided configuration suggestions; no user configuration is written.
//!
//! Layout references are checked for ownership and duplicates during preparation.
//! Call [`SeedChangeset::validate_layout`] with the items returned by the plugin
//! before applying a suggested layout.

use std::{
    collections::{BTreeMap, HashSet},
    fs,
    path::Path,
};

use barman_core::{Item, Layout, Manifest};
use serde::Deserialize;

use crate::{merge_setting_values, PluginError, API_VERSION};

/// Name of the optional, plugin-owned Barman-shaped suggestion file.
pub const SUGGESTIONS_FILE: &str = "config.toml";

/// A proposed plugin configuration. Preparation does not edit the user's config.
#[derive(Debug)]
pub struct SeedChangeset {
    pub plugin_id: String,
    /// Effective seed settings: manifest defaults, suggestions, then user values.
    pub settings: toml::Value,
    /// Suggested positions only; an absent layout remains absent.
    pub suggested_layout: Option<Layout>,
}

impl SeedChangeset {
    /// Check that all suggested references are items actually declared by the
    /// plugin after it initializes with the seed settings. This does not apply
    /// the layout or modify the user configuration.
    pub fn validate_layout(&self, items: &[Item]) -> Result<(), PluginError> {
        let qualified: Vec<_> = items
            .iter()
            .cloned()
            .map(|item| (self.plugin_id.clone(), item))
            .collect();
        if let Some(layout) = &self.suggested_layout {
            barman_core::validate_layout_groups(layout, &qualified)?;
        }
        Ok(())
    }
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Suggestions {
    #[serde(default)]
    plugins: BTreeMap<String, toml::Value>,
    layout: Option<Layout>,
}

fn invalid(manifest: &Manifest, message: impl Into<String>) -> PluginError {
    PluginError::Declaration {
        package: manifest.id.clone(),
        message: message.into(),
    }
}

/// Read the optional suggestion file and build a scoped seed changeset.
///
/// `user_settings` is the existing `[plugins.<id>]` table, if any. Tables
/// merge recursively; arrays and non-table values are replaced. Layout entries
/// are not applied here. The manifest is read from the same package directory.
pub fn prepare(
    package_dir: &Path,
    user_settings: Option<&toml::Value>,
) -> Result<SeedChangeset, PluginError> {
    let manifest = &barman_core::load_manifest(&package_dir.join("plugin.toml"))?;
    if manifest.id.is_empty() {
        return Err(invalid(manifest, "package ID must not be empty"));
    }
    if manifest.api_version != API_VERSION {
        return Err(barman_core::Error::ApiVersion {
            package: manifest.id.clone(),
            found: manifest.api_version,
            supported: API_VERSION,
        }
        .into());
    }
    let path = package_dir.join(SUGGESTIONS_FILE);
    let suggestions: Suggestions = match fs::read_to_string(&path) {
        Ok(text) => toml::from_str(&text)
            .map_err(|error| invalid(manifest, format!("invalid {}: {error}", path.display())))?,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            match fs::symlink_metadata(&path) {
                Err(missing) if missing.kind() == std::io::ErrorKind::NotFound => {
                    Suggestions::default()
                }
                _ => {
                    return Err(invalid(
                        manifest,
                        format!("cannot read {}: {error}", path.display()),
                    ));
                }
            }
        }
        Err(error) => {
            return Err(invalid(
                manifest,
                format!("cannot read {}: {error}", path.display()),
            ))
        }
    };
    for (id, value) in &suggestions.plugins {
        if id != &manifest.id {
            return Err(invalid(
                manifest,
                format!("suggestions cannot configure plugin `{id}`"),
            ));
        }
        if !value.is_table() {
            return Err(invalid(
                manifest,
                "suggested plugin settings must be a table",
            ));
        }
    }
    if let Some(layout) = &suggestions.layout {
        let prefix = format!("{}.", manifest.id);
        let mut seen = HashSet::new();
        for id in layout
            .left
            .iter()
            .chain(&layout.center)
            .chain(&layout.right)
        {
            if !id
                .strip_prefix(&prefix)
                .is_some_and(|item| !item.is_empty())
            {
                return Err(invalid(
                    manifest,
                    format!("suggested layout item `{id}` does not belong to this plugin"),
                ));
            }
            if !seen.insert(id) {
                return Err(invalid(
                    manifest,
                    format!("duplicate suggested layout item `{id}`"),
                ));
            }
        }
    }
    let mut settings = match &manifest.defaults {
        Some(value @ toml::Value::Table(_)) => value.clone(),
        Some(_) => {
            return Err(invalid(
                manifest,
                "manifest defaults must be a table for seeding",
            ))
        }
        None => toml::Value::Table(Default::default()),
    };
    if let Some(suggested) = suggestions.plugins.get(&manifest.id) {
        merge_setting_values(&mut settings, suggested);
    }
    if let Some(user) = user_settings {
        if !user.is_table() {
            return Err(invalid(
                manifest,
                "existing plugin settings must be a table",
            ));
        }
        merge_setting_values(&mut settings, user);
    }
    Ok(SeedChangeset {
        plugin_id: manifest.id.clone(),
        settings,
        suggested_layout: suggestions.layout,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        path::PathBuf,
        sync::atomic::{AtomicUsize, Ordering},
    };

    struct Fixture(PathBuf);
    impl Fixture {
        fn new() -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let path = std::env::temp_dir().join(format!(
                "barman-seed-{}-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir(&path).unwrap();
            fs::write(path.join("plugin.toml"), MANIFEST).unwrap();
            Self(path)
        }
        fn write(&self, name: &str, content: &str) {
            fs::write(self.0.join(name), content).unwrap();
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    const MANIFEST: &str = r#"
        id = 'spaceman'
        version = '1'
        api_version = 1
        [defaults]
        refresh = 5
        items = ['base']
        [defaults.workspaces]
        show_empty = false
        show_names = true
    "#;
    fn item(id: &str) -> Item {
        toml::from_str(&format!("id = '{id}'\n[content]\ntype = 'row'")).unwrap()
    }

    #[test]
    fn seed_merges_defaults_suggestions_and_user_before_plugin_init() {
        let fixture = Fixture::new();
        fixture.write(
            "plugin.toml",
            r#"
            id = 'spaceman'
            version = '1'
            api_version = 1
            [defaults]
            refresh = 5
            items = ['base']
            [defaults.workspaces]
            show_empty = false
            show_names = true
        "#,
        );
        fixture.write(
            "init.lua",
            r#"return {
            init = function(config)
                assert(config.refresh == 10)
                assert(config.workspaces.show_empty == true)
                assert(config.workspaces.show_names == true)
                assert(config.workspaces.color == 'red')
                assert(#config.items == 1 and config.items[1] == 'user')
            end,
            items = {{id = 'workspaces', content={type='row'}}, {id = 'status', content={type='row'}}}
        }"#,
        );
        fixture.write("user-config.toml", "# user's config remains unchanged\n");
        fixture.write(
            "config.toml",
            r#"
            [plugins.spaceman]
            refresh = 10
            items = ['suggested', 'other']
            [plugins.spaceman.workspaces]
            color = 'red'
            [layout]
            left = ['spaceman.workspaces']
            right = ['spaceman.status']
        "#,
        );
        let user: toml::Value =
            toml::from_str("items=['user']\n[workspaces]\nshow_empty=true\n").unwrap();
        let user_before = user.clone();
        let changeset = prepare(&fixture.0, Some(&user)).unwrap();
        assert_eq!(user, user_before);
        assert_eq!(
            changeset.suggested_layout.as_ref().unwrap().left,
            ["spaceman.workspaces"]
        );
        let plugin = crate::load_with_cache_root(
            &fixture.0,
            Some(&changeset.settings),
            &fixture.0.join("cache"),
        )
        .unwrap();
        changeset.validate_layout(&plugin.items).unwrap();
        assert!(fixture.0.join(SUGGESTIONS_FILE).exists());
        assert_eq!(
            fs::read_to_string(fixture.0.join("user-config.toml")).unwrap(),
            "# user's config remains unchanged\n"
        );
    }

    #[test]
    fn absent_suggestion_file_preserves_defaults_and_user_overrides() {
        let fixture = Fixture::new();
        let user: toml::Value = toml::from_str("refresh=20\n").unwrap();
        let changeset = prepare(&fixture.0, Some(&user)).unwrap();
        assert_eq!(changeset.settings["refresh"].as_integer(), Some(20));
        assert_eq!(
            changeset.settings["workspaces"]["show_names"].as_bool(),
            Some(true)
        );
        assert!(changeset.suggested_layout.is_none());
        changeset.validate_layout(&[item("workspaces")]).unwrap();
        assert!(!fixture.0.join(SUGGESTIONS_FILE).exists());
    }

    #[test]
    fn rejects_foreign_or_invalid_suggestion_content() {
        let fixture = Fixture::new();
        for content in [
            "[bar]\nheight=25\n",
            "packages=['/elsewhere']\n",
            "[plugins.other]\nsetting=1\n",
            "[plugins]\nspaceman='wrong type'\n",
            "[layout]\ncenter=['other.widget']\n",
            "[layout]\nleft=['spaceman.']\n",
            "[layout]\nleft=['spaceman.widget']\nright=['spaceman.widget']\n",
            "[layout]\nwrong=['spaceman.widget']\n",
            "[layout]\nleft='not an array'\n",
            "[plugins.spaceman\n",
        ] {
            fixture.write(SUGGESTIONS_FILE, content);
            assert!(prepare(&fixture.0, None).is_err(), "accepted: {content}");
        }
    }

    #[test]
    fn unknown_own_widget_requires_item_validation() {
        let fixture = Fixture::new();
        fixture.write(
            SUGGESTIONS_FILE,
            "[layout]\nright=['spaceman.not_declared']\n",
        );
        let changeset = prepare(&fixture.0, None).unwrap();
        let error = changeset
            .validate_layout(&[item("workspaces")])
            .unwrap_err();
        assert!(error.to_string().contains("spaceman.not_declared"));
    }

    #[test]
    fn unreadable_suggestion_file_is_not_treated_as_missing() {
        use std::os::unix::fs::symlink;
        let fixture = Fixture::new();
        symlink(fixture.0.join("missing"), fixture.0.join(SUGGESTIONS_FILE)).unwrap();
        assert!(prepare(&fixture.0, None)
            .unwrap_err()
            .to_string()
            .contains("cannot read"));
        fs::remove_file(fixture.0.join(SUGGESTIONS_FILE)).unwrap();
        fs::create_dir(fixture.0.join(SUGGESTIONS_FILE)).unwrap();
        assert!(prepare(&fixture.0, None)
            .unwrap_err()
            .to_string()
            .contains("cannot read"));
    }

    #[test]
    fn rejects_non_table_user_and_manifest_defaults() {
        let fixture = Fixture::new();
        assert!(prepare(&fixture.0, Some(&toml::Value::String("bad".into()))).is_err());
        fixture.write(
            "plugin.toml",
            "id='spaceman'\nversion='1'\napi_version=1\ndefaults=1\n",
        );
        assert!(prepare(&fixture.0, None).is_err());
        fixture.write(
            "plugin.toml",
            "id='spaceman'\nversion='1'\napi_version=999\n",
        );
        assert!(prepare(&fixture.0, None)
            .unwrap_err()
            .to_string()
            .contains("999"));
    }
}
