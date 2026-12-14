//! Accounts: map a Claude Code config folder to an account and its token.
//!
//! Claude Code keeps one login per config folder (CLAUDE_CONFIG_DIR, default
//! ~/.claude). Two folders can hold the same login, so everything downstream
//! is keyed by the account UUID, not by the folder. A folder without a UUID
//! (a setup-token login) is keyed by its path: see `Account::usage_key`.

use indexmap::IndexMap;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::config::Config;
use crate::ctx::{Ctx, expand};

const KEYCHAIN_PREFIX: &str = "Claude Code-credentials";

#[derive(Clone, Debug, PartialEq)]
pub struct Account {
    pub name: String,
    pub config_dir: PathBuf,
}

/// Expand `~` and resolve symlinks where the path exists.
pub fn norm(ctx: &Ctx, p: &str) -> PathBuf {
    let p = expand(&ctx.home, p);
    std::fs::canonicalize(&p).unwrap_or(p)
}

pub fn default_dir(ctx: &Ctx) -> PathBuf {
    norm(ctx, &ctx.home.join(".claude").to_string_lossy())
}

fn read_json(p: &Path) -> Option<Value> {
    serde_json::from_str(&std::fs::read_to_string(p).ok()?).ok()
}

impl Account {
    pub fn is_default(&self, ctx: &Ctx) -> bool {
        self.config_dir == default_dir(ctx)
    }

    /// Claude Code keeps ~/.claude.json outside the folder for the default
    /// folder, and <dir>/.claude.json inside it for any other folder.
    fn state_file(&self, ctx: &Ctx) -> PathBuf {
        if self.is_default(ctx) {
            ctx.home.join(".claude.json")
        } else {
            self.config_dir.join(".claude.json")
        }
    }

    pub fn keychain_service(&self, ctx: &Ctx) -> String {
        if self.is_default(ctx) {
            return KEYCHAIN_PREFIX.to_string();
        }
        format!("{KEYCHAIN_PREFIX}-{}", self.dir_hash(4))
    }

    /// The first `bytes` bytes of SHA-256 of the folder path, as hex.
    fn dir_hash(&self, bytes: usize) -> String {
        let digest = Sha256::digest(self.config_dir.to_string_lossy().as_bytes());
        digest.iter().take(bytes).map(|b| format!("{b:02x}")).collect()
    }

    /// The key that the account's stored reading is filed under.
    ///
    /// The account UUID when .claude.json has one, so two folders with the
    /// same login share a reading. A folder logged in with a setup token has
    /// no UUID: its key is derived from the folder path instead.
    pub fn usage_key(&self, ctx: &Ctx) -> String {
        self.uuid(ctx).unwrap_or_else(|| format!("dir-{}", self.dir_hash(8)))
    }

    pub fn uuid(&self, ctx: &Ctx) -> Option<String> {
        read_json(&self.state_file(ctx))?
            .get("oauthAccount")?
            .get("accountUuid")?
            .as_str()
            .map(str::to_string)
    }

    /// The stored access token if it is still valid.
    ///
    /// Read only. Never refresh: a refresh rotates the refresh token and can
    /// log out the Claude Code session that owns it.
    pub fn access_token(&self, ctx: &Ctx) -> Option<String> {
        let raw = if cfg!(target_os = "macos") {
            let out = Command::new("security")
                .args(["find-generic-password", "-s", &self.keychain_service(ctx), "-w"])
                .output()
                .ok()?;
            String::from_utf8(out.stdout).ok()?
        } else {
            std::fs::read_to_string(self.config_dir.join(".credentials.json")).ok()?
        };
        let json: Value = serde_json::from_str(raw.trim()).ok()?;
        let oauth = json.get("claudeAiOauth")?;
        let token = oauth.get("accessToken")?.as_str()?;
        let expires_ms = oauth.get("expiresAt").and_then(Value::as_f64).unwrap_or(0.0);
        (expires_ms > ctx.now * 1000.0 + 60_000.0).then(|| token.to_string())
    }
}

/// Accounts named in the configuration, in configuration order.
pub fn configured(cfg: &Config, ctx: &Ctx) -> Vec<Account> {
    cfg.accounts
        .iter()
        .map(|(name, a)| Account { name: name.clone(), config_dir: norm(ctx, &a.config_dir) })
        .collect()
}

pub fn by_name(cfg: &Config, ctx: &Ctx, name: &str) -> Option<Account> {
    configured(cfg, ctx).into_iter().find(|a| a.name == name)
}

pub fn by_config_dir(cfg: &Config, ctx: &Ctx, path: Option<&str>) -> Option<Account> {
    let path = path.map(|p| norm(ctx, p)).unwrap_or_else(|| default_dir(ctx));
    configured(cfg, ctx).into_iter().find(|a| a.config_dir == path)
}

/// The account of the running Claude Code process, from CLAUDE_CONFIG_DIR.
///
/// A folder that is not configured but holds the same login as a configured
/// one (for example ~/.claude next to ~/.claude-work) maps to that account.
pub fn current(cfg: &Config, ctx: &Ctx) -> Option<Account> {
    let dir = ctx.claude_config_dir.as_deref();
    if let Some(hit) = by_config_dir(cfg, ctx, dir) {
        return Some(hit);
    }
    let probe = Account {
        name: "?".into(),
        config_dir: dir.map(|d| norm(ctx, d)).unwrap_or_else(|| default_dir(ctx)),
    };
    let uuid = probe.uuid(ctx)?;
    configured(cfg, ctx).into_iter().find(|a| a.uuid(ctx).as_deref() == Some(uuid.as_str()))
}

/// Config folders that hold a login: ~/.claude and ~/.claude-*.
pub fn discover(ctx: &Ctx) -> Vec<Account> {
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(&ctx.home)
        .map(|rd| {
            rd.filter_map(Result::ok)
                .map(|e| e.path())
                .filter(|p| {
                    p.file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|n| n.starts_with(".claude-"))
                })
                .collect()
        })
        .unwrap_or_default();
    dirs.sort();
    dirs.insert(0, ctx.home.join(".claude"));
    dirs.into_iter()
        .filter(|d| d.is_dir())
        .map(|d| {
            let file = d.file_name().unwrap_or_default().to_string_lossy().to_string();
            let name = file.strip_prefix(".claude-").map(str::to_string).unwrap_or("default".into());
            Account { name, config_dir: norm(ctx, &d.to_string_lossy()) }
        })
        .filter(|a| a.uuid(ctx).is_some())
        .collect()
}

/// T3 `claudeAgent` provider instances: (instance id, normalized home folder).
pub fn t3_instances(ctx: &Ctx) -> Vec<(String, PathBuf)> {
    let Some(settings) = read_json(&ctx.t3_settings) else { return vec![] };
    let Some(instances) = settings.get("providerInstances").and_then(Value::as_object) else {
        return vec![];
    };
    instances
        .iter()
        .filter(|(_, inst)| {
            inst.get("driver").and_then(Value::as_str) == Some("claudeAgent")
                && inst.get("enabled").and_then(Value::as_bool) != Some(false)
        })
        .map(|(id, inst)| {
            let home = inst
                .pointer("/config/homePath")
                .and_then(Value::as_str)
                .map(|h| norm(ctx, h))
                .unwrap_or_else(|| default_dir(ctx));
            (id.clone(), home)
        })
        .collect()
}

/// account name -> T3 providerInstanceId. The configuration wins; otherwise
/// each T3 `claudeAgent` instance names its config folder in `homePath`.
pub fn t3_providers(cfg: &Config, ctx: &Ctx) -> IndexMap<String, String> {
    let mut map = cfg.t3_providers.clone();
    for (id, home) in t3_instances(ctx) {
        if let Some(a) = by_config_dir(cfg, ctx, Some(&home.to_string_lossy())) {
            map.entry(a.name).or_insert(id);
        }
    }
    map
}
