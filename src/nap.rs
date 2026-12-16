//! Nap: pause a session safely when no account has room, and wake it later.
//!
//! A nap happens only when `pick` says "nap": the account is hot AND no
//! failover account can take the work. If delegation is possible, the session
//! keeps working and hands new work to the other account instead.
//!
//! The first notice in a window carries the full pause protocol (checkpoint,
//! schedule a resume, tell the user, end the turn). After that the session
//! gets short reminders until the resume time passes.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::PathBuf;

use crate::config::write_atomic;
use crate::ctx::Ctx;
use crate::policy::Decision;
use crate::usage::{parse_time, ts_secs};

#[derive(Debug, PartialEq, Eq)]
pub enum Notice {
    Long,
    Short,
}

/// One paused session, as stored in `<state>/naps/<session>.json`.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Record {
    pub session_id: String,
    pub account: String,
    pub cwd: Option<String>,
    pub transcript_path: Option<String>,
    pub checkpoint: String,
    pub resume_at: String,
    pub reason: String,
    pub harness: String,
    pub announced_at: f64,
}

fn naps_dir(ctx: &Ctx) -> PathBuf {
    ctx.state_dir.join("naps")
}

fn record_path(ctx: &Ctx, sid: &str) -> PathBuf {
    naps_dir(ctx).join(format!("{sid}.json"))
}

pub fn checkpoint_path(ctx: &Ctx, sid: &str) -> PathBuf {
    ctx.state_dir.join("checkpoints").join(format!("{sid}.md"))
}

pub fn load(ctx: &Ctx, sid: &str) -> Option<Record> {
    serde_json::from_str(&std::fs::read_to_string(record_path(ctx, sid)).ok()?).ok()
}

/// The account has room again (or the work moved): forget the nap.
pub fn clear(ctx: &Ctx, sid: Option<&str>) {
    if let Some(sid) = sid.filter(|s| !s.is_empty()) {
        let _ = std::fs::remove_file(record_path(ctx, sid));
    }
}

pub fn is_pending(ctx: &Ctx, rec: &Record) -> bool {
    ts_secs(Some(&rec.resume_at)) > ctx.now
}

/// Record the nap. Long for the first notice in a window, else Short.
pub fn enter(ctx: &Ctx, sid: &str, d: &Decision, event: &Value) -> (Notice, Record) {
    if let Some(rec) = load(ctx, sid)
        && is_pending(ctx, &rec)
    {
        return (Notice::Short, rec);
    }
    let field = |k: &str| event.get(k).and_then(Value::as_str).map(str::to_string);
    let rec = Record {
        session_id: sid.into(),
        account: d.account.clone(),
        cwd: field("cwd"),
        transcript_path: field("transcript_path"),
        checkpoint: checkpoint_path(ctx, sid).to_string_lossy().into(),
        resume_at: d.resume_at.clone().unwrap_or_default(),
        reason: d.reason.clone(),
        harness: if ctx.pi {
            "pi"
        } else if ctx.under_t3 {
            "t3"
        } else {
            "claude-code"
        }
        .into(),
        announced_at: ctx.now,
    };
    let _ = std::fs::create_dir_all(ctx.state_dir.join("checkpoints"));
    if let Ok(text) = serde_json::to_string_pretty(&rec) {
        let _ = write_atomic(&record_path(ctx, sid), &text);
    }
    (Notice::Long, rec)
}

fn local(iso: &str, fmt: &str) -> String {
    parse_time(Some(iso))
        .map(|t| {
            t.to_zoned_datetime(jiff::tz::TimeZone::system())
                .strftime(fmt)
                .to_string()
        })
        .unwrap_or_else(|| iso.to_string())
}

pub fn resume_prompt(rec: &Record) -> String {
    format!(
        "limitswap: the usage pause is over. Read the checkpoint at {} and continue the work \
         from where it left off. If limitswap reports again that no account has room, follow \
         its instructions again.",
        rec.checkpoint
    )
}

/// The command that resumes this session by hand.
pub fn resume_command(rec: &Record) -> String {
    let cwd = rec.cwd.as_deref().filter(|c| !c.is_empty()).unwrap_or(".");
    if rec.harness == "pi" {
        format!("cd {cwd} && pi --session {}", rec.session_id)
    } else {
        format!("cd {cwd} && claude --resume {}", rec.session_id)
    }
}

/// How to schedule the wake-up in the tool this session runs in.
pub fn schedule_step(rec: &Record) -> String {
    let prompt = serde_json::to_string(&resume_prompt(rec)).unwrap_or_default();
    if rec.harness == "t3" {
        return format!(
            "Schedule the resume with the T3 schedule_task tool (load it with ToolSearch if it is \
             deferred): schedule = {{\"type\": \"once\", \"runAt\": \"{}\"}}, bindToCurrentThread = \
             true, title = \"Resume after usage pause\", prompt = {prompt}.",
            rec.resume_at
        );
    }
    let cron = local(&rec.resume_at, "%-M %-H %-d %-m *");
    format!(
        "Schedule the resume with the CronCreate tool (load it with ToolSearch if it is deferred): \
         cron = \"{cron}\", recurring = false, prompt = {prompt}. That wake-up lives only while this \
         session runs. If you cannot schedule it, tell the user to send any message after the \
         resume time."
    )
}

pub fn long_text(rec: &Record) -> String {
    let stamp = local(&rec.resume_at, "%Y-%m-%d %H:%M %Z");
    let mut lines = vec![
        format!(
            "[limitswap] PAUSE: {}. No account can take the work, so pause until {stamp}.",
            rec.reason
        ),
        "1. Finish or safely stop the current step. Do not start new work.".into(),
        format!(
            "2. Write a checkpoint to {}: the work done, the current state, and the exact next \
             steps, so that the work can continue cold.",
            rec.checkpoint
        ),
    ];
    if rec.harness == "pi" {
        // Pi has no scheduler: the user resumes by hand.
        lines.push(format!(
            "3. Pi cannot schedule a resume. Tell the user that you are pausing until {stamp}, \
             and that they can resume after that time with: {}. Then end your turn.",
            resume_command(rec)
        ));
    } else {
        lines.push(format!("3. {}", schedule_step(rec)));
        lines.push(format!(
            "4. Tell the user that you are pausing until {stamp}, then end your turn."
        ));
    }
    lines.join("\n")
}

pub fn short_text(rec: &Record) -> String {
    let done = if rec.harness == "pi" {
        "If the checkpoint is written, end your turn now."
    } else {
        "If the checkpoint and the scheduled resume are done, end your turn now."
    };
    format!(
        "[limitswap] Usage pause until {} (checkpoint: {}). {done}",
        local(&rec.resume_at, "%H:%M %Z"),
        rec.checkpoint
    )
}

/// For a hook that fires inside a subagent. The parent writes the
/// checkpoint and schedules the resume when the subagent returns.
pub fn subagent_text(d: &Decision) -> String {
    format!(
        "[limitswap] PAUSE: {}. You are a subagent. Stop now: do not start new work or more tool \
         calls. End your turn with a short report to your parent agent: what you did, what is \
         left, and that limitswap paused the work. Do not write a checkpoint or schedule a \
         resume. The parent agent does that.",
        d.reason
    )
}

pub fn listing(ctx: &Ctx) -> Vec<Record> {
    let mut paths: Vec<PathBuf> = std::fs::read_dir(naps_dir(ctx))
        .map(|rd| rd.filter_map(Result::ok).map(|e| e.path()).collect())
        .unwrap_or_default();
    paths.sort();
    paths
        .into_iter()
        .filter(|p| p.extension().is_some_and(|e| e == "json"))
        .filter_map(|p| serde_json::from_str(&std::fs::read_to_string(p).ok()?).ok())
        .collect()
}

/// Delete records whose resume time passed. Returns how many.
pub fn clear_due(ctx: &Ctx) -> usize {
    let due: Vec<Record> = listing(ctx)
        .into_iter()
        .filter(|r| !is_pending(ctx, r))
        .collect();
    for r in &due {
        clear(ctx, Some(&r.session_id));
    }
    due.len()
}
