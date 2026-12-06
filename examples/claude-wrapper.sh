#!/usr/bin/env bash
# A drop-in `claude` wrapper for any harness that starts Claude Code as a
# command (pi, scripts, CI). It starts each NEW conversation on the account
# claude-baton picks, and keeps the account on a resume.
#
# Use: put this first on PATH as `claude`, or point your harness at it.
# Set CLAUDE_CONFIG_DIR to the account you normally use; default ~/.claude.
set -uo pipefail

DIR="${CLAUDE_CONFIG_DIR:-$HOME/.claude}"
SELF="$(cd "$(dirname "$0")" && pwd -P)/$(basename "$0")"
REAL="${CLAUDE_REAL_BIN:-}"
if [ -z "$REAL" ]; then
  for c in $(type -aP claude); do
    [ "$(cd "$(dirname "$c")" && pwd -P)/$(basename "$c")" != "$SELF" ] && { REAL="$c"; break; }
  done
fi
[ -n "$REAL" ] || { echo "claude-baton wrapper: no real claude found; set CLAUDE_REAL_BIN" >&2; exit 78; }

case " $* " in
  *" --resume "*|*" -r "*|*" --continue "*|*" -c "*) ;;   # resume: keep the account
  *)
    if command -v baton >/dev/null 2>&1; then
      PICKED="$(baton pick --config-dir "$DIR" --print-dir 2>/dev/null)" || PICKED=""
      if [ -n "$PICKED" ] && [ "$PICKED" != "$DIR" ]; then
        echo "claude-baton: $DIR is near its limit; using $PICKED" >&2
        DIR="$PICKED"
      fi
    fi ;;
esac

CLAUDE_CONFIG_DIR="$DIR" exec "$REAL" "$@"
