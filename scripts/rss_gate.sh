#!/usr/bin/env bash
# RSS gate: launch rustfinderd headless against a scratch tree and assert its
# resident set stays under the 120 MB idle budget from the spec.
# Usage: scripts/rss_gate.sh [path-to-rustfinderd] [budget_mb]
set -euo pipefail

BIN="${1:-target/release/rustfinderd}"
BUDGET_MB="${2:-120}"
TMP="$(mktemp -d)"
ROOT="$TMP/root"; SOCK="$TMP/rustfinderd.sock"; IDX="$TMP/index"
mkdir -p "$ROOT/sub"
printf 'hello' > "$ROOT/readme.txt"
printf 'x' > "$ROOT/sub/photo.png"

cleanup() { kill "${PID:-}" 2>/dev/null || true; rm -rf "$TMP"; }
trap cleanup EXIT

"$BIN" --root "$ROOT" --index-dir "$IDX" --socket "$SOCK" &
PID=$!

# Wait (bounded) until the socket appears.
for _ in $(seq 1 50); do
  [ -S "$SOCK" ] && break
  sleep 0.2
done
[ -S "$SOCK" ] || { echo "FAIL: daemon socket never appeared"; exit 1; }
sleep 2  # let the initial index settle

# RSS in KB on both Linux and macOS via ps.
RSS_KB="$(ps -o rss= -p "$PID" | tr -d ' ')"
BUDGET_KB=$((BUDGET_MB * 1024))
echo "rustfinderd RSS: ${RSS_KB} KB (budget ${BUDGET_KB} KB)"
if [ -z "$RSS_KB" ] || [ "$RSS_KB" -ge "$BUDGET_KB" ]; then
  echo "FAIL: RSS gate exceeded (${RSS_KB} KB >= ${BUDGET_KB} KB)"
  exit 1
fi
echo "PASS: RSS gate"
