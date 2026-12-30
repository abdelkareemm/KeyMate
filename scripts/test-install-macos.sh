#!/usr/bin/env bash
# Checks the macOS DMG the way a person installs it, without touching /Applications or a running KeyMate:
# mounts the DMG read-only, checks its layout, signature and Info.plist, "installs" KeyMate.app into a scratch
# Applications folder, runs its read-only helper modes (--self-test, --status) from there, then uninstalls it and
# checks nothing is left. Also reports (read-only) the copy installed in /Applications, if any.
#
#   bash scripts/test-install-macos.sh [KeyMate-macOS-universal.dmg]     (default: dist/KeyMate-macOS-universal.dmg)
#
# Prints PASS/FAIL lines and exits 1 when a check fails.
set -u
root="$(cd "$(dirname "$0")/.." && pwd)"
dmg="${1:-$root/dist/KeyMate-macOS-universal.dmg}"
work="$(mktemp -d "${TMPDIR:-/tmp}/keymate-install-test.XXXXXX")"
mnt="$work/mnt"
apps="$work/Applications"
fails=0
total=0

check() { # name, then a command; PASS when it succeeds
  local name="$1"; shift
  total=$((total + 1))
  local out
  if out="$("$@" 2>&1)"; then
    echo "PASS $name${out:+: $(echo "$out" | head -3 | tr '\n' ' ')}"
  else
    fails=$((fails + 1))
    echo "FAIL $name: $(echo "$out" | head -5 | tr '\n' ' ')"
  fi
}

# Runs a command with a time limit (macOS has no `timeout`).
limited() {
  local secs="$1"; shift
  "$@" &
  local pid=$!
  for _ in $(seq $((secs * 10))); do
    kill -0 "$pid" 2>/dev/null || { wait "$pid"; return $?; }
    sleep 0.1
  done
  kill -9 "$pid" 2>/dev/null
  echo "timed out after ${secs}s: $*"
  return 124
}

cleanup() {
  [[ -d "$mnt" ]] && hdiutil detach "$mnt" -quiet -force >/dev/null 2>&1
  rm -rf "$work"
}
trap cleanup EXIT

plist() { /usr/libexec/PlistBuddy -c "Print :$2" "$1/Contents/Info.plist"; }

echo "KeyMate install test: $dmg"
if [[ ! -f "$dmg" ]]; then
  echo "FAIL DMG exists: $dmg not found"
  exit 1
fi
check "DMG checksum verifies" hdiutil verify -quiet "$dmg"
mkdir -p "$mnt"
check "DMG mounts read-only" hdiutil attach -nobrowse -readonly -noautoopen -mountpoint "$mnt" "$dmg"
app="$mnt/KeyMate.app"
check "DMG holds KeyMate.app" test -x "$app/Contents/MacOS/KeyMate"
check "Applications shortcut points to /Applications" test "$(readlink "$mnt/Applications")" = /Applications
check "First open.txt and Uninstall.txt present" test -f "$mnt/First open.txt" -a -f "$mnt/Uninstall.txt"
check "exactly one executable in the bundle" test "$(ls "$app/Contents/MacOS")" = KeyMate
check "bundle identifier is com.keymate.app" test "$(plist "$app" CFBundleIdentifier)" = com.keymate.app
check "bundle executable is KeyMate" test "$(plist "$app" CFBundleExecutable)" = KeyMate
version="$(plist "$app" CFBundleShortVersionString 2>/dev/null)"
build="$(plist "$app" CFBundleVersion 2>/dev/null)"
check "version is set ($version, build $build)" test -n "$version" -a -n "$build"
check "universal binary (arm64 + x86_64)" bash -c "lipo -archs '$app/Contents/MacOS/KeyMate' | grep -q arm64 && lipo -archs '$app/Contents/MacOS/KeyMate' | grep -q x86_64"
check "signature verifies (deep, strict)" codesign --verify --deep --strict "$app"
check "usage descriptions for the permission prompts" bash -c "/usr/libexec/PlistBuddy -c Print '$app/Contents/Info.plist' | grep -q UsageDescription"

# Install: copy the bundle the way Finder does (ditto keeps the signature), into a scratch Applications folder.
mkdir -p "$apps"
check "install (copy to a scratch Applications folder)" ditto "$app" "$apps/KeyMate.app"
installed="$apps/KeyMate.app"
check "installed copy still verifies" codesign --verify --deep --strict "$installed"
check "installed copy: --self-test (recovery checks)" limited 20 "$installed/Contents/MacOS/KeyMate" --self-test
check "installed copy: --status" limited 20 "$installed/Contents/MacOS/KeyMate" --status
check "installed copy: unknown argument is refused" bash -c "! '$installed/Contents/MacOS/KeyMate' --no-such-flag >/dev/null 2>&1"
hdiutil detach "$mnt" -quiet >/dev/null 2>&1 && rmdir "$mnt" 2>/dev/null

# Uninstall as Uninstall.txt says: remove the bundle; nothing of it may stay behind in the scratch folder.
check "uninstall (remove the bundle)" rm -rf "$installed"
check "nothing left after uninstall" test -z "$(ls -A "$apps")"

# The copy people actually use: read-only.
live=/Applications/KeyMate.app
if [[ -d "$live" ]]; then
  lv="$(plist "$live" CFBundleShortVersionString 2>/dev/null) build $(plist "$live" CFBundleVersion 2>/dev/null)"
  check "/Applications/KeyMate.app signature verifies ($lv)" codesign --verify --deep --strict "$live"
  echo "INFO /Applications/KeyMate.app is $lv; this DMG is $version build $build"
  echo "INFO running KeyMate processes: $(pgrep -x KeyMate | tr '\n' ' ')"
fi

echo "$((total - fails)) passed, $fails failed"
[[ $fails -eq 0 ]]
