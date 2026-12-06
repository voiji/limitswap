"""Nap: pause a session safely when no account has room, and wake it later.

A nap happens only when `pick` says "nap", that is, when the account is hot
AND no failover account can take the work. If delegation is possible, the
session keeps working and hands new work to the other account instead.

The first time a session sees a nap, it gets the full pause protocol:
checkpoint, schedule a resume, tell the user, end the turn. After that it
gets a short reminder until the resume time passes. A record per session
keeps the two apart and lets `baton naps` list what is waiting.
"""
import json
import time
from datetime import datetime

from . import accounts, config, usage

LONG, SHORT = "long", "short"


def _dir():
    return config.state_dir() / "naps"


def record_path(session_id):
    return _dir() / f"{session_id}.json"


def checkpoint_path(session_id):
    return config.state_dir() / "checkpoints" / f"{session_id}.md"


def load(session_id):
    try:
        return json.loads(record_path(session_id).read_text())
    except (OSError, ValueError):
        return None


def clear(session_id):
    """The account has room again (or work moved): forget the nap."""
    if session_id:
        record_path(session_id).unlink(missing_ok=True)


def enter(session_id, decision, event):
    """Record the nap. Returns LONG for the first notice in a window, else SHORT."""
    rec = load(session_id)
    now = time.time()
    if rec and _ts(rec.get("resume_at")) > now:
        return SHORT, rec
    rec = {
        "session_id": session_id,
        "account": decision.account,
        "cwd": event.get("cwd"),
        "transcript_path": event.get("transcript_path"),
        "checkpoint": str(checkpoint_path(session_id)),
        "resume_at": decision.resume_at,
        "reason": decision.reason,
        "harness": "t3" if accounts.under_t3() else "claude-code",
        "announced_at": now,
    }
    p = record_path(session_id)
    p.parent.mkdir(parents=True, exist_ok=True)
    checkpoint_path(session_id).parent.mkdir(parents=True, exist_ok=True)
    p.write_text(json.dumps(rec, indent=1))
    return LONG, rec


def _ts(iso):
    t = usage.parse_time(iso)
    return t.timestamp() if t else 0


def local(iso):
    t = usage.parse_time(iso)
    return t.astimezone() if t else None


def resume_prompt(rec):
    return (f"claude-baton: the usage pause is over. Read the checkpoint at {rec['checkpoint']} "
            f"and continue the work from where it left off. If claude-baton reports again that "
            f"no account has room, follow its instructions again.")


def schedule_step(rec):
    """How to schedule the wake-up in the tool this session runs in."""
    when = local(rec["resume_at"])
    prompt = resume_prompt(rec)
    if rec["harness"] == "t3":
        return ("Schedule the resume with the T3 schedule_task tool (load it with ToolSearch if it "
                "is deferred): schedule = {\"type\": \"once\", \"runAt\": \"" + rec["resume_at"] + "\"}, "
                "bindToCurrentThread = true, title = \"Resume after usage pause\", prompt = "
                + json.dumps(prompt) + ".")
    cron = f"{when.minute} {when.hour} {when.day} {when.month} *"
    return ("Schedule the resume with the CronCreate tool (load it with ToolSearch if it is "
            "deferred): cron = \"" + cron + "\", recurring = false, prompt = " + json.dumps(prompt)
            + ". That wake-up lives only while this session runs. If you cannot schedule it, "
            "tell the user to send any message after the resume time.")


def long_text(rec):
    when = local(rec["resume_at"])
    stamp = when.strftime("%Y-%m-%d %H:%M %Z") if when else rec["resume_at"]
    return "\n".join([
        f"[claude-baton] PAUSE: {rec['reason']}. No account can take the work, so pause until {stamp}.",
        "1. Finish or safely stop the current step. Do not start new work.",
        f"2. Write a checkpoint to {rec['checkpoint']}: the work done, the current state, and the "
        "exact next steps, so that the work can continue cold.",
        f"3. {schedule_step(rec)}",
        f"4. Tell the user that you are pausing until {stamp}, then end your turn.",
    ])


def short_text(rec):
    when = local(rec["resume_at"])
    stamp = when.strftime("%H:%M %Z") if when else rec["resume_at"]
    return (f"[claude-baton] Usage pause until {stamp} (checkpoint: {rec['checkpoint']}). "
            "If the checkpoint and the scheduled resume are done, end your turn now.")


def listing():
    out = []
    for p in sorted(_dir().glob("*.json")) if _dir().exists() else []:
        try:
            rec = json.loads(p.read_text())
        except (OSError, ValueError):
            continue
        rec["checkpoint_written"] = bool(rec.get("checkpoint")) and \
            __import__("pathlib").Path(rec["checkpoint"]).exists()
        out.append(rec)
    return out


def clear_due():
    """Delete records whose resume time passed. Returns how many."""
    n = 0
    for rec in listing():
        if _ts(rec.get("resume_at")) <= time.time():
            clear(rec["session_id"])
            n += 1
    return n


def fmt_ts(ts):
    return datetime.fromtimestamp(ts).strftime("%Y-%m-%d %H:%M") if ts else "-"
