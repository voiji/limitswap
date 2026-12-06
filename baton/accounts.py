"""Accounts: map a Claude Code config folder to an account and its token.

Claude Code keeps one login per config folder (CLAUDE_CONFIG_DIR, default
~/.claude). Two folders can hold the same login, so everything downstream is
keyed by the account UUID, never by the folder.
"""
import hashlib
import json
import os
import subprocess
import sys
import time
from dataclasses import dataclass
from pathlib import Path

from . import config

DEFAULT_DIR = config.HOME / ".claude"
KEYCHAIN_PREFIX = "Claude Code-credentials"
IS_MAC = sys.platform == "darwin"


def norm(path):
    return Path(os.path.expanduser(str(path))).resolve(strict=False)


@dataclass
class Account:
    name: str
    config_dir: Path

    @property
    def is_default(self):
        return norm(self.config_dir) == norm(DEFAULT_DIR)

    @property
    def state_file(self):
        # Claude Code keeps ~/.claude.json outside the folder for the default
        # folder, and <dir>/.claude.json inside it for any other folder.
        return config.HOME / ".claude.json" if self.is_default else self.config_dir / ".claude.json"

    @property
    def keychain_service(self):
        if self.is_default:
            return KEYCHAIN_PREFIX
        digest = hashlib.sha256(str(self.config_dir).encode()).hexdigest()[:8]
        return f"{KEYCHAIN_PREFIX}-{digest}"

    def uuid(self):
        try:
            with open(self.state_file) as f:
                return (json.load(f).get("oauthAccount") or {}).get("accountUuid")
        except (OSError, ValueError):
            return None

    def access_token(self):
        """The stored access token if it is still valid, else None.

        Read only. Never refresh: a refresh rotates the refresh token and can
        log out the Claude Code session that owns it.
        """
        try:
            if IS_MAC:
                raw = subprocess.run(
                    ["security", "find-generic-password", "-s", self.keychain_service, "-w"],
                    capture_output=True, text=True, timeout=10).stdout.strip()
            else:
                raw = (self.config_dir / ".credentials.json").read_text()
            oauth = json.loads(raw).get("claudeAiOauth") or {}
        except (OSError, ValueError, subprocess.SubprocessError):
            return None
        tok, exp = oauth.get("accessToken"), oauth.get("expiresAt") or 0
        return tok if tok and exp > time.time() * 1000 + 60_000 else None


def configured(cfg):
    """Accounts named in the configuration, in configuration order."""
    return [Account(n, norm(a["config_dir"])) for n, a in cfg.get("accounts", {}).items()]


def by_name(cfg, name):
    for a in configured(cfg):
        if a.name == name:
            return a
    return None


def by_config_dir(cfg, path):
    path = norm(path or DEFAULT_DIR)
    for a in configured(cfg):
        if a.config_dir == path:
            return a
    return None


def current(cfg):
    """The account of the running Claude Code process, from CLAUDE_CONFIG_DIR.

    A folder that is not configured but holds the same login as a configured
    one (for example ~/.claude next to ~/.claude-work) maps to that account.
    """
    path = os.environ.get("CLAUDE_CONFIG_DIR")
    hit = by_config_dir(cfg, path)
    if hit:
        return hit
    uuid = Account("?", norm(path or DEFAULT_DIR)).uuid()
    return next((a for a in configured(cfg) if uuid and a.uuid() == uuid), None)


def discover():
    """Config folders on this machine that hold a login: ~/.claude, ~/.claude-*."""
    found = []
    for d in [DEFAULT_DIR] + sorted(config.HOME.glob(".claude-*")):
        if not d.is_dir():
            continue
        name = "default" if d == DEFAULT_DIR else d.name[len(".claude-"):]
        acct = Account(name, norm(d))
        if acct.uuid():
            found.append(acct)
    return found


# ------------------------------------------------------------------ T3

def t3_settings_path():
    env = os.environ.get("BATON_T3_SETTINGS")
    return Path(env).expanduser() if env else config.HOME / ".t3" / "userdata" / "settings.json"


def t3_providers(cfg):
    """account name -> T3 providerInstanceId.

    The configuration wins. Otherwise read T3's settings: each `claudeAgent`
    provider instance names its config folder in `config.homePath`.
    """
    mapping = dict(cfg.get("t3_providers") or {})
    try:
        with open(t3_settings_path()) as f:
            instances = json.load(f).get("providerInstances") or {}
    except (OSError, ValueError):
        return mapping
    for inst_id, inst in instances.items():
        if inst.get("driver") != "claudeAgent" or inst.get("enabled") is False:
            continue
        home = (inst.get("config") or {}).get("homePath") or str(DEFAULT_DIR)
        acct = by_config_dir(cfg, home)
        if acct and acct.name not in mapping:
            mapping[acct.name] = inst_id
    return mapping


def under_t3():
    return os.environ.get("CLAUDE_CODE_ENTRYPOINT") == "t3-code" or "T3CODE_THREAD_ID" in os.environ
