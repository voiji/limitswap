#!/usr/bin/env bash
# Run the Python version of claude-baton (from git history) and the Rust binary on the same
# scenarios and compare their output. Each run gets its own copy of a fake
# home, so side effects cannot leak between runs.
#
# Use: tests/parity.sh
#   LIMITSWAP_PY_REF  git commit that holds the Python version (default v0.1-python)
#   LIMITSWAP_PY      Python interpreter (default: the python3 on PATH)
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cargo build --release -q --manifest-path "$ROOT/Cargo.toml"
RUST="$ROOT/target/release/limitswap"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT
FAIL=0

# The Python version, unpacked from git history.
PY_SRC="$WORK/python"
mkdir -p "$PY_SRC"
git -C "$ROOT" archive "${LIMITSWAP_PY_REF:-v0.1-python}" baton | tar -x -C "$PY_SRC"
# A Python that does not depend on HOME (an asdf shim does, and HOME changes below).
PY="${LIMITSWAP_PY:-$(python3 -c 'import sys;print(sys.executable)')}"

# A fake home: two accounts with known UUIDs, a T3 settings file, a config.
seed() { # <dir> <work_pct> <personal_pct> <failover: yes|no>
  local h="$1/home" now
  now="$(python3 -c 'import time;print(time.time())')"
  mkdir -p "$h/.claude-work" "$h/.claude-personal" "$1/state/usage"
  echo '{"oauthAccount":{"accountUuid":"uuid-work"}}' >"$h/.claude-work/.claude.json"
  echo '{"oauthAccount":{"accountUuid":"uuid-personal"}}' >"$h/.claude-personal/.claude.json"
  echo "{\"providerInstances\":{\"cw\":{\"driver\":\"claudeAgent\",\"config\":{\"homePath\":\"$h/.claude-work\"}},\"cp\":{\"driver\":\"claudeAgent\",\"config\":{\"homePath\":\"$h/.claude-personal\"}}}}" >"$1/t3.json"
  local fo='{}'
  [ "$4" = yes ] && fo='{"work":["personal"],"personal":["work"]}'
  echo "{\"accounts\":{\"work\":{\"config_dir\":\"$h/.claude-work\"},\"personal\":{\"config_dir\":\"$h/.claude-personal\"}},\"failover\":$fo}" >"$1/config.json"
  echo "{\"source\":\"endpoint\",\"pct\":$2,\"weekly_pct\":40,\"resets_at\":\"2999-01-01T12:00:00+00:00\",\"fetched_at\":$now}" >"$1/state/usage/uuid-work.json"
  echo "{\"source\":\"endpoint\",\"pct\":$3,\"weekly_pct\":50,\"resets_at\":\"2999-01-01T09:00:00Z\",\"fetched_at\":$now}" >"$1/state/usage/uuid-personal.json"
}

run() { # <py|rs> <scenario dir> <extra env...> -- <args...>
  local impl="$1" dir="$2"; shift 2
  local envs=()
  while [ "$1" != -- ]; do envs+=("$1"); shift; done; shift
  local copy="$WORK/run-$impl"; rm -rf "$copy"; cp -R "$dir" "$copy"
  local cmd=("$RUST") cwd="$ROOT"
  [ "$impl" = py ] && cmd=("$PY" -m baton) && cwd="$PY_SRC"
  # The Python version reads BATON_* and the Rust version reads LIMITSWAP_*.
  # The Python messages say claude-baton: map that to the new name.
  # Clear this shell's T3 and Claude variables so they cannot leak into a run.
  (cd "$cwd" && env -u CLAUDE_CODE_ENTRYPOINT -u T3CODE_THREAD_ID -u CLAUDE_CONFIG_DIR \
    HOME="$copy/home" BATON_CONFIG="$copy/config.json" BATON_STATE_DIR="$copy/state" \
    BATON_T3_SETTINGS="$copy/t3.json" LIMITSWAP_CONFIG="$copy/config.json" \
    LIMITSWAP_STATE_DIR="$copy/state" LIMITSWAP_T3_SETTINGS="$copy/t3.json" \
    "${envs[@]}" "${cmd[@]}" "$@" 2>/dev/null | sed -e "s#$copy#<DIR>#g" -e 's#claude-baton#limitswap#g') || true
}

# Compare JSON by value: 95 and 95.0 are the same number to any reader.
# age_s is left out: the clock can tick between the two runs.
norm() { python3 -c 'import sys,json
def n(v):
    if isinstance(v,float) and v.is_integer(): return int(v)
    if isinstance(v,dict): return {k:n(x) for k,x in v.items() if k != "age_s"}
    if isinstance(v,list): return [n(x) for x in v]
    return v
t=sys.stdin.read().strip()
try: print(json.dumps(n(json.loads(t)),sort_keys=True))
except ValueError: print(t)'; }

check() { # <name> <scenario> <stdin> <env...> -- <args...>
  local name="$1" dir="$2" input="$3"; shift 3
  local a b
  a="$(printf '%s' "$input" | run py "$dir" "$@" | norm)"
  b="$(printf '%s' "$input" | run rs "$dir" "$@" | norm)"
  if [ -z "$a" ] && [ -z "$b" ]; then echo "  same  $name (both silent)"
  elif [ "$a" = "$b" ]; then echo "  same  $name"
  else echo "  DIFF  $name"; echo "    python: ${a:0:400}"; echo "    rust:   ${b:0:400}"; FAIL=1; fi
}

for s in "cool:20:30:yes" "switch:95:20:yes" "nap-nofail:95:20:no" "nap-allhot:95:97:yes"; do
  IFS=: read -r name w p f <<<"$s"
  d="$WORK/$name"; mkdir -p "$d"; seed "$d" "$w" "$p" "$f"
  H="$d/home"
  echo "scenario $name (work $w%, personal $p%, failover $f)"
  check "pick work" "$d" "" X=1 -- pick --account work
  check "pick --print-dir" "$d" "" X=1 -- pick --config-dir "$H/.claude-work" --print-dir
  check "status --cached --json" "$d" "" X=1 -- status --cached --json
  check "hook pretool Agent (T3)" "$d" '{"tool_name":"Agent","session_id":"s"}' CLAUDE_CONFIG_DIR="$H/.claude-work" CLAUDE_CODE_ENTRYPOINT=t3-code -- hook pretool
  check "hook pretool Agent (plain)" "$d" '{"tool_name":"Agent","session_id":"s"}' CLAUDE_CONFIG_DIR="$H/.claude-work" -- hook pretool
  check "hook pretool delegate->cp" "$d" '{"tool_name":"mcp__t3-code__delegate_task","tool_input":{"target":{"providerInstanceId":"cp"}},"session_id":"s"}' CLAUDE_CONFIG_DIR="$H/.claude-work" CLAUDE_CODE_ENTRYPOINT=t3-code -- hook pretool
  check "hook post (T3)" "$d" '{"session_id":"s","cwd":"/x"}' CLAUDE_CONFIG_DIR="$H/.claude-work" CLAUDE_CODE_ENTRYPOINT=t3-code -- hook post
  check "hook prompt (plain)" "$d" '{"session_id":"s","cwd":"/x"}' CLAUDE_CONFIG_DIR="$H/.claude-work" -- hook prompt
  check "hook post failure event" "$d" '{"session_id":"s","hook_event_name":"PostToolUseFailure"}' CLAUDE_CONFIG_DIR="$H/.claude-work" -- hook post
done
[ "$FAIL" = 0 ] && echo "parity: all outputs match" || { echo "parity: differences found"; exit 1; }
