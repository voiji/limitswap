//! Configuration: which accounts exist, thresholds, and failover rules.
//!
//! Plain JSON at $LIMITSWAP_CONFIG, or ~/.config/limitswap/config.json.
//! `limitswap init --write` writes a first version. Keys this version does not
//! know are kept, so an older and a newer limitswap can share one file.

use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use std::io;

use crate::ctx::Ctx;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AccountCfg {
    pub config_dir: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// An account counts as hot at or above these percentages.
    pub threshold_pct: f64,
    pub weekly_threshold_pct: f64,
    /// Seconds between endpoint calls for one account.
    pub poll_interval_s: f64,
    /// A reading younger than this is used as is.
    pub fresh_s: f64,
    /// Older than this, a cool reading counts as unknown.
    pub stale_s: f64,
    pub accounts: IndexMap<String, AccountCfg>,
    /// name -> names it may hand work to. Empty means no failover.
    pub failover: IndexMap<String, Vec<String>>,
    /// name -> T3 providerInstanceId, when T3's own settings are not enough.
    pub t3_providers: IndexMap<String, String>,
    /// Step 3 of the handoff notice, for a harness with its own way to start
    /// work on another account. Fills in {account}, {target}, {provider},
    /// {checkpoint} and {session}. Unset: T3, Pi or "tell the user".
    #[serde(skip_serializing_if = "Option::is_none")]
    pub handoff_step: Option<String>,
    /// harness name (claude-code, t3, pi, or a --harness name) -> its own
    /// handoff step. Wins over `handoff_step` for that harness.
    #[serde(skip_serializing_if = "IndexMap::is_empty")]
    pub handoff_steps: IndexMap<String, String>,
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            threshold_pct: 85.0,
            weekly_threshold_pct: 95.0,
            poll_interval_s: 120.0,
            fresh_s: 600.0,
            stale_s: 3600.0,
            accounts: IndexMap::new(),
            failover: IndexMap::new(),
            t3_providers: IndexMap::new(),
            handoff_step: None,
            handoff_steps: IndexMap::new(),
            extra: serde_json::Map::new(),
        }
    }
}

impl Config {
    pub fn load(ctx: &Ctx) -> io::Result<Config> {
        match std::fs::read_to_string(&ctx.config_path) {
            Ok(text) => serde_json::from_str(&text).map_err(io::Error::other),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Config::default()),
            Err(e) => Err(e),
        }
    }

    pub fn save(&self, ctx: &Ctx) -> io::Result<()> {
        write_atomic(&ctx.config_path, &(serde_json::to_string_pretty(self)? + "\n"))
    }

    pub fn failover_of(&self, name: &str) -> &[String] {
        self.failover.get(name).map(Vec::as_slice).unwrap_or(&[])
    }
}

/// Write to a temporary file next to `path`, then rename it into place, so a
/// reader never sees half a file.
pub fn write_atomic(path: &std::path::Path, text: &str) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, path)
}
