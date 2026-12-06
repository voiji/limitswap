"""Add or remove the baton hooks in a Claude Code settings.json.

Each baton hook entry carries the marker below, so uninstall removes only
baton's entries and a second install replaces them instead of adding copies.
"""
import json
import shutil
import sys
import time
from pathlib import Path

from . import accounts, config

MARKER = "claude-baton"
EVENTS = {
    "PreToolUse": ("Agent|Task|mcp__t3-code__delegate_task", "pretool"),
    "PostToolUse": (None, "post"),
    "PostToolUseFailure": (None, "post"),
    "UserPromptSubmit": (None, "prompt"),
}


def _command(kind):
    exe = shutil.which("baton") or f"{sys.executable} -m baton"
    return f"{exe} hook {kind} # {MARKER}"


def _strip(settings):
    hooks = settings.get("hooks") or {}
    for event in list(hooks):
        kept = []
        for group in hooks[event]:
            group["hooks"] = [h for h in group.get("hooks", []) if MARKER not in h.get("command", "")]
            if group["hooks"]:
                kept.append(group)
        if kept:
            hooks[event] = kept
        else:
            del hooks[event]
    return settings


def apply(config_dir, uninstall=False):
    # Write through symlinks: several config folders often share one
    # settings.json, and replacing a link with a file would split them.
    path = (Path(config_dir).expanduser() / "settings.json").resolve()
    settings = json.loads(path.read_text()) if path.exists() else {}
    if path.exists():
        backup = path.with_name(f"settings.json.baton-backup-{time.strftime('%Y%m%d%H%M%S')}")
        shutil.copy2(path, backup)
    settings = _strip(settings)
    if not uninstall:
        hooks = settings.setdefault("hooks", {})
        for event, (matcher, kind) in EVENTS.items():
            group = {"hooks": [{"type": "command", "command": _command(kind), "timeout": 20}]}
            if matcher:
                group = {"matcher": matcher, **group}
            hooks.setdefault(event, []).append(group)
    tmp = path.with_suffix(".baton.tmp")
    tmp.write_text(json.dumps(settings, indent=2) + "\n")
    tmp.replace(path)
    return path


def cmd(args):
    dirs = args.config_dirs or [str(a.config_dir) for a in accounts.configured(config.load())]
    if not dirs:
        print("baton: no config folders given and none configured; run `baton init --write`", file=sys.stderr)
        return 2
    seen = set()
    for d in dirs:
        real = (Path(d).expanduser() / "settings.json").resolve()
        if real in seen:
            continue
        seen.add(real)
        path = apply(d, args.uninstall)
        print(f"{'removed from' if args.uninstall else 'installed in'} {path}")
    return 0
