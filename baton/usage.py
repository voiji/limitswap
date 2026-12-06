"""Usage readings: one throttled endpoint call per account, shared through a file.

Every reader (hooks, `baton status`, the pi wrapper) goes through `reading()`.
Only one process calls the endpoint for an account at a time, and never more
often than `poll_interval_s`. A failed call keeps the last good reading.
"""
import fcntl
import json
import time
import urllib.request
from datetime import datetime, timezone

from . import __version__, config

USAGE_URL = "https://api.anthropic.com/api/oauth/usage"
BACKOFF_S = 300  # wait after a failed call (429s come in bursts near the limit)


def _path(uuid):
    return config.state_dir() / "usage" / f"{uuid}.json"


def load(uuid):
    try:
        with open(_path(uuid)) as f:
            return json.load(f)
    except (OSError, ValueError):
        return None


def save(uuid, data):
    p = _path(uuid)
    p.parent.mkdir(parents=True, exist_ok=True)
    tmp = p.with_suffix(f".{time.time_ns()}.tmp")
    tmp.write_text(json.dumps(data, indent=1))
    tmp.replace(p)


def parse(body):
    """Endpoint JSON -> {pct, resets_at, weekly_pct, weekly_resets_at}."""
    out = {}
    for lim in body.get("limits") or []:
        if lim.get("kind") == "session":
            out["pct"], out["resets_at"] = lim.get("percent"), lim.get("resets_at")
        elif lim.get("kind") == "weekly_all":
            out["weekly_pct"], out["weekly_resets_at"] = lim.get("percent"), lim.get("resets_at")
    if "pct" not in out:
        fh, sd = body.get("five_hour") or {}, body.get("seven_day") or {}
        out.update(pct=fh.get("utilization"), resets_at=fh.get("resets_at"),
                   weekly_pct=sd.get("utilization"), weekly_resets_at=sd.get("resets_at"))
    return out


def fetch(token):
    req = urllib.request.Request(USAGE_URL, headers={
        "Authorization": f"Bearer {token}",
        "anthropic-beta": "oauth-2025-04-20",
        "Content-Type": "application/json",
        "User-Agent": f"claude-baton/{__version__}",
    })
    # Ignore http(s)_proxy: a local debugging proxy breaks certificate checks
    # for Python even when Node trusts it.
    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
    with opener.open(req, timeout=10) as resp:
        return parse(json.loads(resp.read().decode()))


def reading(account, cfg, refresh=True, force=False):
    """The newest reading for an account, polling the endpoint if it is due.

    Returns a dict (possibly with only an "error") or None when the account
    has no UUID.
    """
    uuid = account.uuid()
    if not uuid:
        return None
    now = time.time()
    cur = load(uuid) or {}
    if cur.get("source") == "manual" and cur.get("expires_at", 0) > now:
        return cur
    due = now - cur.get("fetched_at", 0) >= cfg["poll_interval_s"] and now >= cur.get("backoff_until", 0)
    if not refresh or not (due or force):
        return cur or None
    lock_path = config.state_dir() / "usage" / f"{uuid}.lock"
    lock_path.parent.mkdir(parents=True, exist_ok=True)
    with open(lock_path, "w") as lock:
        try:
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except OSError:
            return cur or None  # another process is polling right now
        cur = load(uuid) or {}  # it may have finished just before we got the lock
        if not force and now - cur.get("fetched_at", 0) < cfg["poll_interval_s"]:
            return cur
        token = account.access_token()
        if not token:
            cur.update(error="no valid access token (the account is logged out or idle)",
                       backoff_until=now + BACKOFF_S)
        else:
            try:
                new = fetch(token)
                cur = {**new, "source": "endpoint", "fetched_at": now, "account": account.name}
            except Exception as e:  # network, HTTP 429, bad JSON: keep the last reading
                cur.update(error=f"{type(e).__name__}: {e}"[:300], backoff_until=now + BACKOFF_S)
        cur["checked_at"] = now
        save(uuid, cur)
        return cur


def set_manual(account, pct, weekly_pct=None, minutes=30):
    """Write a fake reading that wins over the endpoint until it expires.

    For tests and for saying "treat this account as full" by hand.
    """
    now = time.time()
    data = {"source": "manual", "pct": pct, "weekly_pct": weekly_pct, "fetched_at": now,
            "expires_at": now + minutes * 60, "account": account.name}
    save(account.uuid(), data)
    return data


def clear_manual(account):
    cur = load(account.uuid()) or {}
    if cur.get("source") == "manual":
        _path(account.uuid()).unlink(missing_ok=True)


def parse_time(iso):
    if not iso:
        return None
    try:
        t = datetime.fromisoformat(iso.replace("Z", "+00:00"))
        return t if t.tzinfo else t.replace(tzinfo=timezone.utc)
    except ValueError:
        return None
