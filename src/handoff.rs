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
    lines.extend(ctx.harness.handoff_steps(cfg, d, target, &checkpoint.display().to_string(), sid));
    lines.join("\n")
}
