//! Port of the Python test suite. Each test builds its own `Ctx` around a
//! temporary home and a fixed clock, so tests run in parallel safely.

use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::accounts::{self, Account};
use crate::config::{AccountCfg, Config};
use crate::ctx::Ctx;
use crate::harness::Harness;
use crate::hook;
use crate::install;
use crate::nap;
use crate::policy::{self, Action, State};
use crate::usage::{self, Reading};

const NOW: f64 = 1_800_000_000.0; // 2027-01-15, a fixed clock
static N: AtomicUsize = AtomicUsize::new(0);

fn tmpdir() -> PathBuf {
    let d = std::env::temp_dir().join(format!(
        "workshift-test-{}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::SeqCst)
    ));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    std::fs::canonicalize(&d).unwrap()
}

struct Env {
    tmp: PathBuf,
    ctx: Ctx,
    cfg: Config,
}

impl Env {
    fn new() -> Env {
        let tmp = tmpdir();
        let ctx = Ctx {
            home: tmp.join("home"),
            config_path: tmp.join("config.json"),
            state_dir: tmp.join("state"),
            t3_settings: tmp.join("t3.json"),
            claude_config_dir: None,
            harness: Harness::ClaudeCode,
            now: NOW,
            network: false,
        };
        std::fs::create_dir_all(&ctx.home).unwrap();
        Env { tmp, ctx, cfg: Config::default() }
    }

    fn account(&mut self, name: &str, uuid: Option<&str>, provider: Option<&str>) -> Account {
        let d = self.ctx.home.join(format!(".claude-{name}"));
        std::fs::create_dir_all(&d).unwrap();
        let uuid = uuid.map(String::from).unwrap_or(format!("uuid-{name}"));
        std::fs::write(d.join(".claude.json"), json!({"oauthAccount": {"accountUuid": uuid}}).to_string()).unwrap();
        self.cfg.accounts.insert(name.into(), AccountCfg { config_dir: d.to_string_lossy().into() });
        if let Some(p) = provider {
            self.cfg.t3_providers.insert(name.into(), p.into());
        }
        accounts::by_name(&self.cfg, &self.ctx, name).unwrap()
    }

    fn reading(&self, a: &Account, pct: f64, resets_at: Option<&str>, age: f64) {
        let r = Reading {
            source: Some("endpoint".into()),
            pct: Some(pct),
            resets_at: resets_at.map(String::from),
            fetched_at: Some(NOW - age),
            ..Default::default()
        };
        usage::save(&self.ctx, &a.usage_key(&self.ctx), &r).unwrap();
    }

    fn failover(&mut self, pairs: &[(&str, &[&str])]) {
        self.cfg.failover = pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.iter().map(|s| s.to_string()).collect()))
            .collect();
    }

    fn hook(&self, kind: &str, event: Value) -> Option<Value> {
        hook::handle(kind, &event, &self.cfg, &self.ctx)
    }
}

fn fresh(pct: f64) -> Reading {
    Reading { source: Some("endpoint".into()), pct: Some(pct), fetched_at: Some(NOW), ..Default::default() }
}

// ------------------------------------------------------------------ accounts

#[test]
fn keychain_service_uses_sha256_of_the_folder() {
    let e = Env::new();
    let a = Account { name: "p".into(), config_dir: "/Users/someone/.claude-personal".into() };
    use sha2::{Digest, Sha256};
    let h: String = Sha256::digest(b"/Users/someone/.claude-personal").iter().take(4).map(|b| format!("{b:02x}")).collect();
    assert_eq!(a.keychain_service(&e.ctx), format!("Claude Code-credentials-{h}"));
}

#[test]
fn keychain_hash_matches_a_known_value() {
    // Computed by Claude Code for /Users/wporoslo/.claude-personal.
    let e = Env::new();
    let a = Account { name: "p".into(), config_dir: "/Users/wporoslo/.claude-personal".into() };
    assert_eq!(a.keychain_service(&e.ctx), "Claude Code-credentials-617472fa");
}

#[test]
fn default_folder_has_no_suffix() {
    let e = Env::new();
    std::fs::create_dir_all(e.ctx.home.join(".claude")).unwrap();
    let a = Account { name: "d".into(), config_dir: accounts::default_dir(&e.ctx) };
    assert_eq!(a.keychain_service(&e.ctx), "Claude Code-credentials");
}

// ------------------------------------------------------------------ assess

#[test]
fn fresh_readings() {
    let cfg = Config::default();
    assert_eq!(policy::assess(Some(&fresh(50.0)), &cfg, NOW).state, State::Cool);
    assert_eq!(policy::assess(Some(&fresh(85.0)), &cfg, NOW).state, State::Hot);
    let wk = Reading { weekly_pct: Some(96.0), ..fresh(10.0) };
    assert_eq!(policy::assess(Some(&wk), &cfg, NOW).state, State::Hot);
}

#[test]
fn stale_reading_errs_toward_hot() {
    let cfg = Config::default();
    let r = Reading { fetched_at: Some(NOW - cfg.fresh_s - 60.0), ..fresh(78.0) };
    assert_eq!(policy::assess(Some(&r), &cfg, NOW).state, State::Hot);
}

#[test]
fn old_hot_reading_stays_hot_until_reset() {
    let cfg = Config::default();
    let mut r = Reading {
        fetched_at: Some(NOW - cfg.stale_s - 60.0),
        resets_at: Some("2999-01-01T00:00:00Z".into()),
        ..fresh(99.0)
    };
    assert_eq!(policy::assess(Some(&r), &cfg, NOW).state, State::Hot);
    r.resets_at = Some("2000-01-01T00:00:00Z".into());
    assert_eq!(policy::assess(Some(&r), &cfg, NOW).state, State::Unknown);
}

#[test]
fn very_old_cool_reading_is_unknown() {
    let cfg = Config::default();
    let r = Reading { fetched_at: Some(NOW - cfg.stale_s - 60.0), ..fresh(40.0) };
    assert_eq!(policy::assess(Some(&r), &cfg, NOW).state, State::Unknown);
}

#[test]
fn reset_window_counts_as_empty() {
    let r = Reading { resets_at: Some("2000-01-01T00:00:00Z".into()), ..fresh(99.0) };
    assert_eq!(policy::assess(Some(&r), &Config::default(), NOW).state, State::Cool);
}

#[test]
fn python_style_timestamps_parse() {
    let r = Reading { resets_at: Some("2999-12-06T16:20:00.041404+00:00".into()), ..fresh(99.0) };
    let a = policy::assess(Some(&r), &Config::default(), NOW);
    assert_eq!(a.state, State::Hot);
    assert!(usage::parse_time(a.resets_at.as_deref()).is_some());
}

#[test]
fn no_reading_is_unknown() {
    assert_eq!(policy::assess(None, &Config::default(), NOW).state, State::Unknown);
}

// ------------------------------------------------------------------ pick

#[test]
fn stay_when_cool() {
    let mut e = Env::new();
    let w = e.account("work", None, None);
    e.reading(&w, 40.0, None, 0.0);
    assert_eq!(policy::pick(&e.cfg, &e.ctx, "work", true).action, Action::Stay);
}

#[test]
fn switch_to_coolest_allowed_account() {
    let mut e = Env::new();
    let w = e.account("work", None, None);
    let p = e.account("personal", None, Some("pp"));
    let q = e.account("third", None, None);
    e.reading(&w, 95.0, None, 0.0);
    e.reading(&p, 30.0, None, 0.0);
    e.reading(&q, 10.0, None, 0.0);
    e.failover(&[("work", &["personal"])]); // third is not allowed
    let d = policy::pick(&e.cfg, &e.ctx, "work", true);
    assert_eq!((d.action, d.target.as_deref(), d.t3_provider.as_deref()), (Action::Switch, Some("personal"), Some("pp")));
}

#[test]
fn nap_without_failover() {
    let mut e = Env::new();
    let w = e.account("work", None, None);
    e.reading(&w, 95.0, Some("2999-01-01T00:00:00Z"), 0.0);
    let d = policy::pick(&e.cfg, &e.ctx, "work", true);
    assert_eq!(d.action, Action::Nap);
    assert!(d.reason.contains("no failover"));
}

#[test]
fn nap_when_every_target_is_hot() {
    let mut e = Env::new();
    let w = e.account("work", None, None);
    let p = e.account("personal", None, None);
    e.reading(&w, 95.0, None, 0.0);
    e.reading(&p, 90.0, None, 0.0);
    e.failover(&[("work", &["personal"])]);
    assert_eq!(policy::pick(&e.cfg, &e.ctx, "work", true).action, Action::Nap);
}

#[test]
fn same_login_in_another_folder_is_never_a_target() {
    let mut e = Env::new();
    let w = e.account("work", None, None);
    e.account("alias", Some("uuid-work"), None);
    e.reading(&w, 95.0, None, 0.0);
    e.failover(&[("work", &["alias"])]);
    assert_eq!(policy::pick(&e.cfg, &e.ctx, "work", true).action, Action::Nap);
}

#[test]
fn manual_reading_wins_over_endpoint() {
    let mut e = Env::new();
    let w = e.account("work", None, None);
    let p = e.account("personal", None, None);
    e.reading(&p, 10.0, None, 0.0);
    usage::set_manual(&w, &e.ctx, 100.0, None, 30.0).unwrap();
    e.failover(&[("work", &["personal"])]);
    // network is off in tests, so a pass here also proves no fetch was needed
    assert_eq!(policy::pick(&e.cfg, &e.ctx, "work", true).action, Action::Switch);
}

/// A folder logged in with a setup token has credentials but no
/// oauthAccount.accountUuid in its .claude.json.
fn drop_uuid(a: &Account) {
    std::fs::write(a.config_dir.join(".claude.json"), json!({}).to_string()).unwrap();
}

#[test]
fn manual_reading_without_uuid_is_stored_under_the_folder() {
    let mut e = Env::new();
    let w = e.account("work", None, None);
    drop_uuid(&w);
    usage::set_manual(&w, &e.ctx, 100.0, None, 30.0).unwrap();
    assert_eq!(policy::pick(&e.cfg, &e.ctx, "work", true).action, Action::Nap);
    assert_eq!(usage::clear_manual(&w, &e.ctx), Ok(true));
}

#[test]
fn folders_without_uuid_get_distinct_keys() {
    let mut e = Env::new();
    let w = e.account("work", None, None);
    let p = e.account("personal", None, None);
    drop_uuid(&w);
    drop_uuid(&p);
    assert_ne!(w.usage_key(&e.ctx), p.usage_key(&e.ctx));
    assert!(w.usage_key(&e.ctx).starts_with("dir-"));
}

#[test]
fn account_without_uuid_is_a_failover_target() {
    let mut e = Env::new();
    let w = e.account("work", None, None);
    let p = e.account("personal", None, None);
    drop_uuid(&w);
    drop_uuid(&p);
    e.reading(&w, 99.0, None, 0.0);
    e.reading(&p, 10.0, None, 0.0);
    e.failover(&[("work", &["personal"])]);
    let d = policy::pick(&e.cfg, &e.ctx, "work", true);
    assert_eq!((d.action, d.target.as_deref()), (Action::Switch, Some("personal")));
}

#[test]
fn clear_manual_reports_whether_it_removed_a_reading() {
    let mut e = Env::new();
    let w = e.account("work", None, None);
    assert_eq!(usage::clear_manual(&w, &e.ctx), Ok(false));
    usage::set_manual(&w, &e.ctx, 100.0, None, 30.0).unwrap();
    assert_eq!(usage::clear_manual(&w, &e.ctx), Ok(true));
}

// ------------------------------------------------------------------ resume time

#[test]
fn wakes_at_the_first_reset_of_any_usable_account() {
    let mut e = Env::new();
    let w = e.account("work", None, None);
    let p = e.account("personal", None, None);
    e.reading(&w, 97.0, Some("2999-01-01T12:00:00Z"), 0.0);
    e.reading(&p, 97.0, Some("2999-01-01T09:00:00Z"), 0.0);
    e.failover(&[("work", &["personal"])]);
    assert_eq!(policy::pick(&e.cfg, &e.ctx, "work", true).resume_at.as_deref(), Some("2999-01-01T09:03:00Z"));
}

#[test]
fn unknown_reset_waits_one_hour() {
    assert_eq!(policy::resume_time(&[None], 1_000_000_000.0), "2001-09-09T02:46:40Z");
}

#[test]
fn manual_reading_resets_when_it_expires() {
    let mut e = Env::new();
    let w = e.account("work", None, None);
    usage::set_manual(&w, &e.ctx, 100.0, None, 30.0).unwrap();
    let d = policy::pick(&e.cfg, &e.ctx, "work", true);
    assert_eq!(d.action, Action::Nap);
    let delta = usage::ts_secs(d.resume_at.as_deref()) - NOW;
    assert!((32.0 * 60.0..=34.0 * 60.0).contains(&delta), "{delta}");
}

// ------------------------------------------------------------------ hooks

fn hook_env() -> (Env, Account, Account) {
    let mut e = Env::new();
    let w = e.account("work", None, Some("claudeAgent"));
    let p = e.account("personal", None, Some("claudeAgent_personal"));
    e.failover(&[("work", &["personal"]), ("personal", &["work"])]);
    e.ctx.claude_config_dir = Some(w.config_dir.to_string_lossy().into());
    (e, w, p)
}

fn text(o: &Option<Value>, k: &str) -> String {
    o.as_ref().and_then(|v| v.get(k)).and_then(Value::as_str).unwrap_or("").to_string()
}

#[test]
fn agent_denied_under_t3_when_hot() {
    let (mut e, w, p) = hook_env();
    e.ctx.harness = Harness::T3;
    e.reading(&w, 95.0, None, 0.0);
    e.reading(&p, 20.0, None, 0.0);
    let o = e.hook("pretool", json!({"tool_name": "Agent", "tool_input": {}}));
    assert_eq!(text(&o, "permissionDecision"), "deny");
    assert!(text(&o, "permissionDecisionReason").contains("\"claudeAgent_personal\""));
}

#[test]
fn agent_only_warned_outside_t3() {
    let (e, w, p) = hook_env();
    e.reading(&w, 95.0, None, 0.0);
    e.reading(&p, 20.0, None, 0.0);
    let o = e.hook("pretool", json!({"tool_name": "Agent", "tool_input": {}}));
    assert!(o.as_ref().unwrap().get("permissionDecision").is_none());
    assert!(text(&o, "additionalContext").contains("personal"));
}

#[test]
fn agent_allowed_when_cool() {
    let (mut e, w, _) = hook_env();
    e.ctx.harness = Harness::T3;
    e.reading(&w, 20.0, None, 0.0);
    assert!(e.hook("pretool", json!({"tool_name": "Agent", "tool_input": {}})).is_none());
}

#[test]
fn delegate_to_hot_provider_is_redirected() {
    let (e, w, p) = hook_env();
    e.reading(&w, 20.0, None, 0.0);
    e.reading(&p, 95.0, None, 0.0);
    let o = e.hook("pretool", json!({"tool_name": "mcp__t3-code__delegate_task",
        "tool_input": {"target": {"providerInstanceId": "claudeAgent_personal"}}}));
    assert_eq!(text(&o, "permissionDecision"), "deny");
    assert!(text(&o, "permissionDecisionReason").contains("\"claudeAgent\""));
}

#[test]
fn delegate_without_target_inherits_current_account() {
    let (e, w, p) = hook_env();
    e.reading(&w, 95.0, None, 0.0);
    e.reading(&p, 20.0, None, 0.0);
    let o = e.hook("pretool", json!({"tool_name": "mcp__t3-code__delegate_task", "tool_input": {"task": "x"}}));
    assert_eq!(text(&o, "permissionDecision"), "deny");
}

#[test]
fn delegate_to_unknown_provider_is_allowed() {
    let (e, w, _) = hook_env();
    e.reading(&w, 95.0, None, 0.0);
    assert!(e.hook("pretool", json!({"tool_name": "mcp__t3-code__delegate_task",
        "tool_input": {"target": {"providerInstanceId": "pi"}}})).is_none());
}

#[test]
fn unconfigured_folder_with_same_login_maps_to_the_account() {
    let (mut e, _, _) = hook_env();
    let alias = e.ctx.home.join(".claude-alias");
    std::fs::create_dir_all(&alias).unwrap();
    std::fs::write(alias.join(".claude.json"), json!({"oauthAccount": {"accountUuid": "uuid-work"}}).to_string()).unwrap();
    e.ctx.claude_config_dir = Some(alias.to_string_lossy().into());
    assert_eq!(accounts::current(&e.cfg, &e.ctx).unwrap().name, "work");
}

#[test]
fn nap_protocol_once_then_short_reminders() {
    let (mut e, w, _) = hook_env();
    e.cfg.failover.clear();
    e.reading(&w, 97.0, Some("2999-01-01T10:00:00Z"), 0.0);
    let ev = json!({"session_id": "s1", "cwd": "/x"});
    let first = text(&e.hook("prompt", ev.clone()), "additionalContext");
    assert!(first.contains("PAUSE"));
    assert!(first.contains("CronCreate")); // not under T3
    assert!(first.contains(&e.ctx.state_dir.join("checkpoints/s1.md").to_string_lossy().to_string()));
    assert!(text(&e.hook("prompt", ev.clone()), "additionalContext").contains("Usage pause until"));
    assert!(e.hook("post", ev).is_none()); // quiet between prompts
}

#[test]
fn nap_under_t3_uses_schedule_task_at_the_reset_time() {
    let (mut e, w, _) = hook_env();
    e.ctx.harness = Harness::T3;
    e.cfg.failover.clear();
    e.reading(&w, 97.0, Some("2999-01-01T10:00:00Z"), 0.0);
    let t = text(&e.hook("post", json!({"session_id": "s2"})), "additionalContext");
    assert!(t.contains("schedule_task"));
    assert!(t.contains("\"runAt\": \"2999-01-01T10:03:00Z\""), "{t}");
}

#[test]
fn no_nap_when_delegation_is_possible() {
    let (mut e, w, p) = hook_env();
    e.ctx.harness = Harness::T3;
    e.reading(&w, 97.0, None, 0.0);
    e.reading(&p, 10.0, None, 0.0);
    let t = text(&e.hook("prompt", json!({"session_id": "s3"})), "additionalContext");
    assert!(!t.contains("PAUSE"));
    assert!(t.contains("delegate_task"));
    let post = text(&e.hook("post", json!({"session_id": "s3"})), "additionalContext");
    assert!(!post.contains("PAUSE"), "{post}");
}

// ---- Handoff: a running session on a hot account, with room elsewhere ----

#[test]
fn handoff_notice_once_under_t3() {
    let (mut e, w, p) = hook_env();
    e.ctx.harness = Harness::T3;
    e.reading(&w, 94.0, None, 0.0);
    e.reading(&p, 10.0, None, 0.0);
    let t = text(&e.hook("post", json!({"session_id": "h1"})), "additionalContext");
    assert!(t.contains("HANDOFF"), "{t}");
    assert!(t.contains("delegate_task"), "{t}");
    assert!(t.contains("\"claudeAgent_personal\""), "{t}");
    assert!(t.contains(&e.ctx.state_dir.join("checkpoints/h1.md").to_string_lossy().to_string()), "{t}");
    assert!(e.hook("post", json!({"session_id": "h1"})).is_none()); // once
    // Another session on the same account gets its own notice.
    assert!(text(&e.hook("post", json!({"session_id": "h2"})), "additionalContext").contains("HANDOFF"));
}

#[test]
fn handoff_notice_outside_t3_tells_the_user() {
    let (e, w, p) = hook_env();
    e.reading(&w, 94.0, None, 0.0);
    e.reading(&p, 10.0, None, 0.0);
    let t = text(&e.hook("post", json!({"session_id": "h3"})), "additionalContext");
    assert!(t.contains("HANDOFF"), "{t}");
    assert!(t.contains("personal"), "{t}");
    assert!(!t.contains("delegate_task"), "{t}");
}

#[test]
fn handoff_notice_returns_after_the_account_cools_down() {
    let (e, w, p) = hook_env();
    e.reading(&p, 10.0, None, 0.0);
    e.reading(&w, 94.0, None, 0.0);
    assert!(e.hook("post", json!({"session_id": "h4"})).is_some());
    e.reading(&w, 20.0, None, 0.0);
    assert!(e.hook("post", json!({"session_id": "h4"})).is_none());
    e.reading(&w, 94.0, None, 0.0);
    assert!(text(&e.hook("post", json!({"session_id": "h4"})), "additionalContext").contains("HANDOFF"));
}

#[test]
fn subagent_gets_no_handoff_notice() {
    let (e, w, p) = hook_env();
    e.reading(&w, 94.0, None, 0.0);
    e.reading(&p, 10.0, None, 0.0);
    assert!(e.hook("post", json!({"session_id": "h5", "agent_id": "agent-1"})).is_none());
    // The parent still gets it.
    assert!(e.hook("post", json!({"session_id": "h5"})).is_some());
}

#[test]
fn nap_follows_a_handoff_when_the_target_fills_up() {
    let (e, w, p) = hook_env();
    e.reading(&w, 94.0, Some("2999-01-01T10:00:00Z"), 0.0);
    e.reading(&p, 10.0, None, 0.0);
    assert!(text(&e.hook("post", json!({"session_id": "h6"})), "additionalContext").contains("HANDOFF"));
    e.reading(&p, 97.0, Some("2999-01-01T11:00:00Z"), 0.0);
    assert!(text(&e.hook("post", json!({"session_id": "h6"})), "additionalContext").contains("PAUSE"));
}

#[test]
fn pi_handoff_spawns_a_child_on_the_other_account() {
    let e = pi_env(95.0, 10.0);
    let t = text(&e.hook("post", json!({"session_id": "h7", "tool_name": "bash"})), "additionalContext");
    assert!(t.contains("HANDOFF"), "{t}");
    assert!(t.contains("spawn"), "{t}");
    assert!(t.contains("claude-acct/personal/"), "{t}");
    assert!(t.contains("claude-acct/auto/<model>"), "{t}");
    assert!(!t.contains("claude-sdk"), "{t}");
    assert!(!t.contains("delegate_task"), "{t}");
}

#[test]
fn pi_under_t3_handoff_delegates_with_a_target_model() {
    let mut e = pi_env(95.0, 10.0);
    e.ctx.harness = Harness::Pi { t3: true };
    let t = text(&e.hook("post", json!({"session_id": "h9", "tool_name": "bash"})), "additionalContext");
    assert!(t.contains("mcp__t3-code__delegate_task"), "{t}");
    assert!(t.contains("claude-acct/personal/<model>"), "{t}");
    assert!(t.contains("thinking:"), "{t}");
    assert!(t.contains("checkpoints/h9.md"), "{t}");
    assert!(!t.contains("Call spawn") && !t.contains("providerInstanceId"), "{t}");
}

#[test]
fn handoff_step_from_the_configuration_wins() {
    let (mut e, w, p) = hook_env();
    e.ctx.harness = Harness::T3;
    e.cfg.handoff_step = Some("Run `orch start --account {target} --provider {provider} --task 'read {checkpoint}'` (from {account}, session {session}).".into());
    e.reading(&w, 94.0, None, 0.0);
    e.reading(&p, 10.0, None, 0.0);
    let t = text(&e.hook("post", json!({"session_id": "h8"})), "additionalContext");
    let cp = e.ctx.state_dir.join("checkpoints/h8.md").to_string_lossy().to_string();
    assert!(t.contains(&format!("3. Run `orch start --account personal --provider claudeAgent_personal --task 'read {cp}'` (from work, session h8).")), "{t}");
    assert!(!t.contains("delegate_task"), "{t}");
}

#[test]
fn handoff_step_is_read_from_the_config_file() {
    let e = Env::new();
    std::fs::write(&e.ctx.config_path, r#"{"handoff_step": "Run x {target}."}"#).unwrap();
    let cfg = Config::load(&e.ctx).unwrap();
    assert_eq!(cfg.handoff_step.as_deref(), Some("Run x {target}."));
    assert!(!cfg.extra.contains_key("handoff_step"));
}

// ---- A reading with a weekly value but no 5-hour window ----------------

#[test]
fn weekly_only_reading_is_known() {
    let cfg = Config::default();
    let r = Reading { pct: None, weekly_pct: Some(89.0), ..fresh(0.0) };
    let a = policy::assess(Some(&r), &cfg, NOW);
    assert_eq!(a.state, State::Cool);
    assert_eq!(a.pct, Some(0.0));
    assert_eq!(a.weekly_pct, Some(89.0));
    let full = Reading { pct: None, weekly_pct: Some(96.0), ..fresh(0.0) };
    assert_eq!(policy::assess(Some(&full), &cfg, NOW).state, State::Hot);
}

#[test]
fn reading_with_neither_value_is_still_unknown() {
    let r = Reading { pct: None, ..fresh(0.0) };
    assert_eq!(policy::assess(Some(&r), &Config::default(), NOW).state, State::Unknown);
}

#[test]
fn endpoint_body_without_a_five_hour_window_parses_the_weekly_value() {
    let r = usage::parse(&json!({
        "five_hour": null,
        "seven_day": {"utilization": 89.0, "resets_at": "2026-12-16T18:00:00+00:00"},
    }));
    assert_eq!(r.pct, None);
    assert_eq!(r.weekly_pct, Some(89.0));
}

#[test]
fn weekly_full_target_without_a_window_is_not_picked() {
    let (e, w, p) = hook_env();
    e.reading(&w, 94.0, Some("2999-01-01T10:00:00Z"), 0.0);
    let r = Reading { pct: None, weekly_pct: Some(96.0), weekly_resets_at: Some("2999-01-02T10:00:00Z".into()), ..fresh(0.0) };
    usage::save(&e.ctx, &p.usage_key(&e.ctx), &r).unwrap();
    assert_eq!(policy::pick(&e.cfg, &e.ctx, "work", false).action, Action::Nap);
}

#[test]
fn failed_tool_call_gets_the_nap_under_its_own_event_name() {
    let (mut e, w, _) = hook_env();
    e.cfg.failover.clear();
    e.reading(&w, 97.0, Some("2999-01-01T10:00:00Z"), 0.0);
    let o = e.hook("post", json!({"session_id": "s5", "hook_event_name": "PostToolUseFailure"}));
    assert!(text(&o, "additionalContext").contains("PAUSE"));
    assert_eq!(text(&o, "hookEventName"), "PostToolUseFailure");
}

#[test]
fn nap_record_is_cleared_when_room_returns() {
    let (mut e, w, _) = hook_env();
    e.cfg.failover.clear();
    e.reading(&w, 97.0, Some("2999-01-01T10:00:00Z"), 0.0);
    e.hook("prompt", json!({"session_id": "s4"}));
    let rec = e.ctx.state_dir.join("naps/s4.json");
    assert!(rec.exists());
    e.reading(&w, 20.0, None, 0.0);
    assert!(e.hook("post", json!({"session_id": "s4"})).is_none());
    assert!(!rec.exists());
}

#[test]
fn clear_due_removes_only_past_naps() {
    let (mut e, w, _) = hook_env();
    e.cfg.failover.clear();
    e.reading(&w, 97.0, Some("2999-01-01T10:00:00Z"), 0.0);
    e.hook("prompt", json!({"session_id": "future"}));
    let past = e.ctx.state_dir.join("naps/past.json");
    std::fs::write(&past, json!({"session_id": "past", "account": "work", "checkpoint": "x",
        "resume_at": "2000-01-01T00:00:00Z", "reason": "", "harness": "t3", "announced_at": 0.0,
        "cwd": null, "transcript_path": null}).to_string()).unwrap();
    assert_eq!(nap::clear_due(&e.ctx), 1);
    assert!(!past.exists());
    assert!(e.ctx.state_dir.join("naps/future.json").exists());
}

// ------------------------------------------------------------------ install

#[test]
fn install_is_idempotent_and_uninstall_keeps_other_hooks() {
    let d = tmpdir();
    let other = json!({"matcher": "Bash", "hooks": [{"type": "command", "command": "mine"}]});
    std::fs::write(d.join("settings.json"), json!({"hooks": {"PreToolUse": [other.clone()]}, "x": 1}).to_string()).unwrap();
    let exe = PathBuf::from("/usr/local/bin/workshift");
    install::apply(&d, &exe, false, NOW).unwrap();
    install::apply(&d, &exe, false, NOW).unwrap();
    let s: Value = serde_json::from_str(&std::fs::read_to_string(d.join("settings.json")).unwrap()).unwrap();
    assert_eq!(s["hooks"]["PreToolUse"].as_array().unwrap().len(), 2);
    assert_eq!(s["hooks"]["UserPromptSubmit"].as_array().unwrap().len(), 1);
    assert_eq!(s["hooks"]["PostToolUseFailure"].as_array().unwrap().len(), 1);
    install::apply(&d, &exe, true, NOW).unwrap();
    let s: Value = serde_json::from_str(&std::fs::read_to_string(d.join("settings.json")).unwrap()).unwrap();
    assert_eq!(s, json!({"hooks": {"PreToolUse": [other]}, "x": 1}));
}

#[test]
fn install_replaces_claude_baton_entries() {
    // Hooks from the old name (Python or Rust claude-baton) must go, not pile up.
    let d = tmpdir();
    let old = json!({"hooks": [{"type": "command", "command": "/x/baton hook post # claude-baton"}]});
    std::fs::write(d.join("settings.json"), json!({"hooks": {"PostToolUse": [old]}}).to_string()).unwrap();
    install::apply(&d, &PathBuf::from("/new/workshift"), false, NOW).unwrap();
    let text = std::fs::read_to_string(d.join("settings.json")).unwrap();
    assert!(!text.contains("claude-baton"));
    assert!(text.contains("/new/workshift hook post # workshift"));
}

#[test]
fn legacy_folders_move_once_and_never_overwrite() {
    let home = tmpdir();
    std::fs::create_dir_all(home.join(".config/claude-baton")).unwrap();
    std::fs::write(home.join(".config/claude-baton/config.json"), "old").unwrap();
    std::fs::create_dir_all(home.join(".cache/claude-baton")).unwrap();
    std::fs::create_dir_all(home.join(".cache/workshift")).unwrap();
    crate::ctx::migrate_legacy(&home);
    assert_eq!(std::fs::read_to_string(home.join(".config/workshift/config.json")).unwrap(), "old");
    assert!(!home.join(".config/claude-baton").exists());
    // The new cache folder already existed, so the old one stays where it was.
    assert!(home.join(".cache/claude-baton").exists());
}

#[test]
fn install_replaces_limitswap_entries() {
    // Hooks from the name before 0.5 must go, not pile up, and uninstall removes them.
    let d = tmpdir();
    let old = json!({"hooks": [{"type": "command", "command": "/opt/homebrew/bin/limitswap hook post # limitswap"}]});
    std::fs::write(d.join("settings.json"), json!({"hooks": {"PostToolUse": [old.clone()]}}).to_string()).unwrap();
    install::apply(&d, &PathBuf::from("/new/workshift"), false, NOW).unwrap();
    let text = std::fs::read_to_string(d.join("settings.json")).unwrap();
    assert!(!text.contains("limitswap"));
    assert!(text.contains("/new/workshift hook post # workshift"));
    std::fs::write(d.join("settings.json"), json!({"hooks": {"PostToolUse": [old]}}).to_string()).unwrap();
    install::apply(&d, &PathBuf::from("/new/workshift"), true, NOW).unwrap();
    assert!(!std::fs::read_to_string(d.join("settings.json")).unwrap().contains("limitswap"));
}

#[test]
fn limitswap_folders_move_and_leave_a_state_symlink() {
    let home = tmpdir();
    std::fs::create_dir_all(home.join(".config/limitswap")).unwrap();
    std::fs::write(home.join(".config/limitswap/config.json"), "ls").unwrap();
    std::fs::create_dir_all(home.join(".cache/limitswap/checkpoints")).unwrap();
    std::fs::write(home.join(".cache/limitswap/checkpoints/s.md"), "cp").unwrap();
    // An even older claude-baton folder loses to the limitswap one.
    std::fs::create_dir_all(home.join(".config/claude-baton")).unwrap();
    crate::ctx::migrate_legacy(&home);
    assert_eq!(std::fs::read_to_string(home.join(".config/workshift/config.json")).unwrap(), "ls");
    assert!(!home.join(".config/limitswap").exists());
    assert!(home.join(".config/claude-baton").exists());
    assert!(std::fs::symlink_metadata(home.join(".cache/limitswap")).unwrap().file_type().is_symlink());
    // A checkpoint path written before the upgrade still reads.
    assert_eq!(std::fs::read_to_string(home.join(".cache/limitswap/checkpoints/s.md")).unwrap(), "cp");
    // Running again changes nothing.
    crate::ctx::migrate_legacy(&home);
    assert_eq!(std::fs::read_to_string(home.join(".cache/workshift/checkpoints/s.md")).unwrap(), "cp");
}

#[test]
fn install_writes_through_a_symlink() {
    let d = tmpdir();
    let shared = d.join("shared.json");
    std::fs::write(&shared, "{}").unwrap();
    std::fs::create_dir_all(d.join("a")).unwrap();
    std::os::unix::fs::symlink(&shared, d.join("a/settings.json")).unwrap();
    install::apply(&d.join("a"), &PathBuf::from("/b/workshift"), false, NOW).unwrap();
    assert!(std::fs::symlink_metadata(d.join("a/settings.json")).unwrap().file_type().is_symlink());
    assert!(std::fs::read_to_string(&shared).unwrap().contains("workshift"));
}

#[test]
fn hook_error_is_logged_not_raised() {
    // A config file that is not valid JSON must not break the hook.
    let e = Env::new();
    std::fs::write(&e.ctx.config_path, "{not json").unwrap();
    assert_eq!(hook::main_with_input("post", &e.ctx, "{}"), 0);
    assert!(std::fs::read_to_string(e.ctx.state_dir.join("hook.log")).unwrap().contains("post"));
    let _ = &e.tmp;
}

#[test]
fn hooks_refuse_temporary_binaries() {
    assert!(install::is_temporary(&PathBuf::from("/Users/a/.npm/_npx/1a2b/node_modules/workshift/node_modules/.bin_real/workshift")));
    assert!(install::is_temporary(&PathBuf::from("/src/workshift/target/release/workshift")));
    assert!(!install::is_temporary(&PathBuf::from("/Users/a/.local/bin/workshift")));
    assert!(!install::is_temporary(&PathBuf::from("/opt/homebrew/Cellar/workshift/0.2.0/bin/workshift")));
    assert!(!install::is_temporary(&PathBuf::from("/usr/local/lib/node_modules/workshift/node_modules/.bin_real/workshift")));
}

#[test]
fn hooks_use_the_path_link_not_the_versioned_folder() {
    let d = tmpdir();
    let cellar = d.join("Cellar/workshift/0.2.0/bin");
    std::fs::create_dir_all(&cellar).unwrap();
    std::fs::write(cellar.join("workshift"), "").unwrap();
    std::fs::create_dir_all(d.join("bin")).unwrap();
    std::os::unix::fs::symlink(cellar.join("workshift"), d.join("bin/workshift")).unwrap();
    let path = std::env::join_paths([d.join("elsewhere"), d.join("bin")]).unwrap();
    assert_eq!(install::stable_exe(&cellar.join("workshift"), Some(path)), d.join("bin/workshift"));
    // Not on PATH: fall back to the binary's own resolved path.
    assert_eq!(install::stable_exe(&cellar.join("workshift"), None), cellar.join("workshift"));
}

#[test]
fn subagent_is_told_to_stop_and_the_parent_gets_the_nap_protocol() {
    let (mut e, w, _) = hook_env();
    e.cfg.failover.clear();
    e.reading(&w, 97.0, Some("2999-01-01T10:00:00Z"), 0.0);
    // Inside a subagent, Claude Code sends the parent's session_id plus agent_id.
    let sub_ev = json!({"session_id": "s6", "agent_id": "agent-1", "agent_type": "Explore"});
    let sub = text(&e.hook("post", sub_ev.clone()), "additionalContext");
    assert!(sub.contains("You are a subagent"), "{sub}");
    assert!(!sub.contains("checkpoints/s6.md"), "{sub}");
    assert!(!e.ctx.state_dir.join("naps/s6.json").exists());
    // The parent's next tool call gets the full protocol.
    let parent = text(&e.hook("post", json!({"session_id": "s6"})), "additionalContext");
    assert!(parent.contains("PAUSE") && parent.contains("checkpoints/s6.md"), "{parent}");
    // Later: the parent is quiet, a subagent still running is told to stop again.
    assert!(e.hook("post", json!({"session_id": "s6"})).is_none());
    assert!(text(&e.hook("post", sub_ev), "additionalContext").contains("You are a subagent"));
}

#[test]
fn subagent_gets_nothing_when_there_is_room() {
    let (e, w, _) = hook_env();
    e.reading(&w, 20.0, None, 0.0);
    assert!(e.hook("post", json!({"session_id": "s7", "agent_id": "agent-1"})).is_none());
}

#[test]
fn new_subagents_and_delegated_tasks_are_denied_during_a_nap() {
    let (mut e, w, _) = hook_env();
    e.ctx.harness = Harness::T3;
    e.cfg.failover.clear();
    e.reading(&w, 97.0, Some("2999-01-01T10:00:00Z"), 0.0);
    let agent = e.hook("pretool", json!({"session_id": "s8", "tool_name": "Agent", "tool_input": {}}));
    assert_eq!(text(&agent, "permissionDecision"), "deny");
    assert!(text(&agent, "permissionDecisionReason").contains("PAUSE")); // first notice: full protocol
    let again = e.hook("pretool", json!({"session_id": "s8", "tool_name": "Task", "tool_input": {}}));
    assert_eq!(text(&again, "permissionDecision"), "deny");
    assert!(text(&again, "permissionDecisionReason").contains("Usage pause until"));
    let del = e.hook("pretool", json!({"session_id": "s8", "tool_name": "mcp__t3-code__delegate_task",
        "tool_input": {"target": {"providerInstanceId": "claudeAgent"}}}));
    assert_eq!(text(&del, "permissionDecision"), "deny");
}

#[test]
fn new_subagents_are_allowed_when_there_is_room() {
    let (e, w, _) = hook_env();
    e.reading(&w, 20.0, None, 0.0);
    assert!(e.hook("pretool", json!({"session_id": "s9", "tool_name": "Agent", "tool_input": {}})).is_none());
}

// ---- Pi adapter -------------------------------------------------------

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

#[test]
fn pi_hook_without_record_is_silent() {
    // ~/.claude is a configured, full account: without the Pi guard, the hook
    // would treat the session as running there.
    let mut e = Env::new();
    let d = e.ctx.home.join(".claude");
    std::fs::create_dir_all(&d).unwrap();
    std::fs::write(e.ctx.home.join(".claude.json"), json!({"oauthAccount": {"accountUuid": "uuid-default"}}).to_string()).unwrap();
    e.cfg.accounts.insert("default".into(), AccountCfg { config_dir: d.to_string_lossy().into() });
    let a = accounts::by_name(&e.cfg, &e.ctx, "default").unwrap();
    e.reading(&a, 99.0, Some("2027-01-15T10:00:00Z"), 0.0);
    assert!(e.hook("post", json!({"session_id": "s1", "tool_name": "bash", "cwd": "/p"})).is_some());
    e.ctx.harness = Harness::Pi { t3: false };
    assert!(e.hook("post", json!({"session_id": "s2", "tool_name": "bash", "cwd": "/p"})).is_none());
}

#[test]
fn pi_hook_uses_the_recorded_account() {
    let mut e = Env::new();
    let w = e.account("work", None, None);
    e.reading(&w, 99.0, Some("2027-01-15T10:00:00Z"), 0.0);
    e.ctx.harness = Harness::Pi { t3: false };
    e.ctx.claude_config_dir = Some(w.config_dir.to_string_lossy().into());
    let o = e.hook("post", json!({"session_id": "s1", "tool_name": "bash", "cwd": "/p"})).unwrap();
    assert!(o["additionalContext"].as_str().unwrap().contains("PAUSE"));
}

/// work and personal, with work -> personal failover, in a Pi session on work.
fn pi_env(work_pct: f64, personal_pct: f64) -> Env {
    let mut e = Env::new();
    let w = e.account("work", None, None);
    let p = e.account("personal", None, None);
    e.failover(&[("work", &["personal"])]);
    e.reading(&w, work_pct, Some("2027-01-15T10:00:00Z"), 0.0);
    e.reading(&p, personal_pct, Some("2027-01-15T11:00:00Z"), 0.0);
    e.ctx.harness = Harness::Pi { t3: false };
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
    e.ctx.harness = Harness::ClaudeCode;
    assert!(e.hook("pretool", json!({"session_id": "s1", "tool_name": "spawn"})).is_none());
}

#[test]
fn pi_nap_notice_has_no_scheduling_step() {
    let e = pi_env(95.0, 95.0);
    let o = e.hook("post", json!({"session_id": "s1", "tool_name": "bash", "cwd": "/p"})).unwrap();
    let t = o["additionalContext"].as_str().unwrap();
    assert!(t.contains("pi --session s1"), "{t}");
    assert!(!t.contains("CronCreate") && !t.contains("schedule_task"), "{t}");
    let rec = nap::load(&e.ctx, "s1").unwrap();
    assert_eq!(rec.harness, Harness::Pi { t3: false });
    assert!(nap::short_text(&rec).contains("If the checkpoint is written"));
}

#[test]
fn resume_command_per_harness() {
    let mut rec: nap::Record = serde_json::from_value(json!({
        "session_id": "s1", "account": "work", "cwd": "/p", "transcript_path": null,
        "checkpoint": "/c.md", "resume_at": "2027-01-15T10:00:00Z", "reason": "",
        "harness": "pi", "announced_at": 0.0,
    })).unwrap();
    assert_eq!(rec.resume_command(), "cd /p && pi --session s1");
    rec.harness = Harness::ClaudeCode;
    assert_eq!(rec.resume_command(), "cd /p && claude --resume s1");
}

// ---- Account in the model name (pick --keep, spawn redirect) ----------

#[test]
fn pick_keep_stays_on_a_hot_account() {
    let e = pi_env(95.0, 10.0);
    assert_eq!(crate::pick_using(&e.cfg, &e.ctx, "work", false).1, "personal");
    assert_eq!(crate::pick_using(&e.cfg, &e.ctx, "work", true).1, "work");
}

#[test]
fn pi_spawn_on_a_hot_acct_model_is_redirected() {
    let e = pi_env(95.0, 10.0);
    let o = e.hook("pretool", json!({"session_id": "s1", "tool_name": "spawn",
        "tool_input": {"model": "claude-acct/work/claude-opus-5-5"}})).unwrap();
    assert_eq!(o["permissionDecision"], "deny");
    assert!(o["permissionDecisionReason"].as_str().unwrap().contains("\"claude-acct/personal/claude-opus-5-5\""));
}

#[test]
fn pi_spawn_on_a_cool_acct_model_is_allowed() {
    let e = pi_env(95.0, 10.0);
    assert!(e.hook("pretool", json!({"session_id": "s1", "tool_name": "spawn",
        "tool_input": {"model": "claude-acct/personal/claude-opus-5-5"}})).is_none());
}

#[test]
fn pi_spawn_with_a_model_from_another_provider_keeps_the_note() {
    let e = pi_env(95.0, 10.0);
    let o = e.hook("pretool", json!({"session_id": "s1", "tool_name": "spawn",
        "tool_input": {"model": "claude-bridge/claude-opus-5-5"}})).unwrap();
    assert!(o.get("permissionDecision").is_none());
    assert!(o["additionalContext"].as_str().unwrap().contains("personal"));
}

#[test]
fn pi_spawn_on_an_unknown_acct_is_allowed() {
    let e = pi_env(95.0, 10.0);
    assert!(e.hook("pretool", json!({"session_id": "s1", "tool_name": "spawn",
        "tool_input": {"model": "claude-acct/ghost/claude-opus-5-5"}})).is_none());
}

fn delegate(model: Option<&str>, provider: Option<&str>) -> Value {
    let mut target = json!({});
    if let Some(m) = model { target["model"] = json!(m); }
    if let Some(p) = provider { target["providerInstanceId"] = json!(p); }
    json!({"session_id": "s1", "cwd": "/p", "tool_name": "mcp__t3-code__delegate_task",
        "tool_input": {"task": "x", "target": target}})
}

#[test]
fn pi_delegate_on_a_hot_acct_model_is_redirected() {
    let e = pi_env(95.0, 10.0);
    let o = e.hook("pretool", delegate(Some("claude-acct/work/claude-opus-5-5"), None)).unwrap();
    assert_eq!(o["permissionDecision"], "deny");
    let r = o["permissionDecisionReason"].as_str().unwrap();
    assert!(r.contains("target.model \"claude-acct/personal/claude-opus-5-5\""), "{r}");
    assert!(!r.contains("providerInstanceId"), "{r}");
}

#[test]
fn pi_delegate_on_a_cool_acct_model_is_allowed() {
    let e = pi_env(95.0, 10.0);
    assert!(e.hook("pretool", delegate(Some("claude-acct/personal/claude-opus-5-5"), None)).is_none());
}

#[test]
fn pi_delegate_auto_model_gets_the_move_note() {
    let e = pi_env(95.0, 10.0);
    let o = e.hook("pretool", delegate(Some("claude-acct/auto/claude-sonnet-5-5"), None)).unwrap();
    assert!(o.get("permissionDecision").is_none());
    assert!(o["additionalContext"].as_str().unwrap().contains("personal"));
}

#[test]
fn pi_spawn_auto_model_gets_the_move_note() {
    let e = pi_env(95.0, 10.0);
    let o = e.hook("pretool", json!({"session_id": "s1", "tool_name": "spawn",
        "tool_input": {"model": "claude-acct/auto/claude-sonnet-5-5"}})).unwrap();
    assert!(o.get("permissionDecision").is_none());
    assert!(o["additionalContext"].as_str().unwrap().contains("personal"));
}

#[test]
fn pi_spawn_auto_model_nap_is_denied() {
    let e = pi_env(95.0, 95.0);
    let o = e.hook("pretool", json!({"session_id": "s1", "cwd": "/p", "tool_name": "spawn",
        "tool_input": {"model": "claude-acct/auto/claude-sonnet-5-5"}})).unwrap();
    assert_eq!(o["permissionDecision"], "deny");
}

#[test]
fn pi_delegate_nap_is_denied_for_both_aliases() {
    for name in ["mcp__t3-code__delegate_task", "mcp__t3_code__delegate_task"] {
        let e = pi_env(95.0, 95.0); // a nap already entered gets the short text
        let mut ev = delegate(Some("claude-acct/auto/claude-sonnet-5-5"), None);
        ev["tool_name"] = json!(name);
        let o = e.hook("pretool", ev).unwrap();
        assert_eq!(o["permissionDecision"], "deny", "{name}");
        assert!(o["permissionDecisionReason"].as_str().unwrap().contains("PAUSE"), "{name}");
    }
}

#[test]
fn pi_delegate_to_a_claude_provider_keeps_the_t3_redirect() {
    let mut e = pi_env(95.0, 10.0);
    e.cfg.t3_providers.insert("work".into(), "claudeAgent".into());
    e.cfg.t3_providers.insert("personal".into(), "claudeAgent_personal".into());
    let o = e.hook("pretool", delegate(Some("claude-acct/auto/claude-sonnet-5-5"), Some("claudeAgent"))).unwrap();
    assert_eq!(o["permissionDecision"], "deny");
    assert!(o["permissionDecisionReason"].as_str().unwrap().contains("Retry delegate_task with target.providerInstanceId"));
}

#[test]
fn pi_delegate_to_a_pi_provider_without_model_is_silent() {
    let e = pi_env(95.0, 10.0);
    assert!(e.hook("pretool", delegate(None, Some("pi"))).is_none());
    assert!(e.hook("pretool", delegate(None, None)).is_none());
}

#[test]
fn delegate_outside_pi_with_a_model_is_unchanged() {
    let mut e = pi_env(95.0, 10.0);
    e.ctx.harness = Harness::ClaudeCode;
    e.cfg.t3_providers.insert("work".into(), "claudeAgent".into());
    e.cfg.t3_providers.insert("personal".into(), "claudeAgent_personal".into());
    let o = e.hook("pretool", delegate(Some("claude-acct/auto/x"), None)).unwrap();
    assert!(o["permissionDecisionReason"].as_str().unwrap().contains("providerInstanceId"));
}

// ---- Harness ----------------------------------------------------------

#[test]
fn harness_is_detected_from_the_flag_and_the_environment() {
    let env = |vars: &'static [(&'static str, &'static str)]| {
        move |k: &str| vars.iter().find(|(n, _)| *n == k).map(|(_, v)| v.to_string())
    };
    assert_eq!(Harness::detect("claude", &env(&[])), Harness::ClaudeCode);
    assert_eq!(Harness::detect("claude", &env(&[("CLAUDE_CODE_ENTRYPOINT", "t3-code")])), Harness::T3);
    assert_eq!(Harness::detect("claude", &env(&[("T3CODE_THREAD_ID", "t")])), Harness::T3);
    // T3_MCP_URL alone marks a Pi session under T3, not Claude Code under T3.
    assert_eq!(Harness::detect("claude", &env(&[("T3_MCP_URL", "u")])), Harness::ClaudeCode);
    assert_eq!(Harness::detect("pi", &env(&[])), Harness::Pi { t3: false });
    assert_eq!(Harness::detect("pi", &env(&[("T3_MCP_URL", "u")])), Harness::Pi { t3: true });
    assert_eq!(Harness::detect("orch", &env(&[])), Harness::Other("orch".into()));
}

#[test]
fn nap_record_keeps_the_harness_names_on_disk() {
    for (h, name) in [
        (Harness::ClaudeCode, "claude-code"),
        (Harness::T3, "t3"),
        (Harness::Pi { t3: true }, "pi"),
        (Harness::Other("orch".into()), "orch"),
    ] {
        assert_eq!(serde_json::to_value(&h).unwrap(), json!(name));
    }
    let h: Harness = serde_json::from_value(json!("pi")).unwrap();
    assert_eq!(h, Harness::Pi { t3: false });
}

#[test]
fn handoff_steps_entry_wins_for_its_harness_only() {
    let (mut e, w, p) = hook_env();
    e.cfg.handoff_step = Some("Generic {target}.".into());
    e.cfg.handoff_steps.insert("orch".into(), "Run orch --account {target}.".into());
    e.reading(&w, 94.0, None, 0.0);
    e.reading(&p, 10.0, None, 0.0);
    e.ctx.harness = Harness::Other("orch".into());
    let t = text(&e.hook("post", json!({"session_id": "hs1"})), "additionalContext");
    assert!(t.contains("3. Run orch --account personal."), "{t}");
    e.ctx.harness = Harness::ClaudeCode;
    let t = text(&e.hook("post", json!({"session_id": "hs2"})), "additionalContext");
    assert!(t.contains("3. Generic personal."), "{t}");
}

#[test]
fn other_harness_without_a_template_reads_like_claude_code() {
    let (mut e, w, p) = hook_env();
    e.reading(&w, 94.0, None, 0.0);
    e.reading(&p, 10.0, None, 0.0);
    let plain = text(&e.hook("post", json!({"session_id": "o1"})), "additionalContext");
    e.ctx.harness = Harness::Other("orch".into());
    let other = text(&e.hook("post", json!({"session_id": "o1x"})), "additionalContext");
    assert_eq!(plain.replace("o1.md", "o1x.md"), other);
}
