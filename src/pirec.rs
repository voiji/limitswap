//! Pi process records: which account folder the claude-for-pi shim chose for
//! one Pi process.
//!
//! In pi-harness, Pi reaches Claude through the claude-for-pi shim, which runs
//! `limitswap pick --record-pid $PPID`. The hooks run through Pi's cc-hooks
//! bridge as `sh -c`. Both are children of the Pi process, so both know its ID
//! as $PPID, and a hook finds the account here with `--pi-pid $PPID`.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::config::write_atomic;
use crate::ctx::Ctx;

fn dir(ctx: &Ctx) -> PathBuf {
    ctx.state_dir.join("pi")
}

/// True when a process with this ID runs. `kill -0` sends no signal.
pub fn alive(pid: u32) -> bool {
    Command::new("kill")
        .args(["-0", &pid.to_string()])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

/// Write the record for `pid`, then delete the records of processes that
/// stopped. Errors are ignored: a missing record only makes the Pi hooks silent.
pub fn record(ctx: &Ctx, pid: u32, config_dir: &Path) {
    let _ = write_atomic(&dir(ctx).join(pid.to_string()), &config_dir.to_string_lossy());
    let Ok(rd) = std::fs::read_dir(dir(ctx)) else { return };
    for e in rd.filter_map(Result::ok) {
        let Some(other) = e.file_name().to_str().and_then(|n| n.parse::<u32>().ok()) else { continue };
        if other != pid && !alive(other) {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

/// The folder recorded for `pid`, if any.
pub fn lookup(ctx: &Ctx, pid: u32) -> Option<String> {
    let s = std::fs::read_to_string(dir(ctx).join(pid.to_string())).ok()?;
    Some(s.trim().to_string()).filter(|s| !s.is_empty())
}
