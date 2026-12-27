//! Windows notification-area icon (Shell_NotifyIconW) on its own thread with a hidden window.

use super::{tip_text, MenuEntry, TrayCmd, TrayState};
use crate::host::Host;
use crate::platform::wide;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    CreateBitmap, CreateDIBSection, DeleteObject, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_SHOWTIP, NIF_TIP, NIM_ADD, NIM_DELETE,
    NIM_MODIFY, NIM_SETVERSION, NOTIFYICONDATAW, NOTIFYICON_VERSION_4,
};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const WM_TRAY: u32 = WM_APP + 1;
const WM_TRAY_UPDATE: u32 = WM_APP + 2;

struct Ctx {
    state: Arc<Mutex<TrayState>>,
    tx: Sender<TrayCmd>,
    wake: Box<dyn Fn() + Send>,
    host: Host,
    icon: HICON,
    taskbar_created: u32,
}

pub struct Tray {
    state: Arc<Mutex<TrayState>>,
    hwnd: Arc<AtomicIsize>,
}

impl Tray {
    pub fn start(
        host: Host,
        tx: Sender<TrayCmd>,
        wake: impl Fn() + Send + 'static,
    ) -> Result<Tray, String> {
        let state = Arc::new(Mutex::new(TrayState::default()));
        let hwnd = Arc::new(AtomicIsize::new(0));
        let (st, hw) = (state.clone(), hwnd.clone());
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        std::thread::Builder::new()
            .name("keymate-tray".into())
            .spawn(move || {
                let ctx = Box::new(Ctx {
                    state: st,
                    tx,
                    wake: Box::new(wake),
                    host,
                    icon: std::ptr::null_mut(),
                    taskbar_created: 0,
                });
                match create_window(ctx) {
                    Ok(h) => {
                        hw.store(h as isize, Ordering::SeqCst);
                        let _ = ready_tx.send(Ok(()));
                        // SAFETY: standard message loop for this thread's window.
                        unsafe {
                            let mut msg: MSG = std::mem::zeroed();
                            while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
                                TranslateMessage(&msg);
                                DispatchMessageW(&msg);
                            }
                        }
                    }
                    Err(e) => {
                        let _ = ready_tx.send(Err(e));
                    }
                }
            })
            .map_err(|e| e.to_string())?;
        ready_rx.recv().map_err(|e| e.to_string())??;
        Ok(Tray { state, hwnd })
    }

    /// Publishes new menu/tooltip state (cheap; only posts when something changed).
    pub fn update(&self, s: TrayState) {
        let mut g = self.state.lock().unwrap_or_else(|p| p.into_inner());
        if *g == s {
            return;
        }
        *g = s;
        drop(g);
        let h = self.hwnd.load(Ordering::SeqCst);
        // SAFETY: posting to our own tray window; a stale handle just fails.
        unsafe { PostMessageW(h as HWND, WM_TRAY_UPDATE, 0, 0) };
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        let h = self.hwnd.load(Ordering::SeqCst);
        // SAFETY: asks the tray thread to remove its icon and quit.
        unsafe { PostMessageW(h as HWND, WM_CLOSE, 0, 0) };
    }
}

fn icon_handle() -> HICON {
    // SAFETY: plain metric query.
    let n = unsafe { GetSystemMetrics(SM_CXSMICON) }.clamp(16, 64) as u32;
    let rgba = crate::icon::icon_rgba(n);
    // SAFETY: BITMAPINFO describes a top-down 32-bit DIB of n*n; we copy exactly n*n*4 bytes into its bits.
    unsafe {
        let mut bi: BITMAPINFO = std::mem::zeroed();
        bi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        bi.bmiHeader.biWidth = n as i32;
        bi.bmiHeader.biHeight = -(n as i32);
        bi.bmiHeader.biPlanes = 1;
        bi.bmiHeader.biBitCount = 32;
        let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
        let color = CreateDIBSection(
            std::ptr::null_mut(),
            &bi,
            DIB_RGB_COLORS,
            &mut bits,
            std::ptr::null_mut(),
            0,
        );
        if color.is_null() || bits.is_null() {
            return LoadIconW(std::ptr::null_mut(), IDI_APPLICATION);
        }
        let dst = std::slice::from_raw_parts_mut(bits as *mut u8, (n * n * 4) as usize);
        for (d, s) in dst.chunks_exact_mut(4).zip(rgba.chunks_exact(4)) {
            d.copy_from_slice(&[s[2], s[1], s[0], s[3]]);
        }
        let mask = CreateBitmap(n as i32, n as i32, 1, 1, std::ptr::null());
        let info = ICONINFO {
            fIcon: 1,
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: mask,
            hbmColor: color,
        };
        let icon = CreateIconIndirect(&info);
        DeleteObject(color);
        DeleteObject(mask);
        if icon.is_null() {
            LoadIconW(std::ptr::null_mut(), IDI_APPLICATION)
        } else {
            icon
        }
    }
}

fn create_window(ctx: Box<Ctx>) -> Result<HWND, String> {
    let class = wide("KeyMate.Tray");
    // SAFETY: registering a class with a static wndproc and creating a hidden window on this thread;
    // ownership of `ctx` moves into GWLP_USERDATA and is reclaimed in WM_DESTROY.
    unsafe {
        let inst = GetModuleHandleW(std::ptr::null());
        let mut wc: WNDCLASSEXW = std::mem::zeroed();
        wc.cbSize = std::mem::size_of::<WNDCLASSEXW>() as u32;
        wc.lpfnWndProc = Some(wndproc);
        wc.hInstance = inst;
        wc.lpszClassName = class.as_ptr();
        RegisterClassExW(&wc);
        let title = wide("KeyMate tray");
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
            return Err("The notification-area icon could not be created.".into());
        }
        let mut ctx = ctx;
        ctx.icon = icon_handle();
        ctx.taskbar_created = RegisterWindowMessageW(wide("TaskbarCreated").as_ptr());
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, Box::into_raw(ctx) as isize);
        add_icon(hwnd);
        Ok(hwnd)
    }
}

/// # Safety
/// `hwnd` must be the tray window whose GWLP_USERDATA holds a live `Ctx`.
unsafe fn ctx<'a>(hwnd: HWND) -> Option<&'a Ctx> {
    // SAFETY: per the function contract.
    unsafe { (GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const Ctx).as_ref() }
}

fn notify_data(hwnd: HWND, c: &Ctx) -> NOTIFYICONDATAW {
    // SAFETY: zeroed POD struct.
    let mut nid: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
    nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = 1;
    nid.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP | NIF_SHOWTIP;
    nid.uCallbackMessage = WM_TRAY;
    nid.hIcon = c.icon;
    let tip = tip_text(&c.state.lock().unwrap_or_else(|p| p.into_inner()));
    for (i, u) in tip.encode_utf16().take(nid.szTip.len() - 1).enumerate() {
        nid.szTip[i] = u;
    }
    nid
}

fn add_icon(hwnd: HWND) {
    // SAFETY: called on the tray thread with a live context.
    unsafe {
        let Some(c) = ctx(hwnd) else { return };
        let mut nid = notify_data(hwnd, c);
        Shell_NotifyIconW(NIM_ADD, &nid);
        nid.Anonymous.uVersion = NOTIFYICON_VERSION_4;
        Shell_NotifyIconW(NIM_SETVERSION, &nid);
    }
}

fn append(menu: HMENU, id: usize, text: &str, checked: bool, enabled: bool) {
    let t = wide(text);
    let flags = MF_STRING
        | if checked { MF_CHECKED } else { MF_UNCHECKED }
        | if enabled { MF_ENABLED } else { MF_GRAYED };
    // SAFETY: valid menu handle and NUL-terminated text (copied by the call).
    unsafe { AppendMenuW(menu, flags, id, t.as_ptr()) };
}

fn render(menu: HMENU, entries: &[MenuEntry]) {
    for e in entries {
        match e {
            MenuEntry::Item {
                id,
                label,
                checked,
                enabled,
            } => append(menu, *id, label, *checked, *enabled),
            MenuEntry::Separator => {
                // SAFETY: valid menu handle; separators carry no text.
                unsafe { AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null()) };
            }
            MenuEntry::Submenu { label, items } => {
                // SAFETY: the submenu is owned by `menu` once appended and destroyed with it.
                unsafe {
                    let sub = CreatePopupMenu();
                    render(sub, items);
                    AppendMenuW(menu, MF_POPUP, sub as usize, wide(label).as_ptr());
                }
            }
        }
    }
}

fn show_menu(hwnd: HWND, c: &Ctx) {
    let s = c.state.lock().unwrap_or_else(|p| p.into_inner()).clone();
    // SAFETY: menus are created, shown and destroyed on this thread.
    unsafe {
        let menu = CreatePopupMenu();
        render(menu, &super::menu(&s));
        let mut pt = POINT { x: 0, y: 0 };
        GetCursorPos(&mut pt);
        SetForegroundWindow(hwnd);
        let id = TrackPopupMenu(
            menu,
            TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_NONOTIFY,
            pt.x,
            pt.y,
            0,
            hwnd,
            std::ptr::null(),
        ) as usize;
        PostMessageW(hwnd, WM_NULL, 0, 0);
        DestroyMenu(menu);
        if let Some(cmd) = super::command_for(id, &s) {
            dispatch(c, cmd);
        }
    }
}

fn dispatch(c: &Ctx, cmd: TrayCmd) {
    super::dispatch(&c.host, &c.tx, &*c.wake, cmd);
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    // SAFETY: messages arrive on the tray thread for the tray window.
    unsafe {
        match msg {
            WM_TRAY => {
                if let Some(c) = ctx(hwnd) {
                    match (lp & 0xFFFF) as u32 {
                        WM_CONTEXTMENU | WM_RBUTTONUP => show_menu(hwnd, c),
                        x if x == WM_USER || x == WM_LBUTTONUP || x == WM_USER + 1 => {
                            dispatch(c, TrayCmd::Open)
                        }
                        _ => {}
                    }
                }
                0
            }
            WM_TRAY_UPDATE => {
                if let Some(c) = ctx(hwnd) {
                    let mut nid = notify_data(hwnd, c);
                    nid.uFlags = NIF_TIP | NIF_SHOWTIP;
                    Shell_NotifyIconW(NIM_MODIFY, &nid);
                }
                0
            }
            WM_CLOSE => {
                DestroyWindow(hwnd);
                0
            }
            WM_DESTROY => {
                if let Some(c) = ctx(hwnd) {
                    let nid = notify_data(hwnd, c);
                    Shell_NotifyIconW(NIM_DELETE, &nid);
                    DestroyIcon(c.icon);
                }
                let p = SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0) as *mut Ctx;
                if !p.is_null() {
                    drop(Box::from_raw(p));
                }
                PostQuitMessage(0);
                0
            }
            _ => {
                if let Some(c) = ctx(hwnd) {
                    if c.taskbar_created != 0 && msg == c.taskbar_created {
                        add_icon(hwnd);
                        return 0;
                    }
                }
                DefWindowProcW(hwnd, msg, wp, lp)
            }
        }
    }
}
