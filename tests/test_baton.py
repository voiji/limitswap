import contextlib
import io
import json
import os
import tempfile
import time
import unittest
from pathlib import Path
from unittest import mock

from baton import accounts, config, hook, install, policy, usage

CFG = dict(config.DEFAULTS)


class Env(unittest.TestCase):
    """A temporary machine: config folders, baton state, T3 settings."""

    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp())
        self.env = mock.patch.dict(os.environ, {
            "BATON_CONFIG": str(self.tmp / "config.json"),
            "BATON_STATE_DIR": str(self.tmp / "state"),
            "BATON_T3_SETTINGS": str(self.tmp / "t3.json"),
        })
        self.env.start()
        for k in ("CLAUDE_CODE_ENTRYPOINT", "T3CODE_THREAD_ID", "CLAUDE_CONFIG_DIR"):
            os.environ.pop(k, None)
        self.cfg = dict(CFG, accounts={}, failover={}, t3_providers={})

    def tearDown(self):
        self.env.stop()

    def account(self, name, uuid=None, provider=None):
        d = self.tmp / f".claude-{name}"
        d.mkdir()
        (d / ".claude.json").write_text(json.dumps({"oauthAccount": {"accountUuid": uuid or f"uuid-{name}"}}))
        self.cfg["accounts"][name] = {"config_dir": str(d)}
        if provider:
            self.cfg["t3_providers"][name] = provider
        return accounts.by_name(self.cfg, name)

    def reading(self, acct, pct, weekly=None, age=0, **extra):
        now = time.time()
        usage.save(acct.uuid(), {"source": "endpoint", "pct": pct, "weekly_pct": weekly,
                                 "fetched_at": now - age, **extra})

    def run_hook(self, kind, event):
        out = io.StringIO()
        with mock.patch.object(config, "load", return_value=self.cfg), \
                mock.patch("sys.stdin", io.StringIO(json.dumps(event))), \
                contextlib.redirect_stdout(out):
            hook.main(kind)
        text = out.getvalue().strip()
        return json.loads(text)["hookSpecificOutput"] if text else None


class AccountsTest(unittest.TestCase):
    def test_keychain_service_uses_sha256_of_the_folder(self):
        a = accounts.Account("p", Path("/Users/someone/.claude-personal"))
        import hashlib
        h = hashlib.sha256(b"/Users/someone/.claude-personal").hexdigest()[:8]
        self.assertEqual(a.keychain_service, f"Claude Code-credentials-{h}")

    def test_default_folder_has_no_suffix(self):
        self.assertEqual(accounts.Account("d", accounts.DEFAULT_DIR).keychain_service,
                         "Claude Code-credentials")


class AssessTest(unittest.TestCase):
    def r(self, **kw):
        return {"source": "endpoint", "fetched_at": time.time(), **kw}

    def test_fresh_readings(self):
        self.assertEqual(policy.assess(self.r(pct=50), CFG).state, "cool")
        self.assertEqual(policy.assess(self.r(pct=85), CFG).state, "hot")
        self.assertEqual(policy.assess(self.r(pct=10, weekly_pct=96), CFG).state, "hot")

    def test_stale_reading_errs_toward_hot(self):
        r = self.r(pct=78)
        r["fetched_at"] -= CFG["fresh_s"] + 60
        self.assertEqual(policy.assess(r, CFG).state, "hot")

    def test_old_hot_reading_stays_hot_until_reset(self):
        r = self.r(pct=99, resets_at="2999-01-01T00:00:00Z")
        r["fetched_at"] -= CFG["stale_s"] + 60
        self.assertEqual(policy.assess(r, CFG).state, "hot")
        r["resets_at"] = "2000-01-01T00:00:00Z"
        self.assertEqual(policy.assess(r, CFG).state, "unknown")

    def test_very_old_cool_reading_is_unknown(self):
        r = self.r(pct=40)
        r["fetched_at"] -= CFG["stale_s"] + 60
        self.assertEqual(policy.assess(r, CFG).state, "unknown")

    def test_reset_window_counts_as_empty(self):
        self.assertEqual(policy.assess(self.r(pct=99, resets_at="2000-01-01T00:00:00Z"), CFG).state, "cool")

    def test_no_reading_is_unknown(self):
        self.assertEqual(policy.assess(None, CFG).state, "unknown")


class PickTest(Env):
    def test_stay_when_cool(self):
        w = self.account("work")
        self.reading(w, 40)
        self.assertEqual(policy.pick(self.cfg, "work").action, "stay")

    def test_switch_to_coolest_allowed_account(self):
        w, p, q = self.account("work"), self.account("personal", provider="pp"), self.account("third")
        self.reading(w, 95), self.reading(p, 30), self.reading(q, 10)
        self.cfg["failover"] = {"work": ["personal"]}  # third is not allowed
        d = policy.pick(self.cfg, "work")
        self.assertEqual((d.action, d.target, d.t3_provider), ("switch", "personal", "pp"))

    def test_nap_without_failover(self):
        w = self.account("work")
        self.reading(w, 95, resets_at="2999-01-01T00:00:00Z")
        d = policy.pick(self.cfg, "work")
        self.assertEqual(d.action, "nap")
        self.assertIn("no failover", d.reason)

    def test_nap_when_every_target_is_hot(self):
        w, p = self.account("work"), self.account("personal")
        self.reading(w, 95), self.reading(p, 90)
        self.cfg["failover"] = {"work": ["personal"]}
        self.assertEqual(policy.pick(self.cfg, "work").action, "nap")

    def test_same_login_in_another_folder_is_never_a_target(self):
        w, alias = self.account("work"), self.account("alias", uuid="uuid-work")
        self.reading(w, 95)
        self.cfg["failover"] = {"work": ["alias"]}
        self.assertEqual(policy.pick(self.cfg, "work").action, "nap")

    def test_manual_reading_wins_over_endpoint(self):
        w, p = self.account("work"), self.account("personal")
        self.reading(p, 10)
        usage.set_manual(w, 100)
        self.cfg["failover"] = {"work": ["personal"]}
        with mock.patch.object(usage, "fetch") as fetch:
            self.assertEqual(policy.pick(self.cfg, "work").action, "switch")
            fetch.assert_not_called()


class ResumeTimeTest(Env):
    def test_wakes_at_the_first_reset_of_any_usable_account(self):
        w, p = self.account("work"), self.account("personal")
        self.reading(w, 97, resets_at="2999-01-01T12:00:00Z")
        self.reading(p, 97, resets_at="2999-01-01T09:00:00Z")
        self.cfg["failover"] = {"work": ["personal"]}
        self.assertEqual(policy.pick(self.cfg, "work").resume_at, "2999-01-01T09:03:00Z")

    def test_unknown_reset_waits_one_hour(self):
        now = 1_000_000_000
        self.assertEqual(policy.resume_time([None], now), "2001-09-09T02:46:40Z")

    def test_manual_reading_resets_when_it_expires(self):
        w = self.account("work")
        usage.set_manual(w, 100, minutes=30)
        d = policy.pick(self.cfg, "work")
        self.assertEqual(d.action, "nap")
        delta = usage.parse_time(d.resume_at).timestamp() - time.time()
        self.assertTrue(32 * 60 <= delta <= 34 * 60, delta)


class HookTest(Env):
    def setUp(self):
        super().setUp()
        self.w = self.account("work", provider="claudeAgent")
        self.p = self.account("personal", provider="claudeAgent_personal")
        self.cfg["failover"] = {"work": ["personal"], "personal": ["work"]}
        os.environ["CLAUDE_CONFIG_DIR"] = str(self.w.config_dir)

    def test_agent_denied_under_t3_when_hot(self):
        os.environ["CLAUDE_CODE_ENTRYPOINT"] = "t3-code"
        self.reading(self.w, 95), self.reading(self.p, 20)
        out = self.run_hook("pretool", {"tool_name": "Agent", "tool_input": {}})
        self.assertEqual(out["permissionDecision"], "deny")
        self.assertIn('"claudeAgent_personal"', out["permissionDecisionReason"])

    def test_unconfigured_folder_with_same_login_maps_to_the_account(self):
        alias = self.tmp / ".claude-alias"
        alias.mkdir()
        (alias / ".claude.json").write_text(json.dumps({"oauthAccount": {"accountUuid": "uuid-work"}}))
        os.environ["CLAUDE_CONFIG_DIR"] = str(alias)
        self.assertEqual(accounts.current(self.cfg).name, "work")

    def test_agent_only_warned_outside_t3(self):
        self.reading(self.w, 95), self.reading(self.p, 20)
        out = self.run_hook("pretool", {"tool_name": "Agent", "tool_input": {}})
        self.assertNotIn("permissionDecision", out)
        self.assertIn("personal", out["additionalContext"])

    def test_agent_allowed_when_cool(self):
        os.environ["CLAUDE_CODE_ENTRYPOINT"] = "t3-code"
        self.reading(self.w, 20)
        self.assertIsNone(self.run_hook("pretool", {"tool_name": "Agent", "tool_input": {}}))

    def test_delegate_to_hot_provider_is_redirected(self):
        self.reading(self.w, 20), self.reading(self.p, 95)
        out = self.run_hook("pretool", {"tool_name": "mcp__t3-code__delegate_task",
                                        "tool_input": {"target": {"providerInstanceId": "claudeAgent_personal"}}})
        self.assertEqual(out["permissionDecision"], "deny")
        self.assertIn('"claudeAgent"', out["permissionDecisionReason"])

    def test_delegate_without_target_inherits_current_account(self):
        self.reading(self.w, 95), self.reading(self.p, 20)
        out = self.run_hook("pretool", {"tool_name": "mcp__t3-code__delegate_task", "tool_input": {"task": "x"}})
        self.assertEqual(out["permissionDecision"], "deny")

    def test_delegate_to_unknown_provider_is_allowed(self):
        self.reading(self.w, 95)
        self.assertIsNone(self.run_hook("pretool", {"tool_name": "mcp__t3-code__delegate_task",
                                                    "tool_input": {"target": {"providerInstanceId": "pi"}}}))

    def test_nap_protocol_once_then_short_reminders(self):
        self.cfg["failover"] = {}
        self.reading(self.w, 97, resets_at="2999-01-01T10:00:00Z")
        ev = {"session_id": "s1", "cwd": "/x"}
        first = self.run_hook("prompt", ev)["additionalContext"]
        self.assertIn("PAUSE", first)
        self.assertIn("CronCreate", first)  # not under T3
        self.assertIn(str(self.tmp / "state" / "checkpoints" / "s1.md"), first)
        self.assertIn("Usage pause until", self.run_hook("prompt", ev)["additionalContext"])
        self.assertIsNone(self.run_hook("post", ev))  # quiet between prompts

    def test_nap_under_t3_uses_schedule_task_at_the_reset_time(self):
        os.environ["CLAUDE_CODE_ENTRYPOINT"] = "t3-code"
        self.cfg["failover"] = {}
        self.reading(self.w, 97, resets_at="2999-01-01T10:00:00Z")
        text = self.run_hook("post", {"session_id": "s2"})["additionalContext"]
        self.assertIn("schedule_task", text)
        self.assertIn('"runAt": "2999-01-01T10:03:00Z"', text)

    def test_no_nap_when_delegation_is_possible(self):
        os.environ["CLAUDE_CODE_ENTRYPOINT"] = "t3-code"
        self.reading(self.w, 97), self.reading(self.p, 10)
        out = self.run_hook("prompt", {"session_id": "s3"})
        self.assertNotIn("PAUSE", out["additionalContext"])
        self.assertIn("delegate_task", out["additionalContext"])
        self.assertIsNone(self.run_hook("post", {"session_id": "s3"}))

    def test_failed_tool_call_gets_the_nap_under_its_own_event_name(self):
        self.cfg["failover"] = {}
        self.reading(self.w, 97, resets_at="2999-01-01T10:00:00Z")
        out = self.run_hook("post", {"session_id": "s5", "hook_event_name": "PostToolUseFailure"})
        self.assertIn("PAUSE", out["additionalContext"])
        with mock.patch.object(config, "load", return_value=self.cfg), \
                mock.patch("sys.stdin", io.StringIO(json.dumps(
                    {"session_id": "s6", "hook_event_name": "PostToolUseFailure"}))), \
                contextlib.redirect_stdout(io.StringIO()) as buf:
            hook.main("post")
        self.assertEqual(json.loads(buf.getvalue())["hookSpecificOutput"]["hookEventName"],
                         "PostToolUseFailure")

    def test_clear_due_removes_only_past_naps(self):
        self.cfg["failover"] = {}
        self.reading(self.w, 97, resets_at="2999-01-01T10:00:00Z")
        self.run_hook("prompt", {"session_id": "future"})
        past = self.tmp / "state" / "naps" / "past.json"
        past.write_text(json.dumps({"session_id": "past", "resume_at": "2000-01-01T00:00:00Z"}))
        from baton import nap
        self.assertEqual(nap.clear_due(), 1)
        self.assertFalse(past.exists())
        self.assertTrue((self.tmp / "state" / "naps" / "future.json").exists())

    def test_nap_record_is_cleared_when_room_returns(self):
        self.cfg["failover"] = {}
        self.reading(self.w, 97, resets_at="2999-01-01T10:00:00Z")
        self.run_hook("prompt", {"session_id": "s4"})
        self.assertTrue((self.tmp / "state" / "naps" / "s4.json").exists())
        self.reading(self.w, 20)
        self.assertIsNone(self.run_hook("post", {"session_id": "s4"}))
        self.assertFalse((self.tmp / "state" / "naps" / "s4.json").exists())

    def test_hook_error_lets_the_call_through(self):
        with mock.patch.object(policy, "pick", side_effect=RuntimeError("boom")):
            self.assertIsNone(self.run_hook("pretool", {"tool_name": "Agent"}))
        self.assertIn("boom", (self.tmp / "state" / "hook.log").read_text())


class InstallTest(unittest.TestCase):
    def test_install_is_idempotent_and_uninstall_keeps_other_hooks(self):
        d = Path(tempfile.mkdtemp())
        other = {"matcher": "Bash", "hooks": [{"type": "command", "command": "mine"}]}
        (d / "settings.json").write_text(json.dumps({"hooks": {"PreToolUse": [other]}, "x": 1}))
        install.apply(d), install.apply(d)
        s = json.loads((d / "settings.json").read_text())
        self.assertEqual(len(s["hooks"]["PreToolUse"]), 2)
        self.assertEqual(len(s["hooks"]["UserPromptSubmit"]), 1)
        install.apply(d, uninstall=True)
        s = json.loads((d / "settings.json").read_text())
        self.assertEqual(s, {"hooks": {"PreToolUse": [other]}, "x": 1})


    def test_install_writes_through_a_symlink(self):
        d = Path(tempfile.mkdtemp())
        shared = d / "shared.json"
        shared.write_text("{}")
        (d / "a").mkdir()
        (d / "a" / "settings.json").symlink_to(shared)
        install.apply(d / "a")
        self.assertTrue((d / "a" / "settings.json").is_symlink())
        self.assertIn("claude-baton", shared.read_text())


if __name__ == "__main__":
    unittest.main()
