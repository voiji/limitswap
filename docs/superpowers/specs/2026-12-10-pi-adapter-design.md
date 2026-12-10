# Pi adapter design

Date: 2026-12-10. Status: approved in chat, waiting for review of this file.

## Goal

limitswap works under T3 Code and plain Claude Code. This change adds Pi as a third agent tool. The target is the Pi setup in the `pi-harness` project.

## What exists now

Pi in `pi-harness` does not use Pi's own Anthropic login. The `claude-sdk` provider (package `pi-claude-subscription`) starts the real `claude` through `bin/claude-for-pi`. The shim sets `CLAUDE_CONFIG_DIR` for one account. So limitswap reads usage for Pi with no change.

The shim already calls `limitswap pick --config-dir "$DIR" --print-dir` for each new conversation, but not for a resume. A pi-actors `spawn` starts a child `pi`, and the first model call of the child starts a new conversation. So subagent failover already happens, but the agent does not know about it.

The extension `extensions/cc-hooks.ts` runs Claude-Code-shaped hook commands on Pi tool events. The table is `policy/cc-hooks.tsv`. The bridge understands `permissionDecision: "deny"` and `additionalContext`. In a pi-actors child, it sets `agent_id` and `agent_type` in the payload, as Claude Code does in a subagent.

Three things are missing:

1. Naps. If no account has room, the session continues on a full account and stops at the limit.
2. Account identity. The Pi process has no `CLAUDE_CONFIG_DIR`, because the shim sets it only for `claude`. A limitswap hook in Pi cannot tell which account the session uses.
3. Wording. The notices name `Agent`, `Task`, `delegate_task`, `schedule_task` and `CronCreate`. Pi has `spawn` and no scheduling tool.

## Process ID link

The `claude-sdk` provider starts the shim directly from the Pi process. So `$PPID` in the shim is the Pi process ID. The bridge runs each hook with `sh -c`, so `$PPID` in the hook command is also the Pi process ID. The design uses this shared ID to connect the shim's account choice to the hooks.

Implementation must make sure that both statements are true before it depends on them. If one is false, stop and revise this design.

## Changes in limitswap

### Record the account per Pi process

`limitswap pick` gets `--record-pid <pid>`. With this flag, `pick` writes the folder it prints to `<state_dir>/pi/<pid>`. When it writes a record, it deletes records whose process is not running.

The record is the folder that `--print-dir` prints. This is also true for the decision `stay`.

### Agent tool flag on hooks

`limitswap hook pretool` and `limitswap hook post` get `--harness <claude|pi>` (default `claude`) and `--pi-pid <pid>`. The table row sets this value. limitswap does not guess it from environment variables. T3 detection does not change.

With `--harness pi`, the current account comes from `<state_dir>/pi/<pid>`. If the record is missing or names a folder that is not configured, the hook prints nothing and exits 0.

### `spawn`

`spawn` is the pi-actors tool. In Pi it takes the place of `Agent` and `Task`.

- Stay: no output.
- Switch: limitswap does not block the call, because the shim moves the child by itself. It adds context that names the account that the child will use.
- Nap: limitswap blocks the call with the pause notice, as it does for `Agent` and `Task`.

### Pause notice for Pi

The Pi notice has three steps:

1. Finish or safely stop the current step. Do not start new work.
2. Write the checkpoint file.
3. Tell the user the resume time and the resume command, then end the turn.

Pi has no scheduler, so the notice has no scheduling step. The user resumes the session by hand.

A pi-actors child gets the subagent notice ("stop and report to your parent"). Child detection uses `agent_id`, as it does now.

### Nap records

A nap record stores its `harness` field. A record without the field is `claude`, so old records still load. For a Pi record, `limitswap naps` prints `pi --session <session_id>` in the session's folder instead of `claude --resume`.

## Changes in `pi-harness`

- `bin/claude-for-pi`: add `--record-pid "$PPID"` to the existing `pick` call.
- `policy/cc-hooks.tsv`: add these rows. If limitswap is not installed, the `env` row drops the other two.

```text
env	LIMITSWAP_BIN	all	$(command -v limitswap)
PreToolUse	spawn	all	"$LIMITSWAP_BIN" hook pretool --harness pi --pi-pid $PPID
PostToolUse	.*	all	"$LIMITSWAP_BIN" hook post --harness pi --pi-pid $PPID
```

## Errors

Every Pi path fails open. A missing record, an unknown folder, a dead process or an unreadable state file gives no output and exit 0. limitswap never blocks a Pi tool call because of its own error.

## Testing

- limitswap, `src/tests.rs`: record write and read, cleanup of records for dead processes, and a missing record. Also `spawn` on stay, switch and nap, the Pi pause wording, the child notice, and an old nap record without the `harness` field.
- `pi-harness`: a unit test in the style of `test/unit/cc-hooks.test.sh`. It makes sure that the new rows parse and that the shim passes `--record-pid`. `bash test/smoke.sh --offline` must pass.
- Live: run `limitswap set work --pct 100`, then start a Pi session on `work`, then run `limitswap set work --clear`.

## Out of scope

- Resume after a failover. When the shim moves a new conversation, a later resume runs on the original account, where the transcript is not. The provider then rebuilds the conversation. The process record makes a fix easy, but it is a separate change.
- Automatic resume after a nap in Pi.
- Pi setups that use Pi's own Anthropic login instead of `claude-sdk`.
