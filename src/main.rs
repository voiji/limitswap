//! limitswap: hand Claude work to another account before this one hits its limit.

mod accounts;
mod config;
mod ctx;
mod handoff;
mod hook;
mod install;
mod nap;
mod pirec;
mod policy;
mod usage;

#[cfg(test)]
mod tests;

use clap::{Parser, Subcommand};
use indexmap::IndexMap;
use serde_json::json;
use std::path::PathBuf;
use std::process::ExitCode;

use config::{AccountCfg, Config};
use ctx::Ctx;
use policy::Action;

#[derive(Parser)]
#[command(name = "limitswap", version, about = "Hand Claude work to another account before this one hits its limit.")]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Find logged-in Claude config folders and write the configuration
    Init {
        /// Save it (default: print only)
        #[arg(long)]
        write: bool,
        /// Let every account hand work to every other
        #[arg(long)]
        failover: bool,
    },
    /// Show usage and state for every account
    Status {
        #[arg(long)]
        json: bool,
        /// Call the endpoint now, ignoring the throttle
        #[arg(long)]
        refresh: bool,
        /// Never call the endpoint
        #[arg(long)]
        cached: bool,
    },
    /// Decide: stay, switch to another account, or nap
    Pick {
        /// Account name (default: from CLAUDE_CONFIG_DIR)
        #[arg(long)]
        account: Option<String>,
        /// Identify the account by its config folder
        #[arg(long)]
        config_dir: Option<String>,
        /// Print only the account to use
        #[arg(long)]
        print_name: bool,
        /// Print only the config folder to use
        #[arg(long)]
        print_dir: bool,
        /// Record the chosen folder for this Pi process ID (used by claude-for-pi)
        #[arg(long)]
        record_pid: Option<u32>,
        /// Never switch: use this account even if it is hot (a fixed account)
        #[arg(long)]
        keep: bool,
    },
    /// Override an account's reading by hand (for tests, or "treat as full")
    Set {
        account: String,
        #[arg(long, default_value_t = 100.0)]
        pct: f64,
        #[arg(long)]
        weekly: Option<f64>,
        #[arg(long, default_value_t = 30.0)]
        minutes: f64,
        #[arg(long)]
        clear: bool,
    },
    /// List paused sessions, their checkpoints and resume times
    Naps {
        #[arg(long)]
        json: bool,
        /// Delete records whose resume time passed
        #[arg(long)]
        clear_due: bool,
    },
    /// Entry point for Claude Code hooks (reads the event on stdin)
    Hook {
        #[arg(value_parser = ["pretool", "post", "prompt"])]
        kind: String,
        /// The agent tool that runs the hook
        #[arg(long, value_parser = ["claude", "pi"], default_value = "claude")]
        harness: String,
        /// Pi process ID, to find the account that claude-for-pi chose
        #[arg(long)]
        pi_pid: Option<u32>,
    },
    /// Add the limitswap hooks to a Claude config folder's settings.json
    InstallHooks {
        /// Default: every configured account
        config_dirs: Vec<PathBuf>,
        #[arg(long)]
        uninstall: bool,
    },
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let mut ctx = Ctx::from_env();
    // The hook must never fail loudly, so it does its own error handling.
    if let Cmd::Hook { kind, harness, pi_pid } = &cli.cmd {
        if harness == "pi" {
            // Pi's own process has no CLAUDE_CONFIG_DIR: the account comes
            // from the record that claude-for-pi wrote for this Pi process.
            ctx.pi = true;
            ctx.under_t3 = false;
            ctx.claude_config_dir = pi_pid.and_then(|p| pirec::lookup(&ctx, p));
        }
        return ExitCode::from(hook::main(kind, &ctx) as u8);
    }
    match run(cli.cmd, &ctx) {
        Ok(code) => ExitCode::from(code),
        Err(e) => {
            eprintln!("limitswap: {e}");
            ExitCode::from(1)
        }
    }
}

/// The decision for `name`, and the account to use: the target on a switch,
/// else `name`. With `keep`, always `name` (a fixed account never moves).
pub fn pick_using(cfg: &Config, ctx: &Ctx, name: &str, keep: bool) -> (policy::Decision, String) {
    let d = policy::pick(cfg, ctx, name, true);
    let using = match (&d.action, &d.target) {
        (Action::Switch, Some(t)) if !keep => t.clone(),
        _ => name.to_string(),
    };
    (d, using)
}

fn run(cmd: Cmd, ctx: &Ctx) -> Result<u8, Box<dyn std::error::Error>> {
    let mut cfg = Config::load(ctx)?;
    match cmd {
        Cmd::Init { write, failover } => {
            let found = accounts::discover(ctx);
            let t3_homes: Vec<PathBuf> = accounts::t3_instances(ctx).into_iter().map(|(_, h)| h).collect();
            // One entry per login. Prefer a folder T3 uses, then a non-default folder.
            let mut best: IndexMap<String, ((bool, bool), accounts::Account)> = IndexMap::new();
            for a in &found {
                let Some(uuid) = a.uuid(ctx) else { continue };
                let score = (t3_homes.contains(&a.config_dir), !a.is_default(ctx));
                if best.get(&uuid).is_none_or(|(s, _)| score > *s) {
                    best.insert(uuid, (score, a.clone()));
                }
            }
            let chosen: Vec<accounts::Account> = best.into_values().map(|(_, a)| a).collect();
            cfg.accounts = chosen
                .iter()
                .map(|a| (a.name.clone(), AccountCfg { config_dir: a.config_dir.to_string_lossy().into() }))
                .collect();
            if failover {
                let names: Vec<String> = cfg.accounts.keys().cloned().collect();
                cfg.failover = names
                    .iter()
                    .map(|n| (n.clone(), names.iter().filter(|m| *m != n).cloned().collect()))
                    .collect();
            }
            println!("{}", serde_json::to_string_pretty(&json!({ "accounts": cfg.accounts, "failover": cfg.failover }))?);
            for a in found.iter().filter(|a| !chosen.contains(a)) {
                eprintln!("note: {} is the same login as another folder; left out", a.config_dir.display());
            }
            if write {
                cfg.save(ctx)?;
                eprintln!("wrote {}", ctx.config_path.display());
            } else {
                eprintln!("dry run: add --write to save");
            }
        }
        Cmd::Status { json: as_json, refresh, cached } => {
            let providers = accounts::t3_providers(&cfg, ctx);
            let mut rows = vec![];
            for a in accounts::configured(&cfg, ctx) {
                let r = usage::reading(&a, &cfg, ctx, !cached, refresh);
                let s = policy::assess(r.as_ref(), &cfg, ctx.now);
                rows.push(json!({
                    "account": a.name, "state": s.state, "pct": s.pct, "weekly_pct": s.weekly_pct,
                    "resets": s.resets_at.as_deref().map(|r| policy::fmt_local(Some(r))),
                    "note": s.note, "t3_provider": providers.get(&a.name),
                    "failover": cfg.failover_of(&a.name),
                    "age_s": r.and_then(|r| r.fetched_at).map(|f| (ctx.now - f) as i64),
                }));
            }
            if as_json {
                println!("{}", serde_json::to_string_pretty(&rows)?);
                return Ok(0);
            }
            if rows.is_empty() {
                println!("no accounts configured: run `limitswap init --write`");
            }
            for r in rows {
                let num = |k: &str| r[k].as_f64().map(|v| format!("{}%", policy::fmt_g(v))).unwrap_or("-".into());
                let fo = r["failover"].as_array().map(|a| a.iter().filter_map(|v| v.as_str()).collect::<Vec<_>>().join(",")).unwrap_or_default();
                let age = r["age_s"].as_i64().map(|s| format!("  read {}m ago", s / 60)).unwrap_or_default();
                let note = r["note"].as_str().filter(|n| !n.is_empty()).map(|n| format!("  {n}")).unwrap_or_default();
                println!(
                    "{:<12} {:<8} 5h {:>5}  week {:>5}  failover→{}{age}{note}",
                    r["account"].as_str().unwrap_or(""), r["state"].as_str().unwrap_or(""),
                    num("pct"), num("weekly_pct"), if fo.is_empty() { "none".into() } else { fo },
                );
            }
        }
        Cmd::Pick { account, config_dir, print_name, print_dir, record_pid, keep } => {
            let name = account.or_else(|| match &config_dir {
                Some(d) => accounts::by_config_dir(&cfg, ctx, Some(d)).map(|a| a.name),
                None => accounts::current(&cfg, ctx).map(|a| a.name),
            });
            let Some(name) = name else {
                eprintln!("limitswap: cannot tell which account this is; pass --account");
                return Ok(2);
            };
            let (d, using) = pick_using(&cfg, ctx, &name, keep);
            if let (Some(pid), Some(a)) = (record_pid, accounts::by_name(&cfg, ctx, &using)) {
                pirec::record(ctx, pid, &a.config_dir);
            }
            if print_name || print_dir {
                match accounts::by_name(&cfg, ctx, &using).filter(|_| print_dir) {
                    Some(a) => println!("{}", a.config_dir.display()),
                    None => println!("{using}"),
                }
            } else {
                println!("{}", serde_json::to_string_pretty(&d)?);
            }
        }
        Cmd::Set { account, pct, weekly, minutes, clear } => {
            let Some(a) = accounts::by_name(&cfg, ctx, &account) else {
                eprintln!("limitswap: no account '{account}'");
                return Ok(2);
            };
            let done = if clear {
                usage::clear_manual(&a, ctx).map(|removed| match removed {
                    true => format!("{}: manual reading cleared", a.name),
                    false => format!("{}: no manual reading to clear", a.name),
                })
            } else {
                usage::set_manual(&a, ctx, pct, weekly, minutes)
                    .map(|_| format!("{}: treated as {}% for {} min", a.name, policy::fmt_g(pct), policy::fmt_g(minutes)))
            };
            match done {
                Ok(msg) => println!("{msg}"),
                Err(e) => {
                    eprintln!("limitswap: {e}");
                    return Ok(1);
                }
            }
        }
        Cmd::Naps { json: as_json, clear_due } => {
            if clear_due {
                println!("cleared {} nap record(s) whose resume time passed", nap::clear_due(ctx));
                return Ok(0);
            }
            let recs = nap::listing(ctx);
            if as_json {
                let rows: Vec<_> = recs.iter().map(|r| {
                    let mut v = serde_json::to_value(r).unwrap_or_default();
                    v["checkpoint_written"] = json!(std::path::Path::new(&r.checkpoint).exists());
                    v
                }).collect();
                println!("{}", serde_json::to_string_pretty(&rows)?);
                return Ok(0);
            }
            if recs.is_empty() {
                println!("no paused sessions");
            }
            for r in recs {
                let due = if nap::is_pending(ctx, &r) { "" } else { "  (resume time passed)" };
                let written = if std::path::Path::new(&r.checkpoint).exists() { "written" } else { "MISSING" };
                let cwd = r.cwd.as_deref().unwrap_or("");
                println!("{}  {:<10} resume {}{due}  checkpoint {written}  {cwd}",
                         r.session_id, r.account, policy::fmt_local(Some(&r.resume_at)));
                println!("    resume by hand: {}", nap::resume_command(&r));
            }
        }
        Cmd::InstallHooks { config_dirs, uninstall } => {
            let dirs: Vec<PathBuf> = if config_dirs.is_empty() {
                accounts::configured(&cfg, ctx).into_iter().map(|a| a.config_dir).collect()
            } else {
                config_dirs
            };
            if dirs.is_empty() {
                eprintln!("limitswap: no config folders given and none configured; run `limitswap init --write`");
                return Ok(2);
            }
            install::run(ctx, &dirs, uninstall)?;
        }
        Cmd::Hook { .. } => unreachable!("handled in main"),
    }
    Ok(0)
}
