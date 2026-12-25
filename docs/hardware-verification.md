# Physical hardware verification script

Everything below must be done by a person with real devices. The automated router E2E test (`keymate-e2e`, see docs/TESTING.md) uses *virtual* devices (injected input carrying a test marker) and cannot prove that real devices are attributed and routed correctly. Each step has an exact action and an exact pass condition. Record PASS/FAIL and notes in the table at the end and copy it into `PROGRESS.md` (items marked `[hw]`).

Target machine: 2019 MacBook Pro, Windows 11 via Boot Camp. Devices: built-in keyboard + built-in trackpad (user A), external USB or Bluetooth keyboard + external mouse (user B). Optional: a third keyboard/mouse pair, an external touchscreen.

Do not type passwords or private text during the tests. Use Notepad windows.

## 0. Safety preparation (do this first, takes 2 minutes)

1. Build or install KeyMate (see the Build section of `README.md`). The MSI installs per-user to `%LOCALAPPDATA%\KeyMate\Application`.
2. Open a Command Prompt and keep it open; copy this line into it but do not press Enter:
   `"%LOCALAPPDATA%\KeyMate\Application\KeyMate.Recovery.exe" --recover`
   (Portable/dev build: `dist\portable\KeyMate.Recovery.exe`, or `target\release\keymate-recovery.exe` after `cargo build --release` (the release script renames it).)
3. Confirm **Ctrl+Alt+Del → Task Manager** works. That path is always native Windows input.
4. PASS: you have three independent ways out — Ctrl+Alt+F11, the prepared `--recover` command, Task Manager.

## 1. Device enumeration and identity

| # | Action | Pass condition |
|---|---|---|
| 1.1 | Start KeyMate. Open **Devices**. | Built-in keyboard, built-in trackpad, external keyboard, external mouse are all listed with plausible type (Keyboard/Mouse/Touchpad) and connection (USB/Bluetooth/Internal). Write down how the trackpad appears. |
| 1.2 | Move only the external mouse. | Only that row's activity indicator changes. |
| 1.3 | Move only the built-in trackpad (one finger). | Only the trackpad row changes. **If nothing changes or an "unattributed" row changes: record "trackpad not attributable" — this is the precision-touchpad limitation (zero device handle). Boot Camp's Apple trackpad driver may or may not be a precision touchpad.** |
| 1.4 | Press Shift on the built-in keyboard, then on the external keyboard. | Each press lights only its own keyboard's row. |
| 1.5 | Unplug/replug the external mouse (USB) or turn it off/on (Bluetooth). | Row goes disconnected then connected; it keeps its assignment after reconnect. Note if a new identity appears instead. |

## 2. Setup wizard

| # | Action | Pass condition |
|---|---|---|
| 2.1 | Open the setup wizard. User 1: Identify pointer → move trackpad; Identify keyboard → press Shift on built-in keyboard. | Devices page shows both assigned to User 1. |
| 2.2 | User 2: same with the external mouse and keyboard. | Both assigned to User 2. |
| 2.3 | Tick the confirmation, **Confirm configuration**, then **Activate**. | Routing active; two coloured cursors appear (blue = User 1, emerald = User 2); the normal Windows arrow is hidden. |

## 3. Independent pointers

| # | Action | Pass condition |
|---|---|---|
| 3.1 | Both people move their pointers at the same time in different directions for 10 s. | Each coloured cursor follows only its own device; no jumping between positions; no visible lag (>100 ms) or stutter. |
| 3.2 | Each moves to a different screen corner (and onto the other monitor, if any). | Cursors reach all edges, including a monitor left of/above the primary (negative coordinates). |
| 3.3 | Trackpad two-finger scroll over Notepad A while the mouse wheel scrolls Notepad B. | Each window scrolls only by its own user's scroll. |
| 3.4 | Compare speed with normal Windows (pause KeyMate, move, re-activate). | Pointer speed/acceleration feels similar; adjust per-user sensitivity if not. |

## 4. Simultaneous typing (the core requirement)

Open two Notepad windows side by side: **A** (left) and **B** (right).

| # | Action | Pass condition |
|---|---|---|
| 4.1 | User 1 clicks into A; User 2 clicks into B. | Each click lands in the window under that user's own cursor. |
| 4.2 | Both type a sentence at the same time (User 1: `the quick brown fox`, User 2: `jumps over the lazy dog`). | A contains only User 1's text, B only User 2's, in order, no lost or doubled characters, no characters in the wrong window. |
| 4.3 | User 2 holds Shift and keeps it held while User 1 types `abc`. | A shows lowercase `abc` (User 2's Shift does not leak into User 1). |
| 4.4 | User 1 types capitals with Shift and punctuation (`Hello, World!?`) while User 2 types digits. | Correct characters in both windows. Try both keyboard layouts if you use a non-US layout. |
| 4.5 | User 1 (background window) presses Ctrl+A then Ctrl+C in A; User 2 keeps typing in B. | A's text is selected/copied; B receives no Ctrl+A; B is the front window again afterwards. A brief focus flicker is acceptable — note how long. |
| 4.6 | Both press Backspace/Enter/arrow keys in their own window. | Editing keys act only in the owner's window. |
| 4.7 | Repeat 4.2 with A = WordPad/Word or a browser text field and B = Notepad. | Record per app whether background typing works (works / needs foreground / fails). |

## 5. Clicking, dragging and conflicts

| # | Action | Pass condition |
|---|---|---|
| 5.1 | User 1 drag-selects text in A while User 2 clicks repeatedly in B. | User 1's selection is not broken; User 2's clicks arrive in B (caret moves). |
| 5.2 | User 1 drags a window title bar while User 2 types in B. | Window moves smoothly; typing continues. |
| 5.3 | Both try to drag at the same time. | First drag wins; the second user cannot start a drag until the first is released; no stuck mouse button afterwards. |
| 5.4 | Both click the same button simultaneously. | One click registers; no duplicated action; no stuck button. |
| 5.5 | Double-click a word with each user. | Double-click selects the word for each user independently. |

## 6. Touchscreen (only if available)

| # | Action | Pass condition |
|---|---|---|
| 6.1 | Touch the screen while both pointers are idle. | Touch acts at the finger, as native Windows touch. |
| 6.2 | Touch while another user is typing. | Typing continues in the typist's window. |

## 7. Safety and recovery

| # | Action | Pass condition |
|---|---|---|
| 7.1 | While both are typing, press **Ctrl+Alt+F11** on the external keyboard. | Routing stops within 1 s; normal Windows arrow reappears; both keyboards/mice control Windows normally. |
| 7.2 | Re-activate. Tray → **Pause**. | Same as 7.1. |
| 7.3 | Re-activate. While User 2 holds Shift and a mouse button, unplug User 2's keyboard and mouse. | No stuck Shift or button for User 1 (type `abc` → lowercase; clicks work). |
| 7.4 | Re-activate. Kill KeyMate in Task Manager (End task on KeyMate). | Within ~5 s the normal cursor is back and no key is stuck (watchdog). `%LOCALAPPDATA%\KeyMate\recovery.log` has a new line. |
| 7.5 | Re-activate. Run the prepared `--recover` command (or Start → Restore normal input). | KeyMate closes; normal cursor; no stuck keys. |
| 7.6 | Re-activate. Lock the PC (Win+L) and unlock with either keyboard. | Lock screen and password entry work natively; after unlock routing either resumes or is paused cleanly — never stuck. |
| 7.7 | Re-activate. Close the lid / sleep, wake. | Same as 7.6; devices reconnect. |
| 7.8 | Open an elevated (Run as administrator) Command Prompt and try typing into it as the background user. | Expected limitation: may not work. It must not break the other user's input. |

## 8. Endurance and performance

| # | Action | Pass condition |
|---|---|---|
| 8.1 | Both users work normally for 15 minutes (browse, type, drag). | No crash, no fail-open message, no stuck keys, no drift between visible cursor and click location. |
| 8.2 | Open **Diagnostics** afterwards. | Dropped packets 0 (or near 0); note forwarded/coalesced counts and hook timeouts. |
| 8.3 | Task Manager → KeyMate CPU while both move continuously. | Note CPU % (target: well below 10 % on the MacBook). |

## Results template

```
Date / Windows build (winver):
Machine / Boot Camp driver version:
Devices (model, USB/Bluetooth):
Monitor layout and scaling:
KeyMate commit / build:

Step | PASS/FAIL | Notes
1.1  |           |
...
```

Paste the filled table into `PROGRESS.md` under "Hardware verification results" and flip each `[hw]` item to `[x]` (pass) or to `[ ]` with a bug note (fail).
