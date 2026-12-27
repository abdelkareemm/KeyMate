#!/usr/bin/env bash
# Builds the macOS release: universal (arm64 + x86_64) binaries, KeyMate.app and KeyMate Remote.app,
# ad-hoc signed, packed into dist/KeyMate-macOS-universal.dmg and .zip with dist/SHA256SUMS-macOS.txt.
#
#   scripts/build-release-macos.sh [--locked] [--allow-missing-app] [--build N]
#
# --allow-missing-app  package the binaries that build when keymate-app does not build for macOS yet (the DMG then has
#                      only KeyMate Remote and the tools; the script says so loudly).
# The builds are NOT notarized (no Apple Developer ID): users right-click → Open, or run
#   xattr -dr com.apple.quarantine /Applications/KeyMate.app
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
cd "$root"

locked=""
allow_missing_app=0
build_number="${GITHUB_RUN_NUMBER:-0}"
while [[ $# -gt 0 ]]; do
  case "$1" in
    --locked) locked="--locked" ;;
    --allow-missing-app) allow_missing_app=1 ;;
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
stage="$dist/macos"
rm -rf "$stage" "$dist/KeyMate-macOS-universal.dmg" "$dist/KeyMate-macOS-universal.zip" "$dist/SHA256SUMS-macOS.txt"
mkdir -p "$stage"

# cargo package → (binary name, shipped name)
packages=(
  "keymate-app:KeyMate:KeyMate"
  "keymate-remote:keymate-remote:KeyMate.Remote"
  "keymate-remote:keymate-relay:KeyMate.Relay"
  "keymate-mcp:keymate-mcp:KeyMate.Mcp"
  "keymate-recovery:keymate-recovery:KeyMate.Recovery"
)

built=()
for entry in "${packages[@]}"; do
  IFS=: read -r pkg bin shipped <<<"$entry"
  ok=1
  for t in "${targets[@]}"; do
    if ! cargo build --release $locked -p "$pkg" --bin "$bin" --target "$t"; then
      ok=0
      break
    fi
  done
  if [[ $ok == 0 ]]; then
    if [[ "$pkg" == "keymate-app" && $allow_missing_app == 1 ]]; then
      echo "::warning::keymate-app does not build for macOS yet; packaging WITHOUT KeyMate" >&2
      continue
    fi
    echo "build of $pkg failed" >&2
    exit 1
  fi
  lipo -create -output "$stage/$shipped" \
    "target/aarch64-apple-darwin/release/$bin" "target/x86_64-apple-darwin/release/$bin"
  lipo -info "$stage/$shipped"
  built+=("$shipped")
done

has() { [[ " ${built[*]} " == *" $1 "* ]]; }

# icon (same artwork as the Windows .ico)
cargo run --release --manifest-path scripts/macos/mkicns/Cargo.toml -- "$stage/KeyMate.icns"

# make_app <bundle dir> <display name> <executable> <bundle id> <extra binaries...>
make_app() {
  local app="$1" name="$2" exe="$3" id="$4"
  shift 4
  mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
  sed -e "s|@DISPLAY_NAME@|$name|g" -e "s|@EXECUTABLE@|$exe|g" -e "s|@BUNDLE_ID@|$id|g" \
      -e "s|@VERSION@|$version|g" -e "s|@BUILD@|$build_number|g" \
      installer/macos/Info.plist.in >"$app/Contents/Info.plist"
  plutil -lint "$app/Contents/Info.plist"
  printf 'APPL????' >"$app/Contents/PkgInfo"
  cp "$stage/KeyMate.icns" "$app/Contents/Resources/KeyMate.icns"
  cp "$stage/$exe" "$app/Contents/MacOS/$exe"
  local extra
  for extra in "$@"; do
    cp "$stage/$extra" "$app/Contents/MacOS/$extra"
  done
  # Ad-hoc signature (no Developer ID): Gatekeeper still warns on first open, but the bundle is sealed and
  # macOS can remember the privacy permissions given to it.
  codesign --force --deep --sign - --entitlements installer/macos/KeyMate.entitlements "$app"
  codesign --verify --deep --strict --verbose=2 "$app"
}

volume="$stage/volume"
mkdir -p "$volume"
tools=()
for t in KeyMate.Remote KeyMate.Mcp KeyMate.Recovery; do has "$t" && tools+=("$t"); done
if has KeyMate; then
  make_app "$volume/KeyMate.app" "KeyMate" "KeyMate" "com.keymate.app" ${tools[@]+"${tools[@]}"}
fi
if has KeyMate.Remote; then
  make_app "$volume/KeyMate Remote.app" "KeyMate Remote" "KeyMate.Remote" "com.keymate.remote"
fi
ln -s /Applications "$volume/Applications"
cp README.md "$volume/README.md"
cat >"$volume/First open.txt" <<'TXT'
KeyMate is not notarized by Apple, so macOS blocks it the first time.

1. Drag KeyMate (and KeyMate Remote) to Applications.
2. Right-click (or Control-click) the app and choose Open, then Open again.
   Or run in Terminal:  xattr -dr com.apple.quarantine /Applications/KeyMate.app
3. In System Settings > Privacy & Security, allow KeyMate in Accessibility and Input Monitoring
   (and Screen Recording if remote people join this Mac), then restart KeyMate.

Emergency restore: Ctrl+Option+F11.
TXT

hdiutil create -volname "KeyMate $version" -srcfolder "$volume" -fs HFS+ -format UDZO -ov \
  "$dist/KeyMate-macOS-universal.dmg"
hdiutil verify "$dist/KeyMate-macOS-universal.dmg"

# zip of the app bundles (ditto keeps the signature and symlinks intact)
zipdir="$stage/zip"
mkdir -p "$zipdir"
for a in "$volume"/*.app; do cp -R "$a" "$zipdir/"; done
cp "$volume/First open.txt" "$zipdir/"
ditto -c -k --sequesterRsrc "$zipdir" "$dist/KeyMate-macOS-universal.zip"

(cd "$dist" && shasum -a 256 KeyMate-macOS-universal.dmg KeyMate-macOS-universal.zip >SHA256SUMS-macOS.txt)
cat "$dist/SHA256SUMS-macOS.txt"
if has KeyMate; then
  echo "KeyMate $version macOS release (complete): ${built[*]}"
else
  echo "KeyMate $version macOS release WITHOUT KeyMate.app: ${built[*]}"
fi
