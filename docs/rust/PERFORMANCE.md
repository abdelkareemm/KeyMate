# C# 0.2.0 vs Rust 0.3.0 — measured comparison (2026-12-24, same machine, virtual test devices)

> **History.** The C#/C implementation this describes was removed in 0.3.0. It is legacy, preserved in git tag `legacy-csharp-0.2.0` (`git checkout legacy-csharp-0.2.0`). Paths such as `src/`, `tests/`, `native/` and `samples/` below refer to that tag, not to the current tree.

Raw data: `artifacts/baseline-csharp-*.json`, `artifacts/rust-*.json`, `artifacts/final-rust-*.json` (not committed).

## Tests

| Suite | C# 0.2.0 | Rust 0.3.0 |
|---|---|---|
| Unit/integration tests | 40 core + 45 Windows + 29 app + 17 SDK | 211 (`cargo test --workspace`), 0 failed |
| Router end-to-end (virtual devices) | 54/54 | 54/54 (9 consecutive clean runs) |
| App routing self-test | 11/12 (presentation pointer-only failed) | 12/12 |
| Recovery (live) | 12/12 | 12/12 |
| Installer (install/upgrade/uninstall, live) | 23/23 | 25/25 (adds upgrade-from-0.2.0 and watchdog checks) |
| App compatibility | — | 11/11 |
| fmt / clippy `-D warnings` | n/a | clean |

## Input routing (keymate-e2e --perf, 1000 Hz virtual mice)

| Metric | C# | Rust |
|---|---|---|
| Keyboard decision avg / p99 | 70.6 / 452 µs | 23.4 / 146 µs |
| Hook round trip avg / max | 158 / 8538 µs | 153 / 1081 µs |
| Mouse avg, 1 / 2 / 4 users | 36.2 / 17.1 / 14.7 µs | 4.7 / 3.0 / 2.8 µs |
| Mouse p99, 2 users | 240 µs | 11 µs |
| Router CPU (% of one core), 1 / 2 / 4 users | 4.7 / 12.5 / 17.2 | 2.4–3.3 / 4.0–5.6 / 5.5–7.2 (cycle-exact; was 2.1 / 10.4 / 15.6 before mouse coalescing) |
| Router process memory (peak working set / private) | 57 / 21 MB | 10 / 1.7 MB |
| Core engine per event (1/2/4 users) | 0.15–0.18 µs | 0.03 µs, 0 allocations |

## App and distribution

| Metric | C# | Rust |
|---|---|---|
| Startup to window | 1.70 s | 0.25–0.61 s |
| Idle CPU (of 16 cores) | 0.39% | 0.00–0.06% |
| Working set | 156 MB | 105 MB |
| MSI | 60.4 MB | 4.0 MB |
| Portable folder | 169 MB, 496 files | 9 MB, 22 files |
| Watchdog: crash → input restored | 589 ms | 235 ms |

## Stress (keymate-e2e --stress, 30-minute soak, 2026-12-24 23:22)

22/22 passed (artifacts/stress-report.json). Virtual test devices, 4 people, 4 target windows.

| Scenario | Result |
|---|---|
| Mouse bursts: 20 000 moves per mouse, 1 / 2 / 4 mice | all suppressed, pointers on screen; router p99 16 / 25 / 13 µs |
| Interleaved typing, 4 keyboards into 4 windows | 150/150/200/150 characters, 0 hook timeouts |
| Held Shift on one keyboard | does not reach another person's typing |
| 200 simultaneous button presses | all released |
| 100 unplug/replug cycles with Shift and a button held | 0 keys or buttons left held; device routes again |
| 142 windows created and destroyed while typing | 55/55 keys per person |
| 200 start/stop cycles | cursor restored every time; start p50 18.9 ms p99 22.5 ms, stop p50 16.6 ms p99 19.0 ms |
| Pointer left on a removed monitor | clamped back on screen |
| 30-minute soak | 38 462 keys, 0 lost; private memory -0.1 MB, handles -8, GDI +0, USER -1; router thread 2.5 % of a core, process 6.7 % |

The suite needs an idle desktop. An earlier run overlapped with UI screenshot runs that took the
foreground and lost typed keys (17/22); the rerun on an idle desktop passed every check.

## Not met / caveats
- Router CPU met the 8% target after 1 ms mouse coalescing (2 users 4.0–5.6%, 4 users 5.5–7.2%). Profiling showed ~40 µs of kernel time per WM_INPUT wakeup dominated, not routing logic (~3 µs). Measured with QueryThreadCycleTime; tick-sampled GetThreadTimes numbers varied ±50% between runs.
- Private memory of the app varies 111–152 MB between runs (GL driver allocations; not yet explained).
- All numbers use injected virtual devices; physical hardware (incl. the MacBook trackpad) is still unverified — see `docs/hardware-verification.md`.
- The WPF compatibility row now uses a real WPF TextBox hosted by Windows PowerShell 5.1 (no .NET build needed): CoordinatedSharedControl, as with C#.
