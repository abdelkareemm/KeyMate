# Driverless input and overlays

The common contracts live in `keymate-core::backend`: device inventory and isolation capabilities, window/PID targets, semantic controls and overlay pointers. `keymate-core::drag::DragArbiter` reserves the primary pointer from button-down, marks a drag after the movement threshold, and releases ownership on the final button-up, disconnect, emergency stop or hard timeout. Reserving before the threshold preserves the original press.

Windows Raw Input provides attribution, not exclusive per-device capture. The capture adapter reports shared suppression and refuses requests for exclusive seizure. Assigned routing retains its suppression watchdog and Ctrl+Alt+F11 escape.

The x64 and x86 hook DLLs install MinHook detours only in target processes with a router-created shared mapping. Cursor, foreground, active-window, focus and modifier queries use bounded per-thread atomic snapshots. Snapshots older than 100 ms pass through to Windows. Setup runs outside DllMain. Rust panic containment and a native SEH read guard disable spoofing after faults. Aliased Windows API exports share a trampoline. Pinned DLLs retain trampoline storage safely until process exit; stopping routing clears snapshots.

Background clicks first try supported UI Automation patterns in a bounded worker. Canvas drags continue as posted input. UIA providers run in killable processes; an attempted semantic action is never replayed after an ambiguous timeout. ValuePattern explicitly replaces a whole field; it does not provide an independent caret. RangeValue supports finite values within the provider's bounds. Physical drag ownership prevents coordinated keyboard focus swaps and delays foreground restoration.

Windows pointer windows use TOPMOST, TRANSPARENT, LAYERED, TOOLWINDOW and NOACTIVATE styles. Foreground/reorder notifications request a raise; a 300 ms idle watchdog also repairs order. Raises preserve activation and owner order. Display, composition and session changes refresh retained surfaces. This does not promise visibility over the secure desktop or protected system surfaces.

## Optional signed UIAccess build

Portable builds retain `uiAccess=false`. To build an opt-in variant:

```powershell
./scripts/new-uiaccess-dev-certificate.ps1 -TrustLocalMachine
./scripts/build-release-rust.ps1 -UiAccess -SkipMsi -SigningCertificateThumbprint <thumbprint>
```

The trust step requires an elevated development shell. Install the signed folder under Program Files. The ordinary per-user MSI is deliberately refused for this variant. UIAccess requires a valid signature, machine-trusted certificate and trusted installation path; setting the manifest alone is insufficient. Remove development certificates from Root and TrustedPublisher after testing. Production distribution requires a suitable production signing certificate. No Test Mode or driver installation is required.

## Verification

Build `keymate-hook` and `keymate-e2e`, then run `target/debug/keymate-e2e.exe --isolation` on an unlocked desktop. The probe uses a separate process, checks virtual API values and expiry, verifies the real cursor and foreground stay unchanged, and creates a competing topmost window. Native macOS checks and remaining hardware requirements are documented in [MACOS.md](../MACOS.md).
