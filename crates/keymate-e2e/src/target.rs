//! Test target process: a TopMost top-level window filled by a multiline EDIT control (Consolas 14), same geometry
//! as the C# harness (420x300 at x,y). Built for x64 (`target`) and for x86 (staged as KeyMate.TestTarget32.exe, window
//! class KeyMateTestTarget32) so the 32-bit hook path is exercised.

use keymate_win32::util::wide;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    CreateFontW, GetDC, GetDeviceCaps, ReleaseDC, COLOR_WINDOW, HBRUSH, LOGPIXELSY,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, SetFocus};
use windows_sys::Win32::UI::Shell::{DefSubclassProc, SetWindowSubclass};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetDlgItem, GetMessageW, LoadCursorW,
    MoveWindow, PostQuitMessage, RegisterClassW, SendMessageW, TranslateMessage, IDC_ARROW, MSG,
    WNDCLASSW, WS_CHILD, WS_EX_CLIENTEDGE, WS_EX_TOPMOST, WS_OVERLAPPEDWINDOW, WS_VISIBLE,
    WS_VSCROLL,
};

#[cfg(target_pointer_width = "32")]
pub const CLASS: &str = "KeyMateTestTarget32";
#[cfg(target_pointer_width = "64")]
pub const CLASS: &str = "KeyMateTestTarget";

static mut EDIT: HWND = std::ptr::null_mut();
/// Bench mode: two buttons under the edit ("Go" and "Other") for element-click latency tests.
static mut BUTTONS: bool = false;
const BAR: i32 = 40;

const ES_MULTILINE: u32 = 0x4;
const ES_AUTOVSCROLL: u32 = 0x40;
const ES_WANTRETURN: u32 = 0x1000;

unsafe extern "system" fn edit_proc(
    h: HWND,
    m: u32,
    w: WPARAM,
    l: LPARAM,
    _id: usize,
    _data: usize,
) -> LRESULT {
    // Ctrl+A selects all (as a WinForms TextBox does); swallow the resulting ^A character.
    // SAFETY: called by the window manager for our subclassed EDIT; all calls are plain Win32 on that window.
    unsafe {
        if m == 0x0100 && w == 0x41 && GetKeyState(0x11) < 0 {
            SendMessageW(h, 0xB1, 0, -1);
            return 0;
        }
        if m == 0x0102 && w == 1 {
            return 0;
        }
        DefSubclassProc(h, m, w, l)
    }
}

unsafe extern "system" fn wnd_proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    // SAFETY: called on the UI thread that owns `h`; EDIT is written only on that thread.
    unsafe {
        match m {
            0x0001 => {
                let cls = wide("EDIT");
                let empty = wide("");
                let e = CreateWindowExW(
                    WS_EX_CLIENTEDGE,
                    cls.as_ptr(),
                    empty.as_ptr(),
                    WS_CHILD
                        | WS_VISIBLE
                        | WS_VSCROLL
                        | ES_MULTILINE
                        | ES_AUTOVSCROLL
                        | ES_WANTRETURN,
                    0,
                    0,
                    100,
                    100,
                    h,
                    1 as _,
                    GetModuleHandleW(std::ptr::null()),
                    std::ptr::null(),
                );
                let dc = GetDC(h);
                let dpi = GetDeviceCaps(dc, LOGPIXELSY as i32);
                ReleaseDC(h, dc);
                let face = wide("Consolas");
                let font = CreateFontW(
                    -(14 * dpi / 72),
                    0,
                    0,
                    0,
                    400,
                    0,
                    0,
                    0,
                    1,
                    0,
                    0,
                    0,
                    0,
                    face.as_ptr(),
                );
                SendMessageW(e, 0x0030, font as usize, 1);
                SendMessageW(e, 0x00C5, 0, 0); // EM_LIMITTEXT 0 = max
                SetWindowSubclass(e, Some(edit_proc), 1, 0);
                EDIT = e;
                if BUTTONS {
                    let bc = wide("BUTTON");
                    for (i, t) in ["Go", "Other"].iter().enumerate() {
                        let tt = wide(t);
                        CreateWindowExW(
                            0,
                            bc.as_ptr(),
                            tt.as_ptr(),
                            WS_CHILD | WS_VISIBLE,
                            4 + i as i32 * 104,
                            0,
                            100,
                            30,
                            h,
                            (2 + i) as _,
                            GetModuleHandleW(std::ptr::null()),
                            std::ptr::null(),
                        );
                    }
                }
                0
            }
            0x0005 => {
                let bar = if BUTTONS { BAR } else { 0 };
                let (w, ht) = ((l & 0xFFFF) as i32, ((l >> 16) & 0xFFFF) as i32);
                MoveWindow(EDIT, 0, 0, w, (ht - bar).max(1), 1);
                if BUTTONS {
                    for i in 0..2 {
                        let b = GetDlgItem(h, 2 + i);
                        if !b.is_null() {
                            MoveWindow(b, 4 + i * 104, ht - bar + 5, 100, 30, 1);
                        }
                    }
                }
                0
            }
            0x0007 => {
                SetFocus(EDIT);
                0
            }
            0x0002 => {
                PostQuitMessage(0);
                0
            }
            _ => DefWindowProcW(h, m, w, l),
        }
    }
}

pub fn run(title: &str, x: i32, y: i32, buttons: bool) -> i32 {
    // SAFETY: written once before the window exists.
    unsafe { BUTTONS = buttons };
    let cls = wide(CLASS);
    let t = wide(title);
    // SAFETY: standard window class registration / creation / message loop on this thread.
    unsafe {
        let inst = GetModuleHandleW(std::ptr::null());
        let wc = WNDCLASSW {
            style: 0,
            lpfnWndProc: Some(wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: inst,
            hIcon: std::ptr::null_mut(),
            hCursor: LoadCursorW(std::ptr::null_mut(), IDC_ARROW),
            hbrBackground: (COLOR_WINDOW + 1) as usize as HBRUSH,
            lpszMenuName: std::ptr::null(),
            lpszClassName: cls.as_ptr(),
        };
        RegisterClassW(&wc);
        let hw = CreateWindowExW(
            WS_EX_TOPMOST,
            cls.as_ptr(),
            t.as_ptr(),
            WS_OVERLAPPEDWINDOW | WS_VISIBLE,
            x,
            y,
            420,
            300,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            inst,
            std::ptr::null(),
        );
        if hw.is_null() {
            return 3;
        }
        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    0
}
