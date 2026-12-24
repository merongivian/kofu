#!/bin/sh
# Download the visual novel engines' iOS builds from their forks' GitHub
# releases (made with package-engines.sh) and install them into the iOS
# project, as install-krkr2.sh / install-onscripter.sh do from local builds.
# For building Kofu without building the engines (CI does this).
#   scripts/fetch-engines.sh
# The versions: KRKR2_RELEASE / ONS_RELEASE (release tags), or whole URLs in
# KRKR2_ZIP / ONS_ZIP.
set -e
cd "$(dirname "$0")/.."
KRKR2_RELEASE=${KRKR2_RELEASE:-kofu-ios-1}
ONS_RELEASE=${ONS_RELEASE:-kofu-ios-1}
KRKR2_ZIP=${KRKR2_ZIP:-https://github.com/merongivian/krkr2/releases/download/$KRKR2_RELEASE/krkr2-ios.zip}
ONS_ZIP=${ONS_ZIP:-https://github.com/merongivian/OnscripterYuri/releases/download/$ONS_RELEASE/ons-embed-ios.zip}
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir -p "$work/krkr2/out/ios" "$work/ons/build/embed-ios"
curl -fsSL "$KRKR2_ZIP" -o "$work/krkr2.zip"
curl -fsSL "$ONS_ZIP" -o "$work/ons.zip"
unzip -q "$work/krkr2.zip" -d "$work/krkr2/out/ios"
unzip -q "$work/ons.zip" -d "$work/ons/build/embed-ios"
scripts/install-krkr2.sh "$work/krkr2"
scripts/install-onscripter.sh "$work/ons"
