//! Notification-area icon (Shell_NotifyIconW) on its own thread with a hidden window. The menu is
//! built from the latest state the UI published; picks are sent back over a channel. Emergency
//! restore runs right here so it works even when the UI thread is busy.

use crate::config::{Label, OperatingMode, WorkspacePreset};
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

#[derive(Clone, Debug, PartialEq)]
pub enum TrayCmd {
    Open,
    Start,
    Stop,
    Mode(OperatingMode),
    Preset(WorkspacePreset),
    ToggleUser(String),
    ClearInk,
    /// Pulse every pointer so people can find theirs.
    LocateAll,
    /// Pause or resume AI agent and remote seats.
    PauseSeats(bool),
    Emergency,
    Exit,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TrayState {
    pub sharing: bool,
    pub can_start: bool,
    pub mode: OperatingMode,
    /// (id, name, input enabled)
    pub users: Vec<(String, String, bool)>,
    /// Seats allowed: Some(paused) shows the pause item.
    pub seats: Option<bool>,
}

impl Default for TrayState {
    fn default() -> Self {
        TrayState {
            sharing: false,
            can_start: false,
            mode: OperatingMode::SharedDesktop,
            users: Vec::new(),
            seats: None,
        }
    }
}

const WM_TRAY: u32 = WM_APP + 1;
const WM_TRAY_UPDATE: u32 = WM_APP + 2;
const ID_OPEN: usize = 1;
const ID_START: usize = 2;
const ID_STOP: usize = 3;
const ID_CLEAR: usize = 4;
const ID_EMERGENCY: usize = 5;
const ID_EXIT: usize = 6;
const ID_SEATS: usize = 7;
const ID_LOCATE: usize = 8;
const ID_MODE: usize = 100;
const ID_PRESET: usize = 200;
const ID_USER: usize = 300;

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

fn tip_text(s: &TrayState) -> String {
    if s.sharing {
        format!("KeyMate (sharing · {})", s.mode.label())
    } else {
        "KeyMate (stopped)".to_string()
    }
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

fn show_menu(hwnd: HWND, c: &Ctx) {
    let s = c.state.lock().unwrap_or_else(|p| p.into_inner()).clone();
    // SAFETY: menus are created, shown and destroyed on this thread.
    unsafe {
        let menu = CreatePopupMenu();
        append(menu, ID_OPEN, "Open KeyMate", false, true);
        if s.sharing {
            append(menu, ID_STOP, "Pause sharing", false, true);
        } else {
            append(
                menu,
                ID_START,
                if s.can_start {
                    "Start shared desktop"
                } else {
                    "Start shared desktop (assign devices first)"
                },
                false,
                s.can_start,
            );
        }
        AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
        let modes = CreatePopupMenu();
        for (i, m) in OperatingMode::ALL.iter().enumerate() {
            append(modes, ID_MODE + i, m.label(), *m == s.mode, true);
        }
        AppendMenuW(
            menu,
            MF_POPUP,
            modes as usize,
            wide("Operating mode").as_ptr(),
        );
        let presets = CreatePopupMenu();
        for (i, p) in WorkspacePreset::ALL
            .iter()
            .enumerate()
            .filter(|(_, p)| **p != WorkspacePreset::Custom)
        {
            append(presets, ID_PRESET + i, p.label(), false, true);
        }
        AppendMenuW(
            menu,
            MF_POPUP,
            presets as usize,
            wide("Workspace layout").as_ptr(),
        );
        let users = CreatePopupMenu();
        for (i, (_, name, on)) in s.users.iter().enumerate().take(64) {
            append(users, ID_USER + i, name, *on, true);
        }
        AppendMenuW(
            menu,
            MF_POPUP,
            users as usize,
            wide("People with input").as_ptr(),
        );
        if s.sharing {
            append(menu, ID_LOCATE, "Show everyone's pointer", false, true);
        }
        append(menu, ID_CLEAR, "Clear annotations", false, true);
        if let Some(paused) = s.seats {
            append(
                menu,
                ID_SEATS,
                if paused {
                    "Resume agents"
                } else {
                    "Pause agents"
                },
                false,
                true,
            );
        }
        AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
        append(
            menu,
            ID_EMERGENCY,
            "Emergency restore (Ctrl+Alt+F11)",
            false,
            true,
        );
        append(menu, ID_EXIT, "Exit KeyMate", false, true);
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
        let cmd = match id {
            0 => return,
            ID_OPEN => TrayCmd::Open,
            ID_START => TrayCmd::Start,
            ID_STOP => TrayCmd::Stop,
            ID_CLEAR => TrayCmd::ClearInk,
            ID_LOCATE => TrayCmd::LocateAll,
            ID_EMERGENCY => TrayCmd::Emergency,
            ID_SEATS => TrayCmd::PauseSeats(!s.seats.unwrap_or(true)),
            ID_EXIT => TrayCmd::Exit,
            n if (ID_MODE..ID_PRESET).contains(&n) => match OperatingMode::ALL.get(n - ID_MODE) {
                Some(m) => TrayCmd::Mode(*m),
                None => return,
            },
            n if (ID_PRESET..ID_USER).contains(&n) => match WorkspacePreset::ALL.get(n - ID_PRESET)
            {
                Some(p) => TrayCmd::Preset(*p),
                None => return,
            },
            n => match s.users.get(n - ID_USER) {
                Some((uid, _, _)) => TrayCmd::ToggleUser(uid.clone()),
                None => return,
            },
        };
        dispatch(c, cmd);
    }
}

fn dispatch(c: &Ctx, cmd: TrayCmd) {
    if cmd == TrayCmd::Emergency {
        c.host.emergency(
            "Emergency restore from the notification area. Normal Windows input is restored.",
        );
    }
    if matches!(cmd, TrayCmd::Open | TrayCmd::Exit) {
        if let Some(w) = crate::platform::own_main_window() {
            crate::platform::bring_to_front(w);
        }
    }
    let _ = c.tx.send(cmd);
    (c.wake)();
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
