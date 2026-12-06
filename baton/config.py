"""Configuration: which accounts exist, thresholds, and failover rules.

The configuration file is plain JSON at $BATON_CONFIG, or
~/.config/claude-baton/config.json. `baton init` writes a first version.
"""
import json
import os
from pathlib import Path

HOME = Path.home()


def config_path():
    env = os.environ.get("BATON_CONFIG")
    return Path(env).expanduser() if env else HOME / ".config" / "claude-baton" / "config.json"


def state_dir():
    """Where usage readings and locks live (one file per account UUID)."""
    env = os.environ.get("BATON_STATE_DIR")
    return Path(env).expanduser() if env else HOME / ".cache" / "claude-baton"


DEFAULTS = {
    # An account counts as hot at or above these percentages.
    "threshold_pct": 85,
    "weekly_threshold_pct": 95,
    # Seconds between endpoint calls for one account. The endpoint rate-limits
    # frequent polling, so every reader shares one throttled reading.
    "poll_interval_s": 120,
    # A reading younger than this is used as is.
    "fresh_s": 600,
    # Between fresh_s and stale_s, a high reading still counts as hot.
    # Older than stale_s, the reading counts as unknown.
    "stale_s": 3600,
    # name -> {"config_dir": path}
    "accounts": {},
    # name -> [names it may hand work to]. Empty means no failover at all.
    "failover": {},
    # name -> T3 providerInstanceId. Filled from T3 settings when absent.
    "t3_providers": {},
}


def load():
    cfg = dict(DEFAULTS)
    try:
        with open(config_path()) as f:
            cfg.update(json.load(f))
    except FileNotFoundError:
        pass
    return cfg


def save(cfg):
    path = config_path()
    path.parent.mkdir(parents=True, exist_ok=True)
    tmp = path.with_suffix(".tmp")
    tmp.write_text(json.dumps(cfg, indent=2) + "\n")
    tmp.replace(path)
    return path
