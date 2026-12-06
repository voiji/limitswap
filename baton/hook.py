"""Claude Code hook adapter.

  baton hook pretool  (PreToolUse on Agent|Task|mcp__t3-code__delegate_task)
  baton hook post     (PostToolUse and PostToolUseFailure on every tool:
                       notices a nap mid-turn; a failed call fires only the second)
  baton hook prompt   (UserPromptSubmit)

Under T3 Code, a hot account cannot start native subagents: the hook denies
the call and names the T3 provider to use with delegate_task instead. When no
account has room, the session gets the nap protocol (see nap.py). Any error
inside the hook lets the call through: a broken baton must never block work.
"""
import json
import sys
import time
import traceback

from . import accounts, config, nap, policy

SUBAGENT_TOOLS = {"Agent", "Task"}


def _out(event, **fields):
    print(json.dumps({"hookSpecificOutput": {"hookEventName": event, **fields}}))


def _nap_or_clear(event, d, hook_event):
    """Nap protocol on a nap decision; forget an old nap on any other decision."""
    sid = event.get("session_id")
    if d.action != "nap":
        nap.clear(sid)
        return False
    if not sid:
        return False
    kind, rec = nap.enter(sid, d, event)
    _out(hook_event, additionalContext=nap.long_text(rec) if kind == nap.LONG else nap.short_text(rec))
    return True


def pretool(event, cfg):
    tool = event.get("tool_name", "")
    if tool in SUBAGENT_TOOLS:
        me = accounts.current(cfg)
        if me is None:
            return
        d = policy.pick(cfg, me.name)
        if d.action == "switch" and accounts.under_t3() and d.t3_provider:
            _out("PreToolUse", permissionDecision="deny", permissionDecisionReason=(
                f"[claude-baton] {d.reason}. Do not start subagents on this account now. "
                f"Start this work on the other account instead: call the T3 delegate_task tool "
                f"with the same task text and target.providerInstanceId = \"{d.t3_provider}\" "
                f"(mode \"wait\" if you need the result in this turn). If delegate_task is not "
                f"available, tell the user."))
        elif d.action == "switch":
            _out("PreToolUse", additionalContext=(
                f"[claude-baton] {d.reason}. This session cannot move to {d.target} by itself; "
                f"tell the user that new work should start in a {d.target} session."))
        else:
            _nap_or_clear(event, d, "PreToolUse")
        return
    if tool.endswith("__delegate_task"):
        target = ((event.get("tool_input") or {}).get("target") or {})
        providers = accounts.t3_providers(cfg)
        me = accounts.current(cfg)
        inst = target.get("providerInstanceId") or (providers.get(me.name) if me else None)
        name = next((n for n, p in providers.items() if p == inst), None)
        if name is None:
            return  # not a Claude account baton knows (for example pi): allow
        d = policy.pick(cfg, name)
        if d.action == "switch" and d.t3_provider and d.t3_provider != inst:
            _out("PreToolUse", permissionDecision="deny", permissionDecisionReason=(
                f"[claude-baton] {d.reason}. Retry delegate_task with "
                f"target.providerInstanceId = \"{d.t3_provider}\" and the same task. Use a model "
                f"that provider lists in orchestrator_capabilities."))
        elif d.action == "nap":
            _nap_or_clear(event, d, "PreToolUse")


def post(event, cfg):
    """After any tool: only the nap protocol. Switching happens at spawn time."""
    me = accounts.current(cfg)
    if me is None:
        return
    d = policy.pick(cfg, me.name)
    if d.action == "nap":
        rec = nap.load(event.get("session_id") or "")
        # The long notice once; then stay quiet on every tool call until the
        # next prompt, so the agent can write the checkpoint and schedule.
        if rec and nap._ts(rec.get("resume_at")) > time.time():
            return
        _nap_or_clear(event, d, event.get("hook_event_name") or "PostToolUse")
    else:
        nap.clear(event.get("session_id"))


def prompt(event, cfg):
    me = accounts.current(cfg)
    if me is None:
        return
    d = policy.pick(cfg, me.name)
    if _nap_or_clear(event, d, "UserPromptSubmit"):
        return
    if d.action == "switch" and accounts.under_t3() and d.t3_provider:
        _out("UserPromptSubmit", additionalContext=(
            f"[claude-baton] {d.reason}. Start new subagent work on {d.target} with the T3 "
            f"delegate_task tool, target.providerInstanceId = \"{d.t3_provider}\". Native "
            f"subagents on this account are blocked until it cools down."))


def main(kind):
    try:
        event = json.loads(sys.stdin.read() or "{}")
        cfg = config.load()
        {"pretool": pretool, "post": post, "prompt": prompt}[kind](event, cfg)
    except Exception:
        try:
            log = config.state_dir() / "hook.log"
            log.parent.mkdir(parents=True, exist_ok=True)
            with open(log, "a") as f:
                f.write(f"{time.strftime('%Y-%m-%dT%H:%M:%S')} {kind}\n{traceback.format_exc()}\n")
        except OSError:
            pass
    return 0
