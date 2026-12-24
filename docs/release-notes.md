# KeyMate 0.2.0 release notes

Unsigned release candidate. Not a production-certified exclusive multi-user Windows input platform.

## New in 0.2.0
- **Shared Desktop input routing:** low-level mouse hook + Raw Input re-attribution, global keyboard hook DLL (`KeyMate.Hook64.dll`, `KeyMate.Hook32.dll` via `KeyMate.Hook32Host.exe`) with a 35 ms fail-open decision timeout, optional hidden system cursors while per-user pointers are drawn. See `security-audit.md` for scope (same desktop, same-or-lower integrity only; no logging).
- **Recovery:** `KeyMate.Recovery.exe` now restores system cursors (`SPI_SETCURSORS`), releases stuck modifiers and mouse buttons, stops stray `KeyMate.Hook32Host.exe`, clears marker/heartbeat files and reports status (`--recover`, `--restore-input`, `--status`, `--json`). The watchdog performs this automatically when KeyMate exits unexpectedly or hangs. Verified live (`artifacts/recovery-test-report.json`).
- **Installer:** version 0.2.0; native hook binaries included and verified in MSI and portable ZIP; running KeyMate is closed on upgrade/uninstall; uninstall runs recovery before removing files; Start menu **Restore normal input** shortcut. Verified with a live per-user install/upgrade/uninstall (`artifacts/installer-test-report.json`).

## Carried over from 0.1.0
Local profiles and validated persistence; per-device keyboard/mouse state and disconnect cleanup; Raw Input device attribution; colored pointer overlays; hardware identification; optional workspace layouts; window positioning and ownership policy; UI Automation semantic actions; in-app collaboration surface; tray, safe startup, emergency shortcut; optional Sandbox configuration; per-user MSI and portable packaging with SHA-256 checksums.

## Known limitations
- Binaries and MSI are **unsigned**; SmartScreen/endpoint protection may warn about the global hook DLL.
- Elevated windows (UIPI), the secure desktop, protected/AppContainer processes and other sessions receive native input only.
- No independent per-user IME composition, arbitrary multi-focus for every application, or USB/HID guest routing.
- Physical dual-device verification on varied hardware, multi-monitor/DPI visual testing and sleep/lock/resume behaviour still need recorded verification on suitable hardware.
- Installer tests ran on the development workstation (per-user scope), not on a clean VM.
