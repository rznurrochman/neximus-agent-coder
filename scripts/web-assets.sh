#!/usr/bin/env bash
# Copies the web UI (web/) its third-party libraries from the legacy app's node_modules into web/vendor, as the old
# Node server served them: xterm.js (terminals) and CodeMirror 6 (editors). Run after updating them in legacy/.
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
NM="$ROOT/legacy/node_modules"
OUT="$ROOT/web/vendor"
[ -d "$NM/@xterm/xterm" ] || { echo "No $NM: run npm install in legacy/ first." >&2; exit 1; }
rm -rf "$OUT/xterm" "$OUT/xterm-addon-fit" "$OUT/xterm-addon-webgl" "$OUT/cm6" "$OUT/nx-sql" "$OUT/novnc"
mkdir -p "$OUT/cm6"
cp -r "$NM/@xterm/xterm" "$OUT/xterm"
cp -r "$NM/@xterm/addon-fit" "$OUT/xterm-addon-fit"
cp -r "$NM/@xterm/addon-webgl" "$OUT/xterm-addon-webgl"
for name in @codemirror @lezer @marijn style-mod w3c-keyname crelt; do
  cp -r "$NM/$name" "$OUT/cm6/$name"
done
# the SQL splitter the page shares with the old server
mkdir -p "$OUT/nx-sql"
cp "$ROOT/legacy/server/sql/shared/split.js" "$OUT/nx-sql/split.js"
# noVNC (the screens of the VMs and Remote Access pages): its ES modules (1.7.0 is the first npm release with them)
# and the pako they import
[ -d "$NM/@novnc/novnc/core" ] || { echo "No noVNC in $NM: run npm install in legacy/ first." >&2; exit 1; }
mkdir -p "$OUT/novnc"
cp -r "$NM/@novnc/novnc/core" "$NM/@novnc/novnc/vendor" "$NM/@novnc/novnc/LICENSE.txt" "$OUT/novnc/"
# only what the browser loads: no sources maps of tests, no type declarations
find "$OUT" \( -name "*.d.ts" -o -name "*.d.cts" -o -name "*.d.mts" -o -name "*.map" -o -name "*.md" -o -name "test" -o -name "__tests__" \) -prune -exec rm -rf {} + 2>/dev/null || true
echo "web/vendor: $(du -sh "$OUT" | cut -f1)"
