//! The agent tool that runs limitswap's hooks, and everything that differs
//! between them.
//!
//! The hook handlers decide what to do (hand off, pause, redirect a spawn);
//! a `Harness` says how to tell the agent to do it in its own tool. Every
//! harness-specific step of a notice lives here, so a new harness is one new
//! form of `Harness`, and a harness that speaks Claude Code hooks needs only
//! `--harness <name>` and a `handoff_steps` entry in the configuration.
//!
//! - `ClaudeCode`: plain Claude Code. Resumes with `claude --resume`,
//!   schedules with CronCreate.
//! - `T3`: Claude Code inside T3 Code, where delegate_task reaches other
//!   accounts and schedule_task wakes a thread.
//! - `Pi`: Pi through claude-for-pi (`--harness pi`). New conversations move
//!   by themselves; no scheduler. `t3`: the Pi session runs under T3.
//! - `Other`: `--harness <name>` for any other tool that runs the Claude Code
//!   hooks. Behaves like Claude Code, with its own `handoff_steps` entry.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::config::Config;
use crate::ctx::Ctx;
use crate::nap::{Record, local, resume_prompt};
use crate::pirec;
use crate::policy::Decision;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "String", into = "String")]
pub enum Harness {
    ClaudeCode,
    T3,
    Pi { t3: bool },
    Other(String),
}

/// The name stored in nap records and used as the `handoff_steps` key.
/// A Pi session under T3 is stored as "pi": a nap only needs to know that
/// Pi cannot schedule a resume.
impl From<Harness> for String {
    fn from(h: Harness) -> String {
        h.name().into()
    }
}

impl From<String> for Harness {
    fn from(s: String) -> Harness {
        match s.as_str() {
            "claude-code" | "claude" => Harness::ClaudeCode,
            "t3" => Harness::T3,
            "pi" => Harness::Pi { t3: false },
            _ => Harness::Other(s),
        }
    }
}

/// A child agent that a Pi session starts: pi-actors `spawn`, or a T3
/// `delegate_task` that runs a child pi.
pub struct ChildSpawn {
    pub delegate: bool,
    /// The child's model, `claude-acct/<account>/<model>` when it names one.
    pub model: String,
}

/// What a hot account means for a native subagent (Agent or Task).
pub enum SpawnRedirect {
    /// Refuse the call, with this reason.
    Deny(String),
    /// Allow it, and tell the agent this.
    Note(String),
}

impl Harness {
    /// The harness of this run, from `--harness` and the environment.
    pub fn detect(flag: &str, env: &dyn Fn(&str) -> Option<String>) -> Harness {
        let t3_thread = env("T3CODE_THREAD_ID").is_some();
        match flag {
            "pi" => Harness::Pi { t3: env("T3_MCP_URL").is_some() || t3_thread },
            "claude" | "claude-code" | "" => {
                if t3_thread || env("CLAUDE_CODE_ENTRYPOINT").as_deref() == Some("t3-code") {
                    Harness::T3
                } else {
                    Harness::ClaudeCode
                }
            }
            other => Harness::Other(other.into()),
        }
    }

    /// Set up a hook run: the harness from `--harness`, and for Pi the
    /// account. Pi's own process has no CLAUDE_CONFIG_DIR: the account comes
    /// from the record that claude-for-pi wrote for this Pi process.
    pub fn enter_hook(ctx: &mut Ctx, flag: &str, pi_pid: Option<u32>) {
        let env = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
        if flag == "claude" {
            return; // Ctx::from_env already detected it.
        }
        ctx.harness = Harness::detect(flag, &env);
        if matches!(ctx.harness, Harness::Pi { .. }) {
            ctx.claude_config_dir = pi_pid.and_then(|p| pirec::lookup(ctx, p));
        }
    }

    pub fn name(&self) -> &str {
        match self {
            Harness::ClaudeCode => "claude-code",
            Harness::T3 => "t3",
            Harness::Pi { .. } => "pi",
            Harness::Other(n) => n,
        }
    }

    /// False when the hook cannot tell which account the session runs on:
    /// Pi with no process record. The hook then stays silent.
    pub fn account_known(&self, ctx: &Ctx) -> bool {
        !matches!(self, Harness::Pi { .. }) || ctx.claude_config_dir.is_some()
    }

    // ---- Handoff ------------------------------------------------------

    /// Steps 3 and 4 of the handoff notice: how to continue the task on
    /// `target`. A `handoff_steps` entry for this harness, else `handoff_step`,
    /// replaces the built-in step 3.
    pub fn handoff_steps(&self, cfg: &Config, d: &Decision, target: &str, checkpoint: &str, sid: &str) -> Vec<String> {
        let template = cfg.handoff_steps.get(self.name()).or(cfg.handoff_step.as_ref());
        if let Some(step) = template {
            let step = step
                .replace("{account}", &d.account)
                .replace("{target}", target)
                .replace("{provider}", d.t3_provider.as_deref().unwrap_or(""))
                .replace("{checkpoint}", checkpoint)
                .replace("{session}", sid);
            return vec![
                format!("3. {step}"),
                format!("4. Tell the user that the work continues on {target}, then end your turn."),
            ];
        }
        match (self, d.t3_provider.as_deref()) {
            (Harness::T3, Some(p)) => vec![
                format!(
                    "3. Call the T3 delegate_task tool (load it with ToolSearch if it is deferred) with \
                     target.providerInstanceId = \"{p}\" and a task that says: read the checkpoint at \
                     {checkpoint} and continue the work from where it left off."
                ),
                format!(
                    "4. Tell the user that the work continues on {target} in the delegated task, then \
                     end your turn."
                ),
            ],
            // spawn-guard refuses a top-level spawn under T3: delegate instead.
            (Harness::Pi { t3: true }, _) => vec![
                format!(
                    "3. Call mcp__t3-code__delegate_task with a task that says: read the checkpoint at {checkpoint} \
                     and continue the work from where it left off, and target: {{ model: \
                     \"claude-acct/{target}/<model>\", options: {{ thinking: \"<level>\" }} }}."
                ),
                format!(
                    "4. Tell the user that the work continues on {target} in the delegated task. Do no \
                     more work on {} in this session.",
                    d.account
                ),
            ],
            // claude-for-pi starts a new conversation on the account limitswap
            // picks; a model that names an account fixes it, so name the target.
            (Harness::Pi { t3: false }, _) => vec![
                format!(
                    "3. Call spawn with a task that says: read the checkpoint at {checkpoint} and continue the work \
                     from where it left off. A model that names no account, such as \
                     \"claude-acct/auto/<model>\", starts the child on {target} by itself. With a model \
                     that names an account, use \"claude-acct/{target}/<model>\"."
                ),
                format!(
                    "4. Tell the user that the work continues on {target} in the child. Do no more work \
                     on {} in this session.",
                    d.account
                ),
            ],
            _ => vec![format!(
                "3. Tell the user that {} is almost full, and that the work can continue in a new \
                 {target} session that reads the checkpoint. Then end your turn.",
                d.account
            )],
        }
    }

    // ---- Pause --------------------------------------------------------

    /// The command that resumes a paused session by hand.
    pub fn resume_command(&self, cwd: &str, sid: &str) -> String {
        match self {
            Harness::Pi { .. } => format!("cd {cwd} && pi --session {sid}"),
            _ => format!("cd {cwd} && claude --resume {sid}"),
        }
    }

    /// How to schedule the wake-up in this harness. None: it has no
    /// scheduler, and the user resumes by hand.
    pub fn schedule_step(&self, rec: &Record) -> Option<String> {
        let prompt = serde_json::to_string(&resume_prompt(rec)).unwrap_or_default();
        match self {
            Harness::Pi { .. } => None,
            Harness::T3 => Some(format!(
                "Schedule the resume with the T3 schedule_task tool (load it with ToolSearch if it is \
                 deferred): schedule = {{\"type\": \"once\", \"runAt\": \"{}\"}}, bindToCurrentThread = \
                 true, title = \"Resume after usage pause\", prompt = {prompt}.",
                rec.resume_at
            )),
            _ => {
                let cron = local(&rec.resume_at, "%-M %-H %-d %-m *");
                Some(format!(
                    "Schedule the resume with the CronCreate tool (load it with ToolSearch if it is deferred): \
                     cron = \"{cron}\", recurring = false, prompt = {prompt}. That wake-up lives only while this \
                     session runs. If you cannot schedule it, tell the user to send any message after the \
                     resume time."
                ))
            }
        }
    }

    /// Steps 3 and on of the pause notice.
    pub fn pause_steps(&self, rec: &Record, stamp: &str) -> Vec<String> {
        match self.schedule_step(rec) {
            Some(step) => vec![
                format!("3. {step}"),
                format!("4. Tell the user that you are pausing until {stamp}, then end your turn."),
            ],
            // Pi has no scheduler: the user resumes by hand.
            None => vec![format!(
                "3. Pi cannot schedule a resume. Tell the user that you are pausing until {stamp}, \
                 and that they can resume after that time with: {}. Then end your turn.",
                rec.resume_command()
            )],
        }
    }

    /// The end of the short pause reminder.
    pub fn pause_reminder(&self) -> &'static str {
        match self {
            Harness::Pi { .. } => "If the checkpoint is written, end your turn now.",
            _ => "If the checkpoint and the scheduled resume are done, end your turn now.",
        }
    }

    // ---- New work on a hot account ------------------------------------

    /// A Pi child spawn that limitswap judges, or None. pi-actors `spawn`
    /// starts a child pi, whose first model call is a new conversation. A pi
    /// delegate_task (T3) starts a child pi the same way, with the model in
    /// `target.model`. One aimed at a claudeAgent provider (`to_claude`) is a
    /// deliberate native-Claude delegation: it keeps the T3 redirect.
    pub fn child_spawn(&self, tool: &str, event: &Value, to_claude: bool) -> Option<ChildSpawn> {
        if !matches!(self, Harness::Pi { .. }) {
            return None;
        }
        let delegate = tool.ends_with("__delegate_task");
        if tool != "spawn" && !(delegate && !to_claude) {
            return None;
        }
        let model_at = if delegate { "/tool_input/target/model" } else { "/tool_input/model" };
        let model = event.pointer(model_at).and_then(Value::as_str).unwrap_or("").to_string();
        Some(ChildSpawn { delegate, model })
    }

    /// The child names a hot account: retry it on `target` with model `m`.
    pub fn child_retry(&self, child: &ChildSpawn, reason: &str, target: &str, m: &str) -> String {
        let retry = if child.delegate {
            format!("Retry delegate_task with the same task and target.model \"claude-acct/{target}/{m}\".")
        } else {
            format!("Call spawn again with the same task and model \"claude-acct/{target}/{m}\".")
        };
        format!("[limitswap] {reason}. {retry}")
    }

    /// The child names no account, so it moves to `target` by itself.
    pub fn child_moves(&self, reason: &str, target: &str, me: &str) -> String {
        format!(
            "[limitswap] {reason}. This child will run on {target}: claude-for-pi starts each new \
             conversation on the account that limitswap picks. This session stays on {me}."
        )
    }

    /// A native subagent (Agent or Task) on a hot account, with room on another.
    pub fn spawn_redirect(&self, d: &Decision) -> SpawnRedirect {
        if let (Harness::T3, Some(provider)) = (self, &d.t3_provider) {
            return SpawnRedirect::Deny(format!(
                "[limitswap] {}. Do not start subagents on this account now. Start this work \
                 on the other account instead: call the T3 delegate_task tool with the same task \
                 text and target.providerInstanceId = \"{provider}\" (mode \"wait\" if you need \
                 the result in this turn). If delegate_task is not available, tell the user.",
                d.reason
            ));
        }
        let target = d.target.as_deref().unwrap_or("another account");
        SpawnRedirect::Note(format!(
            "[limitswap] {}. This session cannot move to {target} by itself; tell the user \
             that new work should start in a {target} session.",
            d.reason
        ))
    }

    /// On a new prompt while the account is hot: where new subagent work goes.
    pub fn prompt_hint(&self, d: &Decision) -> Option<String> {
        match (self, &d.t3_provider, &d.target) {
            (Harness::T3, Some(p), Some(t)) => Some(format!(
                "[limitswap] {}. Start new subagent work on {t} with the T3 delegate_task tool, \
                 target.providerInstanceId = \"{p}\". Native subagents on this account are blocked \
                 until it cools down.",
                d.reason
            )),
            _ => None,
        }
    }
}
