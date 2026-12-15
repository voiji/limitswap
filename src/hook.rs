//! Claude Code hook adapter.
//!
//!   limitswap hook pretool  (PreToolUse on Agent|Task|mcp__t3-code__delegate_task)
//!   limitswap hook post     (PostToolUse and PostToolUseFailure on every tool;
//!                        a failed call fires only the second)
//!   limitswap hook prompt   (UserPromptSubmit)
//!
//! In Pi (pi-harness), the cc-hooks bridge runs the same commands with
//! `--harness pi --pi-pid $PPID`: pretool on pi-actors `spawn` and T3 `delegate_task`, post on every
//! tool. The account comes from the record in pirec.rs.
//!
//! Under T3 Code, a hot account cannot start native subagents: the hook denies
//! the call and names the T3 provider to use with delegate_task instead. When
//! no account has room, the session gets the nap protocol (see nap.rs). When
//! only this account is hot, a running session gets one handoff notice
//! (see handoff.rs).
//! Every handler returns the `hookSpecificOutput` object, or None to stay
//! silent. Any error or panic lets the call through: a broken limitswap must
//! never block work.

use serde_json::{Value, json};
use std::io::{Read, Write};

use crate::accounts;
use crate::config::Config;
use crate::ctx::Ctx;
use crate::handoff;
use crate::nap::{self, Notice};
use crate::policy::{self, Action, Decision};

fn out(event: &str, fields: Value) -> Option<Value> {
    let mut obj = json!({ "hookEventName": event });
    if let (Some(o), Value::Object(f)) = (obj.as_object_mut(), fields) {
        o.extend(f);
    }
    Some(obj)
}

fn session_id(event: &Value) -> Option<&str> {
    event.get("session_id").and_then(Value::as_str).filter(|s| !s.is_empty())
}

/// Claude Code sets `agent_id` when the hook fires inside a subagent. The
/// subagent shares its parent's `session_id`.
fn in_subagent(event: &Value) -> bool {
    event.get("agent_id").and_then(Value::as_str).is_some_and(|s| !s.is_empty())
}

/// During a nap, a new subagent or delegated task is blocked, not only
/// warned: it would spend on an account that has no room.
fn nap_deny(ctx: &Ctx, event: &Value, d: &Decision) -> Option<Value> {
    let o = nap_or_clear(ctx, event, d, "PreToolUse")?;
    let text = o.get("additionalContext").and_then(Value::as_str).unwrap_or("[limitswap] Usage pause");
    out("PreToolUse", json!({
        "permissionDecision": "deny",
        "permissionDecisionReason": format!("{text}\nDo not start subagents or delegated tasks during the pause."),
    }))
}

/// Nap protocol on a nap decision; forget an old nap on any other decision.
/// A subagent only gets told to stop: the nap record and the long protocol
/// belong to the parent, which knows the whole task.
fn nap_or_clear(ctx: &Ctx, event: &Value, d: &Decision, hook_event: &str) -> Option<Value> {
    let sid = session_id(event);
    if d.action != Action::Nap {
        nap::clear(ctx, sid);
        return None;
    }
    if in_subagent(event) {
        return out(hook_event, json!({ "additionalContext": nap::subagent_text(d) }));
    }
    let (notice, rec) = nap::enter(ctx, sid?, d, event);
    let text = if notice == Notice::Long { nap::long_text(&rec) } else { nap::short_text(&rec) };
    out(hook_event, json!({ "additionalContext": text }))
}

pub fn pretool(event: &Value, cfg: &Config, ctx: &Ctx) -> Option<Value> {
    let tool = event.get("tool_name").and_then(Value::as_str).unwrap_or("");
    // pi-actors `spawn` starts a child pi, whose first model call is a new
    // conversation. claude-for-pi moves new conversations by itself, so a
    // switch only informs; a nap blocks, as for Agent and Task.
    // A pi delegate_task (T3) starts a child pi the same way, with the model in
    // `target.model`. One aimed at a claudeAgent provider is a deliberate
    // native-Claude delegation: it keeps the T3 redirect below.
    let delegate = tool.ends_with("__delegate_task");
    let to_claude = delegate && event
        .pointer("/tool_input/target/providerInstanceId")
        .and_then(Value::as_str)
        .is_some_and(|i| accounts::t3_providers(cfg, ctx).values().any(|p| p == i));
    if ctx.pi && (tool == "spawn" || (delegate && !to_claude)) {
        // claude-acct/<account>/<model> fixes the child's account: the shim
        // never moves it, so judge that account and name the model to use.
        // claude-acct/auto/<model> does not fix it: the child moves like any other.
        let model_at = if delegate { "/tool_input/target/model" } else { "/tool_input/model" };
        let model = event.pointer(model_at).and_then(Value::as_str).unwrap_or("");
        if let Some(rest) = model.strip_prefix("claude-acct/") {
            let (acct, m) = rest.split_once('/')?;
            if acct != "auto" {
                accounts::by_name(cfg, ctx, acct)?;
                let d = policy::pick(cfg, ctx, acct, true);
                return match (d.action, d.target.as_deref()) {
                    (Action::Switch, Some(t)) => {
                        let retry = if delegate {
                            format!("Retry delegate_task with the same task and target.model \"claude-acct/{t}/{m}\".")
                        } else {
                            format!("Call spawn again with the same task and model \"claude-acct/{t}/{m}\".")
                        };
                        out("PreToolUse", json!({
                            "permissionDecision": "deny",
                            "permissionDecisionReason": format!("[limitswap] {}. {retry}", d.reason),
                        }))
                    }
                    (Action::Nap, _) => nap_deny(ctx, event, &d),
                    _ => None,
                };
            }
        } else if delegate && model.is_empty() {
            // No model: the child runs on its instance's own account, which never moves.
            return None;
        }
        let me = accounts::current(cfg, ctx)?;
        let d = policy::pick(cfg, ctx, &me.name, true);
        return match d.action {
            Action::Switch => {
                let target = d.target.as_deref().unwrap_or("another account");
                out("PreToolUse", json!({ "additionalContext": format!(
                    "[limitswap] {}. This child will run on {target}: claude-for-pi starts each new \
                     conversation on the account that limitswap picks. This session stays on {}.",
                    d.reason, me.name) }))
            }
            Action::Nap => nap_deny(ctx, event, &d),
            _ => None,
        };
    }
    if tool == "Agent" || tool == "Task" {
        let me = accounts::current(cfg, ctx)?;
        let d = policy::pick(cfg, ctx, &me.name, true);
        return match (d.action, &d.t3_provider) {
            (Action::Switch, Some(provider)) if ctx.under_t3 => out("PreToolUse", json!({
                "permissionDecision": "deny",
                "permissionDecisionReason": format!(
                    "[limitswap] {}. Do not start subagents on this account now. Start this work \
                     on the other account instead: call the T3 delegate_task tool with the same task \
                     text and target.providerInstanceId = \"{provider}\" (mode \"wait\" if you need \
                     the result in this turn). If delegate_task is not available, tell the user.",
                    d.reason),
            })),
            (Action::Switch, _) => {
                let target = d.target.as_deref().unwrap_or("another account");
                out("PreToolUse", json!({ "additionalContext": format!(
                    "[limitswap] {}. This session cannot move to {target} by itself; tell the user \
                     that new work should start in a {target} session.", d.reason) }))
            }
            _ => nap_deny(ctx, event, &d),
        };
    }
    if tool.ends_with("__delegate_task") {
        let providers = accounts::t3_providers(cfg, ctx);
        let explicit = event.pointer("/tool_input/target/providerInstanceId").and_then(Value::as_str);
        let inst = match explicit {
            Some(i) => i.to_string(),
            None => providers.get(&accounts::current(cfg, ctx)?.name)?.clone(),
        };
        // Not a Claude account limitswap knows (for example pi): allow.
        let name = providers.iter().find(|(_, p)| **p == inst)?.0.clone();
        let d = policy::pick(cfg, ctx, &name, true);
        return match (&d.action, &d.t3_provider) {
            (Action::Switch, Some(p)) if *p != inst => out("PreToolUse", json!({
                "permissionDecision": "deny",
                "permissionDecisionReason": format!(
                    "[limitswap] {}. Retry delegate_task with target.providerInstanceId = \"{p}\" \
                     and the same task. Use a model that provider lists in orchestrator_capabilities.",
                    d.reason),
            })),
            (Action::Nap, _) => nap_deny(ctx, event, &d),
            _ => None,
        };
    }
    None
}

/// After any tool: the handoff notice once when this account is hot and
/// another has room, else the nap protocol when no account has room. New
/// subagents switch at spawn time; this running session cannot.
pub fn post(event: &Value, cfg: &Config, ctx: &Ctx) -> Option<Value> {
    let me = accounts::current(cfg, ctx)?;
    let d = policy::pick(cfg, ctx, &me.name, true);
    let sid = session_id(event);
    let name = event.get("hook_event_name").and_then(Value::as_str).unwrap_or("PostToolUse");
    match d.action {
        Action::Stay => {
            handoff::clear(ctx, sid);
            nap::clear(ctx, sid);
            None
        }
        Action::Switch => {
            nap::clear(ctx, sid);
            // A subagent finishes its own step; the parent hands off the task.
            let sid = sid.filter(|_| !in_subagent(event))?;
            if !handoff::first_notice(ctx, sid) {
                return None;
            }
            out(name, json!({ "additionalContext": handoff::text(cfg, ctx, sid, &d) }))
        }
        Action::Nap => {
            handoff::clear(ctx, sid);
            // The long notice once; then quiet on every tool call until the
            // next prompt, so the agent can write the checkpoint and schedule.
            // A subagent still running is told to stop on every tool call.
            if !in_subagent(event) && sid.and_then(|s| nap::load(ctx, s)).is_some_and(|r| nap::is_pending(ctx, &r)) {
                return None;
            }
            nap_or_clear(ctx, event, &d, name)
        }
    }
}

pub fn prompt(event: &Value, cfg: &Config, ctx: &Ctx) -> Option<Value> {
    let me = accounts::current(cfg, ctx)?;
    let d = policy::pick(cfg, ctx, &me.name, true);
    if d.action != Action::Switch {
        handoff::clear(ctx, session_id(event));
    }
    if let Some(o) = nap_or_clear(ctx, event, &d, "UserPromptSubmit") {
        return Some(o);
    }
    match (&d.action, &d.t3_provider, &d.target) {
        (Action::Switch, Some(p), Some(t)) if ctx.under_t3 => out("UserPromptSubmit", json!({
            "additionalContext": format!(
                "[limitswap] {}. Start new subagent work on {t} with the T3 delegate_task tool, \
                 target.providerInstanceId = \"{p}\". Native subagents on this account are blocked \
                 until it cools down.", d.reason),
        })),
        _ => None,
    }
}

pub fn handle(kind: &str, event: &Value, cfg: &Config, ctx: &Ctx) -> Option<Value> {
    // Pi with no process record: the account is unknown, so stay silent.
    if ctx.pi && ctx.claude_config_dir.is_none() {
        return None;
    }
    match kind {
        "pretool" => pretool(event, cfg, ctx),
        "post" => post(event, cfg, ctx),
        "prompt" => prompt(event, cfg, ctx),
        _ => None,
    }
}

/// Entry point: read the event, print the answer, always exit 0.
pub fn main(kind: &str, ctx: &Ctx) -> i32 {
    // A panic must stay silent on stderr; it is written to hook.log instead.
    std::panic::set_hook(Box::new(|_| {}));
    let mut input = String::new();
    if std::io::stdin().read_to_string(&mut input).is_err() {
        return 0;
    }
    main_with_input(kind, ctx, &input)
}

pub fn main_with_input(kind: &str, ctx: &Ctx, input: &str) -> i32 {
    let result = std::panic::catch_unwind(|| -> Result<Option<Value>, String> {
        let event: Value = if input.trim().is_empty() {
            json!({})
        } else {
            serde_json::from_str(input).map_err(|e| e.to_string())?
        };
        let cfg = Config::load(ctx).map_err(|e| e.to_string())?;
        Ok(handle(kind, &event, &cfg, ctx))
    });
    match result {
        Ok(Ok(Some(o))) => println!("{}", json!({ "hookSpecificOutput": o })),
        Ok(Ok(None)) => {}
        Ok(Err(e)) => log_error(ctx, kind, &e),
        Err(p) => {
            let msg = p.downcast_ref::<String>().cloned()
                .or_else(|| p.downcast_ref::<&str>().map(|s| s.to_string()))
                .unwrap_or("panic".into());
            log_error(ctx, kind, &format!("panic: {msg}"));
        }
    }
    0
}

fn log_error(ctx: &Ctx, kind: &str, msg: &str) {
    let _ = std::fs::create_dir_all(&ctx.state_dir);
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(ctx.state_dir.join("hook.log")) {
        let _ = writeln!(f, "{} {kind}\n{msg}\n", policy::local_time(ctx.now, "%Y-%m-%dT%H:%M:%S"));
    }
}
