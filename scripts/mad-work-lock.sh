#!/usr/bin/env bash
# Concurrent-session guard for improvement agents working on this tree.
#
# Observed failure mode (2026-12-14): a parallel agent session committed
# another session's half-done work mid-edit (abfe50a) and left the tree
# uncompilable. A lockfile alone is not enough — the committing session must
# also verify `cargo test` passes (see .githooks/pre-commit) — but the lock
# makes double-entry loud instead of silent.
#
# Usage:
#   scripts/mad-work-lock.sh acquire   # take the lock (fails if held live)
#   scripts/mad-work-lock.sh heartbeat # refresh the mtime (long sessions)
#   scripts/mad-work-lock.sh release   # drop the lock
#   scripts/mad-work-lock.sh status    # who holds it (pid + age)
#
# The lock is `.mad-work.lock` (git-ignored) holding the pid and a heartbeat
# mtime. A lock older than STALE_SECS with a dead pid is reclaimed.
set -euo pipefail

cd "$(git rev-parse --show-toplevel)"
LOCK=".mad-work.lock"
STALE_SECS=900

case "${1:-status}" in
    acquire)
        if [[ -e "$LOCK" ]]; then
            pid=$(cat "$LOCK" 2>/dev/null || echo "?")
            age=$(( $(date +%s) - $(stat -c %Y "$LOCK" 2>/dev/null || echo 0) ))
            if kill -0 "$pid" 2>/dev/null && [[ "$age" -lt "$STALE_SECS" ]]; then
                echo "locked: pid $pid (heartbeat ${age}s ago) — another session is working" >&2
                exit 1
            fi
            echo "reclaiming stale lock (pid $pid, ${age}s old)" >&2
        fi
        echo $$ > "$LOCK"
        echo "acquired $LOCK (pid $$)"
        ;;
    heartbeat)
        [[ -e "$LOCK" ]] || { echo "no lock held" >&2; exit 1; }
        touch "$LOCK"
        ;;
    release)
        rm -f "$LOCK"
        echo "released $LOCK"
        ;;
    status)
        if [[ -e "$LOCK" ]]; then
            pid=$(cat "$LOCK" 2>/dev/null || echo "?")
            age=$(( $(date +%s) - $(stat -c %Y "$LOCK" 2>/dev/null || echo 0) ))
            alive=dead
            kill -0 "$pid" 2>/dev/null && alive=alive
            echo "locked by pid $pid ($alive, heartbeat ${age}s ago)"
        else
            echo "unlocked"
        fi
        ;;
    *)
        echo "usage: $0 {acquire|heartbeat|release|status}" >&2
        exit 2
        ;;
esac