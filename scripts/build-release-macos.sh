#!/usr/bin/env bash
# Builds the macOS release: one universal (arm64 + x86_64) KeyMate.app, signed with the stable KeyMate identity (ad-hoc if none), packed into
# dist/KeyMate-macOS-universal.dmg and .zip with dist/SHA256SUMS-macOS.txt.
#
#   scripts/build-release-macos.sh [--locked] [--build N]
#
# KeyMate.app holds a single executable, Contents/MacOS/KeyMate. Remote Desktop is a page of the app, and the
# command-line modes run the same executable: KeyMate --mcp (AI agent seat), KeyMate --recover / --watch (recovery and
# the watchdog the app starts of itself), KeyMate --relay.
# The builds are NOT notarized (no Apple Developer ID): users right-click → Open, or run
#   xattr -dr com.apple.quarantine /Applications/KeyMate.app
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
cd "$root"

locked=""
build_number="${GITHUB_RUN_NUMBER:-0}"
while [[ $# -gt 0 ]]; do
  case "$1" in
    --locked) locked="--locked" ;;
    --build) build_number="$2"; shift ;;
    *) echo "unknown option $1" >&2; exit 2 ;;
  esac
  shift
done

[[ "$build_number" =~ ^[0-9]+$ ]] || { echo "--build must be an unsigned integer" >&2; exit 2; }
[[ "$(uname -s)" == "Darwin" ]] || { echo "build-release-macos.sh runs on macOS" >&2; exit 2; }

version="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)"
targets=(aarch64-apple-darwin x86_64-apple-darwin)
export MACOSX_DEPLOYMENT_TARGET=11.0

dist="$root/dist"
sign_identity="${KEYMATE_SIGN_IDENTITY:--}"
stage="$dist/macos"
rm -rf "$stage" "$dist/KeyMate-macOS-universal.dmg" "$dist/KeyMate-macOS-universal.zip" "$dist/SHA256SUMS-macOS.txt"
mkdir -p "$stage"

export KEYMATE_BUILD="$build_number"
for t in "${targets[@]}"; do
  cargo build --release $locked -p keymate-app --bin KeyMate --target "$t"
done
lipo -create -output "$stage/KeyMate" \
  target/aarch64-apple-darwin/release/KeyMate target/x86_64-apple-darwin/release/KeyMate
lipo -info "$stage/KeyMate"

# icon (same artwork as the Windows .ico)
cargo run --release --manifest-path scripts/macos/mkicns/Cargo.toml -- "$stage/KeyMate.icns"

# make_app <bundle dir> <display name> <executable> <bundle id>
make_app() {
  local app="$1" name="$2" exe="$3" id="$4"
  mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
  sed -e "s|@DISPLAY_NAME@|$name|g" -e "s|@EXECUTABLE@|$exe|g" -e "s|@BUNDLE_ID@|$id|g" \
      -e "s|@VERSION@|$version|g" -e "s|@BUILD@|$build_number|g" \
      installer/macos/Info.plist.in >"$app/Contents/Info.plist"
  plutil -lint "$app/Contents/Info.plist"
  printf 'APPL????' >"$app/Contents/PkgInfo"
  cp "$stage/KeyMate.icns" "$app/Contents/Resources/KeyMate.icns"
  cp "$stage/$exe" "$app/Contents/MacOS/$exe"
  # One stable signing identity for every build keeps the designated requirement
  # (identifier "com.keymate.app" and certificate root = H"<sha1>") identical, so macOS keeps the privacy
  # permissions across updates. Without the identity (fork PRs, local builds) fall back to ad-hoc.
  codesign --force --deep --sign "$sign_identity" --identifier "$id" --entitlements installer/macos/KeyMate.entitlements "$app"
  if [[ "$sign_identity" != "-" ]]; then
    codesign -dvv "$app" 2>&1 | grep -E "^(Identifier|Authority|TeamIdentifier|Signature|CDHash)" || true
    codesign -d -r- "$app" 2>&1 | grep -E "designated" || true
    if codesign -d -r- "$app" 2>&1 | grep -q 'cdhash'; then
      echo "designated requirement is tied to a cdhash; permissions would reset on every update" >&2; exit 1
    fi
  fi
  codesign --verify --deep --strict --verbose=2 "$app"
}

volume="$stage/volume"
mkdir -p "$volume"
make_app "$volume/KeyMate.app" "KeyMate" "KeyMate" "com.keymate.app"
# Exactly one executable in the bundle: everything else is a mode of it.
[[ "$(ls "$volume/KeyMate.app/Contents/MacOS")" == "KeyMate" ]] || { echo "unexpected files in KeyMate.app/Contents/MacOS" >&2; exit 1; }
ln -s /Applications "$volume/Applications"
cp README.md "$volume/README.md"
cat >"$volume/First open.txt" <<'TXT'
KeyMate is not notarized by Apple, so macOS blocks it the first time.

1. Drag KeyMate onto Applications. (Remote Desktop, for joining another computer, is a page inside KeyMate.)
2. Open KeyMate from Applications. When macOS says it cannot check it, click Done, then open
   System Settings > Privacy & Security, scroll down and click "Open Anyway" next to KeyMate.
   (On macOS 14 and earlier you can instead Control-click the app and choose Open.)
   Or run in Terminal:  xattr -dr com.apple.quarantine /Applications/KeyMate.app
3. KeyMate's setup asks for Accessibility and Input Monitoring (and Screen Recording if remote people
   join this Mac). Turn KeyMate on in each, then reopen KeyMate.

KeyMate lives in the menu bar while it runs. Emergency restore: Ctrl+Option+F11.

To update: download the new DMG and drag KeyMate onto Applications again (Replace); settings and
permissions are kept. KeyMate can also update itself from Settings > Updates.
TXT
cat >"$volume/Uninstall.txt" <<'TXT'
To remove KeyMate from this Mac:

1. Click the KeyMate icon in the menu bar and choose Quit KeyMate.
2. Drag /Applications/KeyMate.app to the Trash.
3. Optional, to remove its settings and logs too, run in Terminal:
     rm -rf ~/Library/Application\ Support/KeyMate
     launchctl bootout gui/$(id -u)/com.keymate.app 2>/dev/null; rm -f ~/Library/LaunchAgents/com.keymate.app.plist
4. Optional: remove KeyMate from System Settings > Privacy & Security > Accessibility,
   Input Monitoring and Screen Recording (select it, click -).
TXT

hdiutil create -volname "KeyMate $version" -srcfolder "$volume" -fs HFS+ -format UDZO -ov \
  "$dist/KeyMate-macOS-universal.dmg"
hdiutil verify "$dist/KeyMate-macOS-universal.dmg"

# zip of the app bundle (ditto keeps the signature and symlinks intact)
zipdir="$stage/zip"
mkdir -p "$zipdir"
cp -R "$volume/KeyMate.app" "$zipdir/"
cp "$volume/First open.txt" "$volume/Uninstall.txt" "$zipdir/"
ditto -c -k --sequesterRsrc "$zipdir" "$dist/KeyMate-macOS-universal.zip"

(cd "$dist" && shasum -a 256 KeyMate-macOS-universal.dmg KeyMate-macOS-universal.zip >SHA256SUMS-macOS.txt)
cat "$dist/SHA256SUMS-macOS.txt"
echo "KeyMate $version macOS release: KeyMate.app"
