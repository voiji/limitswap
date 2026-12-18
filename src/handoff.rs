//! Handoff: tell a running session that its account is hot while another
//! account still has room.
//!
//! A running session cannot change accounts, so without a notice it works on
//! until the account reaches its limit and the turn fails. The handoff notice
//! asks the agent to checkpoint at a safe point and to continue the rest of
//! the task on the other account. Each session gets it once per hot spell:
//! the marker `<state>/handoffs/<session>` is removed when the decision for
//! the account is no longer a switch.

use std::path::PathBuf;

use crate::config::Config;
use crate::ctx::Ctx;
use crate::nap::checkpoint_path;
use crate::policy::Decision;

fn marker(ctx: &Ctx, sid: &str) -> PathBuf {
    ctx.state_dir.join("handoffs").join(sid)
}

/// True the first time it is called for a session in a hot spell.
pub fn first_notice(ctx: &Ctx, sid: &str) -> bool {
    let path = marker(ctx, sid);
    if path.exists() {
        return false;
    }
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(&path, "");
    true
}

/// The account has room again, or every account is full: forget the notice.
pub fn clear(ctx: &Ctx, sid: Option<&str>) {
    if let Some(sid) = sid.filter(|s| !s.is_empty()) {
        let _ = std::fs::remove_file(marker(ctx, sid));
    }
}

pub fn text(cfg: &Config, ctx: &Ctx, sid: &str, d: &Decision) -> String {
    let target = d.target.as_deref().unwrap_or("another account");
    let checkpoint = checkpoint_path(ctx, sid);
    let mut lines = vec![
        format!(
            "[limitswap] HANDOFF: {}. This session cannot change accounts, and its turn fails \
             without warning when {} reaches its limit. If the task is almost done, finish it \
             here. Otherwise, move the rest of the task to {target}:",
            d.reason, d.account
        ),
        "1. Finish or safely stop the current step. Do not start a long new step.".into(),
        format!(
            "2. Write a checkpoint to {}: the work done, the current state, and the exact next \
             steps, so that the work can continue cold.",
            checkpoint.display()
        ),
    ];
    let provider = d.t3_provider.as_deref().filter(|_| ctx.under_t3);
    if let Some(step) = &cfg.handoff_step {
        // The user's own handoff action, for a harness limitswap does not know.
        let step = step
            .replace("{account}", &d.account)
            .replace("{target}", target)
            .replace("{provider}", d.t3_provider.as_deref().unwrap_or(""))
            .replace("{checkpoint}", &checkpoint.display().to_string())
            .replace("{session}", sid);
        lines.push(format!("3. {step}"));
        lines.push(format!("4. Tell the user that the work continues on {target}, then end your turn."));
    } else if let Some(p) = provider {
        lines.push(format!(
            "3. Call the T3 delegate_task tool (load it with ToolSearch if it is deferred) with \
             target.providerInstanceId = \"{p}\" and a task that says: read the checkpoint at \
             {} and continue the work from where it left off.",
            checkpoint.display()
        ));
        lines.push(format!(
            "4. Tell the user that the work continues on {target} in the delegated task, then \
             end your turn."
        ));
    } else if ctx.pi && ctx.t3_env {
        // spawn-guard refuses a top-level spawn under T3: delegate instead.
        lines.push(format!(
            "3. Call mcp__t3-code__delegate_task with a task that says: read the checkpoint at {} \
             and continue the work from where it left off, and target: {{ model: \
             \"claude-acct/{target}/<model>\", options: {{ thinking: \"<level>\" }} }}.",
            checkpoint.display()
        ));
        lines.push(format!(
            "4. Tell the user that the work continues on {target} in the delegated task. Do no \
             more work on {} in this session.",
            d.account
        ));
    } else if ctx.pi {
        // claude-for-pi starts a new conversation on the account limitswap
        // picks; a model that names an account fixes it, so name the target.
        lines.push(format!(
            "3. Call spawn with a task that says: read the checkpoint at {} and continue the work \
             from where it left off. A model that names no account, such as \
             \"claude-acct/auto/<model>\", starts the child on {target} by itself. With a model \
             that names an account, use \"claude-acct/{target}/<model>\".",
            checkpoint.display()
        ));
        lines.push(format!(
            "4. Tell the user that the work continues on {target} in the child. Do no more work \
             on {} in this session.",
            d.account
        ));
    } else {
        lines.push(format!(
            "3. Tell the user that {} is almost full, and that the work can continue in a new \
             {target} session that reads the checkpoint. Then end your turn.",
            d.account
        ));
    }
    lines.join("\n")
}
