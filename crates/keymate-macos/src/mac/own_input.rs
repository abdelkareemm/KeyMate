//! Pointer input of seats and remote people aimed at KeyMate's own window.
//!
//! AppKit treats events posted to a process (CGEventPostToPid) as coming to an inactive window: a press there
//! only raises the window, scrolls are dropped, and the window does not move with a title-bar drag. So the router
//! never posts to KeyMate itself; it queues the events here and the app feeds them to its UI (egui) on the next
//! frame, after asking for that frame with the wake callback.
use std::sync::{Mutex, OnceLock};

/// Screen coordinates are global top-left points, like everything else in the router.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum OwnEvent {
    Move {
        x: f64,
        y: f64,
    },
    /// Button 0 = left, 1 = right, 2 = middle.
    Button {
        x: f64,
        y: f64,
        button: u8,
        down: bool,
        /// macOS modifier flags (CGEventFlags) held by that user.
        flags: u64,
    },
    /// Pixel deltas; positive y scrolls the content down (towards the top of the document), like a wheel turned up.
    Wheel {
        x: f64,
        y: f64,
        dx: f64,
        dy: f64,
    },
}

static QUEUE: Mutex<Vec<OwnEvent>> = Mutex::new(Vec::new());
/// Window-server frame (left, top, right, bottom points, title bar included) of KeyMate's window the last
/// event was aimed at.
static FRAME: Mutex<Option<[f64; 4]>> = Mutex::new(None);
type Wake = Box<dyn Fn() + Send + Sync>;
static WAKE: OnceLock<Wake> = OnceLock::new();

/// Called once by the app with a function that asks the UI for a new frame.
pub fn set_wake(f: impl Fn() + Send + Sync + 'static) {
    let _ = WAKE.set(Box::new(f));
}

/// True once the app consumes own-window events (without it the router falls back to posting).
pub fn enabled() -> bool {
    WAKE.get().is_some()
}

pub(crate) fn push(e: OwnEvent) {
    {
        let mut q = QUEUE.lock().unwrap_or_else(|p| p.into_inner());
        // Coalesce runs of moves so a slow frame never replays a long trail.
        if let (Some(OwnEvent::Move { .. }), OwnEvent::Move { .. }) = (q.last(), e) {
            q.pop();
        }
        if q.len() < 512 {
            q.push(e);
        }
    }
    if let Some(w) = WAKE.get() {
        w();
    }
}

/// Everything queued since the last call, oldest first.
pub(crate) fn set_frame(frame: [f64; 4]) {
    *FRAME.lock().unwrap_or_else(|p| p.into_inner()) = Some(frame);
}

/// Where the window server has KeyMate's window. The UI's own idea of its position can be stale (after a
/// minimise and a restore from the Dock it is), so the app places events with this.
pub fn frame() -> Option<[f64; 4]> {
    *FRAME.lock().unwrap_or_else(|p| p.into_inner())
}

pub fn drain() -> Vec<OwnEvent> {
    std::mem::take(&mut *QUEUE.lock().unwrap_or_else(|p| p.into_inner()))
}
