# Account in the Model Name: Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A Pi model `claude-acct/<account>/<model>` runs on that Claude account, for a root session, a pi-actors child, and a T3 Code delegation.

**Architecture:** A `pi-harness` extension registers the provider `claude-acct`. It keeps one `ClaudeSdkProvider` (from pi-claude-subscription) per account, and each one starts `claude` through a symlink `claude-for-pi@<account>`. The shim reads the account from its own name, checks it against a lane pin, and asks limitswap only to record it (`pick --keep`). limitswap blocks a `spawn` on a hot `claude-acct` account and names the model to use instead.

**Tech Stack:** TypeScript run by Pi and by Node type stripping, bash 3.2, Rust (limitswap).

**Spec:** `docs/superpowers/specs/2026-12-10-pi-account-models-design.md`

## Global Constraints

- Repositories: `/Users/wporoslo/my-dev/utils/limitswap` (branch `pi-account-models`), and a new worktree `/Users/wporoslo/my-dev/utils/pi-harness-acct` (branch `pi-account-models`) of `pi-harness`. Another session works in the shared checkout of `pi-harness`. Do not change it, and do not use `git stash` there.
- Kit extensions import only Node built-in modules statically. Load pi-claude-subscription with a dynamic `import()` of an absolute path under the agent folder. The factory can be async.
- The agent folder and the account list come from `lib/accounts.sh` (`pi_agent_dir`, `acct_list`), through one bash call. Do not copy the `~/.claude-*` rule into TypeScript.
- Every limitswap Pi path fails open. Every shim refusal exits 78 with one cause line and one fix line.
- `policy/ADMISSION.md` rules apply: the new extension writes the system prompt, so the owner table must name it. A new package follows the trial steps in that file.
- Commit only after the user approves the result, as in the earlier work.

---

### Task 1: limitswap `pick --keep`

**Files:** `src/main.rs` (`Cmd::Pick`), `src/tests.rs`.

- [ ] **Step 1: Test.** Move the `Cmd::Pick` body into a function `pick_cmd(cfg: &Config, ctx: &Ctx, name: &str, keep: bool, record_pid: Option<u32>) -> String`, which returns the printed folder for `--print-dir`. Test:

```rust
#[test]
fn pick_keep_stays_on_a_hot_account() {
    let mut e = pi_env(95.0, 10.0);
    e.ctx.pi = false;
    let w = accounts::by_name(&e.cfg, &e.ctx, "work").unwrap();
    let p = accounts::by_name(&e.cfg, &e.ctx, "personal").unwrap();
    assert_eq!(crate::pick_dir(&e.cfg, &e.ctx, "work", false), p.config_dir);
    assert_eq!(crate::pick_dir(&e.cfg, &e.ctx, "work", true), w.config_dir);
}
```

- [ ] **Step 2: Run.** `cargo test pick_keep` fails: no `pick_dir`.
- [ ] **Step 3: Implement** in `src/main.rs`:

```rust
/// The folder to use: the target on a switch, else the account's own folder.
/// `keep` always returns the account's own folder (a fixed account never moves).
pub fn pick_dir(cfg: &Config, ctx: &Ctx, name: &str, keep: bool) -> PathBuf {
    let d = policy::pick(cfg, ctx, name, true);
    let using = match (&d.action, keep) {
        (Action::Switch, false) => d.target.clone().unwrap_or(name.to_string()),
        _ => name.to_string(),
    };
    accounts::by_name(cfg, ctx, &using).map(|a| a.config_dir).unwrap_or_default()
}
```

Add `#[arg(long)] keep: bool` to `Cmd::Pick` ("Record and print this account's folder; never switch"). In the `Pick` arm, use `pick_dir(..., keep)` for the record and for the printed folder. Do this if `print_dir` is set or `record_pid` is given. `--print-name` and the JSON output do not change.

- [ ] **Step 4: Run.** `cargo test` passes.

### Task 2: limitswap `spawn` redirect for `claude-acct`

**Files:** `src/hook.rs` (`pretool`), `src/tests.rs`.

- [ ] **Step 1: Tests.**

```rust
#[test]
fn pi_spawn_on_a_hot_acct_model_is_redirected() {
    let e = pi_env(95.0, 10.0);
    let o = e.hook("pretool", json!({"session_id": "s1", "tool_name": "spawn",
        "tool_input": {"model": "claude-acct/work/claude-opus-5-5"}})).unwrap();
    assert_eq!(o["permissionDecision"], "deny");
    assert!(o["permissionDecisionReason"].as_str().unwrap().contains("claude-acct/personal/claude-opus-5-5"));
}

#[test]
fn pi_spawn_on_a_cool_acct_model_is_allowed() {
    let e = pi_env(95.0, 10.0);
    assert!(e.hook("pretool", json!({"session_id": "s1", "tool_name": "spawn",
        "tool_input": {"model": "claude-acct/personal/claude-opus-5-5"}})).is_none());
}

#[test]
fn pi_spawn_with_a_claude_sdk_model_keeps_the_note() {
    let e = pi_env(95.0, 10.0);
    let o = e.hook("pretool", json!({"session_id": "s1", "tool_name": "spawn",
        "tool_input": {"model": "claude-sdk/claude-opus-5-5"}})).unwrap();
    assert!(o.get("permissionDecision").is_none());
}
```

- [ ] **Step 2: Run.** The first two fail.
- [ ] **Step 3: Implement.** In the Pi `spawn` branch, before the current logic:

```rust
        // claude-acct/<account>/<model>: the account is fixed, the shim never
        // moves it. Judge that account, not the session's.
        let model = event.pointer("/tool_input/model").and_then(Value::as_str).unwrap_or("");
        if let Some(rest) = model.strip_prefix("claude-acct/") {
            let (acct, m) = rest.split_once('/')?;
            accounts::by_name(cfg, ctx, acct)?;
            let d = policy::pick(cfg, ctx, acct, true);
            return match (d.action, d.target.as_deref()) {
                (Action::Switch, Some(t)) => out("PreToolUse", json!({
                    "permissionDecision": "deny",
                    "permissionDecisionReason": format!(
                        "[limitswap] {}. Call spawn again with the same task and model \
                         \"claude-acct/{t}/{m}\".", d.reason),
                })),
                (Action::Nap, _) => nap_deny(ctx, event, &d),
                _ => None,
            };
        }
```

An unknown account returns `None` (fail open). A model with a `:level` suffix keeps the suffix in `m`.

- [ ] **Step 4: Run.** `cargo test` passes. Update the Pi section of `README.md`: `claude-acct` models, `--keep`, and the redirect.

### Task 3: Fixed account in the shim

**Files:** worktree `lib/resolve.sh` (new function), `bin/claude-for-pi`, `test/unit/resolve.test.sh`, `test/unit/shim.test.sh` (or a new `test/unit/fixed-account.test.sh` registered in `test/smoke.sh`).

- [ ] **Step 1: Tests** (bash, same helpers as `resolve.test.sh`). `resolve_fixed_account <startdir> <name>` prints `name<TAB>fixed<TAB><source>` or a reason line and returns 78:
  - No pin, and `~/.claude-work` exists: `work	fixed	-`, rc 0.
  - Pin `work`, name `work`: rc 0.
  - Pin `personal`, name `work`: `FIXED_PIN_CONFLICT	work	personal	<pin path>`, rc 78.
  - An ambiguous pin: `AMBIGUOUS_PIN	...`, rc 78.
  - A name with no folder: `FIXED_ACCOUNT_MISSING_DIR	<name>	<path>`, rc 78.
  - Shim: a symlink `claude-for-pi@work` to the shim, run with a stub `limitswap`, passes `--keep` and `--config-dir <~/.claude-work>`. A run as plain `claude-for-pi` passes no `--keep`.
  - `resolve_failure_cause` and `resolve_failure_fix` give a line for both new reasons.
- [ ] **Step 2: Run.** They fail.
- [ ] **Step 3: Implement** in `lib/resolve.sh`, next to `resolve_account`:

```bash
resolve_fixed_account() { # <startdir> <name> -> name<TAB>fixed<TAB>pin-or-dash | 78 + reason line
  local start="${1-$PWD}" want="${2-}" pin rc name acctpath
  pin="$(lane_pin_find "$start")"; rc=$?
  if [ "$rc" -eq 2 ]; then printf 'AMBIGUOUS_PIN\t%s\n' "$pin"; return 78; fi
  if [ "$rc" -eq 3 ]; then printf 'UNRESOLVABLE_CWD\t%s\n' "$start"; return 78; fi
  if [ "$rc" -eq 0 ]; then
    name="$(lane_pin_parse "$pin")" || { printf 'LANE_PIN_RACE\t%s\n' "$pin"; return 78; }
    if [ "$name" != "$want" ]; then printf 'FIXED_PIN_CONFLICT\t%s\t%s\t%s\n' "$want" "$name" "$pin"; return 78; fi
  fi
  if ! acct_dir "$want" >/dev/null; then
    acctpath="$(acct_path "$want" 2>/dev/null)" || acctpath="(cannot compute: invalid name or HOME unset)"
    printf 'FIXED_ACCOUNT_MISSING_DIR\t%s\t%s\n' "$want" "$acctpath"; return 78
  fi
  printf '%s\tfixed\t%s\n' "$want" "${pin:--}"
}
```

Add the two reasons to `resolve_failure_cause` and `resolve_failure_fix`. Conflict fix text: "use claude-acct/<pin account>/<model> in this folder, or run from a folder that is not pinned".

In `bin/claude-for-pi`, before resolution (the name of the link, not of the resolved file):

```bash
FIXED=""
case "${BASH_SOURCE[0]##*/}" in claude-for-pi@*) FIXED="${BASH_SOURCE[0]##*/claude-for-pi@}" ;; esac
if [ -n "$FIXED" ]; then RESOLVE=(resolve_fixed_account "$PWD" "$FIXED"); else RESOLVE=(resolve_account "$PWD"); fi
```

Use `"${RESOLVE[@]}"` where the shim now calls `resolve_account "$PWD"`. If `FIXED` is set, add `--keep` in the limitswap block. A fixed account runs `pick` also on a resume, so the record exists. Without `FIXED`, the resume rule does not change.

- [ ] **Step 4: Run.** The new tests and `bash test/unit/shim.test.sh` pass.

### Task 4: Provider `claude-acct`

**Files:** worktree `extensions/claude-acct.ts`, `test/unit/claude-acct.test.sh`, `install.sh` (one `link_symlink` line), `test/smoke.sh`.

**Interfaces:** `export function accountModels(names: string[], base: {id: string, name?: string}[]): {id: string, name?: string}[]`, `export function splitModel(id: string): {account: string, model: string} | undefined`, default export `async function (pi)`.

- [ ] **Step 1: Tests** (`claude-acct.test.sh`, a `.ts` probe run by `node`, as in `cc-hooks.test.sh`):
  - `splitModel("work/claude-opus-5-5")` gives `{account: "work", model: "claude-opus-5-5"}`. `splitModel("claude-opus-5-5")` gives `undefined`.
  - `accountModels(["work","personal"], [{id:"m1"}])` gives the IDs `work/m1` and `personal/m1`.
  - Run the factory with a fake `pi` that records `registerProvider` and `on` calls. Set `PI_HARNESS_ACCT_LIST` to a stub that prints the test agent folder, `work` and `personal`. Use the real installed pi-claude-subscription. Expect one `registerProvider("claude-acct", ...)` call. Its models include `work/<id>` for each `claude-sdk` model. The symlinks `claude-for-pi@work` and `claude-for-pi@personal` exist in the test agent folder.
  - `streamSimple` with model `personal/m1` calls the personal provider with model ID `m1`. The test sets `globalThis.__claudeAcctCreate` (a test seam: a function that makes a provider) to a fake that records its `pathToClaudeCodeExecutable` and the model it gets.
  - An unknown account (`ghost/m1`) gives an error event whose text names `work` and `personal`.
  - `before_agent_start` with model `{provider: "claude-acct"}` sets `customPrompt`. With model `{provider: "openai"}` it does not.
  - With the stub printing nothing, no provider is registered, and stderr has one line.
- [ ] **Step 2: Run.** It fails: no extension.
- [ ] **Step 3: Implement** `extensions/claude-acct.ts`:

```ts
// claude-acct: Claude models on a chosen account, as claude-acct/<account>/<model>.
// One ClaudeSdkProvider (pi-claude-subscription) per account. Each starts claude
// through the symlink claude-for-pi@<account>, which fixes the account in the shim.
// Spec: limitswap docs/superpowers/specs/2026-12-10-pi-account-models-design.md.
import { execFileSync } from "node:child_process";
import { mkdirSync, realpathSync, rmSync, symlinkSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

export const PROVIDER = "claude-acct";

export function splitModel(id: string): { account: string; model: string } | undefined {
	const i = id.indexOf("/");
	return i > 0 && i < id.length - 1 ? { account: id.slice(0, i), model: id.slice(i + 1) } : undefined;
}

export function accountModels<M extends { id: string; name?: string }>(names: string[], base: M[]): M[] {
	return names.flatMap((a) => base.map((m) => ({ ...m, id: `${a}/${m.id}`, name: `${m.name ?? m.id} (${a})` })));
}

/** One bash call: line 1 the agent folder, then one account name per line. */
function kitFacts(kit: string): { agentDir: string; accounts: string[] } {
	const script = process.env.PI_HARNESS_ACCT_LIST
		?? `. "${kit}/lib/accounts.sh"; pi_agent_dir || exit 1; acct_list`;
	const [agentDir, ...accounts] = execFileSync("bash", ["-c", script], { encoding: "utf8", timeout: 5000 })
		.split("\n").map((s) => s.trim()).filter(Boolean);
	return { agentDir, accounts };
}

export default async function (pi: any) {
	const kit = join(dirname(realpathSync(fileURLToPath(import.meta.url))), "..");
	let facts: { agentDir: string; accounts: string[] };
	try {
		facts = kitFacts(kit);
	} catch (e) {
		console.error(`claude-acct: no account list (${(e as Error).message.split("\n")[0]}); provider not registered`);
		return;
	}
	if (!facts.accounts.length) {
		console.error("claude-acct: no ~/.claude-<name> account folders; provider not registered");
		return;
	}
	const pkg = join(facts.agentDir, "npm", "node_modules", "pi-claude-subscription", "src");
	let mod: { provider: any; models: any; prompt: any; config: any };
	try {
		const load = (f: string) => import(pathToFileURL(join(pkg, f)).href);
		mod = { provider: await load("provider.ts"), models: await load("models.ts"), prompt: await load("prompt.ts"), config: await load("config.ts") };
	} catch (e) {
		console.error(`claude-acct: cannot load pi-claude-subscription from ${pkg}: ${(e as Error).message}`);
		return;
	}
	const config = mod.config.resolveConfig({ cwd: process.cwd(), agentDir: facts.agentDir, env: process.env });
	const binDir = join(facts.agentDir, "claude-acct", "bin");
	mkdirSync(binDir, { recursive: true });
	const create = (globalThis as any).__claudeAcctCreate
		?? ((opts: any) => new mod.provider.ClaudeSdkProvider(opts));
	const providers = new Map<string, any>();
	for (const a of facts.accounts) {
		const link = join(binDir, `claude-for-pi@${a}`);
		rmSync(link, { force: true });
		symlinkSync(join(kit, "bin", "claude-for-pi"), link);
		providers.set(a, create({
			pathToClaudeCodeExecutable: link,
			...(config.maxSessions ? { maxSessions: config.maxSessions } : {}),
			...(config.idleMinutes ? { idleMs: config.idleMinutes * 60_000 } : {}),
		}));
	}
	const streamSimple = (model: any, context: any, options: any) => {
		const s = splitModel(model.id);
		const p = s && providers.get(s.account);
		if (!s || !p) {
			const known = [...providers.keys()].join(", ");
			throw new Error(`claude-acct: model "${model.id}" names no known account (known: ${known}); use claude-acct/<account>/<model>`);
		}
		return p.streamSimple({ ...model, id: s.model }, context, options);
	};
	pi.registerProvider(PROVIDER, {
		name: "Claude on a chosen account (Agent SDK)",
		apiKey: "claude-code-login",
		api: mod.provider.API,
		baseUrl: "claude-agent-sdk://local",
		models: accountModels(facts.accounts, mod.models.claudeModels()),
		streamSimple,
	});
	// The Claude preamble, as pi-claude-subscription applies it for claude-sdk.
	pi.on("before_agent_start", (event: any, ctx: any) => {
		if (ctx?.model?.provider !== PROVIDER) return;
		mod.prompt.applyClaudePrompt(event, { provider: "claude-sdk" }, config.promptMode ?? "claude");
	});
	const shutdown = () => { for (const p of providers.values()) p.shutdown(); };
	pi.on("session_shutdown", shutdown);
	process.once("exit", shutdown);
}
```

Compare the error handling of `streamSimple` with `ClaudeSdkProvider.streamSimple`. Pi can expect an error event on the returned stream instead of a throw. In that case, return the same kind of failed stream that the package returns for its own errors. The test for an unknown account decides.

Add to `install.sh`, next to the other extensions:

```bash
link_symlink "$ROOT/extensions/claude-acct.ts" "$AGENT/extensions/pi-harness-claude-acct.ts" "claude-acct provider extension"
```

Register `claude-acct.test.sh` in `test/smoke.sh` with a "Goes red when" comment.

- [ ] **Step 4: Run.** The new test and `bash test/unit/install.test.sh` pass.

### Task 5: Spawn guard and the admission table

**Files:** worktree `extensions/spawn-guard.ts`, `test/unit/spawn-guard.test.sh`, `policy/ADMISSION.md`, `README.md`.

- [ ] **Step 1: Tests:** `checkSpawn({model: "claude-acct/work/claude-opus-5-5", thinking: "high"}, tiers)` is `undefined`. `claude-acct/` alone, and `claude-acct/work/`, are refused. The `claude-sdk/` cases do not change.
- [ ] **Step 2: Run.** They fail.
- [ ] **Step 3: Implement:** `export const PROVIDERS = ["claude-sdk/", "claude-acct/"]`. The model passes if it starts with one of them, and has a model after the prefix (for `claude-acct/`, after `<account>/`). The refusal text names both forms. Keep `PROVIDER` exported if other code imports it.

In `policy/ADMISSION.md`, the "System prompt" row becomes: pi-claude-subscription for `claude-sdk`, and `extensions/claude-acct.ts` for `claude-acct` models, through the package's own `applyClaudePrompt` (the same text). In `README.md`, under Accounts, add `claude-acct/<account>/<model>` and the pin rule.

- [ ] **Step 4: Run.** `bash test/unit/spawn-guard.test.sh` and `bash test/smoke.sh --offline` (in the worktree). Compare failures with the same run on `main` in a separate worktree, not with stash.

### Task 6: Trial of pi-t3code-sticky-prefix

- [ ] **Step 1:** Follow steps 1 to 5 of "Trial steps for a new package" in `policy/ADMISSION.md`, in a scratch project, at the exact version from `npm view pi-t3code-sticky-prefix version`. Record the scan output and the route and cache numbers.
- [ ] **Step 2:** If the scan prints a VIOLATION, stop and report to the user.
- [ ] **Step 3:** Add the pinned entry to `policy/pi-packages.json` in the worktree, with a note in the `_comment` list.
- [ ] **Step 4:** Ask the user before step 6 of the trial (the global install).

### Task 7: Live checks (after the user approves the merge and the install)

- [ ] `pi --model claude-acct/work/<model> -p "say hi" < /dev/null` from a folder with no pin: the Pi record names `~/.claude-work`.
- [ ] The same in a folder pinned to `personal`: exit 78 with `FIXED_PIN_CONFLICT`.
- [ ] A root on `claude-acct/work/...` spawns a child on `claude-acct/personal/...`: the child's record names `~/.claude-personal`.
- [ ] From T3, a `pi` thread on `claude-acct/work/...` calls `delegate_task` with model `claude-acct/<model>` (no account). pi-t3code-sticky-prefix rewrites it to `claude-acct/work/<model>`. The package source (`index.ts`, 39 lines) shows these conditions: the target instance is `pi` or omitted, the parent provider is the same, and the rewritten model exists. It does not need the short model to exist. A delegation that names an account is not changed.
