#!/bin/sh
# Copy the ONScripter engine (NScripter games) into the iOS project. It's
# built from https://github.com/merongivian/OnscripterYuri (branch
# embedded_ios_build) with platforms/embed/build-deps.sh ios, then
# platforms/embed/package.sh; its library
# is linked (gen/apple/project.yml). Git-ignored. It draws text with KrKr2's
# bundled font (scripts/install-krkr2.sh).
#   scripts/install-onscripter.sh [path/to/onscripter]
set -e
cd "$(dirname "$0")/.."
ONS=${1:-../../onscripter}
DIST="$ONS/build/embed-ios/dist"
APPLE=src-tauri/gen/apple
[ -f "$DIST/libons_embed.a" ] || { echo "No iOS engine build at $DIST (run platforms/embed/package.sh there)"; exit 1; }
mkdir -p "$APPLE/Externals/onscripter"
cp "$DIST/libons_embed.a" "$APPLE/Externals/onscripter/"
echo "ONScripter installed into $APPLE"
