//! Everything limitswap reads from the outside world, gathered in one place.
//!
//! The Python version read environment variables and the clock wherever it
//! needed them. Here `main` builds one `Ctx` and passes it down, so a test can
//! build its own `Ctx` (a temporary home, a fixed clock) and tests can run in
//! parallel without touching the real environment.

use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Clone, Debug)]
pub struct Ctx {
    pub home: PathBuf,
    pub config_path: PathBuf,
    pub state_dir: PathBuf,
    pub t3_settings: PathBuf,
    /// CLAUDE_CONFIG_DIR of the running Claude Code process, if set.
    pub claude_config_dir: Option<String>,
    /// Running inside T3 Code, where delegate_task can reach other accounts.
    pub under_t3: bool,
    /// A hook run with --harness pi: Pi wording, account from the Pi record.
    pub pi: bool,
    /// T3_MCP_URL or T3CODE_THREAD_ID is set. With `pi`, the session runs under T3.
    pub t3_env: bool,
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
        let path = |k: &str, default: PathBuf| env(k).map(|v| expand(&home, &v)).unwrap_or(default);
        Ctx {
            config_path: path("LIMITSWAP_CONFIG", home.join(".config/limitswap/config.json")),
            state_dir: path("LIMITSWAP_STATE_DIR", home.join(".cache/limitswap")),
            t3_settings: path("LIMITSWAP_T3_SETTINGS", home.join(".t3/userdata/settings.json")),
            claude_config_dir: env("CLAUDE_CONFIG_DIR"),
            under_t3: env("CLAUDE_CODE_ENTRYPOINT").as_deref() == Some("t3-code")
                || env("T3CODE_THREAD_ID").is_some(),
            pi: false,
            t3_env: env("T3_MCP_URL").is_some() || env("T3CODE_THREAD_ID").is_some(),
            now: epoch_now(),
            network: true,
            home,
        }
    }
}

/// The tool was called claude-baton before 0.3. Move its config and state
/// folders to the new names once, so an upgrade keeps accounts, readings and
/// naps. Never overwrite: if the new folder exists, the old one is left alone.
pub fn migrate_legacy(home: &std::path::Path) {
    for (old, new) in [(".config/claude-baton", ".config/limitswap"), (".cache/claude-baton", ".cache/limitswap")] {
        let (old, new) = (home.join(old), home.join(new));
        if old.is_dir() && !new.exists() {
            let _ = std::fs::rename(&old, &new);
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
