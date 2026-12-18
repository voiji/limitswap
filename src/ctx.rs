//! Everything workshift reads from the outside world, gathered in one place.
//!
//! The Python version read environment variables and the clock wherever it
//! needed them. Here `main` builds one `Ctx` and passes it down, so a test can
//! build its own `Ctx` (a temporary home, a fixed clock) and tests can run in
//! parallel without touching the real environment.

use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::harness::Harness;

#[derive(Clone, Debug)]
pub struct Ctx {
    pub home: PathBuf,
    pub config_path: PathBuf,
    pub state_dir: PathBuf,
    pub t3_settings: PathBuf,
    /// CLAUDE_CONFIG_DIR of the running Claude Code process, if set.
    pub claude_config_dir: Option<String>,
    /// The agent tool that runs this hook: see harness.rs.
    pub harness: Harness,
    /// Seconds since the Unix epoch, read once per run.
    pub now: f64,
    /// False in tests: never read tokens or call the endpoint.
    pub network: bool,
}

pub fn epoch_now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

impl Ctx {
    pub fn from_env() -> Ctx {
        let env = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
        let home = env("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/"));
        migrate_legacy(&home);
        // The LIMITSWAP_* names still work in 0.5.x; the WORKSHIFT_* name wins.
        let path = |k: &str, default: PathBuf| {
            env(k)
                .or_else(|| env(&k.replacen("WORKSHIFT_", "LIMITSWAP_", 1)))
                .map(|v| expand(&home, &v))
                .unwrap_or(default)
        };
        Ctx {
            config_path: path("WORKSHIFT_CONFIG", home.join(".config/workshift/config.json")),
            state_dir: path("WORKSHIFT_STATE_DIR", home.join(".cache/workshift")),
            t3_settings: path("WORKSHIFT_T3_SETTINGS", home.join(".t3/userdata/settings.json")),
            claude_config_dir: env("CLAUDE_CONFIG_DIR"),
            harness: Harness::detect("claude", &env),
            now: epoch_now(),
            network: true,
            home,
        }
    }
}

/// The tool was called claude-baton before 0.3 and limitswap before 0.5.
/// Move the old config and state folders to the new names once, so an upgrade
/// keeps accounts, readings and naps. Never overwrite: if the new folder
/// exists, the old one is left alone. A moved limitswap state folder leaves a
/// symlink behind, so checkpoint paths in sessions paused before the upgrade
/// still resolve.
pub fn migrate_legacy(home: &std::path::Path) {
    let moves = [
        (".config/limitswap", ".config/workshift", false),
        (".cache/limitswap", ".cache/workshift", true),
        (".config/claude-baton", ".config/workshift", false),
        (".cache/claude-baton", ".cache/workshift", false),
    ];
    for (old, new, link) in moves {
        let (old, new) = (home.join(old), home.join(new));
        let is_dir = old.symlink_metadata().is_ok_and(|m| m.is_dir());
        if is_dir && !new.exists() && std::fs::rename(&old, &new).is_ok() && link {
            let _ = std::os::unix::fs::symlink(&new, &old);
        }
    }
}

/// Expand a leading `~` the way a shell would.
pub fn expand(home: &std::path::Path, p: &str) -> PathBuf {
    if p == "~" {
        home.to_path_buf()
    } else if let Some(rest) = p.strip_prefix("~/") {
        home.join(rest)
    } else {
        PathBuf::from(p)
    }
}
