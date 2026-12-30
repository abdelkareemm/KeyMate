# Performance

## AI seats: end-to-end latency

`KeyMate.exe --selftest-seats <report.json> [keymate-e2e.exe] --bench [--iterations N]` times every MCP seat tool
the way an agent calls it: a `tools/call` message goes through the MCP dispatcher, over the persistent seat pipe to
the app's seat server, and the reply is serialised to its output line. It opens its own test window (an edit box
and two buttons), prints a table and writes the same numbers as JSON. It injects real input, so hold
`artifacts/.live-input.lock` while it runs.

Measured on the development PC (3840x2400 screen, 30 iterations, milliseconds, p50 / p95):

| step | before | after |
|---|---:|---:|
| status | 1.0 / 1.4 | 0.7 / 0.9 |
| move | 1.4 / 1.8 | 0.9 / 1.0 |
| click at x, y (move, settle, press, release) | 98 / 116 | 20 / 22 |
| click_element | 5.6 / 6.9 | 3.2 / 5.2 |
| type_text, 100 characters | 824 / 861 | 56 / 79 |
| type_into, 20 characters | 33 / 37 | 15 / 33 |
| snapshot / find of the test window | 61 / 99, 53 / 68 | 0.9 / 1.1, 0.9 / 1.1 (cached tree) |
| batch of 10 moves | 13 / 15 | 13 / 16 |
| wait_for (true after 50 ms) | 162 / 220 | 87 / 426 (fresh reads, ~21 ms each) |
| screenshot, window region | 25 / 33 | 8 / 21 |
| screenshot, full screen 3840x2400 to 1600 wide | 417 / 484 | 76 / 86 |
| screenshot, full screen at 3840 wide | 658 / 814 | 107 / 112 |

The typing, snapshot and cache rows moved because other work landed in the same period; this section's own
changes are the click, screenshot, logging and polling rows. Run-to-run noise on a busy PC is large (the machine
was running other builds), so compare p50s.

What changed on the seat path:

- Screenshots reuse one DIB section (no new bitmap, no `GetDIBits` copy per call) and scale on all cores; the
  scaler sums rows once per output row instead of re-reading pixels. The remaining time is `BitBlt` reading the
  screen (about 70-100 ms for 3840x2400), which GDI cannot avoid; DXGI desktop duplication would be the next step.
- The action log keeps its file open instead of creating the directory, reading the size and reopening the file
  on every action.
- A click holds the button 10 ms (was 25) and only waits between the clicks of a double click; the MCP `click`
  settles 8 ms after moving (was 30); `wait_for` and `observe` poll with fresh reads (never the tree cache, since not every control raises a UIA change event), 2 ms pauses at first and 5 to 60 ms later (was 40 up to 250 ms). One fresh read of a small window costs about 21 ms in UIA itself, so p50 sits around 80-100 ms with the 50 ms delay.
- The seat pipe already used one persistent connection with compact JSON and length-prefixed frames; no change
  was needed there. MCP output is flushed once per reply.
