# Pi Adapter Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** limitswap hooks work in Pi (through the `pi-harness` hook bridge), with Pi wording, a `spawn` check and a Pi pause notice.

**Architecture:** The `claude-for-pi` shim records the account folder that `limitswap pick` chose, keyed by the Pi process ID (`$PPID` of the shim). A hook that runs with `--harness pi --pi-pid $PPID` reads that record, sets `ctx.claude_config_dir`, and from there the current hook code works unchanged. `ctx.pi` selects Pi wording.

**Tech Stack:** Rust 1.89 (clap, serde_json), bash, TypeScript run by Pi (no change to the bridge).

**Spec:** `docs/superpowers/specs/2026-12-10-pi-adapter-design.md`

## Global Constraints

- Every Pi path fails open: no output and exit 0 on any limitswap error or a missing record.
- Claude Code and T3 behavior does not change. All current tests pass.
- No new crate dependency.
- Two repositories: `/Users/wporoslo/my-dev/utils/limitswap` and `/Users/wporoslo/my-dev/utils/pi-harness`.
- The user commits. Do not commit unless the user asks.
- Correction to the spec: `nap::Record` already has a `harness: String` field (`"t3"` or `"claude-code"`). Pi adds the value `"pi"`. No serde default is needed.

---

### Task 1: Make sure that the process ID link holds

**Files:** none changed. Read only.

- [ ] **Step 1: The shim's parent.** In `~/.pi/agent/npm/node_modules/pi-claude-subscription/node_modules/@anthropic-ai/claude-agent-sdk` (or the hoisted copy under `~/.pi/agent/npm/node_modules/@anthropic-ai/claude-agent-sdk`), find where `pathToClaudeCodeExecutable` is spawned. Expected: for a path that does not end in `.js`, the SDK runs `spawn(path, args)` directly, so the shim's `$PPID` is the Pi node process.
- [ ] **Step 2: The hook's parent.** `extensions/cc-hooks.ts` `runHook` runs `spawn("sh", ["-c", command], ...)` from the Pi process, so `$PPID` inside `command` is the Pi process. Read `runHook` to make sure that this is true.
- [ ] **Step 3: Decide.** If either statement is false, stop. Report to the user that the design must change.

### Task 2: Process records and `pick --record-pid`

**Files:**
- Create: `src/pirec.rs`
- Modify: `src/main.rs` (module list, `Cmd::Pick`)
- Test: `src/tests.rs`

**Interfaces:**
- Produces: `pirec::record(ctx: &Ctx, pid: u32, dir: &Path)`, `pirec::lookup(ctx: &Ctx, pid: u32) -> Option<String>`, `pirec::alive(pid: u32) -> bool`.

- [ ] **Step 1: Write the failing tests** at the end of `src/tests.rs`:

```rust
#[test]
fn pi_record_round_trip() {
    let mut e = Env::new();
    let w = e.account("work", None, None);
    let me = std::process::id();
    crate::pirec::record(&e.ctx, me, &w.config_dir);
    assert_eq!(crate::pirec::lookup(&e.ctx, me), Some(w.config_dir.to_string_lossy().into()));
}

#[test]
fn pi_record_missing_is_none() {
    let e = Env::new();
    assert_eq!(crate::pirec::lookup(&e.ctx, std::process::id()), None);
}

#[test]
fn pi_record_prunes_dead_processes() {
    let mut e = Env::new();
    let w = e.account("work", None, None);
    let dead = 999_999_999u32;
    let dir = e.ctx.state_dir.join("pi");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(dead.to_string()), "/x").unwrap();
    crate::pirec::record(&e.ctx, std::process::id(), &w.config_dir);
    assert!(!dir.join(dead.to_string()).exists());
    assert!(dir.join(std::process::id().to_string()).exists());
}
```

- [ ] **Step 2: Run them.** `cargo test pi_record` → FAIL (`pirec` not found).
- [ ] **Step 3: Implement** `src/pirec.rs`:

```rust
//! Pi process records: which account folder the claude-for-pi shim chose for
//! one Pi process. The shim and the cc-hooks bridge are both children of the
//! Pi process, so both know its ID as $PPID. See
//! docs/superpowers/specs/2026-12-10-pi-adapter-design.md.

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

/// Write the record for `pid`, then delete records of processes that stopped.
/// Errors are ignored: a missing record only makes the Pi hooks silent.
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

pub fn lookup(ctx: &Ctx, pid: u32) -> Option<String> {
    let s = std::fs::read_to_string(dir(ctx).join(pid.to_string())).ok()?;
    Some(s.trim().to_string()).filter(|s| !s.is_empty())
}
```

Add `mod pirec;` to `src/main.rs` after `mod nap;`.

- [ ] **Step 4: Add `--record-pid` to `Cmd::Pick`** in `src/main.rs`:

```rust
        /// Record the chosen folder for this Pi process ID (used by claude-for-pi)
        #[arg(long)]
        record_pid: Option<u32>,
```

In the `Cmd::Pick { account, config_dir, print_name, print_dir, record_pid }` arm, after `let d = policy::pick(...)`:

```rust
            let using = if d.action == Action::Switch { d.target.clone().unwrap_or(name.clone()) } else { name.clone() };
            if let (Some(pid), Some(a)) = (record_pid, accounts::by_name(&cfg, ctx, &using)) {
                pirec::record(ctx, pid, &a.config_dir);
            }
```

Then change the `print_name || print_dir` block to use this `using` instead of computing it again.

- [ ] **Step 5: Run.** `cargo test` → all PASS. `cargo clippy --all-targets` → no new warnings.

### Task 3: Hook flags for Pi

**Files:**
- Modify: `src/ctx.rs` (field `pi`), `src/main.rs` (`Cmd::Hook`), `src/hook.rs` (`handle`), `src/tests.rs` (`Env::new`)
- Test: `src/tests.rs`

**Interfaces:**
- Consumes: `pirec::lookup`.
- Produces: `Ctx.pi: bool`. True only for a hook run with `--harness pi`.

- [ ] **Step 1: Write the failing tests:**

```rust
#[test]
fn pi_hook_without_record_is_silent() {
    let mut e = Env::new();
    let w = e.account("work", None, None);
    e.reading(&w, 99.0, None, 0.0);
    e.ctx.pi = true;
    e.ctx.claude_config_dir = None;
    assert!(e.hook("post", json!({"session_id": "s1", "tool_name": "bash"})).is_none());
}

#[test]
fn pi_hook_uses_the_recorded_account() {
    let mut e = Env::new();
    let w = e.account("work", None, None);
    e.reading(&w, 99.0, Some("2027-01-15T10:00:00Z"), 0.0);
    e.ctx.pi = true;
    e.ctx.claude_config_dir = Some(w.config_dir.to_string_lossy().into());
    let o = e.hook("post", json!({"session_id": "s1", "tool_name": "bash", "cwd": "/p"})).unwrap();
    assert!(o["additionalContext"].as_str().unwrap().contains("PAUSE"));
}
```

- [ ] **Step 2: Run.** `cargo test pi_hook` → FAIL (no field `pi`).
- [ ] **Step 3: Implement.**

`src/ctx.rs`: add the field after `under_t3`:

```rust
    /// A hook run with --harness pi: Pi wording, account from the Pi record.
    pub pi: bool,
```

and `pi: false,` in `Ctx::from_env`. In `src/tests.rs` `Env::new`, add `pi: false,`.

`src/main.rs` `Cmd::Hook`:

```rust
    Hook {
        #[arg(value_parser = ["pretool", "post", "prompt"])]
        kind: String,
        /// The agent tool that runs the hook
        #[arg(long, value_parser = ["claude", "pi"], default_value = "claude")]
        harness: String,
        /// Pi process ID, to find the account that claude-for-pi chose
        #[arg(long)]
        pi_pid: Option<u32>,
    },
```

In `main()`:

```rust
    if let Cmd::Hook { kind, harness, pi_pid } = &cli.cmd {
        let mut ctx = ctx;
        if harness == "pi" {
            ctx.pi = true;
            ctx.under_t3 = false;
            ctx.claude_config_dir = pi_pid.and_then(|p| pirec::lookup(&ctx, p));
        }
        return ExitCode::from(hook::main(kind, &ctx) as u8);
    }
```

`src/hook.rs` `handle`, first line:

```rust
    // Pi with no record: the account is unknown, so stay silent (fail open).
    if ctx.pi && ctx.claude_config_dir.is_none() {
        return None;
    }
```

- [ ] **Step 4: Run.** `cargo test` → all PASS.

### Task 4: `spawn` under Pi

**Files:** Modify `src/hook.rs` (`pretool`, module comment). Test: `src/tests.rs`.

- [ ] **Step 1: Write the failing tests:**

```rust
fn pi_env(work_pct: f64, personal_pct: f64) -> Env {
    let mut e = Env::new();
    let w = e.account("work", None, None);
    let p = e.account("personal", None, None);
    e.failover(&[("work", &["personal"])]);
    e.reading(&w, work_pct, Some("2027-01-15T10:00:00Z"), 0.0);
    e.reading(&p, personal_pct, Some("2027-01-15T11:00:00Z"), 0.0);
    e.ctx.pi = true;
    e.ctx.claude_config_dir = Some(w.config_dir.to_string_lossy().into());
    e
}

#[test]
fn pi_spawn_stay_is_silent() {
    let e = pi_env(10.0, 10.0);
    assert!(e.hook("pretool", json!({"session_id": "s1", "tool_name": "spawn"})).is_none());
}

#[test]
fn pi_spawn_switch_names_the_target_and_allows() {
    let e = pi_env(95.0, 10.0);
    let o = e.hook("pretool", json!({"session_id": "s1", "tool_name": "spawn"})).unwrap();
    assert!(o.get("permissionDecision").is_none());
    assert!(o["additionalContext"].as_str().unwrap().contains("personal"));
}

#[test]
fn pi_spawn_nap_is_denied() {
    let e = pi_env(95.0, 95.0);
    let o = e.hook("pretool", json!({"session_id": "s1", "tool_name": "spawn", "cwd": "/p"})).unwrap();
    assert_eq!(o["permissionDecision"], "deny");
}

#[test]
fn spawn_outside_pi_is_ignored() {
    let mut e = pi_env(95.0, 95.0);
    e.ctx.pi = false;
    assert!(e.hook("pretool", json!({"session_id": "s1", "tool_name": "spawn"})).is_none());
}
```

- [ ] **Step 2: Run.** `cargo test pi_spawn` → FAIL.
- [ ] **Step 3: Implement.** In `pretool`, before the `Agent`/`Task` branch:

```rust
    if ctx.pi && tool == "spawn" {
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
```

Add to the module comment: `limitswap hook pretool --harness pi  (PreToolUse on pi-actors spawn, through pi-harness cc-hooks)`.

- [ ] **Step 4: Run.** `cargo test` → all PASS.

### Task 5: Pi pause wording and `naps`

**Files:** Modify `src/nap.rs` (`enter`, `long_text`, `short_text`, new `resume_command`), `src/main.rs` (`Cmd::Naps`). Test: `src/tests.rs`.

**Interfaces:** Produces `nap::resume_command(rec: &Record) -> String`.

- [ ] **Step 1: Write the failing tests:**

```rust
#[test]
fn pi_nap_notice_has_no_scheduling_step() {
    let e = pi_env(95.0, 95.0);
    let o = e.hook("post", json!({"session_id": "s1", "tool_name": "bash", "cwd": "/p"})).unwrap();
    let t = o["additionalContext"].as_str().unwrap();
    assert!(t.contains("pi --session s1"));
    assert!(!t.contains("CronCreate") && !t.contains("schedule_task"));
    assert_eq!(nap::load(&e.ctx, "s1").unwrap().harness, "pi");
}

#[test]
fn resume_command_per_harness() {
    let mut rec: nap::Record = serde_json::from_value(json!({
        "session_id": "s1", "account": "work", "cwd": "/p", "transcript_path": null,
        "checkpoint": "/c.md", "resume_at": "2027-01-15T10:00:00Z", "reason": "",
        "harness": "pi", "announced_at": 0.0,
    })).unwrap();
    assert_eq!(nap::resume_command(&rec), "cd /p && pi --session s1");
    rec.harness = "claude-code".into();
    assert_eq!(nap::resume_command(&rec), "cd /p && claude --resume s1");
}
```

- [ ] **Step 2: Run.** `cargo test pi_nap resume_command` → FAIL.
- [ ] **Step 3: Implement** in `src/nap.rs`:

In `enter`, replace the `harness:` line:

```rust
        harness: if ctx.pi { "pi" } else if ctx.under_t3 { "t3" } else { "claude-code" }.into(),
```

Add:

```rust
/// The command that resumes this session by hand.
pub fn resume_command(rec: &Record) -> String {
    let cwd = rec.cwd.as_deref().filter(|c| !c.is_empty()).unwrap_or(".");
    if rec.harness == "pi" {
        format!("cd {cwd} && pi --session {}", rec.session_id)
    } else {
        format!("cd {cwd} && claude --resume {}", rec.session_id)
    }
}
```

In `long_text`, build steps 3 and 4 by harness:

```rust
    let mut lines = vec![
        format!("[limitswap] PAUSE: {}. No account can take the work, so pause until {stamp}.", rec.reason),
        "1. Finish or safely stop the current step. Do not start new work.".into(),
        format!(
            "2. Write a checkpoint to {}: the work done, the current state, and the exact next \
             steps, so that the work can continue cold.",
            rec.checkpoint
        ),
    ];
    if rec.harness == "pi" {
        lines.push(format!(
            "3. Pi cannot schedule a resume. Tell the user that you are pausing until {stamp}, \
             and that they can resume after that time with: {}. Then end your turn.",
            resume_command(rec)
        ));
    } else {
        lines.push(format!("3. {}", schedule_step(rec)));
        lines.push(format!("4. Tell the user that you are pausing until {stamp}, then end your turn."));
    }
    lines.join("\n")
```

Change the last sentence of `short_text` for `rec.harness == "pi"`. The Pi text is "If the checkpoint is written, end your turn now."

In `src/main.rs` `Cmd::Naps`, replace the `resume by hand` line with:

```rust
                println!("    resume by hand: {}", nap::resume_command(&r));
```

- [ ] **Step 4: Run.** `cargo test` → all PASS. `cargo clippy --all-targets` → clean.

### Task 6: README

**Files:** Modify `README.md`.

- [ ] **Step 1:** In "What it does", add a fourth adapter bullet for Pi. Add a section `## Pi` after `## Naps`. It tells how the shim records the account (`pick --record-pid`). It shows the three `cc-hooks.tsv` rows from the spec. It tells what `spawn` gets on a switch and in a nap. It says that a Pi nap has no automatic resume, and that `limitswap naps` prints `pi --session <id>`. Write in the plain English style of the README.

### Task 7: pi-harness wiring

**Files:**
- Modify: `/Users/wporoslo/my-dev/utils/pi-harness/bin/claude-for-pi` (the `limitswap pick` line)
- Modify: `/Users/wporoslo/my-dev/utils/pi-harness/policy/cc-hooks.tsv`
- Test: `/Users/wporoslo/my-dev/utils/pi-harness/test/unit/limitswap-wiring.test.sh` (new), registered wherever `test/smoke.sh` lists unit tests.

- [ ] **Step 1: Write the failing test** `test/unit/limitswap-wiring.test.sh`, using `test/lib/assert.sh` as `cc-hooks.test.sh` does. It asserts:
  - `bin/claude-for-pi` contains `--record-pid "$PPID"` on the `limitswap pick` line.
  - Node with type stripping parses `policy/cc-hooks.tsv` with `parseTable` from `extensions/cc-hooks.ts`. The result has a `PreToolUse` row for `spawn` and a `PostToolUse` row for `.*`. Both commands contain `--harness pi --pi-pid $PPID`.
  - Put a stub `limitswap` on `PATH` that writes its arguments to a file. Run the shim. The stub gets `--record-pid` with a number. Existing shim tests stub `claude` the same way.
- [ ] **Step 2: Run.** `bash test/unit/limitswap-wiring.test.sh` → FAIL.
- [ ] **Step 3: Implement.** In `bin/claude-for-pi`:

```bash
  PICKED="$(limitswap pick --config-dir "$DIR" --print-dir --record-pid "$PPID" 2>/dev/null)" || PICKED=""
```

Update the comment above it: limitswap also records the chosen folder for this Pi process, so limitswap's Pi hooks know the account.

Append to `policy/cc-hooks.tsv` (tabs between fields):

```text
# limitswap: the pause notice and the spawn check (hooks for Claude accounts near their usage limit).
# claude-for-pi records the account per Pi process ($PPID); inert until limitswap is installed.
env	LIMITSWAP_BIN	all	$(command -v limitswap)
PreToolUse	spawn	all	"$LIMITSWAP_BIN" hook pretool --harness pi --pi-pid $PPID
PostToolUse	.*	all	"$LIMITSWAP_BIN" hook post --harness pi --pi-pid $PPID
```

- [ ] **Step 4: Run.** The new test → PASS. `bash test/smoke.sh --offline` → the counts show no new failure or skip.

### Task 8: Live check

- [ ] **Step 1:** `cargo build --release` in limitswap and put the binary on `PATH` in place of the installed one (or run `cargo install --path . --root ~/.local`). Ask the user before replacing the installed binary.
- [ ] **Step 2:** Start a Pi session in a folder that resolves to `work`, and send one prompt. Make sure that `~/.cache/limitswap/pi/<pid>` exists and names the `work` folder.
- [ ] **Step 3:** `limitswap set work --pct 100` and `limitswap set personal --pct 100`. On the next tool call, the Pi session gets the PAUSE notice with `pi --session`. `limitswap naps` lists it. Then run `limitswap set work --clear` and `limitswap set personal --clear`.
