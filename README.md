# claude-baton

claude-baton moves new Claude Code work to another of your accounts before the current account hits its usage limit. If no account has room, it tells the agent to stop at a safe point and names the reset time.

It is for people with more than one Claude subscription, for example a work account and a personal account. Each account is logged in under its own configuration folder (`CLAUDE_CONFIG_DIR`).

## What it does

claude-baton has three layers. Each layer talks to the next through a file or a command, so you can use one layer without the others.

| Layer | What it does | Interface |
|---|---|---|
| Reader | Reads each account's usage from the endpoint that Claude Code's `/usage` uses. One call per account at most every 2 minutes, shared by all readers. | `baton status` |
| Policy | Decides `stay`, `switch` (to another account) or `nap` (no account has room). | `baton pick` |
| Adapters | Act on the decision in one agent tool. | Claude Code hooks, `--print-dir` for wrappers |

The adapters in this repository:

- Claude Code under T3 Code: a hook blocks native subagents on a full account and tells the agent to start the work with T3's `delegate_task` on the other account's provider. A `delegate_task` aimed at a full account gets the same redirect.
- Plain Claude Code: no other account is reachable from inside a session, so the hook only warns.
- Any agent tool that starts `claude` as a command: `examples/claude-wrapper.sh` starts each new conversation on the account that `baton pick` names.

## Install

claude-baton is a single binary with no runtime dependencies. It has its own TLS, so it does not depend on the system's OpenSSL. To build it, you need Rust 1.89 or later.

```sh
cargo install --git https://github.com/<owner>/claude-baton --root ~/.local   # puts baton in ~/.local/bin
baton init                     # shows the accounts it found
baton init --write --failover  # saves them and lets each account hand work to the others
baton status                   # reads real usage for every account
baton install-hooks            # adds the hooks to every configured account's settings.json
```

`baton init` looks for `~/.claude` and `~/.claude-*` configuration folders that hold a login. If two configuration folders hold the same login, it keeps one. Under T3 Code, it keeps the folder that a T3 provider uses.

`install-hooks` writes a backup of each `settings.json` before it changes it. To remove the hooks, run `baton install-hooks --uninstall`.

## How it decides

If the 5-hour use of an account is at least `threshold_pct` (default 85), the account is hot. If its weekly use is at least `weekly_threshold_pct` (default 95), it is also hot.

A reading older than 10 minutes counts as hot from 10 points below the threshold. A reading older than one hour counts as unknown. A reading is never trusted to say "less used" just because it is old.

When the current account is hot, `pick` chooses among the accounts in its `failover` list. It prefers the account with the lowest known use, then an account with no reading. It never picks a hot account, or a configuration folder that holds the same login as the current one.

Failover is off until you turn it on. `baton init --write --failover` allows every direction. To allow one direction only, edit the configuration:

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

The resume time is the first reset of the current account or of a hot failover account, plus 3 minutes. If no reset time is known, the resume time is one hour after the nap starts.

Under T3 Code, the agent schedules the resume with T3's `schedule_task`. That task runs in the same thread even after the session ends. In plain Claude Code, the agent uses `CronCreate`. If the session ends, that wake-up stops too. `baton naps` lists every paused session with its checkpoint and a `claude --resume` command.

After the first notice, the agent gets short reminders only. When the account has room again, baton deletes the nap record.

## Configuration

The file is `~/.config/claude-baton/config.json` (or `$BATON_CONFIG`).

| Key | Default | Meaning |
|---|---|---|
| `accounts` | from `baton init` | name to its configuration folder, `{"config_dir": ...}` |
| `failover` | `{}` | name to the list of names that can receive its work |
| `t3_providers` | read from T3 | name to T3 `providerInstanceId`. baton reads it from the T3 configuration file. Set it to override that file. |
| `threshold_pct` | 85 | 5-hour use that makes an account hot |
| `weekly_threshold_pct` | 95 | weekly use that makes an account hot |
| `poll_interval_s` | 120 | minimum seconds between endpoint calls per account |

Readings are stored in `~/.cache/claude-baton/usage/` (or `$BATON_STATE_DIR`).

## Commands

```sh
baton status [--json] [--refresh]        # every account: state, 5h %, weekly %
baton pick --account work                # JSON decision
baton pick --config-dir ~/.claude-work --print-dir   # the folder to use, for wrappers
baton set work --pct 100 --minutes 30    # treat an account as full (testing, or by hand)
baton set work --clear
baton naps [--json] [--clear-due]        # paused sessions; --clear-due deletes old records
```

`baton set` changes the reading for the whole account. Every session on that account follows it, including sessions in other projects.

## Limits

- The usage endpoint is not documented by Anthropic. It can change without notice. If it fails, claude-baton keeps the last reading and then treats the account as unknown.
- claude-baton reads access tokens and never refreshes them. A refresh rotates a token that a running Claude Code session owns. An account that sat idle until its token expired shows as unknown until you use it again.
- A running session keeps its account. Only new subagents, delegated tasks and new conversations move.
- On macOS, tokens are read from the login keychain. On other systems they come from `<config_dir>/.credentials.json`.
- The PostToolUse hook runs after every tool call. Each run takes about 10 ms on macOS. About 8 ms of that is the cost of starting any process.
- If the hook fails for any reason, it lets the call through and writes the error to `~/.cache/claude-baton/hook.log`.

## Develop

```sh
cargo test                         # unit tests, each in its own temporary home
cargo build --release              # target/release/baton
```

Version 0.1 was written in Python. It is in the git history at commit `7fb8b48`. The Rust version keeps its commands, files and hook output, so the two can share one state folder.
