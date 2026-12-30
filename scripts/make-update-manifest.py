#!/usr/bin/env python3
"""Writes dist/latest.json for the in-app updater (docs/UPDATES.md). CI signs it afterwards.

usage: make-update-manifest.py <dist dir> <build number> <version> <tag> <notes file>
"""
import hashlib
import json
import os
import sys
from datetime import datetime, timezone

dist, build, version, tag, notes_file = sys.argv[1:6]
CANDIDATES = [
    ("KeyMate-Setup-x64.msi", "windows", "x64", "installer"),
    ("KeyMate-Portable-x64.zip", "windows", "x64", "portable"),
    ("KeyMate-macOS-universal.zip", "macos", "universal", "app-zip"),
    ("KeyMate-macOS-universal.dmg", "macos", "universal", "dmg"),
]
assets = []
for name, os_, arch, kind in CANDIDATES:
    path = os.path.join(dist, name)
    if not os.path.isfile(path):
        continue
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    assets.append({"name": name, "size": os.path.getsize(path), "sha256": h.hexdigest(),
                   "os": os_, "arch": arch, "kind": kind})
with open(notes_file, encoding="utf-8") as f:
    notes = f.read().strip()[:6000]
manifest = {"schema": 1, "build": int(build), "version": version, "tag": tag,
            "published": datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
            "notes": notes, "assets": assets}
with open(os.path.join(dist, "latest.json"), "w", encoding="utf-8", newline="\n") as f:
    json.dump(manifest, f, ensure_ascii=False, separators=(",", ":"))
print(f"latest.json: build {build}, {len(assets)} assets")
