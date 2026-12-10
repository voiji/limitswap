# Account in the model name for Pi

Date: 2026-12-10. Status: approved in chat, waiting for review of this file.

## Goal

A Pi session, a pi-actors child, and a T3 Code delegation each choose the Claude account through the model name, in the form `claude-acct/<account>/<model>`. Example: `claude-acct/work/claude-opus-5-5`.

The work is in `pi-harness`, with a small part in limitswap. It builds on the Pi adapter design (`2026-12-10-pi-adapter-design.md`).

## Why the model name

These facts come from the code of pi-actors and pi-claude-subscription:

- A per-tree broker process starts every pi-actors child, not the parent. The child command line is the Pi script, the pi-actors flags, `--model`, `--thinking`, and a fixed `childArgs` list. A flag on the root session does not reach the children.
- A background child gets the environment of the broker. That is the root's environment at the start of the broker. A pane child (tmux) gets only `PATH` and `PI_ACTORS_*`.
- `--model` reaches every child, and `spawn` sets it for each child.
- The `claude-sdk` provider builds the `claude` environment from the Pi process environment. One provider cannot have its own environment. It can have its own executable path (`pathToClaudeCodeExecutable`).
- pi-claude-subscription applies its Claude system prompt only to models of the provider `claude-sdk` (`applyClaudePrompt` in `src/prompt.ts`).

## What we reuse

A search of Pi packages found no package that does this on the official route (Claude Code CLI or Agent SDK). Packages with one provider per account, such as `@gang-of-beads/pi-multi-account`, send subscription tokens directly to the API. We do not use them. `pi-claude-tether` supports several accounts on the official route, but it chooses the account per process, not per model.

We reuse:

- `pi-claude-subscription` for the transport. The new extension imports its `ClaudeSdkProvider`, `claudeModels` and `applyClaudePrompt`.
- `pi-t3code-sticky-prefix` for T3 Code delegation. When a Pi agent calls `delegate_task` with a model that has no account, it adds the parent's account. It expects the form `provider/<account>/<model>`.

## Design

### 1. Provider `claude-acct` (`pi-harness`, new `extensions/claude-acct.ts`)

- At load, the extension gets the account names from `lib/accounts.sh` `acct_list`. It runs bash once, so that the account rule stays in one place.
- For each account `A`, it makes a symlink `<agentDir>/claude-acct/bin/claude-for-pi@A` to `bin/claude-for-pi`, and one `ClaudeSdkProvider` with that path as `pathToClaudeCodeExecutable`.
- It registers one provider, `claude-acct`. The models are `claudeModels()` once for each account, with the ID `A/<model id>`.
- `streamSimple` reads the account from the model ID. It calls the provider of that account with a copy of the model whose ID has no account part. An unknown account gives an error that names the known accounts.
- On `before_agent_start`, for a `claude-acct` model, it applies the Claude prompt the same way as for `claude-sdk`. The prompt mode comes from the same configuration (`resolveConfig`).
- On `session_shutdown` and process exit, it shuts down every account provider.
- A unit test imports the three names from the installed package. If an update moves them, the test fails.

### 2. Shim (`bin/claude-for-pi`)

- If the shim is started as `claude-for-pi@A`, the account is fixed to `A`. The shim reads the name from `BASH_SOURCE[0]` before it resolves the symlink.
- If the account is fixed:
  - If the folder has no `.lane-env` pin, or a pin to `A`, the shim uses `A`. The pointer file is not used.
  - If the folder has a pin to another account, the shim stops with exit 78. The message names both accounts.
  - The shim does not let limitswap move the conversation. It runs `limitswap pick --config-dir <dir> --print-dir --record-pid "$PPID" --keep`, so the Pi hooks still know the account.
- If the account is not fixed, the shim works as today.

### 3. Spawn guard (`extensions/spawn-guard.ts`)

- It accepts a model that starts with `claude-acct/<account>/`, as well as `claude-sdk/`. The tier table compares only the model part.

### 4. limitswap

- `pick --keep`: record and print the folder of the given account, whatever the decision is.
- The Pi `spawn` check reads `tool_input.model`:
  - A `claude-sdk/` model or no model: no change. The shim moves the child, so a switch gets a note.
  - A `claude-acct/<A>/<m>` model, where `A` is hot and another account has room: block the call. The reason tells the agent to call `spawn` again with `claude-acct/<target>/<m>`.
  - A nap: block, as today.
- Rule: a limitswap account name is the same as a `pi-harness` account name. Today both are `work` and `personal`.

### 5. T3 Code

- Install `pi-t3code-sticky-prefix` in Pi: `pi install npm:pi-t3code-sticky-prefix`.
- Keep the one T3 instance `pi`. The model chooses the account, so T3 needs no instance per account. The package rewrites a call only if `target.providerInstanceId` is omitted or `pi`.
- To make a new T3 thread start on an account, set `launchArgs` of the instance `pi` to `--model claude-acct/<account>/<model>`. This is the user's choice. This change does not edit the T3 configuration.

## Errors

- If `acct_list` fails or gives no accounts, the extension registers no `claude-acct` provider, prints one line to stderr, and does not stop Pi.
- If the import from `pi-claude-subscription` fails, the extension registers nothing and prints one line naming the missing export.
- If the account is unknown, or a fixed account contradicts a pin, the turn fails with a message. limitswap is not asked.
- limitswap hooks stay fail-open, as in the Pi adapter design.

## Testing

- `pi-harness`:
  - `claude-acct`: registration with the installed package. The model list has each account. `streamSimple` gives the right executable path and the model ID without the account. An unknown account fails.
  - The prompt is applied for `claude-acct` models.
  - The shim: `@A` with no pin, with a pin to `A`, and with a pin to another account (exit 78). `--keep` is passed for a fixed account and not for an unfixed one.
  - The spawn guard accepts `claude-acct/<account>/<model>`, and still refuses a model with no tier.
  - `bash test/smoke.sh --offline` shows no new failures.
- limitswap: for a hot account, `pick --keep` records and prints the given folder. The `spawn` redirect works for a `claude-acct` model, and a `claude-sdk` model keeps the note.
- Live:
  - `pi --model claude-acct/work/<model>` makes the Pi record name `~/.claude-work`.
  - A `spawn` with `claude-acct/personal/<model>` runs on `~/.claude-personal`.
  - A T3 delegation from a `claude-acct/work` thread with an unprefixed model gets the `work` account.

## Out of scope

- Failover inside `claude-acct`. A fixed account never moves. limitswap only redirects `spawn`.
- `delegate_task` checks in limitswap for Pi targets.
- A live refresh of the model catalog for `claude-acct`. It uses the package's model snapshot.
- Upstream support for accounts in `pi-claude-subscription`. That can come later as a pull request.
