//! Asynchronous system-pointer mover.
//!
//! `SetCursorPos` / absolute `SendInput` go through win32k's raw input thread and wait for every low-level
//! mouse hook in the session; under load one call costs 0.3–2 ms. Doing that on the router thread stalls raw
//! input processing for every user (measured: mouse avg 150–300 µs/event with inline moves vs ~13 µs without).
//!
//! Hover/drag *moves* are therefore handed to this thread through a single-slot mailbox (latest position
//! wins — intermediate positions are worthless for a cursor). Anything whose meaning depends on the cursor
//! position (button and wheel injection) calls [`CursorMover::move_now`] instead, which runs inline and is
//! ordered after every earlier move: each move carries a sequence number and a move is applied only if it is
//! newer than the last applied one, under the `exec` lock. A stale mailbox move can never land after a
//! synchronous one.

use std::sync::atomic::Ordering::Relaxed;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;

use super::{win, Shared};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum MoveKind {
    /// `SetCursorPos(x, y)` (hover: Windows synthesises WM_MOUSEMOVE).
    SetPos,
    /// Marked absolute `SendInput` with normalised virtual-desktop coordinates (drag: the button is down).
    Absolute,
}

#[derive(Clone, Copy, Debug)]
struct Move {
    seq: u64,
    kind: MoveKind,
    x: i32,
    y: i32,
}

#[derive(Default)]
struct Slot {
    pending: Option<Move>,
    quit: bool,
}

struct Inner {
    slot: Mutex<Slot>,
    cv: Condvar,
    /// Serialises execution; holds the sequence number of the last applied move.
    exec: Mutex<u64>,
    next_seq: AtomicU64,
    shared: Option<Arc<Shared>>,
}

impl Inner {
    fn apply(&self, m: Move) -> bool {
        let Ok(mut last) = self.exec.lock() else {
            return false;
        };
        if m.seq <= *last {
            return false;
        }
        *last = m.seq;
        let ok = match m.kind {
            MoveKind::SetPos => win::set_cursor_pos(m.x, m.y),
            MoveKind::Absolute => win::send_mouse(0x8001 | 0x4000, m.x, m.y, 0),
        };
        if ok {
            if let Some(sh) = &self.shared {
                sh.c.injected_mouse.fetch_add(1, Relaxed);
            }
        }
        ok
    }
}

pub(super) struct CursorMover {
    inner: Arc<Inner>,
    thread: Option<JoinHandle<()>>,
}

impl CursorMover {
    /// `shared.c.injected_mouse` is incremented for every move Windows accepted.
    pub fn new(shared: Arc<Shared>) -> CursorMover {
        let inner = Arc::new(Inner {
            slot: Mutex::new(Slot::default()),
            cv: Condvar::new(),
            exec: Mutex::new(0),
            next_seq: AtomicU64::new(1),
            shared: Some(shared),
        });
        let worker = inner.clone();
        if std::env::var_os("KEYMATE_SYNC_CURSOR").is_some_and(|v| v == "1") {
            return CursorMover {
                inner,
                thread: None,
            };
        }
        let thread = std::thread::Builder::new()
            .name("keymate-cursor-mover".into())
            .spawn(move || {
                win::raise_thread_priority();
                loop {
                    let m = {
                        let Ok(mut s) = worker.slot.lock() else {
                            return;
                        };
                        while s.pending.is_none() && !s.quit {
                            s = match worker.cv.wait(s) {
                                Ok(g) => g,
                                Err(_) => return,
                            };
                        }
                        if s.quit {
                            return;
                        }
                        s.pending.take()
                    };
                    if let Some(m) = m {
                        worker.apply(m);
                    }
                }
            })
            .ok();
        CursorMover { inner, thread }
    }

    fn make(&self, kind: MoveKind, x: i32, y: i32) -> Move {
        Move {
            seq: self.inner.next_seq.fetch_add(1, Ordering::AcqRel),
            kind,
            x,
            y,
        }
    }

    /// Queues a move (replacing any not yet applied). Falls back to inline if the worker could not start.
    pub fn move_async(&self, kind: MoveKind, x: i32, y: i32) {
        let m = self.make(kind, x, y);
        if self.thread.is_none() {
            self.inner.apply(m);
            return;
        }
        if let Ok(mut s) = self.inner.slot.lock() {
            s.pending = Some(m);
        }
        self.inner.cv.notify_one();
    }

    /// Applies a move inline, after (and superseding) every earlier queued move. Returns whether Windows accepted it.
    pub fn move_now(&self, kind: MoveKind, x: i32, y: i32) -> bool {
        let m = self.make(kind, x, y);
        if let Ok(mut s) = self.inner.slot.lock() {
            s.pending = None;
        }
        self.inner.apply(m)
    }

    /// Drops a queued move that has not been applied yet (e.g. routing stops).
    pub fn cancel(&self) {
        if let Ok(mut s) = self.inner.slot.lock() {
            s.pending = None;
        }
    }
}

impl Drop for CursorMover {
    fn drop(&mut self) {
        if let Ok(mut s) = self.inner.slot.lock() {
            s.quit = true;
        }
        self.inner.cv.notify_one();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stale_moves_are_dropped() {
        let inner = Inner {
            slot: Mutex::new(Slot::default()),
            cv: Condvar::new(),
            exec: Mutex::new(5),
            next_seq: AtomicU64::new(6),
            shared: None,
        };
        // A move older than the last applied one never executes (no Win32 call happens).
        assert!(!inner.apply(Move {
            seq: 3,
            kind: MoveKind::SetPos,
            x: 0,
            y: 0
        }));
        assert_eq!(*inner.exec.lock().unwrap(), 5);
    }
}
