#!/usr/bin/env bash
# Package the ad-hoc signed app for manual Actions downloads.
set -euo pipefail

bundle=${1:?expected Tauri bundle directory}
version=${2:?expected application version}
stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT

ditto "$bundle/macos/meetily.app" "$stage/meetily.app"
chmod 755 "$stage"
chmod -R go-w "$stage"
ln -s /Applications "$stage/Applications"

mkdir -p "$bundle/dmg"
dmg="$bundle/dmg/meetily_${version}_aarch64.dmg"
hdiutil create -quiet -fs HFS+ -format ULFO -volname meetily -srcfolder "$stage" "$dmg"
hdiutil verify -quiet "$dmg"
