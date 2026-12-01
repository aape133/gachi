#!/bin/bash
# sh scripts/stress/run.sh <seed> <actions> [--no-rec] : the built app (npx tauri build --no-bundle in
# app/) under random actions, see stress.mjs. Says how the app's process ended if it did,
# and what its log holds of warnings and errors. Not while a gachi is running: the app is
# one instance, and this one would only hand over to it.
HERE="$(cd "$(dirname "$0")" && pwd)"
ROOT="$(cd "$HERE/../.." && pwd)"
SEED=${1:-1}; N=${2:-150}
if [ "$(powershell -NoProfile -Command "(Get-Process gachi -ErrorAction SilentlyContinue | Measure-Object).Count")" != "0" ]; then
  echo "a gachi is running: not started"; exit 2
fi
WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS=--remote-debugging-port=9333 "$ROOT/target/release/gachi.exe" >/dev/null 2>&1 &
PID=$!
for i in $(seq 1 15); do curl -s -m 2 http://127.0.0.1:9333/json >/dev/null && break; sleep 1; done
sleep 2
node "$HERE/stress.mjs" "$SEED" "$N" $3 2>&1 | tail -n 3
sleep 2
if kill -0 $PID 2>/dev/null; then
  echo "app still running after seed $SEED"
else
  wait $PID; echo "APP GONE, exit code $?"
fi
# (the app if it is still up, and the WebView2 processes it leaves: see stop.ps1)
powershell -NoProfile -ExecutionPolicy Bypass -File "$(cygpath -w "$HERE/stop.ps1")"
L="$APPDATA/app.gachi.desktop/logs"; F="$L/$(ls -t "$L" | head -1)"
echo "engines started: $(grep -c 'audio engine started' "$F"), errors: $(grep -ci ' ERROR \|panic\|crash' "$F"), warnings: $(grep -c ' WARN ' "$F")"
grep -i ' ERROR \|panic\|crash' "$F" | cut -c1-200 | head -5
