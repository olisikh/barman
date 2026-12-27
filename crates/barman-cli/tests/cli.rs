use std::{
    fs,
    path::Path,
    process::Command,
    time::{SystemTime, UNIX_EPOCH},
};

struct TempDir(std::path::PathBuf);
impl TempDir {
    fn new() -> Self {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "barman-cli-test-{}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
        ));
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }
    fn path(&self) -> &Path {
        &self.0
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn fixture_with_missing_manifest() -> (TempDir, std::path::PathBuf) {
    let root = TempDir::new();
    let healthy = root.path().join("healthy");
    fs::create_dir_all(&healthy).unwrap();
    fs::write(
        healthy.join("plugin.toml"),
        "id='healthy'\nversion='1'\napi_version=1\n",
    )
    .unwrap();
    fs::write(
        healthy.join("init.lua"),
        "return {items={{id='item', content={type='text', text='ready'}}}}",
    )
    .unwrap();
    fs::create_dir(root.path().join("broken")).unwrap();
    let config = root.path().join("config.toml");
    fs::write(&config, "packages=['healthy','broken']\n[plugins.unresolved]\nflag=true\n[layout]\nright=['healthy.item','broken.ghost','typo.unknown']\n").unwrap();
    (root, config)
}

#[test]
fn config_view_toml_prints_partial_report_then_fails() {
    let (_root, config) = fixture_with_missing_manifest();
    let output = Command::new(env!("CARGO_BIN_EXE_barman"))
        .args([
            "config",
            "view",
            "--effective",
            "--config",
            config.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(!output.status.success());
    assert!(stdout.contains("[[packages]]"), "{stdout}");
    assert!(stdout.contains("id = \"healthy\""), "{stdout}");
    assert!(stdout.contains("text = \"ready\""), "{stdout}");
    assert!(stdout.contains("plugin.toml"), "{stdout}");
    assert!(
        stdout.contains("cannot be checked because a package manifest is unavailable"),
        "{stdout}"
    );
    assert!(
        !stdout.contains("unknown item `broken.ghost`"),
        "failed package reference should be suppressed: {stdout}"
    );
}

#[test]
fn config_view_json_prints_partial_report_then_fails() {
    let (_root, config) = fixture_with_missing_manifest();
    let output = Command::new(env!("CARGO_BIN_EXE_barman"))
        .args([
            "config",
            "view",
            "--effective",
            "--json",
            "--config",
            config.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(!output.status.success());
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["packages"][0]["id"], "healthy");
    assert_eq!(report["packages"][0]["items"][0]["id"], "item");
    assert!(report["packages"][1]["id"].is_null());
    assert!(report["packages"][1]["path"]
        .as_str()
        .unwrap()
        .ends_with("/broken"));
    assert!(report["packages"][1]["error"]
        .as_str()
        .unwrap()
        .contains("plugin.toml"));
    assert_eq!(report["layout"], serde_json::json!(["healthy.item"]));
    assert!(report["layout_error"]
        .as_str()
        .unwrap()
        .contains("cannot be checked"));
    assert!(
        report["configuration_errors"]
            .as_array()
            .unwrap()
            .is_empty(),
        "unknown settings should not be rejected while a manifest is unavailable"
    );
}

#[test]
fn config_view_suppresses_items_of_known_failed_package() {
    let root = TempDir::new();
    let healthy = root.path().join("healthy");
    let broken = root.path().join("broken");
    fs::create_dir_all(&healthy).unwrap();
    fs::create_dir_all(&broken).unwrap();
    fs::write(
        healthy.join("plugin.toml"),
        "id='healthy'\nversion='1'\napi_version=1\n",
    )
    .unwrap();
    fs::write(
        healthy.join("init.lua"),
        "return {items={{id='item',content={type='row'}}}}",
    )
    .unwrap();
    fs::write(
        broken.join("plugin.toml"),
        "id='broken'\nversion='1'\napi_version=1\n",
    )
    .unwrap();
    fs::write(broken.join("init.lua"), "error('expected startup failure')").unwrap();
    let config = root.path().join("config.toml");
    fs::write(
        &config,
        "packages=['healthy','broken']\n[layout]\nright=['healthy.item','broken.ghost']\n",
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_barman"))
        .args([
            "config",
            "view",
            "--effective",
            "--json",
            "--config",
            config.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(!output.status.success());
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["layout"], serde_json::json!(["healthy.item"]));
    assert!(report["packages"][1]["error"]
        .as_str()
        .unwrap()
        .contains("expected startup failure"));
    assert!(report["layout_error"].as_str().unwrap().contains("partial"));
    assert!(!report["layout_error"]
        .as_str()
        .unwrap()
        .contains("broken.ghost"));
}

#[test]
fn config_view_reports_truly_unknown_reference_when_manifests_are_known() {
    let root = TempDir::new();
    let package = root.path().join("healthy");
    fs::create_dir_all(&package).unwrap();
    fs::write(
        package.join("plugin.toml"),
        "id='healthy'\nversion='1'\napi_version=1\n",
    )
    .unwrap();
    fs::write(
        package.join("init.lua"),
        "return {items={{id='item',content={type='row'}}}}",
    )
    .unwrap();
    let config = root.path().join("config.toml");
    fs::write(
        &config,
        "packages=['healthy']\n[layout]\nright=['healthy.item','typo.unknown']\n",
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_barman"))
        .args([
            "config",
            "view",
            "--effective",
            "--json",
            "--config",
            config.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(!output.status.success());
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["layout"], serde_json::json!(["healthy.item"]));
    assert!(report["layout_error"]
        .as_str()
        .unwrap()
        .contains("unknown item `typo.unknown`"));
}

#[test]
fn stopped_host_plugin_commands_preserve_config_and_sources() {
    let root = TempDir::new();
    let home = root.path().join("home");
    let clock = root.path().join("clock");
    fs::create_dir(&home).unwrap();
    fs::create_dir(&clock).unwrap();
    fs::write(
        clock.join("plugin.toml"),
        "id='clock'\nversion='1'\napi_version=1\n",
    )
    .unwrap();
    fs::write(
        clock.join("config.toml"),
        "[plugins.clock]\nformat='suggested'\n[layout]\nright=['clock.time']\n",
    )
    .unwrap();
    fs::write(
        clock.join("init.lua"),
        "return {init=function(c) assert(c.format=='user') end,items={{id='time',content={type='row'}}}}",
    )
    .unwrap();
    let config = root.path().join("config.toml");
    fs::write(
        &config,
        "# preserve\npackages=[]\n[plugins.clock]\nformat='user' # retain\n",
    )
    .unwrap();
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_barman"))
            .env("HOME", &home)
            .args(args)
            .args(["--config", config.to_str().unwrap()])
            .output()
            .unwrap()
    };
    let add = run(&["plugin", "install", "clock"]);
    assert!(
        add.status.success(),
        "{}",
        String::from_utf8_lossy(&add.stderr)
    );
    let added = fs::read_to_string(&config).unwrap();
    assert!(added.contains("# preserve") && added.contains("format='user' # retain"));
    let parsed: toml::Value = toml::from_str(&added).unwrap();
    assert_eq!(
        parsed["layout"]["right"].as_array().unwrap()[0].as_str(),
        Some("clock.time")
    );
    let update_all = run(&["plugin", "update"]);
    assert!(
        update_all.status.success(),
        "{}",
        String::from_utf8_lossy(&update_all.stderr)
    );
    assert_eq!(fs::read_to_string(&config).unwrap(), added);
    let invalid = run(&[
        "config",
        "layout",
        "select",
        "clock",
        "--widget",
        "missing=left",
    ]);
    assert!(!invalid.status.success());
    assert_eq!(fs::read_to_string(&config).unwrap(), added);
    let move_widget = run(&[
        "config",
        "layout",
        "select",
        "clock",
        "--widget",
        "time=center",
    ]);
    assert!(
        move_widget.status.success(),
        "{}",
        String::from_utf8_lossy(&move_widget.stderr)
    );
    let parsed: toml::Value = toml::from_str(&fs::read_to_string(&config).unwrap()).unwrap();
    assert_eq!(
        parsed["layout"]["center"].as_array().unwrap()[0].as_str(),
        Some("clock.time")
    );
    let moved = run(&["config", "layout", "move", "clock.time", "right"]);
    assert!(
        moved.status.success(),
        "{}",
        String::from_utf8_lossy(&moved.stderr)
    );
    let parsed: toml::Value = toml::from_str(&fs::read_to_string(&config).unwrap()).unwrap();
    assert_eq!(
        parsed["layout"]["right"].as_array().unwrap()[0].as_str(),
        Some("clock.time")
    );
    let remove = run(&["plugin", "remove", "clock"]);
    assert!(
        remove.status.success(),
        "{}",
        String::from_utf8_lossy(&remove.stderr)
    );
    let check = run(&["config", "check"]);
    assert!(
        check.status.success(),
        "{}",
        String::from_utf8_lossy(&check.stderr)
    );
    assert!(clock.join("plugin.toml").exists());
}

#[test]
fn config_view_supports_yaml_and_defaults_to_toml() {
    let root = TempDir::new();
    let package = root.path().join("healthy");
    fs::create_dir_all(&package).unwrap();
    fs::write(
        package.join("plugin.toml"),
        "id='healthy'\nversion='1'\napi_version=1\n",
    )
    .unwrap();
    fs::write(
        package.join("init.lua"),
        "return {items={{id='item',content={type='row'}}}}",
    )
    .unwrap();
    let config = root.path().join("config.toml");
    fs::write(
        &config,
        "packages=['healthy']\n[layout]\nright=['healthy.item']\n",
    )
    .unwrap();
    let default = Command::new(env!("CARGO_BIN_EXE_barman"))
        .args([
            "config",
            "view",
            "--effective",
            "--config",
            config.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        default.status.success(),
        "{}",
        String::from_utf8_lossy(&default.stderr)
    );
    let toml = String::from_utf8_lossy(&default.stdout);
    assert!(
        toml.contains("[[packages]]") && toml.contains("layout = [\"healthy.item\"]"),
        "{toml}"
    );
    let yaml = Command::new(env!("CARGO_BIN_EXE_barman"))
        .args([
            "config",
            "view",
            "--effective",
            "--yaml",
            "--config",
            config.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        yaml.status.success(),
        "{}",
        String::from_utf8_lossy(&yaml.stderr)
    );
    let yaml = String::from_utf8_lossy(&yaml.stdout);
    assert!(
        yaml.contains("packages:") && yaml.contains("layout:"),
        "{yaml}"
    );
}

#[test]
fn config_check_reports_unknown_style_override_and_invalid_style() {
    let root = TempDir::new();
    let package = root.path().join("healthy");
    fs::create_dir_all(&package).unwrap();
    fs::write(
        package.join("plugin.toml"),
        "id='healthy'\nversion='1'\napi_version=1\n",
    )
    .unwrap();
    fs::write(
        package.join("init.lua"),
        "return {items={{id='item',content={type='row'}}}}",
    )
    .unwrap();
    let config = root.path().join("config.toml");
    fs::write(
        &config,
        "packages=['healthy']\n[layout]\nright=['healthy.item']\n[style.\"item\"]\nforeground='red'\n",
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_barman"))
        .args(["config", "check", "--config", config.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("foreground must be a #RRGGBB"), "{stderr}");

    fs::write(
        &config,
        "packages=['healthy']\n[layout]\nright=['healthy.item']\n[style.\"item[plugin=healthy]\"]\nforeground='#ffffff'\n[style.\"item[item=item]\"]\nforeground='#000000'\n",
    )
    .unwrap();
    let conflict = Command::new(env!("CARGO_BIN_EXE_barman"))
        .args(["config", "check", "--config", config.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(!conflict.status.success());
    let stderr = String::from_utf8_lossy(&conflict.stderr);
    assert!(stderr.contains("conflicting selectors"), "{stderr}");
}

#[test]
fn config_check_validates_node_state_variants_and_item_state_combinations() {
    let root = TempDir::new();
    let package = root.path().join("stateful");
    fs::create_dir_all(&package).unwrap();
    fs::write(
        package.join("plugin.toml"),
        "id='stateful'\nversion='1'\napi_version=1\n",
    )
    .unwrap();
    fs::write(
        package.join("init.lua"),
        r#"return {
          items = {
            {
              id = 'widget',
              state = 'active',
              states = { warning = { foreground = '#aaaaaa' } },
              popup = { content = { type = 'text', text = 'p' } },
              content = {
                type = 'row',
                children = {
                  {
                    type = 'column',
                    id = 'usage-lines',
                    state = 'two_line',
                    states = {
                      one_line = { font = { name = 'Menlo', size = 13 } },
                      two_line = { font = { name = 'Menlo', size = 10 } },
                    },
                    children = { { type = 'text', text = 'x' } },
                  },
                },
              },
            },
          },
        }"#,
    )
    .unwrap();
    let config = root.path().join("config.toml");
    fs::write(
        &config,
        format!(
            "packages = [{:?}]\n[style.\"item[plugin=stateful] #usage-lines[state=one_line]\"]\nforeground = '#111111'\n[style.\"row[plugin=stateful] #usage-lines[state=one_line]\"]\nforeground = '#222222'\n",
            package.display().to_string()
        ),
    )
    .unwrap();
    let node_conflict = Command::new(env!("CARGO_BIN_EXE_barman"))
        .env("HOME", root.path())
        .args(["config", "check", "--config", config.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(!node_conflict.status.success());
    let stderr = String::from_utf8_lossy(&node_conflict.stderr);
    assert!(stderr.contains("conflicting selectors"), "{stderr}");
    assert!(stderr.contains("usage-lines"), "{stderr}");

    fs::write(
        &config,
        format!(
            "packages = [{:?}]\n[style.\"item[plugin=stateful][state=active][state=pressed][item=widget]\"]\nforeground = '#111111'\n[style.\"item[item=widget][plugin=stateful][state=active][state=pressed]\"]\nforeground = '#222222'\n",
            package.display().to_string()
        ),
    )
    .unwrap();
    let item_conflict = Command::new(env!("CARGO_BIN_EXE_barman"))
        .env("HOME", root.path())
        .args(["config", "check", "--config", config.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(!item_conflict.status.success());
    let stderr = String::from_utf8_lossy(&item_conflict.stderr);
    assert!(stderr.contains("conflicting selectors"), "{stderr}");

    fs::write(
        &config,
        format!(
            "packages = [{:?}]\n[style.\"item[plugin=stateful][state=warning] > popup\"]\nforeground = '#111111'\n[style.\"item[plugin=stateful][state=warning] popup\"]\nforeground = '#222222'\n",
            package.display().to_string()
        ),
    )
    .unwrap();
    let popup_conflict = Command::new(env!("CARGO_BIN_EXE_barman"))
        .env("HOME", root.path())
        .args(["config", "check", "--config", config.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(!popup_conflict.status.success());
    let stderr = String::from_utf8_lossy(&popup_conflict.stderr);
    assert!(stderr.contains("conflicting selectors"), "{stderr}");
}

#[test]
fn layered_defaults_apply_beneath_user_config_and_cli_edits_materialize_layout() {
    let root = TempDir::new();
    let healthy = root.path().join("healthy");
    fs::create_dir_all(&healthy).unwrap();
    fs::write(
        healthy.join("plugin.toml"),
        "id='healthy'\nversion='1'\napi_version=1\n[defaults]\nflag=false\n",
    )
    .unwrap();
    fs::write(
        healthy.join("init.lua"),
        "return {init=function(c) assert(c.flag==true) end, items={{id='item', content={type='text', text='ready'}}}}",
    )
    .unwrap();
    fs::write(
        root.path().join("default.toml"),
        "packages=['healthy']\n[bar]\nheight=30\n[plugins.healthy]\nflag=true\n[layout]\nleft=['healthy.item']\n",
    )
    .unwrap();
    let config = root.path().join("config.toml");
    fs::write(&config, "# user override only\n[bar]\npadding=4\n").unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_barman"))
        .env("HOME", root.path())
        .args(["config", "check", "--config", config.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let output = Command::new(env!("CARGO_BIN_EXE_barman"))
        .args([
            "config",
            "layout",
            "show",
            "--config",
            config.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("left:\n  healthy.item\n"), "{stdout}");
    let output = Command::new(env!("CARGO_BIN_EXE_barman"))
        .env("HOME", root.path())
        .args(["config", "show", "--config", config.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(output.status.success());
    let raw = String::from_utf8_lossy(&output.stdout);
    assert!(raw.contains("# user override only"), "{raw}");
    assert!(
        !raw.contains("packages"),
        "config show must print raw user config: {raw}"
    );

    let output = Command::new(env!("CARGO_BIN_EXE_barman"))
        .env("HOME", root.path())
        .args([
            "config",
            "layout",
            "move",
            "healthy.item",
            "right",
            "--config",
            config.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let updated = fs::read_to_string(&config).unwrap();
    assert!(updated.contains("# user override only"), "{updated}");
    assert!(updated.contains("right"), "{updated}");
    assert!(updated.contains("healthy.item"), "{updated}");
}

#[test]
fn missing_config_uses_defaults_and_cli_creates_the_user_config() {
    let root = TempDir::new();
    let home = root.path().join("home");
    let plugin = root.path().join("demo");
    fs::create_dir_all(home.join(".config/barman")).unwrap();
    fs::create_dir_all(&plugin).unwrap();
    fs::write(
        plugin.join("plugin.toml"),
        "id='demo'\nversion='1'\napi_version=1\n",
    )
    .unwrap();
    fs::write(
        plugin.join("init.lua"),
        "return {items={{id='one', content={type='text', text='hello'}}}}",
    )
    .unwrap();
    fs::write(
        home.join(".config/barman/default.toml"),
        format!(
            "packages=[{:?}]\n[bar]\nheight=30\n[layout]\nright=['demo.one']\n",
            plugin.display().to_string()
        ),
    )
    .unwrap();
    let config = home.join(".config/barman/config.toml");

    let output = Command::new(env!("CARGO_BIN_EXE_barman"))
        .env("HOME", &home)
        .args(["config", "check"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("1 package(s), 1 visible item(s)"));
    assert!(!config.exists());

    let output = Command::new(env!("CARGO_BIN_EXE_barman"))
        .env("HOME", &home)
        .args(["config", "show"])
        .output()
        .unwrap();
    assert!(output.status.success());
    assert!(output.stdout.is_empty());

    let output = Command::new(env!("CARGO_BIN_EXE_barman"))
        .env("HOME", &home)
        .args(["config", "layout", "move", "demo.one", "left"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let created = fs::read_to_string(&config).unwrap();
    assert!(created.contains("demo.one"), "{created}");
    assert!(created.contains("left"), "{created}");
    assert!(fs::read_to_string(home.join(".config/barman/default.toml"))
        .unwrap()
        .contains("right"));
}

#[test]
fn empty_environment_without_any_config_is_valid() {
    let root = TempDir::new();
    let home = root.path().join("home");
    fs::create_dir_all(&home).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_barman"))
        .env("HOME", &home)
        .args(["config", "check"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("0 package(s), 0 visible item(s)"));
    assert!(!home.join(".config").exists());
    for action in [
        &["config", "show"][..],
        &["config", "layout", "show"][..],
        &["config", "view", "--json"][..],
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_barman"))
            .env("HOME", &home)
            .args(action)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{:?}: {}{}",
            action,
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

#[test]
fn config_view_defaults_to_stored_user_config_and_supports_effective_report() {
    let root = TempDir::new();
    let healthy = root.path().join("healthy");
    fs::create_dir_all(&healthy).unwrap();
    fs::write(
        healthy.join("plugin.toml"),
        "id='healthy'\nversion='1'\napi_version=1\n",
    )
    .unwrap();
    fs::write(
        healthy.join("init.lua"),
        "return {items={{id='item',content={type='row'}}}}",
    )
    .unwrap();
    fs::write(root.path().join("default.toml"), "[bar]\nheight=30\n").unwrap();
    let config = root.path().join("config.toml");
    let raw = "# keep this comment\npackages=['healthy']\n[layout]\nright=['healthy.item']\n";
    fs::write(&config, raw).unwrap();

    let view = Command::new(env!("CARGO_BIN_EXE_barman"))
        .args(["config", "view", "--config", config.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(view.status.success());
    assert_eq!(String::from_utf8_lossy(&view.stdout), raw);
    assert!(!String::from_utf8_lossy(&view.stdout).contains("[[packages]]"));

    let json = Command::new(env!("CARGO_BIN_EXE_barman"))
        .args([
            "config",
            "view",
            "--json",
            "--config",
            config.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(json.status.success());
    let stored: serde_json::Value = serde_json::from_slice(&json.stdout).unwrap();
    assert_eq!(stored["packages"], serde_json::json!(["healthy"]));
    assert!(stored.get("bar").is_none(), "{stored}");

    let effective = Command::new(env!("CARGO_BIN_EXE_barman"))
        .args([
            "config",
            "view",
            "--effective",
            "--json",
            "--config",
            config.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(effective.status.success());
    let report: serde_json::Value = serde_json::from_slice(&effective.stdout).unwrap();
    assert_eq!(report["packages"][0]["id"], "healthy");
    assert_eq!(report["layout"], serde_json::json!(["healthy.item"]));

    let missing = root.path().join("missing.toml");
    let missing_toml = Command::new(env!("CARGO_BIN_EXE_barman"))
        .args(["config", "view", "--config", missing.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(missing_toml.status.success());
    assert!(missing_toml.stdout.is_empty());
    let missing_json = Command::new(env!("CARGO_BIN_EXE_barman"))
        .args([
            "config",
            "view",
            "--json",
            "--config",
            missing.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(missing_json.status.success());
    let value: serde_json::Value = serde_json::from_slice(&missing_json.stdout).unwrap();
    assert_eq!(value, serde_json::json!({}));
}

#[test]
fn config_edit_uses_configured_terminal_editor_and_creates_user_config() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let root = TempDir::new();
    let home = root.path().join("home");
    fs::create_dir_all(&home).unwrap();
    let editor = root.path().join("editor.sh");
    fs::write(
        &editor,
        "#!/bin/sh\nprintf '%s\\n' '# edited by fake editor' 'packages = []' > \"$1\"\n",
    )
    .unwrap();
    fs::set_permissions(&editor, fs::Permissions::from_mode(0o755)).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_barman"))
        .env_remove("VISUAL")
        .env("EDITOR", editor.to_str().unwrap())
        .env("HOME", &home)
        .args(["config", "edit"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("edited"));
    let config = home.join(".config/barman/config.toml");
    assert_eq!(
        fs::read_to_string(&config).unwrap(),
        "# edited by fake editor\npackages = []\n"
    );
    let metadata = fs::metadata(&config).unwrap();
    assert_eq!(metadata.uid(), unsafe { libc::geteuid() });
    assert_eq!(metadata.permissions().mode() & 0o777, 0o600);
}

#[test]
fn plugin_check_reports_up_to_date_without_touching_state() {
    let root = TempDir::new();
    let config = root.path().join("config.toml");
    fs::write(&config, "packages = []\n").unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_barman"))
        .args(["plugin", "check", "--config", config.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("all Git plugins are up to date"),
        "{}",
        String::from_utf8_lossy(&output.stdout)
    );
    assert_eq!(fs::read_to_string(&config).unwrap(), "packages = []\n");
    assert!(!root.path().join(".config.toml.barman.lock").exists());
}

#[test]
fn plugin_update_creates_missing_user_config_without_touching_defaults() {
    use std::os::unix::fs::PermissionsExt;
    let root = TempDir::new();
    let home = root.path().join("home");
    fs::create_dir_all(home.join(".config/barman")).unwrap();
    let defaults = home.join(".config/barman/default.toml");
    fs::write(&defaults, "[bar]\nheight = 30\n").unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_barman"))
        .env("HOME", &home)
        .args(["plugin", "update"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let config = home.join(".config/barman/config.toml");
    assert_eq!(fs::read(&config).unwrap(), b"");
    assert_eq!(
        fs::metadata(&config).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert_eq!(
        fs::read_to_string(&defaults).unwrap(),
        "[bar]\nheight = 30\n"
    );
}

#[test]
fn hidden_plugins_alias_keeps_help_singular() {
    let root = TempDir::new();
    let config = root.path().join("config.toml");
    fs::write(&config, "packages = []\n").unwrap();

    let plugins = Command::new(env!("CARGO_BIN_EXE_barman"))
        .args(["plugins", "check", "--config", config.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(
        plugins.status.success(),
        "{}",
        String::from_utf8_lossy(&plugins.stderr)
    );
    assert!(String::from_utf8_lossy(&plugins.stdout).contains("all Git plugins are up to date"));

    for command in ["configs", "servers"] {
        let output = Command::new(env!("CARGO_BIN_EXE_barman"))
            .args([command])
            .output()
            .unwrap();
        assert!(!output.status.success());
        assert!(
            String::from_utf8_lossy(&output.stderr)
                .contains(&format!("unknown command `{command}`")),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    let usage = Command::new(env!("CARGO_BIN_EXE_barman")).output().unwrap();
    assert!(!usage.status.success());
    let stderr = String::from_utf8_lossy(&usage.stderr);
    assert!(
        stderr.contains("usage: barman <config|plugin|server> [options]"),
        "{stderr}"
    );
    assert!(!stderr.contains("plugins"), "{stderr}");
}

#[test]
fn plugin_update_prints_progress_and_limits_verbose_to_update() {
    let root = TempDir::new();
    let config = root.path().join("config.toml");
    fs::write(&config, "packages = []\n").unwrap();

    let update = Command::new(env!("CARGO_BIN_EXE_barman"))
        .env("HOME", &root.0)
        .args(["plugin", "update", "--config", config.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(
        update.status.success(),
        "{}{}",
        String::from_utf8_lossy(&update.stdout),
        String::from_utf8_lossy(&update.stderr)
    );
    let stdout = String::from_utf8_lossy(&update.stdout);
    assert!(stdout.contains("Preparing plugin update..."), "{stdout}");
    assert!(stdout.contains("No Git plugins to update"), "{stdout}");
    assert!(
        stdout.contains("Validating updated configuration..."),
        "{stdout}"
    );

    let verbose = Command::new(env!("CARGO_BIN_EXE_barman"))
        .env("HOME", &root.0)
        .args([
            "plugin",
            "update",
            "--verbose",
            "--config",
            config.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        verbose.status.success(),
        "{}",
        String::from_utf8_lossy(&verbose.stderr)
    );

    let rejected = Command::new(env!("CARGO_BIN_EXE_barman"))
        .env("HOME", &root.0)
        .args([
            "plugin",
            "check",
            "--verbose",
            "--config",
            config.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(!rejected.status.success());
    assert!(
        String::from_utf8_lossy(&rejected.stderr)
            .contains("--verbose is only supported for `plugin update`"),
        "{}",
        String::from_utf8_lossy(&rejected.stderr)
    );
}

#[test]
fn collection_package_config_check_resolves_selected_local_plugins() {
    let root = TempDir::new();
    let monorepo = root.path().join("monorepo");
    for id in ["one", "two"] {
        let dir = monorepo.join(id);
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("plugin.toml"),
            format!("id='{id}'\nversion='1'\napi_version=1\n"),
        )
        .unwrap();
        fs::write(
            dir.join("init.lua"),
            format!("return {{items={{{{id='item',content={{type='text',text='{id}'}}}}}}}}"),
        )
        .unwrap();
    }
    let config = root.path().join("config.toml");
    fs::write(
        &config,
        format!(
            "packages = [{{ source = {:?}, plugins = [\"one\"] }}]\n[layout]\nright = [\"one.item\"]\n",
            monorepo.display().to_string()
        ),
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_barman"))
        .env("HOME", root.path())
        .args(["config", "check", "--config", config.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("1 package(s), 1 visible item(s)"),
        "{}",
        String::from_utf8_lossy(&output.stdout)
    );

    fs::write(
        &config,
        format!(
            "packages = [{{ source = {:?}, plugins = [\"two\"] }}]\n[layout]\nright = [\"two.item\"]\n",
            monorepo.display().to_string()
        ),
    )
    .unwrap();
    let mismatch = Command::new(env!("CARGO_BIN_EXE_barman"))
        .env("HOME", root.path())
        .args(["config", "check", "--config", config.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(
        mismatch.status.success(),
        "second selection should resolve correctly: {}",
        String::from_utf8_lossy(&mismatch.stderr)
    );
}

#[test]
fn example_popup_plugin_validates_and_serializes_shared_surface_contract() {
    let root = TempDir::new();
    let plugin = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../examples/plugins/popup")
        .canonicalize()
        .unwrap();
    let config = root.path().join("config.toml");
    fs::write(
        &config,
        format!(
            "packages = [{:?}]\n[layout]\nleft = [\"popup.card\"]\n[style.\"popup\"]\nbackground = \"#11111b\"\npadding = 14\n[style.\"popup #art\"]\nborder = {{ radius = 10 }}\n[style.\"popup #increment[state=hover]\"]\nbackground = \"#f5c2e7\"\n",
            plugin.display().to_string()
        ),
    )
    .unwrap();
    let checked = Command::new(env!("CARGO_BIN_EXE_barman"))
        .env("HOME", root.path())
        .args(["config", "check", "--config", config.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(
        checked.status.success(),
        "{}{}",
        String::from_utf8_lossy(&checked.stdout),
        String::from_utf8_lossy(&checked.stderr)
    );
    let viewed = Command::new(env!("CARGO_BIN_EXE_barman"))
        .env("HOME", root.path())
        .args([
            "config",
            "view",
            "--effective",
            "--json",
            "--config",
            config.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(viewed.status.success());
    let report: serde_json::Value = serde_json::from_slice(&viewed.stdout).unwrap();
    let item = &report["packages"][0]["items"][0];
    assert_eq!(item["content"]["children"][1]["id"], "label");
    let popup = &item["popup"];
    assert_eq!(popup["trigger"], "hover");
    assert_eq!(popup["placement"], "below");
    let row = &popup["content"];
    assert_eq!(row["id"], "popup_row");
    let art = &row["children"][0];
    assert_eq!(art["type"], "image");
    assert_eq!(art["id"], "art");
    assert_eq!(art["width"], 48);
    assert_eq!(art["height"], 48);
    assert_eq!(art["fit"], "cover");
    assert_eq!(art["style"]["border"]["radius"], 6);
    assert!(art["source"]
        .as_str()
        .unwrap()
        .ends_with("/assets/sample.png"));
    let increment = &row["children"][1]["children"][1]["children"][0];
    assert_eq!(increment["id"], "increment");
    assert_eq!(increment["action"], "increment");
    assert_eq!(increment["icon"]["kind"], "sf_symbol");
    assert_eq!(increment["states"]["hover"]["background"], "#45475a");
}

#[test]
fn config_check_validates_styled_node_and_popup_overrides_and_view_serializes_them() {
    let root = TempDir::new();
    let package = root.path().join("styled");
    fs::create_dir_all(&package).unwrap();
    fs::write(
        package.join("plugin.toml"),
        "id='styled'\nversion='1'\napi_version=1\n",
    )
    .unwrap();
    fs::write(
        package.join("init.lua"),
        r#"return {
            items = {{
                id = 'widget',
                content = {
                    type = 'column',
                    id = 'body',
                    style = { background = '#111111', padding = 4 },
                    states = { pressed = { background = '#222222' } },
                    state = 'pressed',
                    children = {
                        {
                            type = 'text',
                            id = 'label',
                            action = 'open',
                            text = 'hello',
                            style = { foreground = '#ffffff' },
                            states = { hover = { background = '#222222' } },
                        },
                    },
                },
                popup = {
                    trigger = 'hover',
                    placement = 'below',
                    style = { background = '#333333' },
                    content = { type = 'text', id = 'title', text = 'Song' },
                },
            }},
        }"#,
    )
    .unwrap();
    let config = root.path().join("config.toml");
    fs::write(
        &config,
        format!(
            "packages = [{:?}]\n[layout]\nright = [\"styled.widget\"]\n[style.\"item#widget\"]\nforeground = '#abcdef'\n[style.\"#label\"]\nforeground = '#123456'\n[style.\"popup\"]\nbackground = '#202020'\n[style.\"popup #title\"]\nforeground = '#fedcba'\n",
            package.display().to_string()
        ),
    )
    .unwrap();
    let checked = Command::new(env!("CARGO_BIN_EXE_barman"))
        .env("HOME", root.path())
        .args(["config", "check", "--config", config.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(
        checked.status.success(),
        "{}{}",
        String::from_utf8_lossy(&checked.stdout),
        String::from_utf8_lossy(&checked.stderr)
    );
    let viewed = Command::new(env!("CARGO_BIN_EXE_barman"))
        .env("HOME", root.path())
        .args([
            "config",
            "view",
            "--effective",
            "--json",
            "--config",
            config.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        viewed.status.success(),
        "{}{}",
        String::from_utf8_lossy(&viewed.stdout),
        String::from_utf8_lossy(&viewed.stderr)
    );
    let report: serde_json::Value = serde_json::from_slice(&viewed.stdout).unwrap();
    let item = &report["packages"][0]["items"][0];
    assert_eq!(item["content"]["id"], "body");
    assert_eq!(item["content"]["style"]["background"], "#111111");
    assert_eq!(
        item["content"]["states"]["pressed"]["background"],
        "#222222"
    );
    assert_eq!(item["content"]["state"], "pressed");
    assert_eq!(item["content"]["children"][0]["id"], "label");
    assert_eq!(item["content"]["children"][0]["action"], "open");
    assert_eq!(item["popup"]["trigger"], "hover");
    assert_eq!(item["popup"]["content"]["id"], "title");

    fs::write(
        &config,
        format!(
            "packages = [{:?}]\n[style.\"popup #missing\"]\nforeground = '#ffffff'\n",
            package.display().to_string()
        ),
    )
    .unwrap();
    let unmatched = Command::new(env!("CARGO_BIN_EXE_barman"))
        .env("HOME", root.path())
        .args(["config", "check", "--config", config.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(
        unmatched.status.success(),
        "{}",
        String::from_utf8_lossy(&unmatched.stderr)
    );
    assert!(
        String::from_utf8_lossy(&unmatched.stderr).contains("does not match any configured target"),
        "{}",
        String::from_utf8_lossy(&unmatched.stderr)
    );
    fs::write(
        &config,
        format!(
            "packages = [{:?}]\n[style.\"button\"]\nforeground = '#ffffff'\n",
            package.display().to_string()
        ),
    )
    .unwrap();
    let rejected = Command::new(env!("CARGO_BIN_EXE_barman"))
        .env("HOME", root.path())
        .args(["config", "check", "--config", config.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(!rejected.status.success());
    let stderr = String::from_utf8_lossy(&rejected.stderr);
    assert!(stderr.contains("unknown target type"), "{stderr}");
}
