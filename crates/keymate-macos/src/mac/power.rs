//! Sleep / wake and screen lock. A watcher thread polls the session dictionary for the lock state and detects sleep
//! by comparing the wall clock with the monotonic clock (mach time does not advance while the Mac sleeps). This needs
//! no AppKit run loop and no permissions; sleep is reported as Suspend+Resume right after waking (macOS gives
//! background threads no reliable pre-sleep hook without an NSWorkspace observer on the main thread).

pub use keymate_platform::power::{SystemCallback, SystemEvent};

use std::time::{Duration, SystemTime};

use super::ffi::{self, Cf};

const POLL: Duration = Duration::from_millis(500);
/// A wall-clock jump this much larger than monotonic time means the Mac slept.
const SLEEP_GAP_MS: i64 = 4000;

/// True when the login session's screen is locked or the session is not on the console.
pub fn session_locked() -> bool {
    // SAFETY: owned dictionary or null.
    let Some(d) = Cf::new(unsafe { ffi::CGSessionCopyCurrentDictionary() }) else {
        return true; // no console session (fast user switch, login window)
    };
    let locked = ffi::bool_of(ffi::dict_get(d.ptr(), "CGSSessionScreenIsLocked")).unwrap_or(false);
    let on_console =
        ffi::bool_of(ffi::dict_get(d.ptr(), "kCGSSessionOnConsoleKey")).unwrap_or(true);
    locked || !on_console
}

/// Starts watching; `on_event` runs on the watcher thread.
pub fn watch(on_event: SystemCallback) -> super::Result<()> {
    std::thread::Builder::new()
        .name("keymate-power".into())
        .spawn(move || {
            let mut locked = session_locked();
            let mut wall = SystemTime::now();
            let mut mono = super::util::tick_ms();
            loop {
                std::thread::sleep(POLL);
                let now_wall = SystemTime::now();
                let now_mono = super::util::tick_ms();
                let wall_ms = now_wall
                    .duration_since(wall)
                    .map(|d| d.as_millis() as i64)
                    .unwrap_or(0);
                let mono_ms = now_mono.saturating_sub(mono) as i64;
                if wall_ms - mono_ms > SLEEP_GAP_MS {
                    on_event(SystemEvent::Suspend);
                    on_event(SystemEvent::Resume);
                }
                wall = now_wall;
                mono = now_mono;
                let l = session_locked();
                if l != locked {
                    locked = l;
                    on_event(if l {
                        SystemEvent::Lock
                    } else {
                        SystemEvent::Unlock
                    });
                }
            }
        })
        .map(|_| ())
        .map_err(|e| super::Error::Thread(e.to_string()))
}
