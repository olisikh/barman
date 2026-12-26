//! User-facing configuration commands: inspect, validate, and edit layout.
use std::path::{Path, PathBuf};

use crate::{
    management::{self, LayoutMoveTarget, Operation, Widget},
    packages,
};

#[derive(Clone, Copy)]
enum Format {
    Toml,
    Json,
    Yaml,
}

pub fn run(args: &[String]) -> Result<String, String> {
    let action = args
        .first()
        .ok_or("usage: barman config <path|show|check|view|edit|layout> [options]")?;
    match action.as_str() {
        "path" => config_path(&args[1..]),
        "show" => config_show(&args[1..]),
        "check" => config_check(&args[1..]),
        "view" => config_view(&args[1..]),
        "edit" => config_edit(&args[1..]),
        "layout" => layout_command(&args[1..]),
        other => Err(format!("unknown config action `{other}`")),
    }
}

fn config_argument(args: &[String]) -> Result<PathBuf, String> {
    let mut config = None;
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--config" | "-c" => {
                index += 1;
                config = Some(PathBuf::from(
                    args.get(index).ok_or("--config requires a path")?,
                ));
            }
            value => return Err(format!("unknown argument `{value}`")),
        }
        index += 1;
    }
    match config {
        Some(path) => Ok(path),
        None => crate::default_config(),
    }
}

fn config_path(args: &[String]) -> Result<String, String> {
    let path = config_argument(args)?;
    let display = if path.exists() {
        path.canonicalize()
            .map_err(|error| format!("resolve config path: {error}"))?
    } else {
        path
    };
    Ok(format!("{}\n", display.display()))
}

fn config_show(args: &[String]) -> Result<String, String> {
    let path = config_argument(args)?;
    let Some(bytes) = packages::snapshot_optional(&path)? else {
        return Ok(String::new());
    };
    let mut text =
        String::from_utf8(bytes).map_err(|error| format!("invalid config encoding: {error}"))?;
    if !text.ends_with('\n') {
        text.push('\n');
    }
    Ok(text)
}

fn config_check(args: &[String]) -> Result<String, String> {
    let path = config_argument(args)?;
    let (config, prepared) = crate::load_resolved_config(&path, packages::Mode::ReadOnly)?;
    let crate::Inspection {
        report, runtimes, ..
    } = crate::inspect_config_with_paths(
        &config,
        &path,
        prepared
            .as_ref()
            .map(|candidate| candidate.paths.as_slice()),
    );
    let errors = crate::report_errors(&report);
    drop(runtimes);
    if !errors.is_empty() {
        return Err(errors.join("; "));
    }
    Ok(format!(
        "configuration OK: {} package(s), {} visible item(s)\n",
        report.packages.len(),
        report.layout.len()
    ))
}

fn config_view(args: &[String]) -> Result<String, String> {
    let mut config = None;
    let mut format = Format::Toml;
    let mut format_set = false;
    let mut effective = false;
    let mut index = 0;
    while index < args.len() {
        let value = args[index].as_str();
        if value == "--effective" {
            effective = true;
        } else if let Some(requested) = output_format(value) {
            if format_set && !same_format(format, requested) {
                return Err("only one output format may be specified".into());
            }
            format = requested;
            format_set = true;
        } else if value == "--config" || value == "-c" {
            index += 1;
            config = Some(PathBuf::from(
                args.get(index).ok_or("--config requires a path")?,
            ));
        } else {
            return Err(format!("unknown argument `{value}`"));
        }
        index += 1;
    }
    let path = resolve_view_path(config)?;
    if effective {
        view_effective_config(&path, format)
    } else {
        view_stored_config(&path, format)
    }
}

fn output_format(value: &str) -> Option<Format> {
    match value {
        "--json" => Some(Format::Json),
        "--yaml" => Some(Format::Yaml),
        "--toml" => Some(Format::Toml),
        _ => None,
    }
}

fn resolve_view_path(config: Option<PathBuf>) -> Result<PathBuf, String> {
    match config {
        Some(path) => {
            if path.is_absolute() {
                Ok(path)
            } else {
                std::env::current_dir()
                    .map(|cwd| cwd.join(&path))
                    .map_err(|error| format!("resolve config path: {error}"))
            }
        }
        None => crate::default_config(),
    }
}

fn view_stored_config(path: &Path, format: Format) -> Result<String, String> {
    let Some(bytes) = packages::snapshot_optional(path)? else {
        return match format {
            Format::Toml => Ok(String::new()),
            Format::Json | Format::Yaml => {
                let value = toml::Value::Table(toml::Table::new());
                serialize_config_value(&value, format)
            }
        };
    };
    let text =
        String::from_utf8(bytes).map_err(|error| format!("invalid config encoding: {error}"))?;
    match format {
        Format::Toml => {
            let mut text = text;
            if !text.ends_with('\n') {
                text.push('\n');
            }
            Ok(text)
        }
        Format::Json | Format::Yaml => {
            let value: toml::Value = toml::from_str(&text)
                .map_err(|error| format!("invalid TOML in {}: {error}", path.display()))?;
            serialize_config_value(&value, format)
        }
    }
}

fn serialize_config_value(value: &toml::Value, format: Format) -> Result<String, String> {
    let mut output = match format {
        Format::Toml => toml::to_string_pretty(value)
            .map_err(|error| format!("serialize TOML view: {error}"))?,
        Format::Json => serde_json::to_string_pretty(value)
            .map_err(|error| format!("serialize JSON view: {error}"))?,
        Format::Yaml => {
            serde_yaml::to_string(value).map_err(|error| format!("serialize YAML view: {error}"))?
        }
    };
    if !output.ends_with('\n') {
        output.push('\n');
    }
    Ok(output)
}

fn view_effective_config(path: &Path, format: Format) -> Result<String, String> {
    let (config, prepared) = crate::load_resolved_config(path, packages::Mode::ReadOnly)?;
    let crate::Inspection {
        report, runtimes, ..
    } = crate::inspect_config_with_paths(
        &config,
        path,
        prepared
            .as_ref()
            .map(|candidate| candidate.paths.as_slice()),
    );
    let mut output = serialize_report(&report, format)?;
    if !output.ends_with('\n') {
        output.push('\n');
    }
    let errors = crate::report_errors(&report);
    drop(runtimes);
    if !errors.is_empty() {
        print!("{output}");
        return Err(errors.join("; "));
    }
    Ok(output)
}

fn config_edit(args: &[String]) -> Result<String, String> {
    let requested = config_argument(args)?;
    let path = management::canonical_config(&requested)?;
    ensure_config_file(&path)?;
    let editor = configured_editor();
    let status = std::process::Command::new("/bin/sh")
        .arg("-c")
        .arg(format!("exec {editor} \"$1\""))
        .arg("barman-config-edit")
        .arg(&path)
        .status()
        .map_err(|error| format!("launch editor `{editor}`: {error}"))?;
    if !status.success() {
        return Err(format!("editor `{editor}` exited with {status}"));
    }
    Ok(format!("edited {}\n", path.display()))
}

fn configured_editor() -> String {
    ["VISUAL", "EDITOR"]
        .iter()
        .filter_map(std::env::var_os)
        .map(|value| value.to_string_lossy().into_owned())
        .find(|value| !value.trim().is_empty())
        .unwrap_or_else(|| "vi".into())
}

fn ensure_config_file(path: &Path) -> Result<(), String> {
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)
    {
        Ok(_) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            let metadata = std::fs::symlink_metadata(path)
                .map_err(|error| format!("inspect config {}: {error}", path.display()))?;
            if !metadata.file_type().is_file() || metadata.uid() != unsafe { libc::geteuid() } {
                return Err(format!(
                    "refusing non-regular, symlink, or foreign-owned config {}",
                    path.display()
                ));
            }
            Ok(())
        }
        Err(error) => Err(format!("create config {}: {error}", path.display())),
    }
}

fn same_format(a: Format, b: Format) -> bool {
    matches!(
        (a, b),
        (Format::Toml, Format::Toml) | (Format::Json, Format::Json) | (Format::Yaml, Format::Yaml)
    )
}

fn serialize_report(report: &crate::Report, format: Format) -> Result<String, String> {
    match format {
        Format::Toml => {
            toml::to_string_pretty(report).map_err(|error| format!("serialize TOML view: {error}"))
        }
        Format::Json => serde_json::to_string_pretty(report)
            .map_err(|error| format!("serialize JSON view: {error}")),
        Format::Yaml => {
            serde_yaml::to_string(report).map_err(|error| format!("serialize YAML view: {error}"))
        }
    }
}

fn layout_command(args: &[String]) -> Result<String, String> {
    let action = args
        .first()
        .ok_or("usage: barman config layout <show|move|select> [options]")?;
    match action.as_str() {
        "show" => layout_show(&args[1..]),
        "move" => layout_move(&args[1..]),
        "select" => layout_select(&args[1..]),
        other => Err(format!("unknown layout action `{other}`")),
    }
}

fn layout_show(args: &[String]) -> Result<String, String> {
    let path = config_argument(args)?;
    let config = crate::layers::load(&path)?;
    let mut output = String::new();
    for (name, items) in [
        ("left", &config.layout.left),
        ("center", &config.layout.center),
        ("right", &config.layout.right),
    ] {
        output.push_str(name);
        output.push_str(":\n");
        if items.is_empty() {
            output.push_str("  (empty)\n");
        } else {
            for item in items {
                output.push_str("  ");
                output.push_str(item);
                output.push('\n');
            }
        }
    }
    Ok(output)
}

fn layout_move(args: &[String]) -> Result<String, String> {
    let mut item = None;
    let mut section = None;
    let mut before = None;
    let mut after = None;
    let mut config = None;
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--config" | "-c" => {
                index += 1;
                config = Some(PathBuf::from(
                    args.get(index).ok_or("--config requires a path")?,
                ));
            }
            "--before" => {
                index += 1;
                before = Some(args.get(index).ok_or("--before requires an item")?.clone());
            }
            "--after" => {
                index += 1;
                after = Some(args.get(index).ok_or("--after requires an item")?.clone());
            }
            value if value.starts_with('-') => return Err(format!("unknown argument `{value}`")),
            value => {
                if item.is_none() {
                    item = Some(value.to_string());
                } else if section.is_none() && matches!(value, "left" | "center" | "right") {
                    section = Some(value.to_string());
                } else {
                    return Err(format!("unexpected argument `{value}`"));
                }
            }
        }
        index += 1;
    }
    let item = item.ok_or("layout move requires an item ID")?;
    let target_count = usize::from(section.is_some())
        + usize::from(before.is_some())
        + usize::from(after.is_some());
    if target_count != 1 {
        return Err(
            "specify exactly one of a section (left|center|right), --before, or --after".into(),
        );
    }
    let target = if let Some(section) = section {
        LayoutMoveTarget::Section { section }
    } else if let Some(anchor) = before {
        LayoutMoveTarget::Before { anchor }
    } else {
        LayoutMoveTarget::After {
            anchor: after.expect("after checked"),
        }
    };
    management::apply_operation(
        config,
        Operation::LayoutMove { item, target },
        "layout updated",
    )
}

fn layout_select(args: &[String]) -> Result<String, String> {
    let mut id = None;
    let mut widgets: Vec<Widget> = Vec::new();
    let mut config = None;
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--config" | "-c" => {
                index += 1;
                config = Some(PathBuf::from(
                    args.get(index).ok_or("--config requires a path")?,
                ));
            }
            "--widget" => {
                index += 1;
                let value = args.get(index).ok_or("--widget requires ITEM=SECTION")?;
                widgets.push(management::parse_widget_value(value)?);
            }
            value if value.starts_with('-') => return Err(format!("unknown argument `{value}`")),
            value => {
                if id.is_some() {
                    return Err(format!("unexpected argument `{value}`"));
                }
                id = Some(value.to_string());
            }
        }
        index += 1;
    }
    let id = id.ok_or("layout select requires a plugin ID")?;
    let message =
        management::apply_operation(config, Operation::Select { id, widgets }, "layout updated")?;
    Ok(format!("{message}\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_view_serializes_content_trees() {
        let report = crate::Report {
            packages: vec![crate::PackageReport {
                id: Some("demo".into()),
                path: "demo".into(),
                items: vec![barman_core::Item {
                    id: "stats".into(),
                    content: barman_core::Content::Column {
                        meta: Default::default(),
                        gap: Some(1),
                        align: None,
                        children: vec![
                            barman_core::Content::Text {
                                text: "one".into(),
                                meta: Default::default(),
                            },
                            barman_core::Content::Text {
                                text: "two".into(),
                                meta: Default::default(),
                            },
                            barman_core::Content::Text {
                                text: "three".into(),
                                meta: Default::default(),
                            },
                        ],
                    },
                    ..Default::default()
                }],
                error: None,
            }],
            layout: vec!["demo.stats".into()],
            layout_error: None,
            configuration_errors: Vec::new(),
        };
        let json = serialize_report(&report, Format::Json).unwrap();
        assert!(json.contains("\"content\""));
        assert!(json.contains("\"three\""));
        let toml = serialize_report(&report, Format::Toml).unwrap();
        assert!(toml.contains("content"));
        assert!(toml.contains("three"));
    }
}
