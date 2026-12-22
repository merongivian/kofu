#!/bin/sh
# Copy the ONScripter engine (NScripter games; iOS build, see the onscripter
# repository's platforms/kofu/package.sh) into the iOS project: its library
# is linked (gen/apple/project.yml). Git-ignored. It draws text with KrKr2's
# bundled font (scripts/install-krkr2.sh).
#   scripts/install-onscripter.sh [path/to/onscripter]
set -e
cd "$(dirname "$0")/.."
ONS=${1:-../../onscripter}
DIST="$ONS/out/ios/dist"
APPLE=src-tauri/gen/apple
[ -f "$DIST/libons_kofu.a" ] || { echo "No iOS engine build at $DIST (run platforms/kofu/package.sh there)"; exit 1; }
mkdir -p "$APPLE/Externals/onscripter"
cp "$DIST/libons_kofu.a" "$APPLE/Externals/onscripter/"
echo "ONScripter installed into $APPLE"
