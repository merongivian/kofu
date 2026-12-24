#!/bin/sh
# Zip the visual novel engines' iOS builds, to upload to each fork's GitHub
# release (fetch-engines.sh downloads them; CI builds Kofu with them):
#   dist-engines/krkr2-ios.zip       from https://github.com/merongivian/krkr2 (branch ios)
#   dist-engines/ons-embed-ios.zip   from https://github.com/merongivian/OnscripterYuri (branch embedded_ios_build)
# Each holds its engine's dist folder (libraries, header, resources) and
# license.
#   scripts/package-engines.sh [path/to/krkr2] [path/to/onscripter]
set -e
cd "$(dirname "$0")/.."
KRKR2=${1:-../../krkr2}
ONS=${2:-../../onscripter}
OUT=$PWD/dist-engines
mkdir -p "$OUT"
pack() {
  dist=$1; license=$2; zip=$3
  [ -d "$dist" ] || { echo "No build at $dist"; exit 1; }
  rm -f "$OUT/$zip"
  stage=$(mktemp -d)
  cp -R "$dist" "$stage/dist"
  cp "$license" "$stage/dist/LICENSE"
  (cd "$stage" && zip -qry "$OUT/$zip" dist)
  rm -rf "$stage"
  echo "$OUT/$zip ($(du -h "$OUT/$zip" | cut -f1))"
}
pack "$KRKR2/out/ios/dist" "$KRKR2/LICENSE" krkr2-ios.zip
pack "$ONS/build/embed-ios/dist" "$ONS/LICENSE" ons-embed-ios.zip
