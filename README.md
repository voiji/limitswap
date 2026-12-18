# workshift

You have two Claude subscriptions of your own, say one for client work and one personal. workshift keeps an eye on how busy each account is and starts your next subagents and conversations on the account with more room, so a long task does not stall halfway when one account runs out. If neither account has room, it tells the agent to stop at a safe point and come back when usage resets.

```text
$ workshift status
work         hot      5h   91%  week   40%  failover→personal  read 1m ago  session limit
personal     cool     5h   32%  week   18%  failover→work  read 1m ago
```

Here, new work goes to `personal`. The session that already runs on `work` stays there, because a running session cannot change accounts.

Each account is a Claude Code login in its own folder, such as `~/.claude-work` and `~/.claude-personal` (set with `CLAUDE_CONFIG_DIR`).

## Install

```sh
brew install voiji/tap/workshift
```

Or `npm install -g workshift`, or `cargo install --git https://github.com/voiji/workshift --root ~/.local`. It is one binary with no dependencies, for macOS and Linux.

Then set it up:

```sh
workshift init                     # shows the accounts it found
workshift init --write --failover  # saves them, and lets each account take the others' work
workshift status                   # reads the real usage of every account
workshift install-hooks            # adds the hooks to each account's settings.json
```

`install-hooks` backs up each `settings.json` first. `workshift install-hooks --uninstall` takes the hooks out again.

Use your judgment before you turn on failover. When work moves to another account, the code, the prompts and the files that the agent reads go with it. Your employer, a client contract or a privacy rule can forbid that. The accounts can also have different privacy choices, for example whether Anthropic can use your chats to train its models. Allow only the directions that you are sure about. To allow one direction only, set it in the configuration: `{ "failover": { "work": ["personal"] } }`.

## Where it works

- T3 Code, where each account is a T3 provider. A new subagent on a full account is blocked. The agent is told to start the same work with `delegate_task` on an account that has room.
- Plain Claude Code. A session cannot move to another account from inside, so workshift only warns. The agent writes a checkpoint and tells you to continue in a session on the other account.
- Anything that starts `claude` as a command. `examples/claude-wrapper.sh` starts each new conversation on the account that `workshift pick` names.
- Pi, with a Claude provider and a hook extension that you add yourself. See [Pi](#pi).

## How it decides

workshift reads each account's usage from the same endpoint as Claude Code's `/usage`, at most once every 2 minutes per account. An account is hot at 85% of its 5-hour limit or 95% of its weekly limit.

Old readings count for less. A reading older than 10 minutes makes the account hot 10 points sooner. After an hour, a hot reading stays hot until the limit resets, and a cool one counts as unknown.

When the current account is hot, workshift picks the account with the lowest known usage from its failover list. It never picks a hot account.

## When a running session is on a hot account

A running session cannot change accounts. Without a warning, it works on until its account reaches the limit, and then the turn fails. So when the account becomes hot and another account has room, the session gets one handoff notice after its next tool call:

```text
[workshift] HANDOFF: work is hot (5h 94%, session limit); personal is cool (5h 0%, week 89%). ...
1. Finish or safely stop the current step. Do not start a long new step.
2. Write a checkpoint to ~/.cache/workshift/checkpoints/<session>.md ...
3. Call the T3 delegate_task tool with target.providerInstanceId = "..." ...
4. Tell the user that the work continues on personal in the delegated task, then end your turn.
```

If the task is almost done, the agent finishes it on the hot account. Step 3 depends on the harness:

- T3: the agent continues with `delegate_task` on the other account's provider.
- Pi: the agent calls `spawn` with the checkpoint task, and the child runs on the other account. In a Pi session under T3 (`T3_MCP_URL` or `T3CODE_THREAD_ID` set) it calls `mcp__t3-code__delegate_task` with `target: { model: "claude-acct/<target>/<model>", options: { thinking } }` instead.
- Anything else: the agent tells you to continue in a new session on the other account.

If your harness has its own way to start work on another account, set `handoff_step` in the configuration. It replaces step 3 in every harness. workshift fills in `{account}`, `{target}`, `{provider}`, `{checkpoint}` and `{session}`:

```json
{ "handoff_step": "Run `my-orchestrator start --account {target} --task 'read {checkpoint} and continue'`." }
```

To set it for one harness only, use `handoff_steps`, keyed by harness: `claude-code`, `t3`, `pi`, or the name you pass to `workshift hook ... --harness <name>`. An entry there wins over `handoff_step` for that harness. A harness that runs the Claude Code hooks under its own `--harness` name is otherwise treated like plain Claude Code:

```json
{ "handoff_steps": { "my-orchestrator": "Run `my-orchestrator start --account {target} --task 'read {checkpoint} and continue'`." } }
```

The notice comes once per session. It comes again only after the account cooled down and became hot again. A subagent does not get it, because its parent hands off the task.

## When every account is full

The agent gets one pause notice:

```text
[workshift] PAUSE: work is hot (5h 91%, session limit) and every failover account is hot too. No account can take the work, so pause until 2026-12-07 13:18 CET.
1. Finish or safely stop the current step. Do not start new work.
2. Write a checkpoint to ~/.cache/workshift/checkpoints/<session>.md ...
3. Schedule the resume with the T3 schedule_task tool (...)
4. Tell the user that you are pausing until 2026-12-07 13:18 CET, then end your turn.
```

The resume time is the first reset of any of the accounts, plus 3 minutes. Under T3, the resume is a T3 scheduled task, which comes back to the same thread. In plain Claude Code, it is a `CronCreate` wake-up, which ends with the session.

A running subagent gets a shorter notice: stop and report to the parent. The parent writes the checkpoint, because only it knows the whole task. During the pause, new subagents are blocked.

`workshift naps` lists every paused session, with its checkpoint and the command to resume it.

## Pi

Stock Pi has no Claude provider that asks workshift for an account, and it does not run Claude Code hooks. You add both as Pi extensions. workshift gives them two entry points.

To pick the account, the provider runs this before each request, or before it starts `claude`:

```sh
workshift pick --config-dir <folder> --print-dir --record-pid $PPID
```

workshift prints the folder to use as `CLAUDE_CONFIG_DIR`, and remembers it for that Pi process. To get the spawn checks and the handoff notices, an extension that runs hooks from the Pi process calls these two:

```text
PreToolUse	spawn|mcp__t3-code__delegate_task|mcp__t3_code__delegate_task	all	workshift hook pretool --harness pi --pi-pid $PPID
PostToolUse	.*	all	workshift hook post --harness pi --pi-pid $PPID
```

One working setup is the author's: a `claude-acct` provider that sends each request through [pi-claude-bridge](https://github.com/voiji/pi-claude-bridge) with the chosen `CLAUDE_CONFIG_DIR`, so the account can change between two requests of one conversation, plus a hook-runner extension. Neither ships with workshift or with Pi. The rest of this section describes that setup.

A pi-actors `spawn` on a full account starts the child on another account, with a note to the agent. A model that names its account, such as `claude-acct/work/claude-opus-5-5`, never moves: the wrapper that calls `workshift pick` adds `--keep`, and workshift blocks a spawn on a full account with the model to use instead. A T3 `delegate_task` from Pi is handled the same way, with the model read from `target.model` (a `delegate_task` with no model is left alone; one aimed at a claudeAgent `providerInstanceId` keeps the T3 redirect). `claude-acct/auto/<model>` does not name an account, so it gets the move note like any unpinned model. When every account is full, `spawn` and `delegate_task` are blocked and the agent tells you when to run `pi --session <id>` again.

## Commands

```sh
workshift status [--json] [--refresh]        # every account: state, 5h %, weekly %
workshift pick --account work                # the decision, as JSON
workshift pick --config-dir ~/.claude-work --print-dir   # the folder to use, for wrappers
workshift set work --pct 100 --minutes 30    # treat an account as full, for testing
workshift set work --clear
workshift naps [--json] [--clear-due]        # paused sessions
```

The configuration is `~/.config/workshift/config.json`. Besides `accounts` and `failover`, you can set `threshold_pct` (85), `weekly_threshold_pct` (95), `poll_interval_s` (120), `t3_providers` (read from T3 by default), `handoff_step` and `handoff_steps` (see [When a running session is on a hot account](#when-a-running-session-is-on-a-hot-account)).

## Limits

- Anthropic does not document the usage endpoint, so it can change. If it fails, workshift keeps the last reading for a while, then treats the account as unknown.
- workshift never refreshes a login token. A refresh breaks the Claude Code session that owns the token. An account that sat idle until its token expired shows as unknown until you use it.
- A running session keeps its account. Only new subagents, delegated tasks and new conversations move. The handoff notice asks the agent to move the rest of the task, but the agent decides when.
- One hook runs after every tool call. It takes about 10 ms on macOS.
- If a hook fails, it lets the call through and writes the error to `~/.cache/workshift/hook.log`.

## Develop

```sh
cargo test
cargo build --release
```

To publish a release, read [RELEASING.md](RELEASING.md).

## Upgrading from limitswap

workshift was called limitswap before 0.5. To move over:

1. Install workshift (`brew install voiji/tap/workshift` or `npm install -g workshift`).
2. Run `workshift install-hooks`. It replaces the old `limitswap` hooks in each `settings.json` instead of adding a second set.
3. Uninstall limitswap (`brew uninstall limitswap` or `npm uninstall -g limitswap`).

On its first run, workshift moves `~/.config/limitswap` and `~/.cache/limitswap` to `~/.config/workshift` and `~/.cache/workshift`, and leaves a link at the old cache path so paused sessions still find their checkpoints. The `LIMITSWAP_CONFIG`, `LIMITSWAP_STATE_DIR` and `LIMITSWAP_T3_SETTINGS` variables still work in 0.5.x; rename them to `WORKSHIFT_*`.

Before limitswap it was claude-baton (before 0.3), and 0.1 was in Python (tag `v0.1-python`). Upgrading from claude-baton works the same way: `workshift install-hooks` removes the old `baton` hooks, and the old folders move on the first run.

## Credits

The usage request and its parsing come from [claude-powernap](https://github.com/asiagenawi/claude-powernap) by asiagenawi, under the MIT license. See `THIRD-PARTY-NOTICES`.
