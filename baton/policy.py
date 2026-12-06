"""Policy: is an account hot, and where should new work go?

`pick()` is the one decision every adapter asks for. It answers:
  stay   - the account has room; keep using it
  switch - the account is hot; start new work on `target`
  nap    - the account is hot and no allowed account has room
"""
import os
import time
from datetime import datetime, timedelta, timezone
from dataclasses import asdict, dataclass


from . import accounts, config, usage

STALE_MARGIN = 10  # a stale reading this close to the threshold counts as hot


@dataclass
class Assessment:
    state: str          # cool | hot | unknown
    pct: float = None
    weekly_pct: float = None
    resets_at: str = None
    note: str = ""


def _passed(iso, now):
    t = usage.parse_time(iso)
    return t is not None and t.timestamp() <= now


def assess(r, cfg, now=None):
    now = now or time.time()
    if not r or r.get("pct") is None:
        return Assessment("unknown", note=(r or {}).get("error", "no reading yet"))
    pct = 0 if _passed(r.get("resets_at"), now) else r["pct"]
    wk = r.get("weekly_pct")
    wk = 0 if wk is not None and _passed(r.get("weekly_resets_at"), now) else wk
    age = now - r.get("fetched_at", 0)
    if r.get("source") != "manual" and age > cfg["stale_s"]:
        # The endpoint often goes dark near the limit, so an old HOT reading
        # stays hot until its window resets. Only an old cool reading is unknown.
        if pct >= cfg["threshold_pct"]:
            return Assessment("hot", pct, wk, r.get("resets_at"), f"session limit; last reading {int(age // 60)} min old")
        if wk is not None and wk >= cfg["weekly_threshold_pct"]:
            return Assessment("hot", pct, wk, r.get("weekly_resets_at"), f"weekly limit; last reading {int(age // 60)} min old")
        return Assessment("unknown", pct, wk, note=f"last reading is {int(age // 60)} min old")
    margin = STALE_MARGIN if r.get("source") != "manual" and age > cfg["fresh_s"] else 0
    session_hot = pct >= cfg["threshold_pct"] - margin
    weekly_hot = wk is not None and wk >= cfg["weekly_threshold_pct"] - margin
    which = "weekly" if weekly_hot else "session"
    resets = r.get("weekly_resets_at") if weekly_hot else r.get("resets_at")
    if r.get("source") == "manual" and r.get("expires_at"):
        resets = datetime.fromtimestamp(r["expires_at"], timezone.utc).isoformat()
    note = f"stale ({int(age // 60)} min)" if margin else ""
    if r.get("source") == "manual":
        note = "manual reading"
    state = "hot" if (session_hot or weekly_hot) else "cool"
    if state == "hot":
        note = f"{which} limit; {note}".rstrip("; ")
    return Assessment(state, pct, wk, resets, note)


@dataclass
class Decision:
    action: str            # stay | switch | nap
    account: str
    target: str = None
    t3_provider: str = None
    resets_at: str = None
    resume_at: str = None  # nap only: when to wake up and look again
    reason: str = ""

    def to_dict(self):
        return asdict(self)


def _rank(a):
    # Known room first (lowest use first), then unknown. Hot never qualifies.
    return (0, a.pct or 0) if a.state == "cool" else (1, 0)


def pick(cfg, name, now=None, refresh=True):
    d = _pick(cfg, name, now, refresh)
    _log_change(d)
    return d


def _log_change(d):
    """Log a decision only when it differs from the last one for that account."""
    key = f"{d.action} {d.target or ''}"
    path = config.state_dir() / "last-decision" / d.account
    try:
        if path.read_text() == key:
            return
    except OSError:
        if d.action == "stay":
            return  # nothing logged before and nothing to report
    try:
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(key)
    except OSError:
        pass
    _log(d)


def _log(d):
    """One line per switch or nap, so a user can see what baton did and why."""
    try:
        path = config.state_dir() / "decisions.log"
        path.parent.mkdir(parents=True, exist_ok=True)
        with open(path, "a") as f:
            f.write(f"{time.strftime('%Y-%m-%dT%H:%M:%S')} {d.action} {d.account}"
                    f"{' -> ' + d.target if d.target else ''} pid={os.getppid()} {d.reason}\n")
    except OSError:
        pass


def _pick(cfg, name, now=None, refresh=True):
    me = accounts.by_name(cfg, name)
    if me is None:
        return Decision("stay", name, reason=f"account {name!r} is not in the baton configuration")
    mine = assess(usage.reading(me, cfg, refresh=refresh), cfg, now)
    if mine.state != "hot":
        return Decision("stay", name, reason=f"{name} is {mine.state} ({_fmt(mine)})")
    my_uuid = me.uuid()
    options, waits = [], [mine.resets_at]
    for other in cfg.get("failover", {}).get(name, []):
        acct = accounts.by_name(cfg, other)
        if acct is None or acct.uuid() in (None, my_uuid):
            continue  # unknown name, or the same login under another folder
        a = assess(usage.reading(acct, cfg, refresh=refresh), cfg, now)
        if a.state != "hot":
            options.append((_rank(a), other, a))
        else:
            waits.append(a.resets_at)  # it may free up before this account does
    if options:
        options.sort(key=lambda o: o[0])
        _, target, a = options[0]
        return Decision("switch", name, target, accounts.t3_providers(cfg).get(target),
                        reason=f"{name} is hot ({_fmt(mine)}); {target} is {a.state} ({_fmt(a)})")
    why = "no failover account is configured" if not cfg.get("failover", {}).get(name) \
        else "every failover account is hot too"
    return Decision("nap", name, resets_at=mine.resets_at, resume_at=resume_time(waits, now),
                    reason=f"{name} is hot ({_fmt(mine)}) and {why}")


RESUME_GRACE = timedelta(minutes=3)
RESUME_UNKNOWN = timedelta(minutes=60)


def resume_time(resets, now=None):
    """When to look again: the first moment any usable account frees up.

    That is the earliest reset among this account and its hot failover
    accounts, plus a few minutes. If no reset time is known, one hour.
    """
    base = datetime.fromtimestamp(now or time.time(), timezone.utc)
    times = [t for t in (usage.parse_time(r) for r in resets) if t and t > base]
    at = min(times) + RESUME_GRACE if times else base + RESUME_UNKNOWN
    return at.replace(microsecond=0).isoformat().replace("+00:00", "Z")


def _fmt(a):
    parts = []
    if a.pct is not None:
        parts.append(f"5h {a.pct:g}%")
    if a.weekly_pct is not None:
        parts.append(f"week {a.weekly_pct:g}%")
    if a.note:
        parts.append(a.note)
    return ", ".join(parts) or "no data"


def fmt_local(iso):
    t = usage.parse_time(iso)
    return t.astimezone().strftime("%a %H:%M %Z") if t else "unknown"


