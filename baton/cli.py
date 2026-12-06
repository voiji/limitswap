"""baton: hand Claude work to another account before this one hits its limit."""
import argparse
import json
import sys
import time

from . import __version__, accounts, config, hook, install, nap, policy, usage


def cmd_init(args):
    cfg = config.load()
    found = accounts.discover()
    t3 = {}
    try:
        with open(accounts.t3_settings_path()) as f:
            for inst in (json.load(f).get("providerInstances") or {}).values():
                if inst.get("driver") == "claudeAgent":
                    t3[accounts.norm((inst.get("config") or {}).get("homePath") or accounts.DEFAULT_DIR)] = 1
    except (OSError, ValueError):
        pass
    # One entry per login. Prefer a folder T3 uses, then a non-default folder.
    best = {}
    for a in found:
        score = (a.config_dir in t3, not a.is_default)
        u = a.uuid()
        if u not in best or score > best[u][0]:
            best[u] = (score, a)
    chosen = [a for _, a in best.values()]
    cfg["accounts"] = {a.name: {"config_dir": str(a.config_dir)} for a in chosen}
    if args.failover:
        names = list(cfg["accounts"])
        cfg["failover"] = {n: [m for m in names if m != n] for n in names}
    path = config.save(cfg) if args.write else None
    print(json.dumps({k: cfg[k] for k in ("accounts", "failover")}, indent=2))
    skipped = [a for a in found if a not in chosen]
    for a in skipped:
        print(f"note: {a.config_dir} is the same login as another folder; left out", file=sys.stderr)
    print(f"wrote {path}" if path else "dry run: add --write to save", file=sys.stderr)


def cmd_status(args):
    cfg = config.load()
    providers = accounts.t3_providers(cfg)
    rows = []
    for a in accounts.configured(cfg):
        r = usage.reading(a, cfg, refresh=not args.cached, force=args.refresh)
        s = policy.assess(r, cfg)
        rows.append({"account": a.name, "state": s.state, "pct": s.pct, "weekly_pct": s.weekly_pct,
                     "resets": policy.fmt_local(s.resets_at) if s.resets_at else None,
                     "note": s.note, "t3_provider": providers.get(a.name),
                     "failover": cfg["failover"].get(a.name, []),
                     "age_s": int(time.time() - r["fetched_at"]) if r and r.get("fetched_at") else None})
    if args.json:
        print(json.dumps(rows, indent=2))
        return
    if not rows:
        print("no accounts configured: run `baton init --write`")
    for r in rows:
        pct = "-" if r["pct"] is None else f"{r['pct']:g}%"
        wk = "-" if r["weekly_pct"] is None else f"{r['weekly_pct']:g}%"
        age = "" if r["age_s"] is None else f"  read {r['age_s'] // 60}m ago"
        fo = ",".join(r["failover"]) or "none"
        print(f"{r['account']:<12} {r['state']:<8} 5h {pct:>5}  week {wk:>5}  failover→{fo}"
              f"{age}{'  ' + r['note'] if r['note'] else ''}")


def cmd_pick(args):
    cfg = config.load()
    name = args.account
    if not name:
        cur = accounts.by_config_dir(cfg, args.config_dir) if args.config_dir else accounts.current(cfg)
        name = cur.name if cur else None
    if not name:
        print("baton: cannot tell which account this is; pass --account", file=sys.stderr)
        return 2
    d = policy.pick(cfg, name)
    if args.print_name or args.print_dir:
        use = d.target if d.action == "switch" else name
        print(accounts.by_name(cfg, use).config_dir if args.print_dir and accounts.by_name(cfg, use) else use)
    else:
        print(json.dumps(d.to_dict(), indent=2))
    return 0


def cmd_set(args):
    cfg = config.load()
    a = accounts.by_name(cfg, args.account)
    if a is None:
        print(f"baton: no account {args.account!r}", file=sys.stderr)
        return 2
    if args.clear:
        usage.clear_manual(a)
        print(f"{a.name}: manual reading cleared")
    else:
        usage.set_manual(a, args.pct, args.weekly, args.minutes)
        print(f"{a.name}: treated as {args.pct}% for {args.minutes} min")
    return 0


def cmd_naps(args):
    if args.clear_due:
        print(f"cleared {nap.clear_due()} nap record(s) whose resume time passed")
        return 0
    recs = nap.listing()
    if args.json:
        print(json.dumps(recs, indent=2))
        return 0
    if not recs:
        print("no paused sessions")
    for r in recs:
        due = "  (resume time passed)" if nap._ts(r["resume_at"]) <= time.time() else ""
        print(f"{r['session_id']}  {r['account']:<10} resume {policy.fmt_local(r['resume_at'])}{due}"
              f"  checkpoint {'written' if r['checkpoint_written'] else 'MISSING'}  {r.get('cwd') or ''}")
        print(f"    resume by hand: cd {r.get('cwd') or '.'} && claude --resume {r['session_id']}")
    return 0


def main(argv=None):
    p = argparse.ArgumentParser(prog="baton", description=__doc__)
    p.add_argument("--version", action="version", version=__version__)
    sub = p.add_subparsers(dest="cmd", required=True)

    s = sub.add_parser("init", help="find logged-in Claude config folders and write the configuration")
    s.add_argument("--write", action="store_true", help="save it (default: print only)")
    s.add_argument("--failover", action="store_true", help="let every account hand work to every other")
    s.set_defaults(fn=cmd_init)

    s = sub.add_parser("status", help="show usage and state for every account")
    s.add_argument("--json", action="store_true")
    s.add_argument("--refresh", action="store_true", help="call the endpoint now, ignoring the throttle")
    s.add_argument("--cached", action="store_true", help="never call the endpoint")
    s.set_defaults(fn=cmd_status)

    s = sub.add_parser("pick", help="decide: stay, switch to another account, or nap")
    s.add_argument("--account", help="account name (default: from CLAUDE_CONFIG_DIR)")
    s.add_argument("--config-dir", help="identify the account by its config folder")
    s.add_argument("--print-name", action="store_true", help="print only the account to use")
    s.add_argument("--print-dir", action="store_true", help="print only the config folder to use")
    s.set_defaults(fn=cmd_pick)

    s = sub.add_parser("set", help="override an account's reading by hand (for tests, or 'treat as full')")
    s.add_argument("account")
    s.add_argument("--pct", type=float, default=100)
    s.add_argument("--weekly", type=float)
    s.add_argument("--minutes", type=int, default=30)
    s.add_argument("--clear", action="store_true")
    s.set_defaults(fn=cmd_set)

    s = sub.add_parser("naps", help="list paused sessions, their checkpoints and resume times")
    s.add_argument("--json", action="store_true")
    s.add_argument("--clear-due", action="store_true", help="delete records whose resume time passed")
    s.set_defaults(fn=cmd_naps)

    s = sub.add_parser("hook", help="entry point for Claude Code hooks (reads the event on stdin)")
    s.add_argument("kind", choices=["pretool", "post", "prompt"])
    s.set_defaults(fn=lambda a: hook.main(a.kind))

    s = sub.add_parser("install-hooks", help="add the baton hooks to a Claude config folder's settings.json")
    s.add_argument("config_dirs", nargs="*", help="default: every configured account")
    s.add_argument("--uninstall", action="store_true")
    s.set_defaults(fn=install.cmd)

    args = p.parse_args(argv)
    return args.fn(args) or 0


if __name__ == "__main__":
    sys.exit(main())
