# KeyMate user guide

KeyMate lets several people share one Windows desktop at the same time. Each person has their own keyboard and pointing device (mouse, touchpad, touchscreen), their own coloured cursor and their own typing target.

> Physical multi-device use is still being verified. If anything feels stuck, press **Ctrl+Alt+F11** on any keyboard, or run **Start → Restore normal input**.

## 1. Before you start

- Connect every device you want to use (USB or Bluetooth). Built-in laptop keyboards and touchpads count as devices too.
- Close games and remote-desktop sessions; they read raw input and are not supported.
- Know the two escape hatches: **Ctrl+Alt+F11** (emergency stop) and **Start → Restore normal input**.

## 2. First start and the setup wizard

KeyMate starts with routing **paused**. Until you activate it, every device controls the normal Windows pointer and keyboard exactly as before.

1. Open KeyMate. If setup has not been confirmed, the **Hardware setup** window opens (also: *Devices → Setup wizard* or *Settings → Set up and verify hardware*).
2. For each user (User 1, User 2, …):
   - Click **Identify pointer**, then move *only* that person's mouse/touchpad. KeyMate assigns the device that moved.
   - Click **Identify keyboard**, then press one harmless key (for example Shift) on *only* that person's keyboard.
3. Open **Devices** to review the list: each device shows its type, connection (USB/Bluetooth), status and assigned user. Fix mistakes by dragging a device onto a user on the **Users** page.
4. Tick *"I reviewed assignments…"* and click **Confirm configuration**.
5. Click **Activate** (or tray icon → *Activate / resume*).

Changing an assignment later sets the configuration back to "not verified" so you are asked to confirm again.

## 3. Users

On **Users** you can rename people and choose:

- display name, initials and cursor colour (defaults: blue, emerald, purple, orange, pink, cyan; high-contrast and colour-blind-safe palettes exist in the core model),
- cursor size, shape, outline, label and click indicators,
- pointer sensitivity, scroll speed and double-click time,
- whether the user may provide input at all.

Profiles are saved in `%LOCALAPPDATA%\KeyMate\config.json`. **Settings → Export/Import** saves or loads the whole configuration; a damaged file is never overwritten — KeyMate loads the last good backup or safe defaults and keeps the damaged file next to it.

## 4. Using the desktop together

When KeyMate is active:

- **Pointing.** Each person moves their own coloured cursor. The normal Windows arrow is hidden while routing is active and restored when you pause or exit.
- **Clicking.** Clicking gives your click to the window under *your* cursor. A click normally brings that window to the front and gives you the keyboard focus for it.
- **Typing.** Your keystrokes go to the window you last clicked, even when someone else's window is in front. The person whose window is in front types natively; everyone else's text is typed into their own window in the background.
- **Shortcuts.** Ctrl/Alt shortcuts (Ctrl+S, Ctrl+V, Alt+Tab-free shortcuts) from a background user briefly bring that user's window to the front, run the shortcut, and return the front window to the other person. You may see a short flicker.
- **Dragging.** While one person drags (selecting text, moving a window), they own the real Windows pointer. Other people can still click — the click is delivered to the window under their cursor — but cannot start a second drag until the first one ends.
- **Scrolling.** Scrolling goes to the window under your own cursor.
- **Windows-wide keys** (Win key, Ctrl+Alt+Del, Ctrl+Shift+Esc, lock keys) always behave like normal Windows.

### Workspaces (optional)

The **Workspaces** page and the tray menu offer layouts: *Shared* (everyone everywhere — the default), *Side by side*, *Top/bottom*, *One per monitor*. Restricting a person's cursor to their region is **off** unless you turn it on.

### Applications (optional)

The **Applications** page lets you save per-app rules (owner, shared, locked). Rules are only enforced when ownership is enabled in Settings; by default every app is shared.

### Clipboard

Windows has one clipboard; by default everyone shares it like normal. Collaboration features offer per-user in-memory copy/paste and an explicit "share with" transfer that the receiver must approve. Clipboard contents are never saved to disk.

## 5. Pausing, exiting, recovering

| Want to… | Do this |
|---|---|
| Pause routing (everyone back to one normal pointer) | Tray → **Pause**, or the Pause button |
| Stop immediately from any keyboard | **Ctrl+Alt+F11** |
| Restore input if KeyMate is gone or misbehaving | **Start → Restore normal input** (or `KeyMate.Recovery.exe --recover`) |
| Reset settings to defaults (old file kept as a backup) | `KeyMate.Recovery.exe --reset` |
| Start without routing | `KeyMate.App.exe --safe` |

If KeyMate crashes, its watchdog restores the cursor and releases stuck keys/buttons within a few seconds and logs to `%LOCALAPPDATA%\KeyMate\recovery.log`.

## 6. Troubleshooting

| Symptom | What to try |
|---|---|
| Windows cursor invisible after a crash | Start → *Restore normal input*. If the Start menu is hard to reach: Ctrl+Alt+Del → Task Manager → *Run new task* → `"%LOCALAPPDATA%\KeyMate\Application\KeyMate.Recovery.exe" --recover`. |
| A key seems held (Shift/Ctrl stuck) | Press and release that key on every keyboard; if it persists, *Restore normal input*. |
| A device moves the normal pointer / doesn't get its own cursor | It is unassigned, or the device can't be attributed (some precision touchpads). Check **Devices**; reassign with the wizard. |
| Two identical mice swap after replugging | Identity is based on the USB port path when the device has no serial number. Re-run *Identify* after moving devices between ports. |
| Background typing doesn't arrive in an app | That app ignores posted characters (UWP/WinUI, some games). Click the window to bring it to the front, or use it as the foreground user. |
| Typing into an administrator window fails | Windows blocks non-elevated input into elevated windows. Run that app non-elevated, or accept it as foreground-only. |
| Everything feels laggy | Check **Diagnostics** for dropped/coalesced packets; close input-heavy overlays; pause and re-activate. |
| KeyMate stopped routing by itself | A fail-open watchdog fired (hook not answering, or Raw Input silent). Check the status bar/Diagnostics, then re-activate. |

Report issues with the **Diagnostics** page contents (it contains device types and counts, never typed text).
