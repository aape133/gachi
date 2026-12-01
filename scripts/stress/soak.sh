#!/bin/bash
# sh scripts/stress/soak.sh <rounds> : the built app opening and leaving a room over and
# over (three times a round), with what the process holds after each few rounds: handles,
# threads, memory. Something that climbs with every room and never comes back is a leak.
# Opens rooms on the real server and the real audio device; records nothing.
HERE="$(cd "$(dirname "$0")" && pwd)"
ROOT="$(cd "$HERE/../.." && pwd)"
ROUNDS=${1:-20}
if [ "$(powershell -NoProfile -Command "(Get-Process gachi -ErrorAction SilentlyContinue | Measure-Object).Count")" != "0" ]; then
  echo "a gachi is running: not started"; exit 2
fi
WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS=--remote-debugging-port=9333 "$ROOT/target/release/gachi.exe" >/dev/null 2>&1 &
for i in $(seq 1 15); do curl -s -m 2 http://127.0.0.1:9333/json >/dev/null && break; sleep 1; done
sleep 3
holds() {
  powershell -NoProfile -Command "\$p = Get-Process gachi | Where-Object { \$_.Path -like '*\\target\\release\\gachi.exe' }; '{0,4} rooms | handles {1,5} | threads {2,3} | private {3,6:N1} MB | working set {4,6:N1} MB' -f $1, \$p.HandleCount, \$p.Threads.Count, (\$p.PrivateMemorySize64 / 1MB), (\$p.WorkingSet64 / 1MB)"
}
holds 0
for r in $(seq 1 "$ROUNDS"); do
  node "$HERE/cycle.mjs" 3 >/dev/null 2>&1 || { echo "the app does not answer (round $r)"; break; }
  if [ $((r % 4)) = 0 ] || [ "$r" = 1 ]; then holds $((r * 3)); fi
done
# (idle for a while: what is let go late is let go by now)
sleep 20; holds "$((ROUNDS * 3))"
powershell -NoProfile -ExecutionPolicy Bypass -File "$(cygpath -w "$HERE/stop.ps1")"
L="$APPDATA/app.gachi.desktop/logs"; F="$L/$(ls -t "$L" | head -1)"
echo "rooms opened: $(grep -c 'room code opened' "$F"), errors: $(grep -ci ' ERROR \|panic\|crash' "$F"), warnings: $(grep -c ' WARN ' "$F")"
