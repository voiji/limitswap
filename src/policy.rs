//! Policy: is an account hot, and where should new work go?
//!
//! `pick()` is the one decision every adapter asks for:
//!   stay   - the account has room; keep using it
//!   switch - the account is hot; start new work on `target`
//!   nap    - the account is hot and no allowed account has room

use jiff::{SignedDuration, Timestamp, tz::TimeZone};
use serde::Serialize;
use std::io::Write;

use crate::accounts;
use crate::config::Config;
use crate::ctx::Ctx;
use crate::usage::{self, Reading};

/// A stale reading this close to the threshold counts as hot.
const STALE_MARGIN: f64 = 10.0;
const RESUME_GRACE_S: i64 = 3 * 60;
const RESUME_UNKNOWN_S: i64 = 60 * 60;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum State {
    Cool,
    Hot,
    Unknown,
}

impl State {
    pub fn as_str(self) -> &'static str {
        match self {
            State::Cool => "cool",
            State::Hot => "hot",
            State::Unknown => "unknown",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Assessment {
    pub state: State,
    pub pct: Option<f64>,
    pub weekly_pct: Option<f64>,
    pub resets_at: Option<String>,
    pub note: String,
}

impl Assessment {
    fn unknown(pct: Option<f64>, wk: Option<f64>, note: String) -> Self {
        Assessment {
            state: State::Unknown,
            pct,
            weekly_pct: wk,
            resets_at: None,
            note,
        }
    }
}

fn passed(iso: Option<&str>, now: f64) -> bool {
    usage::parse_time(iso).is_some_and(|t| (t.as_millisecond() as f64) / 1000.0 <= now)
}

pub fn assess(r: Option<&Reading>, cfg: &Config, now: f64) -> Assessment {
    // The endpoint leaves out the 5-hour value when no 5-hour window is open.
    // A reading with only the weekly value is still a reading: 5h counts as 0%.
    let Some(r) = r.filter(|r| r.pct.is_some() || r.weekly_pct.is_some()) else {
        let note = r
            .and_then(|r| r.error.clone())
            .unwrap_or("no reading yet".into());
        return Assessment::unknown(None, None, note);
    };
    let pct = if passed(r.resets_at.as_deref(), now) {
        0.0
    } else {
        r.pct.unwrap_or(0.0)
    };
    let wk = r.weekly_pct.map(|w| {
        if passed(r.weekly_resets_at.as_deref(), now) {
            0.0
        } else {
            w
        }
    });
    let age = now - r.fetched_at.unwrap_or(0.0);
    let mins = (age / 60.0).floor() as i64;
    let manual = r.is_manual();
    if !manual && age > cfg.stale_s {
        // The endpoint often goes dark near the limit, so an old HOT reading
        // stays hot until its window resets. Only an old cool reading is unknown.
        if pct >= cfg.threshold_pct {
            return Assessment {
                state: State::Hot,
                pct: Some(pct),
                weekly_pct: wk,
                resets_at: r.resets_at.clone(),
                note: format!("session limit; last reading {mins} min old"),
            };
        }
        if wk.is_some_and(|w| w >= cfg.weekly_threshold_pct) {
            return Assessment {
                state: State::Hot,
                pct: Some(pct),
                weekly_pct: wk,
                resets_at: r.weekly_resets_at.clone(),
                note: format!("weekly limit; last reading {mins} min old"),
            };
        }
        return Assessment::unknown(Some(pct), wk, format!("last reading is {mins} min old"));
    }
    let margin = if !manual && age > cfg.fresh_s {
        STALE_MARGIN
    } else {
        0.0
    };
    let session_hot = pct >= cfg.threshold_pct - margin;
    let weekly_hot = wk.is_some_and(|w| w >= cfg.weekly_threshold_pct - margin);
    let which = if weekly_hot { "weekly" } else { "session" };
    let mut resets = if weekly_hot {
        r.weekly_resets_at.clone()
    } else {
        r.resets_at.clone()
    };
    if manual && let Some(exp) = r.expires_at {
        resets = Timestamp::from_millisecond((exp * 1000.0) as i64)
            .ok()
            .map(|t| t.to_string());
    }
    let mut note = if margin > 0.0 {
        format!("stale ({mins} min)")
    } else {
        String::new()
    };
    if manual {
        note = "manual reading".into();
    }
    let state = if session_hot || weekly_hot {
        State::Hot
    } else {
        State::Cool
    };
    if state == State::Hot {
        note = format!("{which} limit; {note}")
            .trim_end_matches([';', ' '])
            .to_string();
    }
    Assessment {
        state,
        pct: Some(pct),
        weekly_pct: wk,
        resets_at: resets,
        note,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Action {
    Stay,
    Switch,
    Nap,
}

/// Field order matches the Python version's JSON output.
#[derive(Clone, Debug, Serialize)]
pub struct Decision {
    pub action: Action,
    pub account: String,
    pub target: Option<String>,
    pub t3_provider: Option<String>,
    pub resets_at: Option<String>,
    /// Nap only: when to wake up and look again.
    pub resume_at: Option<String>,
    pub reason: String,
}

impl Decision {
    fn stay(account: &str, reason: String) -> Self {
        Decision {
            action: Action::Stay,
            account: account.into(),
            target: None,
            t3_provider: None,
            resets_at: None,
            resume_at: None,
            reason,
        }
    }
}

pub fn pick(cfg: &Config, ctx: &Ctx, name: &str, refresh: bool) -> Decision {
    let d = pick_inner(cfg, ctx, name, refresh);
    log_change(ctx, &d);
    d
}

fn pick_inner(cfg: &Config, ctx: &Ctx, name: &str, refresh: bool) -> Decision {
    let Some(me) = accounts::by_name(cfg, ctx, name) else {
        return Decision::stay(
            name,
            format!("account '{name}' is not in the workshift configuration"),
        );
    };
    let mine = assess(
        usage::reading(&me, cfg, ctx, refresh, false).as_ref(),
        cfg,
        ctx.now,
    );
    if mine.state != State::Hot {
        return Decision::stay(
            name,
            format!("{name} is {} ({})", mine.state.as_str(), fmt(&mine)),
        );
    }
    let my_key = me.usage_key(ctx);
    let mut options: Vec<((u8, f64), String, Assessment)> = vec![];
    let mut waits = vec![mine.resets_at.clone()];
    for other in cfg.failover_of(name) {
        let Some(acct) = accounts::by_name(cfg, ctx, other) else {
            continue;
        };
        if acct.usage_key(ctx) == my_key {
            continue; // the same login under another folder
        }
        let a = assess(
            usage::reading(&acct, cfg, ctx, refresh, false).as_ref(),
            cfg,
            ctx.now,
        );
        if a.state != State::Hot {
            options.push((rank(&a), other.clone(), a));
        } else {
            waits.push(a.resets_at.clone()); // it may free up before this account does
        }
    }
    options.sort_by(|x, y| x.0.partial_cmp(&y.0).unwrap_or(std::cmp::Ordering::Equal));
    if let Some((_, target, a)) = options.into_iter().next() {
        let reason = format!(
            "{name} is hot ({}); {target} is {} ({})",
            fmt(&mine),
            a.state.as_str(),
            fmt(&a)
        );
        return Decision {
            action: Action::Switch,
            account: name.into(),
            t3_provider: accounts::t3_providers(cfg, ctx).get(&target).cloned(),
            target: Some(target),
            resets_at: None,
            resume_at: None,
            reason,
        };
    }
    let why = if cfg.failover_of(name).is_empty() {
        "no failover account is configured"
    } else {
        "every failover account is hot too"
    };
    Decision {
        action: Action::Nap,
        account: name.into(),
        target: None,
        t3_provider: None,
        resets_at: mine.resets_at.clone(),
        resume_at: Some(resume_time(&waits, ctx.now)),
        reason: format!("{name} is hot ({}) and {why}", fmt(&mine)),
    }
}

/// Known room first (lowest use first), then unknown. Hot never qualifies.
fn rank(a: &Assessment) -> (u8, f64) {
    if a.state == State::Cool {
        (0, a.pct.unwrap_or(0.0))
    } else {
        (1, 0.0)
    }
}

/// When to look again: the first moment any usable account frees up. That is
/// the earliest future reset among this account and its hot failover
/// accounts, plus a few minutes. If no reset time is known, one hour.
pub fn resume_time(resets: &[Option<String>], now: f64) -> String {
    let base = Timestamp::from_millisecond((now * 1000.0) as i64).unwrap_or(Timestamp::UNIX_EPOCH);
    let at = resets
        .iter()
        .filter_map(|r| usage::parse_time(r.as_deref()))
        .filter(|t| *t > base)
        .min()
        .map(|t| t + SignedDuration::from_secs(RESUME_GRACE_S))
        .unwrap_or(base + SignedDuration::from_secs(RESUME_UNKNOWN_S));
    format!("{at:.0}")
}

/// Log a decision only when it differs from the last one for that account.
fn log_change(ctx: &Ctx, d: &Decision) {
    let action = serde_json::to_value(d.action)
        .ok()
        .and_then(|v| v.as_str().map(String::from))
        .unwrap_or_default();
    let key = format!("{action} {}", d.target.as_deref().unwrap_or(""));
    let path = ctx.state_dir.join("last-decision").join(&d.account);
    match std::fs::read_to_string(&path) {
        Ok(prev) if prev == key => return,
        Err(_) if d.action == Action::Stay => return, // nothing logged before, nothing to report
        _ => {}
    }
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(&path, &key);
    let line = format!(
        "{} {action} {}{} pid={} {}\n",
        local_time(ctx.now, "%Y-%m-%dT%H:%M:%S"),
        d.account,
        d.target
            .as_deref()
            .map(|t| format!(" -> {t}"))
            .unwrap_or_default(),
        std::os::unix::process::parent_id(),
        d.reason
    );
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(ctx.state_dir.join("decisions.log"))
    {
        let _ = f.write_all(line.as_bytes());
    }
}

fn fmt(a: &Assessment) -> String {
    let mut parts = vec![];
    if let Some(p) = a.pct {
        parts.push(format!("5h {}%", fmt_g(p)));
    }
    if let Some(w) = a.weekly_pct {
        parts.push(format!("week {}%", fmt_g(w)));
    }
    if !a.note.is_empty() {
        parts.push(a.note.clone());
    }
    if parts.is_empty() {
        "no data".into()
    } else {
        parts.join(", ")
    }
}

/// Python's `{:g}` for the numbers workshift prints: 97.0 -> "97", 76.5 -> "76.5".
pub fn fmt_g(x: f64) -> String {
    if x.fract() == 0.0 && x.abs() < 1e15 {
        format!("{}", x as i64)
    } else {
        format!("{x}")
    }
}

/// An ISO time in the local zone, for example "Sun 18:15 CET".
pub fn fmt_local(iso: Option<&str>) -> String {
    usage::parse_time(iso)
        .map(|t| {
            t.to_zoned_datetime(TimeZone::system())
                .strftime("%a %H:%M %Z")
                .to_string()
        })
        .unwrap_or("unknown".into())
}

pub fn local_time(secs: f64, fmt: &str) -> String {
    Timestamp::from_millisecond((secs * 1000.0) as i64)
        .map(|t| {
            t.to_zoned_datetime(TimeZone::system())
                .strftime(fmt)
                .to_string()
        })
        .unwrap_or_default()
}
