> **Superseded (2026-12-24):** this ledger predates the shared-desktop router (`src/KeyMate.Windows/SharedDesktopRouter.cs`) and some statements below (e.g. "monitor-only", "no hooks") are no longer accurate. The authoritative, re-audited status is [`PROGRESS.md`](../PROGRESS.md); handoff notes are in [`HANDOFF.md`](../HANDOFF.md). Kept for history.

# KeyMate implementation checklist

This ledger follows every enumerated requirement in masterprompt.md. The final architecture correction takes precedence: unrestricted Shared Desktop is the default; ownership, regions and isolated guests are optional. This is a release candidate ledger, not a claim that every requested feature works.

Status: `[ ]` pending/unverified, `[x]` implemented with evidence, `[L]` compatibility limitation, `[H]` requires physical hardware, `[U]` technically unavailable through the selected supported APIs. See the coverage audit at the end for implementation evidence and unresolved scope. Each source item retains its original line number for traceability.

### KEYMATE — COMPLETE AUTONOMOUS ONE-SHOT DEVELOPMENT DIRECTIVE


### 1. Mission

- [ ] L11: User 1 uses the laptop's built-in keyboard and trackpad.
- [ ] L12: User 2 uses an external USB keyboard and Bluetooth mouse.
- [ ] L13: Both users have individually colored cursors.
- [ ] L14: Both can interact with their assigned applications or workspaces.
- [ ] L15: Neither user's input should inadvertently interfere with the other.
- [ ] L16: Additional users can be configured without redesigning the application.

### 2. Autonomous Execution Rules

- [ ] L28: Make reasonable technical and design decisions independently.
- [ ] L29: Research relevant Windows APIs, hardware support, documented driver architecture, and existing open-source solutions.
- [ ] L30: Use parallel specialized development agents if available.
- [ ] L31: Maintain a development checklist.
- [ ] L32: Implement features rather than merely describing them.
- [ ] L33: Continue through failed attempts by diagnosing, correcting, and retesting.
- [ ] L34: Perform extensive automated testing.
- [ ] L35: Review your own implementation for architectural flaws.
- [ ] L36: Produce a complete installer and usable application.
- [ ] L37: Avoid stopping at scaffolding, mockups, checkpoints, or partially implemented interfaces.
- [ ] L38: Never fabricate test results or claim unsupported functionality works.
- [ ] L39: Continue until every feasible required feature has been implemented, tested, or explicitly documented as technically unsupported.

### 3. Target Environment

- [ ] L49: Windows 11 x64
- [ ] L50: Windows 11 Pro
- [ ] L51: 2019 MacBook Pro running Windows through Boot Camp
- [ ] L52: Intel Core i9 processor
- [ ] L53: 32 GB RAM
- [ ] L54: AMD Radeon Pro graphics
- [ ] L55: Built-in Apple keyboard and trackpad
- [ ] L56: External USB input devices
- [ ] L57: Bluetooth input devices
- [ ] L58: Multiple monitors when available

### 4. Mandatory Architecture Research

- [ ] L70: Windows Raw Input APIs
- [ ] L71: HID device enumeration
- [ ] L72: SetupAPI and Configuration Manager
- [ ] L73: Windows pointer input APIs
- [ ] L74: Precision Touchpad behavior
- [ ] L75: Win32 window management
- [ ] L76: Microsoft UI Automation
- [ ] L77: Windows input injection
- [ ] L78: Foreground window and focus restrictions
- [ ] L79: Input integrity levels
- [ ] L80: Device-specific input filtering
- [ ] L81: Virtual HID architecture
- [ ] L82: Windows desktop and session isolation
- [ ] L83: Supported virtualization and device redirection solutions
- [ ] L84: Windows Driver Kit
- [ ] L90: https://learn.microsoft.com/en-us/windows/win32/inputdev/about-raw-input
- [ ] L91: https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-sendinput
- [ ] L92: https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-setforegroundwindow
- [ ] L93: https://learn.microsoft.com/en-us/windows/win32/input_pointerdevice/functions
- [ ] L97: Tracking independent physical devices.
- [ ] L98: Rendering independent virtual cursors.
- [ ] L99: Preventing physical input from leaking into the ordinary system input stream.
- [ ] L100: Delivering input to a specific application.
- [ ] L101: Providing genuinely independent keyboard focus and mouse interaction.

### 5. Multiple Operating Modes


### Mode A — Shared Desktop

- [ ] L117: Independently tracked cursors.
- [ ] L118: Per-user input assignments.
- [ ] L119: Per-user application targeting.
- [ ] L120: Independent cursor movement.
- [ ] L121: Window ownership.
- [ ] L122: Input conflict management.
- [ ] L123: Shared applications where technically supported.
- [ ] L124: Simultaneous interaction with applications that support independent targeted input.
- [ ] L125: Coordinated access to applications that require global Windows focus.

### Mode B — Dedicated Workspaces

- [ ] L137: Separate monitors.
- [ ] L138: Split-screen workspaces on one monitor.
- [ ] L139: Custom screen regions.
- [ ] L140: Assigned application windows.
- [ ] L141: Workspace-specific application launchers.
- [ ] L142: Windows that remain inside their assigned workspace.
- [ ] L143: Optional isolated operating-system environment where supported.

### Mode C — Isolated Workstations

- [ ] L153: Physical device routing.
- [ ] L154: Display assignment.
- [ ] L155: Guest workspace presentation.
- [ ] L156: Independent application execution.
- [ ] L157: Independent clipboard settings.
- [ ] L158: USB/HID redirection when supported.
- [ ] L159: Host and guest input ownership.

### Mode D — Presentation and Collaboration

- [ ] L171: Demonstrations.
- [ ] L172: Presentations.
- [ ] L173: Teaching.
- [ ] L174: Screen sharing.
- [ ] L175: Collaborative discussions.
- [ ] L179: Colored pointers.
- [ ] L180: Temporary annotations.
- [ ] L181: Pointer trails.
- [ ] L182: Click indicators.
- [ ] L183: User name labels.
- [ ] L184: Highlighting.
- [ ] L185: Laser-pointer mode.
- [ ] L186: Optional drawing and erasing.

### 6. Physical Input Device Management

- [ ] L196: Built-in keyboards.
- [ ] L197: USB keyboards.
- [ ] L198: Bluetooth keyboards.
- [ ] L199: Wireless keyboards.
- [ ] L200: Built-in trackpads.
- [ ] L201: USB mice.
- [ ] L202: Bluetooth mice.
- [ ] L203: Wireless mice.
- [ ] L204: Gaming mice.
- [ ] L205: Precision touchpads.
- [ ] L206: Touchscreens.
- [ ] L207: Drawing tablets.
- [ ] L208: Styluses.
- [ ] L209: Trackballs.
- [ ] L210: Supported programmable input devices.
- [ ] L214: Friendly name.
- [ ] L215: Device type.
- [ ] L216: Connection type.
- [ ] L217: Manufacturer.
- [ ] L218: Hardware identifier.
- [ ] L219: Active or disconnected status.
- [ ] L220: Assigned user.
- [ ] L221: Supported capabilities.
- [ ] L222: Last activity.
- [ ] L223: Connection history where useful.
- [ ] L229: Devices with identical models.
- [ ] L230: Composite USB devices.
- [ ] L231: USB receivers containing multiple input devices.
- [ ] L232: Bluetooth reconnections.
- [ ] L233: Devices being moved between USB ports.
- [ ] L234: Connection and disconnection during active use.
- [ ] L235: Sleep and resume.
- [ ] L236: System restart.
- [ ] L237: Device driver changes.

### 7. Device Identification Wizard

- [ ] L247: Create User 1 and User 2.
- [ ] L248: Ask User 1 to move their mouse.
- [ ] L249: Identify the physical mouse.
- [ ] L250: Ask User 1 to press a key.
- [ ] L251: Identify the physical keyboard.
- [ ] L252: Repeat for User 2.
- [ ] L253: Assign touchpads and touchscreens if present.
- [ ] L254: Choose colors.
- [ ] L255: Run an interactive isolation test.
- [ ] L256: Activate KeyMate.

### 8. User Profiles

- [ ] L270: Name.
- [ ] L271: Display name.
- [ ] L272: Avatar or initials.
- [ ] L273: Cursor color.
- [ ] L274: Cursor size and shape.
- [ ] L275: Cursor outline.
- [ ] L276: Assigned keyboards.
- [ ] L277: Assigned mice.
- [ ] L278: Assigned touchpads.
- [ ] L279: Assigned touchscreens.
- [ ] L280: Assigned monitors.
- [ ] L281: Input sensitivity.
- [ ] L282: Scroll speed.
- [ ] L283: Pointer acceleration, where supported.
- [ ] L284: Double-click behavior.
- [ ] L285: Custom shortcuts.
- [ ] L286: Preferred applications.
- [ ] L287: Workspace boundaries.
- [ ] L288: Input permissions.
- [ ] L289: Collaboration permissions.
- [ ] L293: User 1: Electric blue.
- [ ] L294: User 2: Emerald green.
- [ ] L295: User 3: Purple.
- [ ] L296: User 4: Orange.
- [ ] L297: User 5: Pink.
- [ ] L298: User 6: Cyan.

### 9. Cursor Rendering Engine

- [ ] L310: Multiple independently movable cursors.
- [ ] L311: Smooth movement.
- [ ] L312: Accurate coordinates.
- [ ] L313: Individual colors.
- [ ] L314: Configurable cursor sizes.
- [ ] L315: Optional names or initials.
- [ ] L316: Configurable click animations.
- [ ] L317: Optional cursor trails.
- [ ] L318: Context-sensitive cursor shapes where feasible.
- [ ] L319: Multi-monitor support.
- [ ] L320: High-DPI scaling.
- [ ] L321: Different monitor refresh rates.
- [ ] L322: Portrait and landscape monitor layouts.
- [ ] L323: Negative virtual desktop coordinates.
- [ ] L324: Monitor hot-plugging.
- [ ] L325: Cursor boundary enforcement.
- [ ] L326: Cursor visibility settings.
- [ ] L330: Normal pointer.
- [ ] L331: Text selection.
- [ ] L332: Resize.
- [ ] L333: Dragging.
- [ ] L334: Crosshair.
- [ ] L335: Busy state.
- [ ] L336: Forbidden action.
- [ ] L337: Drawing mode.

### 10. Independent Mouse Input

- [ ] L351: Position.
- [ ] L352: Movement.
- [ ] L353: Left click.
- [ ] L354: Right click.
- [ ] L355: Middle click.
- [ ] L356: Side buttons.
- [ ] L357: Vertical scrolling.
- [ ] L358: Horizontal scrolling.
- [ ] L359: Double-clicks.
- [ ] L360: Click-and-hold.
- [ ] L361: Drag-and-drop.
- [ ] L362: Mouse button combinations.

### 11. Independent Keyboard Engine

- [ ] L380: Key-down and key-up events.
- [ ] L381: Modifier keys.
- [ ] L382: Shift.
- [ ] L383: Ctrl.
- [ ] L384: Alt.
- [ ] L385: Windows key.
- [ ] L386: Enter and Tab.
- [ ] L387: Function keys.
- [ ] L388: Navigation keys.
- [ ] L389: Numeric keypads.
- [ ] L390: Media keys.
- [ ] L391: Keyboard repeat.
- [ ] L392: Common international keyboard layouts.
- [ ] L393: Dead keys.
- [ ] L394: IME and Unicode text handling where supported.
- [ ] L395: Keyboard shortcuts.
- [ ] L399: User 1 holds Shift while User 2 types.
- [ ] L400: User 2 presses Ctrl while User 1 enters text.
- [ ] L401: Both users scroll and type simultaneously.
- [ ] L402: A keyboard is disconnected while holding a modifier.
- [ ] L403: A workspace is switched while keys remain pressed.

### 12. Independent Touch Input

- [ ] L417: Touchscreen assignment.
- [ ] L418: Precision Touchpad assignment.
- [ ] L419: Stylus assignment.
- [ ] L420: Touch pointer tracking.
- [ ] L421: Multi-touch contact lifecycle.
- [ ] L422: Tap.
- [ ] L423: Press and hold.
- [ ] L424: Scrolling.
- [ ] L425: Pinch gestures.
- [ ] L426: Swipe gestures.
- [ ] L427: Dragging.

### 13. Input Routing Engine

- [ ] L447: Source device identity.
- [ ] L448: Assigned user.
- [ ] L449: Event category.
- [ ] L450: Timestamp.
- [ ] L451: Relevant input state.
- [ ] L452: Routing destination.
- [ ] L453: Sequence identifier.
- [ ] L457: Raw Input.
- [ ] L458: Native Win32 interaction.
- [ ] L459: Supported pointer input APIs.
- [ ] L460: Application-specific adapters.
- [ ] L461: UI Automation.
- [ ] L462: Supported isolated workspace backends.
- [ ] L463: Optional future device-specific capture backends.

### 14. Window Ownership and Focus Management

- [ ] L477: Owned by User 1.
- [ ] L478: Owned by User 2.
- [ ] L479: Shared.
- [ ] L480: Restricted.
- [ ] L481: Temporarily controlled by another user.
- [ ] L485: Claim a window.
- [ ] L486: Release a window.
- [ ] L487: Transfer a window.
- [ ] L488: Share a window.
- [ ] L489: Automatically assign newly launched applications.
- [ ] L490: Assign particular executable files to specific users.
- [ ] L491: Assign application instances rather than entire application types.
- [ ] L492: Lock ownership.
- [ ] L493: Display unobtrusive colored window borders.

### 15. Conflict Resolution

- [ ] L507: Two users target the same text field.
- [ ] L508: Two users attempt to drag the same window.
- [ ] L509: Two users try to close the same application.
- [ ] L510: One user interacts with a global system dialog.
- [ ] L511: One user holds a modifier while another activates a global shortcut.
- [ ] L515: First interaction receives temporary ownership.
- [ ] L516: Window owner receives priority.
- [ ] L517: Explicit control handoff.
- [ ] L518: Shared interaction for compatible applications.
- [ ] L519: Configurable interaction timeout.
- [ ] L520: Request-control notification.

### 16. Application Compatibility

- [ ] L532: File Explorer.
- [ ] L533: Notepad.
- [ ] L534: Microsoft Edge.
- [ ] L535: Chrome.
- [ ] L536: Firefox.
- [ ] L537: Microsoft Office applications.
- [ ] L538: Visual Studio Code.
- [ ] L539: Windows Settings.
- [ ] L540: Electron applications.
- [ ] L541: Win32 applications.
- [ ] L542: WinUI applications.
- [ ] L543: Hardware-accelerated applications.
- [ ] L544: Full-screen applications.
- [ ] L545: Games where legitimate input methods are supported.
- [ ] L546: Applications running at different integrity levels.
- [ ] L550: Fully independent.
- [ ] L551: Independently targetable with limitations.
- [ ] L552: Coordinated shared control.
- [ ] L553: Monitor-only.
- [ ] L554: Unsupported.

### 17. Workspace and Monitor Manager

- [ ] L572: Assign entire monitors.
- [ ] L573: Divide one monitor into independent regions.
- [ ] L574: Drag workspace boundaries.
- [ ] L575: Configure horizontal splits.
- [ ] L576: Configure vertical splits.
- [ ] L577: Configure custom layouts.
- [ ] L578: Assign applications to workspaces.
- [ ] L579: Move applications between users.
- [ ] L580: Restrict cursors to workspace boundaries.
- [ ] L581: Temporarily grant access to another workspace.
- [ ] L585: One monitor, two users.
- [ ] L586: Two monitors, two users.
- [ ] L587: Three monitors.
- [ ] L588: Shared primary monitor.
- [ ] L589: Presenter and audience.
- [ ] L590: Side-by-side workspaces.

### 18. Clipboard Management

- [ ] L600: Shared system clipboard.
- [ ] L601: User-specific logical clipboard.
- [ ] L602: Copy or paste through explicit KeyMate commands.
- [ ] L603: Clipboard sharing between users.
- [ ] L604: Clipboard transfer approval.
- [ ] L605: Disable clipboard sharing.

### 19. Per-User Shortcuts

- [ ] L619: Open own workspace.
- [ ] L620: Switch assigned application.
- [ ] L621: Request another window.
- [ ] L622: Show own cursor.
- [ ] L623: Hide name label.
- [ ] L624: Toggle workspace restrictions.
- [ ] L625: Lock current application.
- [ ] L626: Open application launcher.
- [ ] L627: Start collaboration mode.

### 20. User Interface and Design

- [ ] L639: Modern, original Windows-native appearance.
- [ ] L640: Fluent-inspired visual language without copying another application's interface.
- [ ] L641: Clean typography.
- [ ] L642: Consistent spacing.
- [ ] L643: Rounded panels used selectively.
- [ ] L644: Smooth, restrained animations.
- [ ] L645: Excellent light and dark themes.
- [ ] L646: Native-feeling controls.
- [ ] L647: Accessible contrast.
- [ ] L648: Minimal visual clutter.
- [ ] L654: Overview
- [ ] L655: Users
- [ ] L656: Devices
- [ ] L657: Workspaces
- [ ] L658: Applications
- [ ] L659: Collaboration
- [ ] L660: Diagnostics
- [ ] L661: Settings

### Overview

- [ ] L667: KeyMate active status.
- [ ] L668: Connected users.
- [ ] L669: Current operating mode.
- [ ] L670: Assigned devices.
- [ ] L671: Active workspaces.
- [ ] L672: Compatibility warnings.
- [ ] L673: Start, pause, and emergency-stop controls.

### Users

- [ ] L679: Cursor preview.
- [ ] L680: Assigned hardware.
- [ ] L681: Active workspace.
- [ ] L682: Current target application.
- [ ] L683: Customization controls.

### Devices

- [ ] L689: Categorized device list.
- [ ] L690: Drag-and-drop assignments.
- [ ] L691: Live activity indicators.
- [ ] L692: Search.
- [ ] L693: Device identification.
- [ ] L694: Connected and disconnected states.

### Workspaces


### Applications


### Diagnostics

- [ ] L708: Input provider.
- [ ] L709: Device recognition.
- [ ] L710: Event-routing failures.
- [ ] L711: Rendering performance.
- [ ] L712: Supported capabilities.
- [ ] L713: System conflicts.
- [ ] L714: Recovery status.

### 21. System Tray Integration

- [ ] L724: Activate.
- [ ] L725: Pause.
- [ ] L726: Resume.
- [ ] L727: Open KeyMate.
- [ ] L728: Switch operating mode.
- [ ] L729: Change workspace preset.
- [ ] L730: Show connected users.
- [ ] L731: Emergency restore.
- [ ] L732: Exit.

### 22. Safety and Emergency Recovery

- [ ] L746: Global emergency-stop shortcut.
- [ ] L747: Recovery option independent of the assigned devices where possible.
- [ ] L748: Dedicated watchdog.
- [ ] L749: Crash detection.
- [ ] L750: Automatic input restoration.
- [ ] L751: Safe initialization timeout.
- [ ] L752: Safe shutdown cleanup.
- [ ] L753: Restore-defaults option.
- [ ] L754: Recovery command-line utility.
- [ ] L755: Installer and uninstaller rollback.
- [ ] L756: Safe mode.
- [ ] L757: Prevention of recursive input processing.
- [ ] L767: The UI crashes.
- [ ] L768: The routing engine crashes.
- [ ] L769: A worker becomes unresponsive.
- [ ] L770: A mouse disconnects.
- [ ] L771: A keyboard disconnects.
- [ ] L772: All external devices disconnect.
- [ ] L773: Windows resumes from sleep.
- [ ] L774: A monitor disconnects.
- [ ] L775: A user switches or locks the Windows session.
- [ ] L776: KeyMate updates.
- [ ] L777: KeyMate is forcibly terminated.

### 23. Driver Strategy

- [ ] L789: First prove the requirement.
- [ ] L790: Research the appropriate supported WDK architecture.
- [ ] L791: Build it as a separate optional component.
- [ ] L792: Minimize its responsibilities.
- [ ] L793: Apply strict security controls.
- [ ] L794: Require legitimate driver signing.
- [ ] L795: Provide explicit installation and removal procedures.
- [ ] L796: Test in an isolated Windows environment.
- [ ] L797: Provide comprehensive crash and recovery tests.
- [ ] L798: Keep the default release usable without it.

### 24. Privacy and Security

- [ ] L810: No mandatory account.
- [ ] L811: No cloud dependency.
- [ ] L812: No telemetry by default.
- [ ] L813: No advertisements.
- [ ] L814: No keylogging.
- [ ] L815: No collection of passwords.
- [ ] L816: No persistent typed-text logs.
- [ ] L817: No unnecessary network communication.
- [ ] L818: Least-privilege process design.
- [ ] L819: Protected local IPC if multiple processes are used.
- [ ] L820: Validated configuration files.
- [ ] L821: Secure configuration storage.
- [ ] L822: Proper handling of malformed device information.
- [ ] L823: Dependency vulnerability scanning.

### 25. Performance Engineering

- [ ] L835: Minimal idle CPU usage.
- [ ] L836: Low active input-processing overhead.
- [ ] L837: Low memory consumption.
- [ ] L838: No unnecessary polling loops.
- [ ] L839: Low input-processing latency.
- [ ] L840: Smooth independent cursor rendering.
- [ ] L841: Efficient event queuing.
- [ ] L842: Minimal allocations on hot paths.
- [ ] L843: Stable handling of high-polling-rate mice.
- [ ] L844: No accumulating event backlog.
- [ ] L850: One user.
- [ ] L851: Two users.
- [ ] L852: Four users.
- [ ] L853: Multiple high-polling-rate devices.
- [ ] L854: Simultaneous movement and typing.
- [ ] L855: Multiple monitors.
- [ ] L856: Extended active sessions.
- [ ] L857: Large event bursts.
- [ ] L858: Repeated device reconnection.

### 26. Settings and Persistence

- [ ] L866: User profiles.
- [ ] L867: Device assignments.
- [ ] L868: Cursor preferences.
- [ ] L869: Workspace layouts.
- [ ] L870: Application ownership rules.
- [ ] L871: Shortcut configurations.
- [ ] L872: Theme.
- [ ] L873: Startup behavior.
- [ ] L874: Operating mode.
- [ ] L875: Compatibility overrides.
- [ ] L881: Atomic configuration writes.
- [ ] L882: Validation.
- [ ] L883: Automatic backup.
- [ ] L884: Migration between versions.
- [ ] L885: Import and export.
- [ ] L886: Reset to defaults.
- [ ] L887: Recovery from corrupted configurations.

### 27. Codebase Architecture

- [ ] L903: KeyMate UI.
- [ ] L904: Device discovery.
- [ ] L905: Input capture.
- [ ] L906: Normalized event model.
- [ ] L907: Input routing.
- [ ] L908: User state.
- [ ] L909: Cursor compositor.
- [ ] L910: Application adapters.
- [ ] L911: Workspace management.
- [ ] L912: Configuration.
- [ ] L913: Recovery/watchdog.
- [ ] L914: Diagnostics.
- [ ] L915: Installer.
- [ ] L916: Tests.

### 28. Testing Requirements


### Unit tests

- [ ] L932: Device identification.
- [ ] L933: Assignment rules.
- [ ] L934: Multiple identical devices.
- [ ] L935: Keyboard-state isolation.
- [ ] L936: Mouse-button isolation.
- [ ] L937: Modifier-key isolation.
- [ ] L938: Cursor coordinate conversion.
- [ ] L939: Multi-monitor boundaries.
- [ ] L940: Window ownership.
- [ ] L941: Routing policies.
- [ ] L942: Conflict management.
- [ ] L943: Configuration persistence.
- [ ] L944: Configuration migration.
- [ ] L945: Emergency recovery.
- [ ] L946: Event-loop prevention.

### Integration tests

- [ ] L952: Two simultaneous mice.
- [ ] L953: Two simultaneous keyboards.
- [ ] L954: Device hot-plugging.
- [ ] L955: Independent workspace routing.
- [ ] L956: Mixed USB and Bluetooth input.
- [ ] L957: Multiple application targets.
- [ ] L958: Touch input when supported.
- [ ] L959: Clipboard behavior.
- [ ] L960: Application ownership transfer.
- [ ] L961: Crash recovery.
- [ ] L962: Installer behavior.

### Hardware verification


### Stress tests

- [ ] L978: High-volume input.
- [ ] L979: Simultaneous button presses.
- [ ] L980: Repeated device disconnections.
- [ ] L981: Extended sessions.
- [ ] L982: Rapid window creation and destruction.
- [ ] L983: Repeated activation and deactivation.
- [ ] L984: Screen resolution changes.
- [ ] L985: Sleep and resume simulations where feasible.

### Visual tests

- [ ] L991: Light mode.
- [ ] L992: Dark mode.
- [ ] L993: Small windows.
- [ ] L994: Large screens.
- [ ] L995: High-DPI scaling.
- [ ] L996: Long device names.
- [ ] L997: Long user names.
- [ ] L998: Accessibility contrast.
- [ ] L999: Multiple simultaneous cursors.
- [ ] L1000: Workspace layout rendering.

### 29. Installer and Distribution

- [ ] L1010: Standard installation experience.
- [ ] L1011: Start menu shortcut.
- [ ] L1012: Optional desktop shortcut.
- [ ] L1013: Optional startup registration.
- [ ] L1014: Clean uninstallation.
- [ ] L1015: Version metadata.
- [ ] L1016: Upgrade support.
- [ ] L1017: Existing-configuration preservation.
- [ ] L1018: Automatic rollback on failure.
- [ ] L1019: Clear prerequisite detection.
- [ ] L1023: KeyMate-Setup-x64.exe or an appropriate MSI/MSIX installer.
- [ ] L1024: Portable distribution if feasible.
- [ ] L1025: Complete source code.
- [ ] L1026: README.
- [ ] L1027: Architecture documentation.
- [ ] L1028: User guide.
- [ ] L1029: Troubleshooting guide.
- [ ] L1030: Release notes.
- [ ] L1031: Test report.
- [ ] L1032: Known limitations.
- [ ] L1033: SHA-256 checksums.

### 30. Implementation Order

- [ ] L1041: Research and technical feasibility validation.
- [ ] L1042: Establish architecture and repository.
- [ ] L1043: Build device discovery and identification.
- [ ] L1044: Build user profiles and assignments.
- [ ] L1045: Implement independent input state.
- [ ] L1046: Implement multi-cursor rendering.
- [ ] L1047: Implement routing providers.
- [ ] L1048: Implement window ownership and conflict resolution.
- [ ] L1049: Implement dedicated workspaces.
- [ ] L1050: Implement supported isolation backend.
- [ ] L1051: Implement touch and gesture support.
- [ ] L1052: Implement clipboard and shortcuts.
- [ ] L1053: Build the full desktop interface.
- [ ] L1054: Implement system tray.
- [ ] L1055: Implement privacy and security controls.
- [ ] L1056: Implement watchdog and recovery.
- [ ] L1057: Build automated tests.
- [ ] L1058: Run integration and performance tests.
- [ ] L1059: Correct architectural and functional issues.
- [ ] L1060: Build and validate the installer.
- [ ] L1061: Perform final release review.

### 31. Non-Negotiable Acceptance Criteria

- [ ] L1071: The application builds successfully.
- [ ] L1072: At least two separate physical device assignments are supported.
- [ ] L1073: Multiple cursors render independently.
- [ ] L1074: Independent per-user keyboard and mouse states function correctly.
- [ ] L1075: Routing limitations are honestly classified.
- [ ] L1076: Device disconnection does not create stuck keys or buttons.
- [ ] L1077: Workspace assignment is functional.
- [ ] L1078: User profiles persist.
- [ ] L1079: Configuration survives restart.
- [ ] L1080: The UI is consistent and fully connected to the backend.
- [ ] L1081: Emergency recovery is implemented and tested.
- [ ] L1082: Input restoration is reliable.
- [ ] L1083: Automated tests pass or failures are explicitly reported.
- [ ] L1084: Performance is measured.
- [ ] L1085: The installer is generated and tested wherever the environment permits.
- [ ] L1086: Documentation explains real capabilities and limitations.

### 32. Final Deliverables

- [ ] L1094: The complete KeyMate installer.
- [ ] L1095: A portable build if supported.
- [ ] L1096: The complete source repository.
- [ ] L1097: Build instructions.
- [ ] L1098: Installation and setup instructions.
- [ ] L1099: Automated test results.
- [ ] L1100: Performance benchmark results.
- [ ] L1101: A feature completion checklist.
- [ ] L1102: A compatibility matrix.
- [ ] L1103: Known limitations and any required physical-hardware verification.
- [ ] L1104: Recovery and emergency-stop instructions.
- [ ] L1108: Implemented and verified.
- [ ] L1109: Implemented but awaiting physical-hardware verification.
- [ ] L1110: Supported with compatibility limitations.
- [ ] L1111: Technically unsupported.

### 33. Final Directive


### CRITICAL KEYMATE ARCHITECTURE CORRECTION


### Primary Objective

- [ ] L1137: Two users interacting with different windows on the same desktop.
- [ ] L1138: Two users interacting with different elements inside the same application instance.
- [ ] L1139: Two users collaborating within the same window.
- [ ] L1140: Multiple users performing independent actions simultaneously.
- [ ] L1141: Optional separate workspaces and isolated environments.

### Shared Desktop Requirements

- [ ] L1149: Claim an application before interacting with it.
- [ ] L1150: Stay inside an assigned screen region.
- [ ] L1151: Switch between isolated desktops.
- [ ] L1152: Wait for the other user to finish moving their cursor.
- [ ] L1153: Manually transfer control for every interaction.
- [ ] L1154: Run separate instances of an application unnecessarily.

### Same-Application Interaction

- [ ] L1164: Two users interacting with different areas in the same browser window.
- [ ] L1165: One user scrolling while another selects text.
- [ ] L1166: Two users clicking different controls.
- [ ] L1167: Two users interacting with different text fields.
- [ ] L1168: One user dragging an object while another interacts with an unrelated control.
- [ ] L1169: Two users interacting with the same document.
- [ ] L1170: Two users drawing on the same canvas.
- [ ] L1171: Multiple users interacting with the Windows desktop and File Explorer.

### Independent Interaction Contexts

- [ ] L1185: Cursor position.
- [ ] L1186: Hover target.
- [ ] L1187: Keyboard target.
- [ ] L1188: Mouse button state.
- [ ] L1189: Modifier state.
- [ ] L1190: Dragging state.
- [ ] L1191: Scroll target.
- [ ] L1192: Selection context where supported.
- [ ] L1193: Shortcut context.
- [ ] L1194: Touch and gesture state.

### Collaboration Engine

- [ ] L1202: Multiple simultaneous pointers.
- [ ] L1203: Independent control interaction.
- [ ] L1204: User-specific selection indicators.
- [ ] L1205: Per-user caret visualization where supported.
- [ ] L1206: Simultaneous drawing.
- [ ] L1207: Colored annotations.
- [ ] L1208: Collaborative object manipulation.
- [ ] L1209: Conflict detection.
- [ ] L1210: Resolution of competing actions on the same object.

### Compatibility Research


### Default Configuration

- [ ] L1230: Shared Desktop Mode is the default.
- [ ] L1231: All users can access the entire desktop.
- [ ] L1232: All cursors are visible.
- [ ] L1233: Application ownership restrictions are disabled.
- [ ] L1234: Workspace boundaries are disabled.
- [ ] L1235: Users can freely interact with compatible applications.
- [ ] L1236: Conflicts are handled automatically.
- [ ] L1237: Separate workspaces are available as an optional feature.

## Evidence and final audit

The per-item boxes remain pending until matched against actual execution evidence. A requirement documented as unavailable is not implemented. Automated simulations do not prove physical-device isolation.

- Recovery executable: dedicated watchdog with executable/start-time/session validation; fail-open because no backend suppresses system input. Self-test covers heartbeat path confinement and isolated-guest clipboard default. Process watchdog test pending UI integration.
- Isolation integration: executable prerequisite detection and safe .wsb generation. Windows Sandbox supports separate guest focus and clipboard settings but does not provide dedicated host keyboard/mouse capture. Guest launch and external prerequisites require physical verification. No driver or licensing modifications.
- Installer: local WiX 5 toolchain selected; MSI build and administrative-image extraction pending published application. Live installation/uninstallation must be tested in a disposable VM.
- Other component evidence is recorded in test-report.md and compatibility.md as tests run.

