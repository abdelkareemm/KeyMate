# Updates

KeyMate checks GitHub for a newer build, asks you, and installs it. This works on Windows and macOS.

## What you see

- About 30 seconds after start, and then every 6 hours, KeyMate asks GitHub for the newest release of `abdelkareemm/KeyMate`. Builds are published as pre-releases, so pre-releases count.
- When a newer build exists, a dialog shows the version and the release notes with **Install now**, **Later** and **Skip this version**. The tray menu also gets an **Update available** entry.
- **Settings > Updates** has the current version and build, **Check for updates**, an auto-check switch (default on) and a way to clear a skipped version.
- Nothing is sent except a plain HTTPS request with the User-Agent `KeyMate-Updater`. Checks use `ETag` so an unchanged release costs almost nothing. The check runs on a background thread and never blocks input or the window.

## How an update is verified

Every release contains `latest.json` (build, version, tag, notes, and for each file its name, size and SHA-256) and `latest.json.sig` (an Ed25519 signature over the exact bytes of `latest.json`).

1. KeyMate downloads both over HTTPS only (system `curl`, TLS 1.2+, redirects only to HTTPS).
2. It verifies the signature with the public key built into the program. The matching private key exists only as the GitHub Actions secret `UPDATE_SIGNING_KEY`.
3. It downloads the file for this OS and CPU, and checks size and SHA-256 against the signed manifest. A mismatch deletes the file and nothing is installed.
4. The helper that installs the update checks the SHA-256 again just before using the file.

Download URLs are built from the release tag and a validated file name; they are never taken from the manifest or the GitHub API. The build number is baked into the program at compile time (`KEYMATE_BUILD`, the CI run number). A development build has build 0 and is never offered updates.

## Windows

- **Installed copy** (in `%LOCALAPPDATA%\KeyMate\Application`): the MSI is run with `msiexec /i ... /passive`, per user like the original install, and KeyMate is started again. The MSI version is `major.minor.<build>` so Windows Installer treats every build as an upgrade.
- **Portable copy** (any other folder): a copy of `KeyMate.exe` is started as `--apply-update`. It waits for the app to exit, renames each old file to `*.old`, puts the new files in place and starts the new `KeyMate.exe`. If anything fails, the old files are moved back. Hook DLLs and `KeyMate.Hook32Host.exe` are part of the swap. Running files can be renamed on Windows, so hook DLLs loaded by other programs do not block the update.
- Before the swap, sharing is paused and input is restored, and the crash watchdog is stopped cleanly by closing the app. The new `--restore-input` runs before the new version starts. Input is never left blocked by an update; if the helper cannot continue it leaves the old files in place.
- AI seat processes (`KeyMate.exe --mcp`) are separate copies of the same exe; they keep running from the renamed old file until their client restarts them.
- The result is written to `update-result.json` in the data folder and shown on the next start. A log is in `logs\update.log`.

## macOS

macOS ties the permissions (Accessibility, Input Monitoring, Screen Recording) to the app's **designated requirement**. An ad-hoc signature is tied to the hash of that one build, so every new build looked like a new app and asked again. To fix that, every build is signed with the same self-signed code-signing certificate and the same identifier `com.keymate.app`. The requirement then reads `identifier "com.keymate.app" and certificate leaf = H"<fingerprint of the certificate>"` and does not change between builds. CI prints `codesign -dvv` and `codesign -d -r-` and fails if the requirement mentions a `cdhash`.

The updater downloads the signed zip, verifies it, removes the quarantine attribute from its own verified download, checks `codesign --verify --deep --strict`, replaces the app at the same path (the old app is kept as `KeyMate.app.old` until the new one is in place, and restored on failure) and opens the new one. The app must live in a folder you can write to (`/Applications` works for an admin user).

Honest caveats:

- **The first install after this change needs one last re-grant** of the three permissions, because the identity changes from ad-hoc to the new certificate. After that, updates keep them.
- The certificate is self-signed, so Gatekeeper still shows its warning when you open a downloaded copy by hand the first time (right-click > Open, or allow it in System Settings > Privacy & Security). Updates made by KeyMate itself skip the warning because the file never gets the quarantine flag.
- If the signing certificate is ever replaced, permissions reset once more.
- A paid Apple Developer ID plus notarization would remove the Gatekeeper warning entirely, make the requirement tied to your Team ID, and let Apple vouch for the file. It is not required for permissions to persist.
- Not yet verified: a real Mac update cycle (no Mac was available). The Mac code compiles for `aarch64-apple-darwin` and its file swap is unit-tested on Windows.

## Secrets and keys

| Secret | Purpose |
| --- | --- |
| `UPDATE_SIGNING_KEY` | Ed25519 private key (PKCS8 PEM) that signs `latest.json`. |
| `MACOS_SIGNING_P12` | Base64 PKCS#12 with the self-signed code-signing identity. |
| `MACOS_SIGNING_P12_PASSWORD` | Its password. |

GitHub cannot show a secret again after it is saved. Keep your own offline copy of the private key and the `.p12`. If the update key is lost, installed copies cannot verify a new key, so a new key means one manual install of a build that has the new public key (`PUBLIC_KEY_B64` in `crates/keymate-update/src/lib.rs`).

## Testing

- `cargo test -p keymate-update` covers version comparison, manifest parsing, good, bad and tampered signatures (including a manifest signed with the `openssl` command CI uses), asset choice per OS and CPU, and the file swap with rollback.
- `scripts/test-update-live.ps1` builds two local versions with the `update-test` feature (which reads a local folder and a test key through `KEYMATE_UPDATE_*` variables; that feature is never in release builds), then checks that the portable update swaps and relaunches, and that a tampered file, a bad signature and a broken new version are all refused or rolled back.
