# limitswap

limitswap moves new Claude Code work to another of your accounts before the current account hits its usage limit. If no account has room, it tells the agent to stop at a safe point and names the reset time.

It is for people with more than one Claude subscription, for example a work account and a personal account. Each account is logged in under its own configuration folder (`CLAUDE_CONFIG_DIR`).

## What it does

limitswap has three layers. Each layer talks to the next through a file or a command, so you can use one layer without the others.

| Layer | What it does | Interface |
|---|---|---|
| Reader | Reads each account's usage from the endpoint that Claude Code's `/usage` uses. One call per account at most every 2 minutes, shared by all readers. | `limitswap status` |
| Policy | Decides `stay`, `switch` (to another account) or `nap` (no account has room). | `limitswap pick` |
| Adapters | Act on the decision in one agent tool. | Claude Code hooks, `--print-dir` for wrappers |

A hook is a command that Claude Code runs at fixed points, for example before a tool call. limitswap uses hooks to read the decision and tell the agent what to do.

The adapters in this repository:

- Claude Code under T3 Code. T3 Code is a desktop app that runs coding agents in threads. Each Claude account in T3 is a separate provider (one login that T3 can start work on). When the current account is full, the hook blocks new subagents on it. It tells the agent to start the same work with T3's `delegate_task` tool on the provider of an account with room. A `delegate_task` call aimed at a full account gets the same redirect.
- Plain Claude Code. A session cannot reach another account from inside it, so the hook only warns.
- Any agent tool that starts `claude` as a command. `examples/claude-wrapper.sh` starts each new conversation on the account that `limitswap pick` names.
- Pi with the `claude-sdk` provider, as set up by `pi-harness`. New subagents start on an account with room. If no account has room, the session pauses. See [Pi](#pi).

In this example, the work account is close to its 5-hour limit. `limitswap status` shows:

```text
work         hot      5h   91%  week   40%  failover→personal  read 1m ago  session limit
personal     cool     5h   32%  week   18%  failover→work  read 1m ago
```

In this state, new subagents and new conversations start on `personal`. The session that is already running stays on `work`.

## Install

limitswap is a single binary named `limitswap`, with no runtime dependencies. It has its own TLS, so it does not depend on the system's OpenSSL. Release builds exist for macOS (Apple silicon and Intel) and Linux (x86-64 and ARM64). Windows is not supported.

Choose one way to install it:

| Method | Command | Notes |
|---|---|---|
| Homebrew | `brew install voiji/tap/limitswap` | Updates with `brew upgrade`. |
| npm | `npm install -g limitswap` | Downloads the binary for your platform. Needs Node 14.18 or later. |
| Shell script | `curl --proto '=https' --tlsv1.2 -LsSf https://github.com/voiji/limitswap/releases/latest/download/limitswap-installer.sh \| sh` | Installs to `$XDG_BIN_HOME` or `~/.local/bin`. |
| Cargo | `cargo install --git https://github.com/voiji/limitswap --root ~/.local` | Builds on your machine. Needs Rust 1.89 or later. |
| From source | `git clone https://github.com/voiji/limitswap && cd limitswap && cargo build --release` | Then copy `target/release/limitswap` to a folder on your `PATH`. |

You can try commands with `npx limitswap status` before you install. Do not install the hooks from npx: npx runs a temporary copy, and the hooks need a binary that stays. `limitswap install-hooks` refuses a temporary copy and tells you what to do.

Then set it up:

```sh
limitswap init                     # shows the accounts it found
limitswap init --write --failover  # saves them and lets each account hand work to the others
limitswap status                   # reads real usage for every account
limitswap install-hooks            # adds the hooks to every configured account's settings.json
```

`limitswap init` looks for `~/.claude` and `~/.claude-*` configuration folders that hold a login. If two configuration folders hold the same login, it keeps one. Under T3 Code, it keeps the folder that a T3 provider uses.

`install-hooks` writes a backup of each `settings.json` before it changes it. To remove the hooks, run `limitswap install-hooks --uninstall`.

## How it decides

A reading is the usage that limitswap last got from the endpoint for one account, with the time it got it.

If the 5-hour use of an account is at least `threshold_pct` (default 85), the account is hot. If its weekly use is at least `weekly_threshold_pct` (default 95), it is also hot.

An old reading can be out of date, so limitswap trusts it less:

- A reading older than 10 minutes makes the account hot 10 points earlier. With the defaults, the account is hot at 75% instead of 85%.
- A reading older than one hour that was hot stays hot until its usage window resets. The endpoint often stops answering near the limit, so an old hot reading is likely still true.
- A reading older than one hour that was not hot counts as unknown. Usage only goes up between resets, so an old low number proves nothing.

When the current account is hot, `pick` chooses among the accounts in its `failover` list. It prefers the account with the lowest known use, then an account with no reading. It never picks a hot account, or a configuration folder that holds the same login as the current one.

Failover is off until you turn it on. `limitswap init --write --failover` allows every direction. To allow one direction only, edit the configuration:

```json
{ "failover": { "work": ["personal"] } }
```

Before you allow work to fail over to a personal account, make sure that your employer permits work code on that account.

## Naps

If the current account is hot and no failover account has room, a nap starts. If another account has room, the session keeps working and sends new work there.

In a nap, the hook gives the agent a pause protocol once:

1. Finish or safely stop the current step.
2. Write a checkpoint file with the work done, the current state and the next steps.
3. Schedule a resume.
4. Tell the user the resume time and end the turn.

The first notice looks like this. Step 3 holds the exact tool call for scheduling, shortened here:

```text
[limitswap] PAUSE: work is hot (5h 91%, session limit) and every failover account is hot too. No account can take the work, so pause until 2026-12-07 13:18 CET.
1. Finish or safely stop the current step. Do not start new work.
2. Write a checkpoint to ~/.cache/limitswap/checkpoints/<session>.md: the work done, the current state, and the exact next steps, so that the work can continue cold.
3. Schedule the resume with the T3 schedule_task tool (...)
4. Tell the user that you are pausing until 2026-12-07 13:18 CET, then end your turn.
```

The resume time is the earliest time that any of these accounts gets room again, plus 3 minutes. limitswap looks at the current account and at each hot failover account. For example, `work` resets at 13:15 and `personal` resets at 14:40. The resume time is then 13:18. If no reset time is known, the resume time is one hour after the nap starts.

Under T3 Code, the agent schedules the resume with T3's `schedule_task`. That task runs in the same thread even after the session ends. In plain Claude Code, the agent uses `CronCreate`. If the session ends, that wake-up stops too. `limitswap naps` lists every paused session with its checkpoint and a `claude --resume` command.

After the first notice, the agent gets short reminders only. When the account has room again, limitswap deletes the nap record.

A subagent that is still running gets a different notice on each tool call. The notice tells it to stop and report to its parent agent. The subagent does not write the checkpoint or schedule the resume. The parent gets the full notice on its next tool call, because only the parent knows the whole task.

During a pause, limitswap blocks new subagents (`Agent`, `Task`) and new `delegate_task` calls to the full account. The block reason carries the pause notice.

## Pi

Pi can use Claude accounts through the `claude-sdk` provider (package `pi-claude-subscription`). In `pi-harness`, that provider starts `claude` through a shim, `bin/claude-for-pi`. The shim chooses one account folder for each new conversation.

The shim runs `limitswap pick --config-dir <folder> --print-dir --record-pid $PPID`. limitswap prints the folder to use and records it for the Pi process (`$PPID` of the shim). The record is in `~/.cache/limitswap/pi/<pid>`.

The hooks run through the hook bridge of `pi-harness` (`extensions/cc-hooks.ts`). These are the rows in `policy/cc-hooks.tsv`:

```text
env	LIMITSWAP_BIN	all	$(command -v limitswap)
PreToolUse	spawn	all	"$LIMITSWAP_BIN" hook pretool --harness pi --pi-pid $PPID
PostToolUse	.*	all	"$LIMITSWAP_BIN" hook post --harness pi --pi-pid $PPID
```

For a fixed account (a `claude-acct/<account>/<model>` model of `pi-harness`), the shim adds `--keep`. limitswap then records and prints the folder of that account. This is also true for a hot account.

The bridge runs each hook from the Pi process, so `$PPID` in the row is the same Pi process ID. The hook reads the record to learn the account of the session. If there is no record, the hook does nothing.

What the agent gets in Pi:

- The account is hot and another account has room: a pi-actors `spawn` gets a note that the child will run on the other account. The shim moves the child, so limitswap does not block the call.
- The child model is `claude-acct/<account>/<model>`, and that account is hot while another account has room: `spawn` is blocked. A model of this form fixes the account, so the shim does not move the child. The block reason names the model to use, for example `claude-acct/personal/claude-opus-5-5`.
- No account has room (a nap): `spawn` is blocked, and the agent gets the pause notice. Pi cannot schedule a resume, so the notice tells the agent to give you the resume time and a `pi --session <id>` command. `limitswap naps` shows the same command.

## Configuration

The file is `~/.config/limitswap/config.json` (or `$LIMITSWAP_CONFIG`).

| Key | Default | Meaning |
|---|---|---|
| `accounts` | from `limitswap init` | name to its configuration folder, `{"config_dir": ...}` |
| `failover` | `{}` | name to the list of names that can receive its work |
| `t3_providers` | read from T3 | name to T3 `providerInstanceId`. limitswap reads it from the T3 configuration file. Set it to override that file. |
| `threshold_pct` | 85 | 5-hour use that makes an account hot |
| `weekly_threshold_pct` | 95 | weekly use that makes an account hot |
| `poll_interval_s` | 120 | minimum seconds between endpoint calls per account |

Readings are stored in `~/.cache/limitswap/usage/` (or `$LIMITSWAP_STATE_DIR`).

## Commands

```sh
limitswap status [--json] [--refresh]        # every account: state, 5h %, weekly %
limitswap pick --account work                # JSON decision
limitswap pick --config-dir ~/.claude-work --print-dir   # the folder to use, for wrappers
limitswap set work --pct 100 --minutes 30    # treat an account as full (testing, or by hand)
limitswap set work --clear
limitswap naps [--json] [--clear-due]        # paused sessions; --clear-due deletes old records
```

`limitswap set` changes the reading for the whole account. Every session on that account follows it, including sessions in other projects.

## Limits

- The usage endpoint is not documented by Anthropic. It can change without notice. If it fails, limitswap keeps the last reading and then treats the account as unknown.
- limitswap reads access tokens and never refreshes them. A refresh rotates a token that a running Claude Code session owns. An account that sat idle until its token expired shows as unknown until you use it again.
- A running session keeps its account. Only new subagents, delegated tasks and new conversations move.
- On macOS, tokens are read from the login keychain. On other systems they come from `<config_dir>/.credentials.json`.
- One of the hooks (`PostToolUse`) runs after every tool call that the agent makes. Each run takes about 10 ms on macOS. About 8 ms of that is the cost of starting any process.
- If the hook fails for any reason, it lets the call through and writes the error to `~/.cache/limitswap/hook.log`.

## Develop

```sh
cargo test                         # unit tests, each in its own temporary home
cargo build --release              # target/release/limitswap
tests/parity.sh                    # compare with the Python version from git history
```

To publish a release, read [RELEASING.md](RELEASING.md).

### History

Before version 0.3, the tool was called claude-baton and the command was `baton`. Version 0.1 was written in Python. It is in the git history at the tag `v0.1-python`. The Rust version keeps its commands, file formats and hook output.

If you used claude-baton, install limitswap and run `limitswap install-hooks` once. It removes the old `baton` hooks. If the new folders do not exist yet, limitswap moves `~/.config/claude-baton` and `~/.cache/claude-baton` to the new folder names on its first run. The environment variables now start with `LIMITSWAP_` instead of `BATON_`.

## Credits

The usage endpoint request and the parsing of its response come from [claude-powernap](https://github.com/asiagenawi/claude-powernap) by asiagenawi, under the MIT license. The full notice is in `THIRD-PARTY-NOTICES`.
