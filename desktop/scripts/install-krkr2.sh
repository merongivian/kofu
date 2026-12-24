#!/bin/sh
# Copy the KrKr2 engine into the iOS project. It's built from
# https://github.com/merongivian/krkr2 (branch ios), then
# platforms/ios/package.sh there; its libraries are linked
# (gen/apple/project.yml) and its fonts/locale bundled as the app's krkr2/
# folder. Both are git-ignored.
#   scripts/install-krkr2.sh [path/to/krkr2]
set -e
cd "$(dirname "$0")/.."
KRKR2=${1:-../../krkr2}
DIST="$KRKR2/out/ios/dist"
APPLE=src-tauri/gen/apple
[ -f "$DIST/libkrkr2_ios.a" ] || { echo "No iOS engine build at $DIST (run platforms/ios/package.sh there)"; exit 1; }
mkdir -p "$APPLE/Externals/krkr2"
cp "$DIST/libkrkr2_ios.a" "$DIST/libkrkr2_plugins.a" "$APPLE/Externals/krkr2/"
rm -rf "$APPLE/krkr2"
cp -R "$DIST/resources" "$APPLE/krkr2"
echo "KrKr2 installed into $APPLE"
