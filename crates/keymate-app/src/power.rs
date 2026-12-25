//! Sleep / resume and session lock / unlock.
//!
//! A hidden top-level window on its own thread receives `WM_POWERBROADCAST` and
//! `WM_WTSSESSION_CHANGE`. Sharing is stopped right there, before Windows suspends or switches to the
//! lock screen, so the pointer and keyboard are normal even if the UI thread never runs again before
//! the machine sleeps. The UI then:
//! - after resume from sleep: re-enumerates devices, waits for wireless devices to reconnect, and starts
//!   sharing again (which re-installs the hooks) if it was on before;
//! - after unlock: offers to resume (it never resumes silently after a lock).

use crate::app::App;
use crate::host::Host;
use crate::logic::Tone;
use crate::platform::wide;
use crate::theme;
use eframe::egui::{self, RichText};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::RemoteDesktop::{
    WTSRegisterSessionNotification, WTSUnRegisterSessionNotification, NOTIFY_FOR_THIS_SESSION,
};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const PBT_APMSUSPEND: usize = 0x4;
const PBT_APMRESUMESUSPEND: usize = 0x7;
const PBT_APMRESUMEAUTOMATIC: usize = 0x12;
const WTS_CONSOLE_DISCONNECT: usize = 0x2;
const WTS_REMOTE_DISCONNECT: usize = 0x4;
const WTS_SESSION_LOCK: usize = 0x7;
const WTS_SESSION_UNLOCK: usize = 0x8;
/// Time for Bluetooth and USB receivers to come back before sharing restarts after sleep.
pub const RESUME_SETTLE: Duration = Duration::from_millis(2500);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PowerEvent {
    /// The system is about to sleep; `was_sharing` tells whether sharing had to be stopped.
    Suspend {
        was_sharing: bool,
    },
    Resume,
    /// The session was locked or disconnected; sharing was stopped if it was on.
    Lock {
        was_sharing: bool,
    },
    Unlock,
}

/// What the UI should do next; kept separate from the window plumbing so it can be unit-tested.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PowerState {
    /// Sharing was stopped for sleep and should restart after resume.
    pub resume_after_sleep: bool,
    /// When to restart sharing after resume.
    pub restart_at: Option<Instant>,
    /// Sharing was stopped for a lock; an offer to resume is shown after unlock.
    pub stopped_for_lock: bool,
    /// Show the "resume sharing?" prompt.
    pub offer: bool,
    pub locked: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PowerAction {
    None,
    /// Stopped (already done on the window thread); tell the user.
    Stopped(&'static str),
    RefreshDevices,
}

impl PowerState {
    pub fn on_event(&mut self, ev: PowerEvent, now: Instant) -> PowerAction {
        match ev {
            PowerEvent::Suspend { was_sharing } => {
                self.resume_after_sleep |= was_sharing;
                self.restart_at = None;
                if was_sharing {
                    PowerAction::Stopped("The PC is going to sleep: sharing stopped and normal input restored. It restarts after the PC wakes.")
                } else {
                    PowerAction::None
                }
            }
            PowerEvent::Resume => {
                if self.resume_after_sleep && !self.locked {
                    self.restart_at = Some(now + RESUME_SETTLE);
                }
                PowerAction::RefreshDevices
            }
            PowerEvent::Lock { was_sharing } => {
                self.locked = true;
                self.offer = false;
                self.restart_at = None;
                self.stopped_for_lock |= was_sharing || self.resume_after_sleep;
                self.resume_after_sleep = false;
                if was_sharing {
                    PowerAction::Stopped(
                        "The PC was locked: sharing stopped and normal input restored.",
                    )
                } else {
                    PowerAction::None
                }
            }
            PowerEvent::Unlock => {
                self.locked = false;
                if std::mem::take(&mut self.stopped_for_lock) {
                    self.offer = true;
                }
                PowerAction::RefreshDevices
            }
        }
    }

    /// True once when sharing should restart after sleep.
    pub fn due(&mut self, now: Instant) -> bool {
        if self.restart_at.is_some_and(|t| now >= t) && !self.locked {
            self.restart_at = None;
            self.resume_after_sleep = false;
            return true;
        }
        false
    }
}

struct Ctx {
    host: Host,
    tx: Sender<PowerEvent>,
    wake: Box<dyn Fn() + Send>,
}

struct Ui {
    rx: Receiver<PowerEvent>,
    state: PowerState,
}

static UI: OnceLock<Mutex<Ui>> = OnceLock::new();

/// Start the power / session watcher. Errors are reported, not fatal: sharing still stops on the
/// emergency hotkey and the watchdog covers crashes.
pub fn start(host: Host, wake: impl Fn() + Send + 'static) -> Result<(), String> {
    let (tx, rx) = std::sync::mpsc::channel();
    let _ = UI.set(Mutex::new(Ui {
        rx,
        state: PowerState::default(),
    }));
    let ctx = Box::new(Ctx {
        host,
        tx,
        wake: Box::new(wake),
    });
    let (ready_tx, ready_rx) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .name("keymate-power".into())
        .spawn(move || run(ctx, ready_tx))
        .map_err(|e| e.to_string())?;
    ready_rx
        .recv_timeout(Duration::from_secs(5))
        .map_err(|_| "The sleep/lock watcher did not start.".to_string())?
}

fn run(ctx: Box<Ctx>, ready: Sender<Result<(), String>>) {
    let class = wide("KeyMate.Power");
    // SAFETY: a hidden top-level window owned by this thread; `ctx` lives in GWLP_USERDATA until
    // WM_DESTROY (or for the life of the process, since the window is never destroyed early).
    unsafe {
        let inst = GetModuleHandleW(std::ptr::null());
        let mut wc: WNDCLASSEXW = std::mem::zeroed();
        wc.cbSize = std::mem::size_of::<WNDCLASSEXW>() as u32;
        wc.lpfnWndProc = Some(wndproc);
        wc.hInstance = inst;
        wc.lpszClassName = class.as_ptr();
        RegisterClassExW(&wc);
        let title = wide("KeyMate power");
        // Top-level (not message-only): WM_POWERBROADCAST is only sent to top-level windows.
        let hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW,
            class.as_ptr(),
            title.as_ptr(),
            WS_POPUP,
            0,
            0,
            0,
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            inst,
            std::ptr::null(),
        );
        if hwnd.is_null() {
            let _ = ready.send(Err(
                "The sleep/lock watcher window could not be created.".into()
            ));
            return;
        }
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, Box::into_raw(ctx) as isize);
        let wts = WTSRegisterSessionNotification(hwnd, NOTIFY_FOR_THIS_SESSION) != 0;
        let _ = ready.send(if wts {
            Ok(())
        } else {
            Err("Lock/unlock notifications are unavailable; sleep is still handled.".into())
        });
        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        if wts {
            WTSUnRegisterSessionNotification(hwnd);
        }
    }
}

/// Stop sharing synchronously on this thread and tell the UI.
fn stop_and_send(c: &Ctx, make: impl FnOnce(bool) -> PowerEvent) {
    let was = c.host.sharing();
    if was {
        c.host.stop_routing();
    }
    let _ = c.tx.send(make(was));
    (c.wake)();
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    // SAFETY: GWLP_USERDATA holds a live `Ctx` for this window (set right after creation).
    unsafe {
        let c = (GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const Ctx).as_ref();
        match (msg, c) {
            (WM_POWERBROADCAST, Some(c)) => {
                match wp {
                    PBT_APMSUSPEND => {
                        stop_and_send(c, |was| PowerEvent::Suspend { was_sharing: was })
                    }
                    PBT_APMRESUMEAUTOMATIC | PBT_APMRESUMESUSPEND => {
                        let _ = c.tx.send(PowerEvent::Resume);
                        (c.wake)();
                    }
                    _ => {}
                }
                1
            }
            (WM_WTSSESSION_CHANGE, Some(c)) => {
                match wp {
                    WTS_SESSION_LOCK | WTS_CONSOLE_DISCONNECT | WTS_REMOTE_DISCONNECT => {
                        stop_and_send(c, |was| PowerEvent::Lock { was_sharing: was })
                    }
                    WTS_SESSION_UNLOCK => {
                        let _ = c.tx.send(PowerEvent::Unlock);
                        (c.wake)();
                    }
                    _ => {}
                }
                0
            }
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
}

impl App {
    /// Apply sleep / lock events; call once per frame.
    pub(crate) fn power_events(&mut self, ctx: &egui::Context) {
        let Some(ui) = UI.get() else {
            return;
        };
        let now = Instant::now();
        let (actions, due, offer, pending) = {
            let mut g = ui.lock().unwrap_or_else(|e| e.into_inner());
            let mut actions = Vec::new();
            while let Ok(ev) = g.rx.try_recv() {
                actions.push(g.state.on_event(ev, now));
            }
            let due = g.state.due(now);
            (actions, due, g.state.offer, g.state.restart_at)
        };
        for a in actions {
            match a {
                PowerAction::None => {}
                PowerAction::Stopped(why) => self.pause(why),
                PowerAction::RefreshDevices => {
                    self.host.refresh_devices();
                    self.devices = self.host.devices();
                }
            }
        }
        if let Some(t) = pending {
            ctx.request_repaint_after(t.saturating_duration_since(now));
        }
        if due {
            self.host.refresh_devices();
            self.start_sharing();
            if !self.host.sharing() {
                set_offer(true);
            }
        }
        if offer {
            self.resume_prompt(ctx);
        }
    }

    fn resume_prompt(&mut self, ctx: &egui::Context) {
        let p = self.p;
        let mut choice = None;
        egui::Window::new(RichText::new("Resume shared desktop?").size(16.0).strong())
            .id(egui::Id::new("keymate-power-resume"))
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_TOP, egui::vec2(0.0, 72.0))
            .frame(
                egui::Frame::window(&ctx.style())
                    .fill(p.surface)
                    .inner_margin(egui::Margin::same(18)),
            )
            .show(ctx, |ui| {
                ui.set_max_width(420.0);
                ui.label("Sharing was stopped while the PC was locked or asleep, so that nobody's input was routed while you were away.");
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    if theme::button(ui, &p, theme::Kind::Primary, "Resume sharing", true).clicked() {
                        choice = Some(true);
                    }
                    if theme::button(ui, &p, theme::Kind::Secondary, "Not now", true).clicked() {
                        choice = Some(false);
                    }
                });
            });
        match choice {
            Some(true) => {
                set_offer(false);
                self.start_sharing();
            }
            Some(false) => {
                set_offer(false);
                self.set_status(
                    "Sharing stays off. Start it from Overview or the tray.",
                    Tone::Muted,
                );
            }
            None => {}
        }
    }
}

fn set_offer(on: bool) {
    if let Some(ui) = UI.get() {
        ui.lock().unwrap_or_else(|e| e.into_inner()).state.offer = on;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sleep_while_sharing_restarts_after_settle() {
        let mut s = PowerState::default();
        let t = Instant::now();
        assert!(matches!(
            s.on_event(PowerEvent::Suspend { was_sharing: true }, t),
            PowerAction::Stopped(_)
        ));
        assert_eq!(
            s.on_event(PowerEvent::Resume, t),
            PowerAction::RefreshDevices
        );
        assert!(!s.due(t));
        assert!(s.due(t + RESUME_SETTLE));
        assert!(!s.due(t + RESUME_SETTLE * 2), "fires once");
        assert!(!s.offer);
    }

    #[test]
    fn sleep_while_not_sharing_does_nothing() {
        let mut s = PowerState::default();
        let t = Instant::now();
        assert_eq!(
            s.on_event(PowerEvent::Suspend { was_sharing: false }, t),
            PowerAction::None
        );
        s.on_event(PowerEvent::Resume, t);
        assert!(!s.due(t + RESUME_SETTLE));
    }

    #[test]
    fn lock_offers_resume_after_unlock_and_never_auto_resumes() {
        let mut s = PowerState::default();
        let t = Instant::now();
        assert!(matches!(
            s.on_event(PowerEvent::Lock { was_sharing: true }, t),
            PowerAction::Stopped(_)
        ));
        assert!(!s.offer, "no prompt on the lock screen");
        s.on_event(PowerEvent::Unlock, t);
        assert!(s.offer);
        assert!(!s.due(t + RESUME_SETTLE * 4));
    }

    #[test]
    fn sleep_then_wake_to_lock_screen_waits_for_unlock() {
        // Windows usually locks on sleep: the lock arrives before or after resume.
        let mut s = PowerState::default();
        let t = Instant::now();
        s.on_event(PowerEvent::Suspend { was_sharing: true }, t);
        s.on_event(PowerEvent::Lock { was_sharing: false }, t);
        s.on_event(PowerEvent::Resume, t);
        assert!(
            !s.due(t + RESUME_SETTLE),
            "never restarts on the lock screen"
        );
        s.on_event(PowerEvent::Unlock, t);
        assert!(s.offer, "offered after unlock instead");
    }

    #[test]
    fn lock_without_sharing_offers_nothing() {
        let mut s = PowerState::default();
        let t = Instant::now();
        s.on_event(PowerEvent::Lock { was_sharing: false }, t);
        s.on_event(PowerEvent::Unlock, t);
        assert!(!s.offer);
    }
}
