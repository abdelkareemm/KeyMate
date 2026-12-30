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
| status | 0.98 / 1.41 | 1.45 / 1.68 |
| move | 1.45 / 1.83 | 2.38 / 3.27 |
| click at x, y (move, settle, press, release) | 98 / 116 | 23 / 31 |
| click_element | 5.6 / 6.9 | 4.2 / 11 |
| type_text, 100 characters | 824 / 861 | 108 / 111 (paced typing, other work) |
| type_into, 20 characters | 33 / 37 | 18 / 24 |
| snapshot / find of the test window | 61 / 99, 53 / 68 | 0.7 / 1.1 (cached tree, other work) |
| batch of 10 moves | 13 / 15 | 11 / 12 |
| wait_for (true after 50 ms) | 162 / 220 | 131 / 248 |
| screenshot, window region | 25 / 33 | 25 / 25 |
| screenshot, full screen 3840x2400 to 1600 wide | 417 / 484 | 155 / 179 |
| screenshot, full screen at 3840 wide | 658 / 814 | 143 / 182 |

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
  settles 8 ms after moving (was 30); `wait_for` polls from 15 ms up to 60 ms (was 40 up to 250).
- The seat pipe already used one persistent connection with compact JSON and length-prefixed frames; no change
  was needed there. MCP output is flushed once per reply.
