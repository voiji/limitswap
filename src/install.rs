//! Add or remove the workshift hooks in a Claude Code settings.json.
//!
//! Each workshift hook entry carries a marker comment, so uninstall removes only
//! workshift's entries and a second install replaces them instead of adding
//! copies. Entries written by the Python version carry the same marker, so
//! installing the Rust binary replaces them.

use serde_json::{Map, Value, json};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

use crate::config::write_atomic;
use crate::ctx::{Ctx, epoch_now, expand};
use crate::policy::local_time;

pub const MARKER: &str = "workshift";
/// Markers of hooks that claude-baton (the name before 0.3) and limitswap (the
/// name before 0.5) installed. Install and uninstall remove these too, so an
/// upgrade leaves no stale hooks.
const LEGACY_MARKERS: [&str; 2] = ["# claude-baton", "# limitswap"];

const EVENTS: [(&str, Option<&str>, &str); 4] = [
    (
        "PreToolUse",
        Some("Agent|Task|mcp__t3-code__delegate_task"),
        "pretool",
    ),
    ("PostToolUse", None, "post"),
    ("PostToolUseFailure", None, "post"),
    ("UserPromptSubmit", None, "prompt"),
];

fn command(exe: &Path, kind: &str) -> String {
    let exe = exe.to_string_lossy();
    let exe = if exe.contains(char::is_whitespace) {
        format!("\"{exe}\"")
    } else {
        exe.into_owned()
    };
    format!("{exe} hook {kind} # {MARKER}")
}

pub fn strip(settings: &mut Value) {
    let Some(hooks) = settings.get_mut("hooks").and_then(Value::as_object_mut) else {
        return;
    };
    let events: Vec<String> = hooks.keys().cloned().collect();
    for event in events {
        let Some(groups) = hooks.get_mut(&event).and_then(Value::as_array_mut) else {
            continue;
        };
        for g in groups.iter_mut() {
            if let Some(list) = g.get_mut("hooks").and_then(Value::as_array_mut) {
                list.retain(|h| {
                    !h.get("command")
                        .and_then(Value::as_str)
                        .is_some_and(|c| c.contains(MARKER) || LEGACY_MARKERS.iter().any(|m| c.contains(m)))
                });
            }
        }
        groups.retain(|g| {
            g.get("hooks")
                .and_then(Value::as_array)
                .is_some_and(|l| !l.is_empty())
        });
        if groups.is_empty() {
            hooks.remove(&event);
        }
    }
}

/// Install (or remove) the hooks in `<config_dir>/settings.json`.
///
/// Writes through symlinks: several config folders often share one
/// settings.json, and replacing a link with a file would split them.
pub fn apply(config_dir: &Path, exe: &Path, uninstall: bool, now: f64) -> std::io::Result<PathBuf> {
    let link = config_dir.join("settings.json");
    let path = std::fs::canonicalize(&link).unwrap_or(link);
    let mut settings: Value = match std::fs::read_to_string(&path) {
        Ok(text) => {
            let stamp = local_time(now, "%Y%m%d%H%M%S");
            std::fs::write(
                path.with_file_name(format!("settings.json.workshift-backup-{stamp}")),
                &text,
            )?;
            serde_json::from_str(&text).map_err(std::io::Error::other)?
        }
        Err(_) => json!({}),
    };
    strip(&mut settings);
    if !uninstall {
        let obj = settings
            .as_object_mut()
            .ok_or_else(|| std::io::Error::other("settings.json is not an object"))?;
        let hooks = obj
            .entry("hooks")
            .or_insert_with(|| Value::Object(Map::new()));
        for (event, matcher, kind) in EVENTS {
            let mut group = json!({ "hooks": [{ "type": "command", "command": command(exe, kind), "timeout": 20 }] });
            if let Some(m) = matcher {
                group = json!({ "matcher": m, "hooks": group["hooks"].clone() });
            }
            if let Some(list) = hooks
                .as_object_mut()
                .map(|h| h.entry(event).or_insert_with(|| json!([])))
                && let Some(arr) = list.as_array_mut()
            {
                arr.push(group);
            }
        }
    }
    write_atomic(&path, &(serde_json::to_string_pretty(&settings)? + "\n"))?;
    Ok(path)
}

pub fn run(ctx: &Ctx, dirs: &[PathBuf], uninstall: bool) -> std::io::Result<()> {
    let exe = stable_exe(&std::env::current_exe()?, std::env::var_os("PATH"));
    if !uninstall && is_temporary(&std::fs::canonicalize(&exe).unwrap_or(exe.clone())) {
        return Err(std::io::Error::other(format!(
            "{} is a temporary copy (npx or a build folder). Hooks must point to a binary that stays. \
             Install workshift first (for example `npm install -g workshift` or \
             `brew install voiji/tap/workshift`), then run `workshift install-hooks` again.",
            exe.display()
        )));
    }
    let mut seen = HashSet::new();
    for d in dirs {
        let d = expand(&ctx.home, &d.to_string_lossy());
        let real =
            std::fs::canonicalize(d.join("settings.json")).unwrap_or(d.join("settings.json"));
        if !seen.insert(real) {
            continue;
        }
        let path = apply(&d, &exe, uninstall, epoch_now())?;
        println!(
            "{} {}",
            if uninstall {
                "removed from"
            } else {
                "installed in"
            },
            path.display()
        );
    }
    Ok(())
}

/// A binary that will not stay where it is: an npx cache, or a cargo build
/// folder. Hooks that point there break when the cache is cleaned.
pub fn is_temporary(exe: &Path) -> bool {
    let p = exe.to_string_lossy();
    p.contains("/_npx/") || p.contains("/target/debug/") || p.contains("/target/release/")
}

/// The path the hooks should call. A `workshift` on PATH that is the same file as
/// the running binary wins over the binary's resolved path: Homebrew links
/// /opt/homebrew/bin/workshift to a versioned Cellar folder that an upgrade
/// deletes, so the resolved path would break every hook after `brew upgrade`.
pub fn stable_exe(current: &Path, path_var: Option<std::ffi::OsString>) -> PathBuf {
    let real = std::fs::canonicalize(current).unwrap_or(current.to_path_buf());
    for dir in path_var.iter().flat_map(std::env::split_paths) {
        let candidate = dir.join("workshift");
        if std::fs::canonicalize(&candidate).is_ok_and(|c| c == real) {
            return candidate;
        }
    }
    real
}
