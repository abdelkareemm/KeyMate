# macOS backend verification

The macOS port is being completed from the existing partial implementation. Windows-host checks do not establish macOS runtime compatibility. Native release packaging requires macOS, Xcode command line tools, `lipo`, `codesign`, and `hdiutil`.

Run `bash scripts/build-release-macos.sh --locked` on a Mac. The workflow `.github/workflows/macos.yml` runs native core/backend tests, checks production crates on both Apple architectures, and builds the universal app bundles and DMG. Ad-hoc signing is not Developer ID signing or notarization. The Win32 E2E harness and Win32 whiteboard shell are Windows-only and are excluded from Apple checks.

The native overlay retains small per-person sprite windows instead of allocating a full-display backing surface. The windows explicitly refuse key/main status, ignore mouse input, join Spaces, and reassert their order on wake/display changes. Desktop ink is currently unsupported on macOS and must not be presented as working. Clipboard integration handles text; arbitrary rich pasteboard formats require separate verification.

Remote people and AI agents ("seats") use the same routing as a local person: `router::seat` turns their moves, buttons, wheel, keys and characters into packets from device `seat-<n>`, so they get their own pointer, AX semantic presses, process-directed events and text target without moving the shared pointer. Seat moves are absolute global points (Retina screenshots are in pixels; the app scales). The per-person text clipboard runs while routing with "Each person has their own clipboard" on: Cmd/Ctrl swaps that person's text onto the general pasteboard before the paste key reaches the app, and Cmd+C / Cmd+X (also Ctrl+C / Ctrl+X) attribute the next pasteboard change to whoever pressed it. Both paths compile and pass clippy for Apple Silicon and Intel but have not run on a Mac yet.

Remaining limits: process-directed posting has no acceptance acknowledgement. Focus fallback therefore requires the explicit `set_focus_fallback_processes` compatibility override; it is never inferred from timing. Its 80 ms lease restores the previous app only if the leased app is still foreground, refuses activation during another user's lease or a native mouse press, and restores on stop/Secure Input. These paths require native application testing.

The router uses the shared core drag arbiter, including the hard timeout and emergency/disconnect releases. Secondary events continue through AX/PID dispatch during another user's drag. The HID run loop maintains expiry even when no device is moving. Capture selection is best effort while sharing: a device macOS will not hand over (built-in keyboard or trackpad, a refused `IOHIDDeviceOpen`) is named in a status message and keeps driving the normal pointer, while the other people's devices are still captured. The capture-backend API (`isolate`) keeps the all-or-nothing rollback.

`cargo run -p keymate-macos --bin keymate-macos-verify` reports permissions, device identities, isolation classifications and Secure Input status without seizing or injecting. Add `--x 100 --y 100` to probe AX hit-testing. To explicitly test background typing into a disposable target, add `--pid <pid> --text test --confirm-background-input`; posting does not prove that the app accepted the event. Toggle Secure Keyboard Entry and repeat the diagnostics to observe auto-pause status.

Validation on the Windows host: 82 core tests and 19 portable macOS tests pass; Windows workspace check/build pass; production Apple Silicon and Intel metadata checks pass. Native smoke tests are opt-in on macOS and were not executed here. Cross-target metadata checks do not link Apple frameworks or validate Objective-C selectors at runtime.

## First real-Mac install (2026-12-29)

The first install of the release DMG on a Mac showed: every icon as an empty box, no shared pointers after starting sharing, and a connected remote person unable to move the pointer or type. Causes and fixes:

- Icons: the app drew icons from the Windows Segoe Fluent Icons font. It now bundles `crates/keymate-app/assets/keymate-icons.ttf` (a 17-glyph Lucide subset, ISC, rebuilt with `assets/make-icons.py`) at the same code points, on every OS.
- Sharing and remote input: `SharedDesktopRouter::start` on macOS never switched routing on (the Windows router does it inside `start`), so the router dropped every packet from local devices, remote people and agents. It now activates routing and returns a permission error when Accessibility or Input Monitoring is missing.
- Pointers: overlay windows were only updated when the KeyMate window repainted. They are now pumped on the main dispatch queue, flipped against the primary (menu-bar) screen, and the host refreshes them on a 33 ms timer so remote and agent pointers appear without local input.
- Visibility: Overview, Diagnostics and setup show a live permission checklist with Open System Settings and Ask macOS buttons. The input service starts by itself once Input Monitoring is allowed. Each new ad-hoc signed build counts as a new app to macOS, so a permission that looks switched on may need removing and adding again.
- `KeyMate.app/Contents/MacOS/KeyMate -dev` logs the permission state, HID service start, every device found, which devices were captured or refused, router start/activation, dropped input with the reason, every click and key with the target app, and when pointer overlays first appear.
- Unattended remote testing (developer only): `KEYMATE_DEV_REMOTE=1 /Applications/KeyMate.app/Contents/MacOS/KeyMate -dev` keeps one Pointer-and-keyboard invite open, writes its code to `~/Library/Application Support/KeyMate/logs/dev-invite.txt` and approves whoever enters it. A new code is written after each use. It needs both the `-dev` flag and the variable, so a normal launch never does this. The same works on Windows with `KeyMate.exe -dev` and the variable set.
- Local Network: the first time KeyMate connects to another computer on the LAN (Remote Desktop → Connect), macOS asks "Allow KeyMate to find devices on local networks?". Until it is allowed, LAN connections fail with "No route to host (os error 65)" and KeyMate points to System Settings → Privacy & Security → Local Network. Synthetic clicks cannot answer the prompt; a person has to. Hosting (others connecting to the Mac) works without it.
- Remote Desktop measured on a MacBook Air on Wi-Fi (build 80, Windows viewer, TestUFO): ScreenCaptureKit + VideoToolbox in hardware (VTEncoderXPCService), about 28 fps at the old 30 fps host cap (now 60), p50 40-86 ms, with Wi-Fi stalls of 0.3-3.9 s giving the p95 spikes. Congestion control ignores stalls that do not build a queue, so the bitrate holds through them.

Still unverified on a Mac (none of this has run there yet): that the bundled font renders, that the overlay windows appear above other apps and in full-screen Spaces, that `CGEventPostToPid` clicks and keys are accepted by ordinary apps, and that seized external devices still report values to the manager callback.

## Required hardware checks

- Grant Accessibility and Input Monitoring in System Settings. Verify denial leaves primary input usable and displays an actionable permission status.
- Enumerate two external keyboards and mice, including identical models and USB/Bluetooth reconnections. Serial-less identities may change when a device changes port.
- Assign only the secondary person's external devices. Confirm primary keyboard and built-in trackpad continue working during activation, pause, crash, and exit.
- Test Secure Keyboard Entry: interception must pause and seized keyboards must be released. Ensure held modifiers do not leak after resuming.
- Test Ctrl+Option+F11 and Command+Option+F11 with both primary and assigned secondary keyboards.
- Connect a remote person and an MCP agent; confirm their pointer, clicks, typing and screenshot land in their own target while both local people keep working.
- With per-person clipboard on, copy different text as two people and paste each into a different app.
- Test independent modifiers, mouse buttons, drag ownership, disconnect during drag, and emergency release.
- Test AX semantic presses and text values against non-password controls. Test process-directed events against ordinary native apps, browsers, and custom canvases separately; accepting a posted event is application-dependent and does not establish independent carets.
- Check overlays above Dock/menu bar and in full-screen Spaces; ensure they never accept clicks or keyboard focus. Repeat after wake and display hot-plug, including negative display coordinates and Retina scaling.
- Validate the universal DMG on Intel and Apple Silicon, fresh-install permission prompts, upgrade, and removal.

Apple documents exclusive per-device communication via [`IOHIDDeviceOpen`](https://developer.apple.com/documentation/iokit/1588670-iohiddeviceopen). Seizing a whole discovery manager would also affect primary devices; exclusive access must be limited to explicitly assigned secondary external devices. [`CGEvent.postToPid`](https://developer.apple.com/documentation/coregraphics/cgevent/posttopid(_:)) provides process-directed posting, but application acceptance still requires hardware testing.
