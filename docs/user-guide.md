# KeyMate user guide

KeyMate lets several people use one Windows desktop at the same time. Each person has their own mouse or touchpad and their own keyboard, their own coloured pointer with a name label, and their own typing target. Everyone can work in different windows at the same moment.

> If anything ever feels stuck, press **Ctrl+Alt+F11** on any keyboard. It stops sharing immediately and gives everyone back the normal Windows pointer. **Start → Restore normal input** does the same if KeyMate is not running.

## 1. Before you start

- Connect every device you want to use (USB or Bluetooth). Built-in laptop keyboards and touchpads count as devices too.
- Games and remote-desktop sessions read input their own way and are not supported while sharing.
- KeyMate needs no administrator rights, drivers, account or internet connection.

### First-run setup

The first time KeyMate opens, a short setup walks through everything (run it again any time with **Run setup** on Overview):

1. Name the people sharing the PC (up to four here; add more later on People).
2. Each person in turn moves their mouse or touchpad, then presses a key on their keyboard. The first device that moves or is pressed is assigned to them. Only the device is recorded, never the key.
3. Assign touchpads. Touchscreens are listed as *Shared*: Windows cannot tell whose finger touched the screen.
4. Pick colours (KeyMate warns when two are hard to tell apart).
5. Try it together: **Start test** turns sharing on and shows, per person, whether their pointer moved, whether they clicked into a window and whether their keyboard reached KeyMate. **Ctrl+Alt+F11** stops at any time.

Closing or skipping the setup leaves your devices as they are; it is not shown again automatically.

## 2. The window

KeyMate opens a dashboard with a navigation rail on the left (**Ctrl+1** … **Ctrl+8** switch pages, **F5** refreshes devices). The pill at the top right shows the state: *Stopped*, *Sharing · N active*, *Identifying device* or *Input unavailable*. The status bar at the bottom shows the last thing that happened.

The notification-area (tray) icon has the same essentials: Open, Start/Pause sharing, Operating mode, Workspace layout, People with input, Clear annotations, **Emergency restore (Ctrl+Alt+F11)** and Exit. While sharing, closing the window keeps KeyMate in the tray; use Exit there.

Only one KeyMate runs at a time; starting it again brings the existing window to the front.

## 3. People

On **People** you set, for each person:

- name and initials (shown on their pointer label),
- colour, from the Standard, High contrast or Colour-blind safe palette or any hex value. KeyMate tells you the contrast against light and dark windows and warns when two people's colours are too similar,
- pointer size, speed, scroll speed and shape (arrow, circle, ring, crosshair, …), outline, trail and click ripples, with a live preview,
- whether their input is enabled, whether they join the Collaboration surface, and whether their pointer stays inside their workspace.

**Add person**, **Import person…** and **Export…** move a single person between PCs (a small `.keymate-profile.json` file). **Remove** asks first.

## 4. Devices

Each device belongs to one person. The quickest way to assign one:

1. Under **Identify by using it**, choose the person and (optionally) whether you want a keyboard or a pointing device.
2. Click **Identify**, then press a key or click with the device that should be theirs.
3. KeyMate reports "*Device* assigned to *person*". Nothing you typed is kept.

You can also choose the owner from the drop-down next to any device. Devices are grouped into pointing devices, keyboards and other input, and show their connection, whether they are connected, and when they were last used. **Details** shows the manufacturer, hardware ID and device path. Unassigned devices keep working normally.

## 5. Sharing

Click **Start shared desktop** on Overview (or **Start sharing** in the header, or the tray). KeyMate starts only when the input service, the router and the emergency shortcut are ready and at least one connected device is assigned; otherwise the button explains what is missing.

While sharing:

- **Pointing.** Each person moves their own coloured pointer. The Windows arrow is hidden (Settings can keep it visible) and restored when sharing stops.
- **Clicking.** A click goes to the window under *your* pointer.
- **Typing.** Your keys go to the window you last clicked, even when someone else's window is in front.
- **Dragging.** While one person drags, others can still click (Settings → *Allow clicks while someone else drags*).
- **Hover.** The Windows pointer stays with whoever moved last for a short *hover hand-off delay*, so menus and tooltips do not flicker.
- **Personal shortcuts.** On Settings, each person can bind shortcuts such as *Toggle label*, *Toggle cursor*, *Clear annotations* *Next presentation tool* or *Find my pointer* that only their own keyboard triggers.
- **Find my pointer.** Lost your pointer among the others? Tap **Ctrl twice** quickly on your own keyboard: your pointer pulses with shrinking rings and shows your name for about a second. Nobody else's pointer changes. Ctrl used in a shortcut (Ctrl+C), held down or with a click never triggers it. **Find pointer** on the People page pulses one person, **Find pointers** on Overview and **Show everyone's pointer** in the tray pulse everyone. Turn the gesture off under Settings → *Find my pointer*.

Sharing pauses by itself when the screen layout changes, a device disconnects, the session locks or Windows goes to sleep.

## 6. Modes and workspaces

Overview → **Mode**:

- **Shared desktop** (default): everyone works anywhere.
- **Dedicated workspaces**: each person has a region; pointers can be kept inside.
- **Isolated workstations**: one monitor per person.
- **Presentation**: presenters draw on top of every window with **Pen**, **Highlighter**, **Laser** or **Eraser**; middle-click clears, right-click is a laser. With *Pointers only*, audience pointers are visible but their clicks never reach applications; you can let individual people click through.

**Workspaces** has layout presets (Whole desktop, Side by side, Top and bottom, One monitor each, Everyone on the main display, Presenter and audience), a monitor map where you can drag each person's region, and exact regions as "X, Y, width, height". Workspaces are a convenience, not a security boundary; **Create Sandbox configuration…** writes a Windows Sandbox file for real isolation.

## 7. Applications

Optional per-program rules:

- **Claim** a window for the person chosen in *Act as*; with ownership enabled, other people's clicks wait their turn according to the conflict policy.
- Each rule chooses how keys reach that program: *Fully independent* (keys are posted in the background), *Targetable with limitations*, *Coordinated shared control* (people take turns at the front) or *Monitor only* (normal Windows input). These are passed to the router as per-program keyboard delivery.
- **Move to region** moves a window into that person's workspace; **Launch** starts a program.

## 8. Collaboration

A shared note where every person types with their own keyboard at the same time, each with a coloured caret. While sharing and on this page, keyboards type here instead of into other windows. The note lives only in memory. The same page sets the **conflict policy** (first interaction, owner priority, explicit hand-off, shared) with its timeout, and the **clipboard** behaviour (shared Windows clipboard, per-person clipboard, explicit commands, disabled).

With any clipboard setting other than *Shared Windows clipboard*, KeyMate keeps one clipboard per person while sharing. A copy (Ctrl+C, Ctrl+X, Ctrl+Insert, Shift+Delete, or a menu Copy right after that person clicked) belongs to whoever made it, and that person's Ctrl+V or Shift+Insert pastes their own copy, even when someone else copied later. The page lists who has a copy (format count, size, age, never the contents) and, unless the setting is *Disabled*, has **Send to …** buttons to hand a copy to someone else. Limits: Paste chosen from a menu or toolbar uses whatever is on the Windows clipboard at that moment; copies are kept in memory only and forgotten when sharing stops; content that password managers mark as private is not kept; Windows clipboard history (Win+V) does not record KeyMate's swaps.

## 9. Settings

Theme (System, Light, Dark), Start with Windows (starts in safe mode: sharing stays off), the shared-desktop switches, personal shortcuts, Export/Import settings, Restore defaults (the old file is kept as a backup) and the privacy statement. *Allow KeyMate-aware apps to receive per-user input* is off by default and local-only.

Settings live in `%LOCALAPPDATA%\KeyMate\config.json` (same format as earlier KeyMate versions) and `routing.json`. A damaged file is never overwritten: KeyMate loads the last good backup or safe defaults and keeps the damaged file next to it.

## 10. Pausing, exiting, recovering

| Want to… | Do this |
|---|---|
| Stop sharing | **Stop sharing** on Overview, the header button, or tray → **Pause sharing** |
| Stop immediately from any keyboard | **Ctrl+Alt+F11** (works even if the window is busy) |
| Restore input if KeyMate is gone | **Start → Restore normal input** (or `KeyMate.exe --recover`) |
| Start without sharing | `KeyMate.exe --safe` |
| Developer console with a live log | `KeyMate.exe -dev` |
| Force a theme | `KeyMate.exe --theme Light` / `Dark` / `System` |
| Check routing on this PC | `KeyMate.exe --selftest-routing report.json` (uses virtual test devices, clicks nothing) |

**Sleep and lock.** Sharing stops by itself just before the PC sleeps or locks, so the lock screen and the wake-up screen always get normal input. After the PC wakes, sharing restarts by itself after about 3 seconds (time for wireless mice and keyboards to reconnect). After a lock, KeyMate asks "Resume shared desktop?" when you sign back in; it never resumes on its own.

KeyMate starts a recovery watchdog. If KeyMate crashes or hangs, the watchdog restores the pointer and releases held keys and buttons within seconds.

## 11. Troubleshooting

| Symptom | What to try |
|---|---|
| Windows pointer invisible after a crash | Start → *Restore normal input*, or Ctrl+Alt+Del → Task Manager → *Run new task* → `%LOCALAPPDATA%\KeyMate\Application\KeyMate.exe --recover`. |
| "Ctrl+Alt+F11 is taken by another program" | Close the program that registered it; KeyMate will not share without its emergency stop. |
| A key seems held | Press and release it on every keyboard; if it persists, press Ctrl+Alt+F11. |
| A device moves the normal pointer | It is unassigned or cannot be told apart (some precision touchpads). Check **Devices** and use Identify. |
| Background typing does not arrive in an app | Set that program to *Coordinated shared control* on **Applications**, or click its window first. |
| Typing into an administrator window fails | Windows blocks input from normal programs into elevated windows. |
| Things feel slow | **Diagnostics** shows dropped packets and pointer latency; export the report when asking for help. |

The **Diagnostics** report contains device types, counters and settings, never typed text or clipboard contents.
