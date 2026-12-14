//! Usage readings: one throttled endpoint call per account, shared through a file.
//!
//! Every reader (hooks, `limitswap status`, wrappers) goes through `reading()`.
//! Only one process calls the endpoint for an account at a time, and never
//! more often than `poll_interval_s`. A failed call keeps the last good reading.

use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fs::{File, TryLockError};
use std::path::PathBuf;
use std::time::Duration;

use crate::accounts::Account;
use crate::config::{Config, write_atomic};
use crate::ctx::Ctx;

const USAGE_URL: &str = "https://api.anthropic.com/api/oauth/usage";
/// Wait after a failed call: 429s come in bursts near the limit.
const BACKOFF_S: f64 = 300.0;

/// One account's reading, as stored in `<state>/usage/<uuid>.json`.
/// The file format is shared with the Python version.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Reading {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pct: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resets_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub weekly_pct: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub weekly_resets_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fetched_at: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub backoff_until: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub checked_at: Option<f64>,
}

impl Reading {
    pub fn is_manual(&self) -> bool {
        self.source.as_deref() == Some("manual")
    }
}

fn path(ctx: &Ctx, uuid: &str, ext: &str) -> PathBuf {
    ctx.state_dir.join("usage").join(format!("{uuid}.{ext}"))
}

pub fn load(ctx: &Ctx, uuid: &str) -> Option<Reading> {
    serde_json::from_str(&std::fs::read_to_string(path(ctx, uuid, "json")).ok()?).ok()
}

pub fn save(ctx: &Ctx, uuid: &str, r: &Reading) -> std::io::Result<()> {
    write_atomic(&path(ctx, uuid, "json"), &serde_json::to_string_pretty(r)?)
}

// The endpoint request and this parser are adapted from claude-powernap
// (MIT, Copyright (c) 2026 asiagenawi). See THIRD-PARTY-NOTICES.
/// Endpoint JSON -> the four numbers limitswap uses.
pub fn parse(body: &Value) -> Reading {
    let mut r = Reading::default();
    for lim in body.get("limits").and_then(Value::as_array).into_iter().flatten() {
        let pct = lim.get("percent").and_then(Value::as_f64);
        let at = lim.get("resets_at").and_then(Value::as_str).map(str::to_string);
        match lim.get("kind").and_then(Value::as_str) {
            Some("session") => (r.pct, r.resets_at) = (pct, at),
            Some("weekly_all") => (r.weekly_pct, r.weekly_resets_at) = (pct, at),
            _ => {}
        }
    }
    if r.pct.is_none() {
        let pick = |k: &str, f: &str| body.get(k).and_then(|o| o.get(f)).cloned();
        r.pct = pick("five_hour", "utilization").and_then(|v| v.as_f64());
        r.resets_at = pick("five_hour", "resets_at").and_then(|v| v.as_str().map(str::to_string));
        r.weekly_pct = pick("seven_day", "utilization").and_then(|v| v.as_f64());
        r.weekly_resets_at = pick("seven_day", "resets_at").and_then(|v| v.as_str().map(str::to_string));
    }
    r
}

fn fetch(token: &str) -> Result<Reading, String> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(10)))
        // Ignore http(s)_proxy: a local debugging proxy breaks certificate checks.
        .proxy(None)
        .user_agent(format!("limitswap/{}", env!("CARGO_PKG_VERSION")))
        .build()
        .into();
    let body = agent
        .get(USAGE_URL)
        .header("Authorization", &format!("Bearer {token}"))
        .header("anthropic-beta", "oauth-2025-04-20")
        .header("Content-Type", "application/json")
        .call()
        .map_err(|e| e.to_string())?
        .body_mut()
        .read_to_string()
        .map_err(|e| e.to_string())?;
    let json: Value = serde_json::from_str(&body).map_err(|e| e.to_string())?;
    Ok(parse(&json))
}

/// The newest reading for an account, polling the endpoint if it is due.
/// None when the account has no UUID or no reading exists yet.
pub fn reading(account: &Account, cfg: &Config, ctx: &Ctx, refresh: bool, force: bool) -> Option<Reading> {
    let uuid = account.uuid(ctx)?;
    let now = ctx.now;
    let cur = load(ctx, &uuid);
    if let Some(r) = &cur {
        if r.is_manual() && r.expires_at.unwrap_or(0.0) > now {
            return cur;
        }
    }
    let c = cur.clone().unwrap_or_default();
    let due = now - c.fetched_at.unwrap_or(0.0) >= cfg.poll_interval_s
        && now >= c.backoff_until.unwrap_or(0.0);
    if !refresh || !(due || force) || !ctx.network {
        return cur;
    }
    let lock_path = path(ctx, &uuid, "lock");
    std::fs::create_dir_all(lock_path.parent()?).ok()?;
    let lock = File::create(&lock_path).ok()?;
    match lock.try_lock() {
        Ok(()) => {}
        Err(TryLockError::WouldBlock) => return cur, // another process is polling right now
        Err(TryLockError::Error(_)) => return cur,
    }
    // Another process may have finished just before we got the lock.
    let mut r = load(ctx, &uuid).unwrap_or_default();
    if !force && now - r.fetched_at.unwrap_or(0.0) < cfg.poll_interval_s {
        return Some(r);
    }
    match account.access_token(ctx) {
        None => {
            r.error = Some("no valid access token (the account is logged out or idle)".into());
            r.backoff_until = Some(now + BACKOFF_S);
        }
        Some(token) => match fetch(&token) {
            Ok(new) => {
                r = Reading {
                    source: Some("endpoint".into()),
                    fetched_at: Some(now),
                    account: Some(account.name.clone()),
                    ..new
                };
            }
            Err(e) => {
                r.error = Some(e.chars().take(300).collect());
                r.backoff_until = Some(now + BACKOFF_S);
            }
        },
    }
    r.checked_at = Some(now);
    let _ = save(ctx, &uuid, &r);
    Some(r)
}

/// A fake reading that wins over the endpoint until it expires.
/// The uuid that keys an account's stored reading, or an error that names
/// the missing field and the file it was read from.
fn require_uuid(account: &Account, ctx: &Ctx) -> Result<String, String> {
    account.uuid(ctx).ok_or_else(|| {
        format!(
            "{}: no oauthAccount.accountUuid in {}, so no reading can be stored for it",
            account.name,
            account.state_file(ctx).display()
        )
    })
}

pub fn set_manual(account: &Account, ctx: &Ctx, pct: f64, weekly: Option<f64>, minutes: f64) -> Result<Reading, String> {
    let uuid = require_uuid(account, ctx)?;
    let r = Reading {
        source: Some("manual".into()),
        pct: Some(pct),
        weekly_pct: weekly,
        fetched_at: Some(ctx.now),
        expires_at: Some(ctx.now + minutes * 60.0),
        account: Some(account.name.clone()),
        ..Default::default()
    };
    let file = path(ctx, &uuid, "json");
    save(ctx, &uuid, &r).map_err(|e| format!("{}: cannot write {}: {e}", account.name, file.display()))?;
    Ok(r)
}

/// Remove the account's manual reading. Ok(false) means there was none.
pub fn clear_manual(account: &Account, ctx: &Ctx) -> Result<bool, String> {
    let uuid = require_uuid(account, ctx)?;
    if !load(ctx, &uuid).is_some_and(|r| r.is_manual()) {
        return Ok(false);
    }
    let file = path(ctx, &uuid, "json");
    std::fs::remove_file(&file).map_err(|e| format!("{}: cannot remove {}: {e}", account.name, file.display()))?;
    Ok(true)
}

pub fn parse_time(iso: Option<&str>) -> Option<Timestamp> {
    iso?.parse().ok()
}

pub fn ts_secs(iso: Option<&str>) -> f64 {
    parse_time(iso).map(|t| t.as_millisecond() as f64 / 1000.0).unwrap_or(0.0)
}
