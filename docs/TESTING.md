# Testing KeyMate

All commands run from the repository root on Windows. Live tests move the real pointer and type into
real windows: don't use the PC while they run, and close other programs that grab the foreground.

## Unit and integration tests

```powershell
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

## End-to-end (virtual devices)

`keymate-e2e` drives the real router with virtual test devices (SendInput tagged with
`dwExtraInfo = 0x4B4D00nn`, which the router treats as device `virtual-nn`).

| Command | What it covers |
|---|---|
| `target\release\keymate-e2e.exe` | Functional suite: isolation, background typing, clicks, drags, recovery (60 checks) |
| `target\release\keymate-e2e.exe --perf <json>` | Latency and CPU at 1000 Hz |
| `target\release\keymate-e2e.exe --stress <json> [--minutes N]` | Stress tests from specification section 28 (below) |
| `KeyMate.exe --selftest` | In-app self test (12 checks) |

Live runs take the lock file `artifacts\.live-input.lock` so that two runs never fight over the pointer.

### Stress suite (`--stress`)

Default soak is 30 minutes. The report is JSON (`Results[{Name, Ok, Detail}]`, `Passed`, `Failed`).
`KEYMATE_STRESS_ONLY=bursts` runs only the mouse bursts.

| Scenario (section 28) | Check |
|---|---|
| High-volume input | 20 000 moves per mouse for 1, 2 and 4 mice; every move is suppressed and pointers stay on screen; motion is preserved when Windows merges one device's queued raw moves |
| Simultaneous presses | 4 keyboards type interleaved into 4 windows; one person's held Shift never reaches another; 200 simultaneous button presses all released |
| Repeated disconnects | 100 unplug/replug cycles while Shift and a button are held: nothing stays pressed, the device routes again afterwards |
| Rapid window creation | ~150 windows created and destroyed while 4 people type |
| Activate / deactivate | 200 start/stop cycles: cursor restored every time, p50/p99 start and stop times |
| Resolution / monitor change | A pointer left on a removed monitor is clamped back on screen |
| Extended session | Soak: typing every few seconds, memory, handles, GDI and USER objects and CPU sampled 30 times |
| End state | Cursor visible, no key or button held |

Sleep / resume and lock / unlock can't be triggered by a test program. They are handled in
`crates/keymate-app/src/power.rs`, which has unit tests for its state machine. See the manual
steps below.

## Visual checks

`KeyMate.exe --capture <dir>` opens every page, saves a PNG of each and exits. Options:

| Setting | Effect |
|---|---|
| `--theme Light` or `--theme Dark` | Theme |
| `KEYMATE_CAPTURE_SIZE=900x560` | Window size in logical points (smallest supported is 900x560) |
| `KEYMATE_CAPTURE_ZOOM=1.5` | Emulates 150 % display scaling |
| `KEYMATE_CAPTURE_SETUP=1` | Opens the first-run setup dialog over Overview |
| `LOCALAPPDATA=<dir>` | Uses `<dir>\KeyMate\config.json`, for example 8 people with long names |

Checked on 2026-12-24: light and dark, 1280x860, 980x640, 900x560, 150 % scaling, 8 people with
names up to 50 characters, device ids of 80 characters. Fixed in that pass: the name label in the
pointer preview, the name and status pill on Overview cards, colour swatches, the person picker,
the contrast note and the Collaboration legend all overflowed at small sizes or with long names;
they now wrap or are shortened with "...", with the full name on hover. Readiness lines wrap, and the
sidebar hides the emergency-stop reminder when the window is too short for it (the shortcut still
works). The setup dialog dims the page behind it and scrolls when the window is short.

## Manual checks (need a person or hardware)

1. Sleep: start sharing, then Start > Power > Sleep. On wake the pointer and keyboard work normally at
   once; after about 3 seconds sharing restarts by itself.
2. Lock: start sharing, press Win+L. On the lock screen input is normal. After signing in, KeyMate asks
   "Resume shared desktop?"; it never resumes on its own after a lock.
3. Real devices: see `docs/hardware-verification.md`.
