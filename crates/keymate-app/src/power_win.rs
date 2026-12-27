//! Windows sleep / lock watcher: a hidden top-level window receiving `WM_POWERBROADCAST` and
//! `WM_WTSSESSION_CHANGE`.

use super::{stop_and_send, Ctx, PowerEvent};
use crate::platform::wide;
use std::sync::mpsc::Sender;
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
pub(super) fn run(ctx: Box<Ctx>, ready: Sender<Result<(), String>>) {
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
