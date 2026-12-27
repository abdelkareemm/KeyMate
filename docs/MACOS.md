# macOS backend verification

The macOS port is being completed from the existing partial implementation. Windows-host checks do not establish macOS runtime compatibility. Native release packaging requires macOS, Xcode command line tools, `lipo`, `codesign`, and `hdiutil`.

Run `bash scripts/build-release-macos.sh --locked` on a Mac. The workflow `.github/workflows/macos.yml` runs native core/backend tests, checks production crates on both Apple architectures, and builds the universal app bundles and DMG. Ad-hoc signing is not Developer ID signing or notarization. The Win32 E2E harness and Win32 whiteboard shell are Windows-only and are excluded from Apple checks.

The native overlay retains small per-person sprite windows instead of allocating a full-display backing surface. The windows explicitly refuse key/main status, ignore mouse input, join Spaces, and reassert their order on wake/display changes. Desktop ink is currently unsupported on macOS and must not be presented as working. Clipboard integration handles text; arbitrary rich pasteboard formats require separate verification.

Remaining implementation gaps: the macOS router does not yet connect its per-person clipboard broker, and remote/agent seat injection is unsupported. Process-directed posting has no acceptance acknowledgement. Focus fallback therefore requires the explicit `set_focus_fallback_processes` compatibility override; it is never inferred from timing. Its 80 ms lease restores the previous app only if the leased app is still foreground, refuses activation during another user's lease or a native mouse press, and restores on stop/Secure Input. These paths require native application testing.

The router uses the shared core drag arbiter, including the hard timeout and emergency/disconnect releases. Secondary events continue through AX/PID dispatch during another user's drag. The HID run loop maintains expiry even when no device is moving. Capture selection acknowledges failures and rolls back every seized interface if any requested device cannot be opened.

`cargo run -p keymate-macos --bin keymate-macos-verify` reports permissions, device identities, isolation classifications and Secure Input status without seizing or injecting. Add `--x 100 --y 100` to probe AX hit-testing. To explicitly test background typing into a disposable target, add `--pid <pid> --text test --confirm-background-input`; posting does not prove that the app accepted the event. Toggle Secure Keyboard Entry and repeat the diagnostics to observe auto-pause status.

Validation on the Windows host: 82 core tests and 19 portable macOS tests pass; Windows workspace check/build pass; production Apple Silicon and Intel metadata checks pass. Native smoke tests are opt-in on macOS and were not executed here. Cross-target metadata checks do not link Apple frameworks or validate Objective-C selectors at runtime.

## Required hardware checks

- Grant Accessibility and Input Monitoring in System Settings. Verify denial leaves primary input usable and displays an actionable permission status.
- Enumerate two external keyboards and mice, including identical models and USB/Bluetooth reconnections. Serial-less identities may change when a device changes port.
- Assign only the secondary person's external devices. Confirm primary keyboard and built-in trackpad continue working during activation, pause, crash, and exit.
- Test Secure Keyboard Entry: interception must pause and seized keyboards must be released. Ensure held modifiers do not leak after resuming.
- Test Ctrl+Option+F11 and Command+Option+F11 with both primary and assigned secondary keyboards.
- Test independent modifiers, mouse buttons, drag ownership, disconnect during drag, and emergency release.
- Test AX semantic presses and text values against non-password controls. Test process-directed events against ordinary native apps, browsers, and custom canvases separately; accepting a posted event is application-dependent and does not establish independent carets.
- Check overlays above Dock/menu bar and in full-screen Spaces; ensure they never accept clicks or keyboard focus. Repeat after wake and display hot-plug, including negative display coordinates and Retina scaling.
- Validate the universal DMG on Intel and Apple Silicon, fresh-install permission prompts, upgrade, and removal.

Apple documents exclusive per-device communication via [`IOHIDDeviceOpen`](https://developer.apple.com/documentation/iokit/1588670-iohiddeviceopen). Seizing a whole discovery manager would also affect primary devices; exclusive access must be limited to explicitly assigned secondary external devices. [`CGEvent.postToPid`](https://developer.apple.com/documentation/coregraphics/cgevent/posttopid(_:)) provides process-directed posting, but application acceptance still requires hardware testing.
