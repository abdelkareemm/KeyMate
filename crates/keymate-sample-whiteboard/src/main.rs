//! Win32/GDI shell of the KeyMate Whiteboard sample.
#![windows_subsystem = "windows"]

use keymate_ipc::{Button, ClientEvent, KeyMateClient, SdkUser};
use keymate_sample_whiteboard::board::{
    parse_color, Board, Btn, Kind, Pt, DEFAULT_COLOR, MOD_CTRL, NOTE_RAISE,
};
use keymate_sample_whiteboard::{client_options, status_text, LOCAL_USER};
use std::cell::RefCell;
use std::sync::mpsc::{channel, Receiver};
use windows_sys::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::HiDpi::{
    GetDpiForWindow, SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, ReleaseCapture, SetCapture, SetFocus, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT,
    VK_CONTROL, VK_MENU,
};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const WM_SDK: u32 = WM_APP + 1;
const WM_MOUSELEAVE: u32 = 0x02A3;
const ID_CLEAR: usize = 1;
const TIMER_BLINK: usize = 1;
const BOARD_BG: u32 = 0xFB_FA_F7;
const BAR_BG: u32 = 0xEE_EC_E6;

fn rgb(c: u32) -> COLORREF {
    ((c >> 16) & 0xFF) | (c & 0xFF00) | ((c & 0xFF) << 16)
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

struct App {
    hwnd: HWND,
    clear: HWND,
    board: Board,
    connected: bool,
    routing: bool,
    denial: Option<String>,
    sdk_users: Vec<SdkUser>,
    rx: Receiver<ClientEvent>,
    blink: bool,
    high_surrogate: Option<u16>,
    tracking: bool,
    client: Option<KeyMateClient>,
}

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
}

fn with_app<R>(f: impl FnOnce(&mut App) -> R) -> Option<R> {
    APP.with(|a| a.try_borrow_mut().ok().and_then(|mut g| g.as_mut().map(f)))
}

impl App {
    fn sdk_mode(&self) -> bool {
        self.connected && self.routing
    }

    fn scale(&self) -> f32 {
        // SAFETY: live window handle.
        (unsafe { GetDpiForWindow(self.hwnd) }.max(96)) as f32 / 96.0
    }

    /// Local mode: this PC's own mouse/keyboard act as one user. SDK mode: KeyMate's users.
    fn sync_users(&mut self) {
        if self.sdk_mode() {
            let list = self
                .sdk_users
                .iter()
                .map(|u| {
                    (
                        u.id.clone(),
                        u.name.clone(),
                        parse_color(&u.color).unwrap_or(DEFAULT_COLOR),
                    )
                })
                .collect();
            self.board.set_users(list);
        } else {
            self.board
                .set_users(vec![(LOCAL_USER.into(), "You".into(), DEFAULT_COLOR)]);
        }
    }

    fn client_pt(&self, x: i32, y: i32) -> Pt {
        let mut p = POINT { x, y };
        // SAFETY: valid window and out pointer (physical pixels under PerMonitorV2).
        unsafe { ScreenToClient(self.hwnd, &mut p) };
        Pt::new(p.x as f32, p.y as f32)
    }

    fn drain(&mut self) {
        while let Ok(ev) = self.rx.try_recv() {
            self.apply(ev);
        }
    }

    fn apply(&mut self, ev: ClientEvent) {
        let was_sdk = self.sdk_mode();
        match ev {
            ClientEvent::ConnectionChanged(true) => {
                self.connected = true;
                self.denial = None;
            }
            ClientEvent::ConnectionChanged(false) => {
                self.connected = false;
                self.routing = false;
                self.sdk_users.clear();
            }
            ClientEvent::Denied(why) => self.denial = Some(why),
            ClientEvent::RoutingChanged(r) => self.routing = r,
            ClientEvent::UsersChanged(u) => {
                self.sdk_users = u;
                if self.sdk_mode() {
                    self.sync_users();
                }
            }
            ClientEvent::PointerMoved(p) if self.sdk_mode() => {
                if let Some(user) = p.user {
                    if p.inside {
                        let at = self.client_pt(p.x.round() as i32, p.y.round() as i32);
                        self.board.pointer_move(&user, at);
                    } else {
                        self.board.pointer_left(&user);
                    }
                }
            }
            ClientEvent::PointerLeft(user) if self.sdk_mode() => self.board.pointer_left(&user),
            ClientEvent::Button(b) if self.sdk_mode() => {
                if let Some(user) = b.user {
                    let btn = match b.button {
                        Button::Left => Btn::Left,
                        Button::Right => Btn::Right,
                        Button::Middle => Btn::Middle,
                        Button::X1 => Btn::X1,
                        Button::X2 => Btn::X2,
                    };
                    let at = self.client_pt(b.x.round() as i32, b.y.round() as i32);
                    self.board.button(&user, btn, b.down, at);
                }
            }
            ClientEvent::FocusChanged { user, has } if self.sdk_mode() => {
                self.board.set_focus(&user, has)
            }
            ClientEvent::Key(k) if self.sdk_mode() && k.down => {
                if let Some(user) = k.user {
                    self.board
                        .key(&user, k.vk as u32, k.text.as_deref(), k.mods as u32);
                }
            }
            _ => return,
        }
        if was_sdk != self.sdk_mode() {
            self.sync_users();
        }
        self.invalidate();
    }

    fn invalidate(&self) {
        // SAFETY: live window handle.
        unsafe { InvalidateRect(self.hwnd, std::ptr::null(), 0) };
    }

    fn layout(&self) {
        let s = self.scale();
        let mut r = RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        // SAFETY: live window handle and out pointer.
        unsafe { GetClientRect(self.hwnd, &mut r) };
        let (w, h) = ((120.0 * s) as i32, (28.0 * s) as i32);
        let bar = (44.0 * s) as i32;
        // SAFETY: child button of our window.
        unsafe {
            MoveWindow(
                self.clear,
                r.right - w - (10.0 * s) as i32,
                r.bottom - bar + (bar - h) / 2,
                w,
                h,
                1,
            );
        }
    }
}

fn font(px: f32, bold: bool) -> HFONT {
    let face = wide("Segoe UI");
    // SAFETY: NUL-terminated face name; returned font is deleted by the caller.
    unsafe {
        CreateFontW(
            -(px.round() as i32),
            0,
            0,
            0,
            if bold { 600 } else { 400 },
            0,
            0,
            0,
            DEFAULT_CHARSET as u32,
            OUT_DEFAULT_PRECIS as u32,
            CLIP_DEFAULT_PRECIS as u32,
            CLEARTYPE_QUALITY as u32,
            0,
            face.as_ptr(),
        )
    }
}

fn text_extent(dc: HDC, s: &str) -> (i32, i32) {
    let w: Vec<u16> = s.encode_utf16().collect();
    let mut sz = SIZE { cx: 0, cy: 0 };
    // SAFETY: `w` has `w.len()` code units.
    unsafe { GetTextExtentPoint32W(dc, w.as_ptr(), w.len() as i32, &mut sz) };
    (sz.cx, sz.cy)
}

fn draw_text(dc: HDC, s: &str, r: &mut RECT, flags: u32) {
    let mut w: Vec<u16> = s.encode_utf16().collect();
    if w.is_empty() {
        w.push(' ' as u16);
    }
    // SAFETY: valid buffer of `w.len()` code units and RECT.
    unsafe { DrawTextW(dc, w.as_mut_ptr(), w.len() as i32, r, flags) };
}

fn fill(dc: HDC, r: &RECT, color: u32) {
    // SAFETY: brush created and deleted here.
    unsafe {
        let b = CreateSolidBrush(rgb(color));
        FillRect(dc, r, b);
        DeleteObject(b);
    }
}

fn paint(app: &mut App) {
    let hwnd = app.hwnd;
    let s = app.scale();
    // SAFETY: PAINTSTRUCT is plain data.
    let mut ps: PAINTSTRUCT = unsafe { std::mem::zeroed() };
    // SAFETY: WM_PAINT handling on our own window; every GDI object created below is selected out and deleted.
    unsafe {
        let wdc = BeginPaint(hwnd, &mut ps);
        let mut rc = RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        GetClientRect(hwnd, &mut rc);
        let (w, h) = (rc.right.max(1), rc.bottom.max(1));
        let dc = CreateCompatibleDC(wdc);
        let bmp = CreateCompatibleBitmap(wdc, w, h);
        let old_bmp = SelectObject(dc, bmp);
        let bar = (44.0 * s) as i32;
        fill(
            dc,
            &RECT {
                left: 0,
                top: 0,
                right: w,
                bottom: h - bar,
            },
            BOARD_BG,
        );
        SetBkMode(dc, TRANSPARENT as i32);

        // Items.
        let note_font = font(18.0 * s, false);
        let old_font = SelectObject(dc, note_font);
        let mut sizes = Vec::new();
        for item in &app.board.items {
            match &item.kind {
                Kind::Stroke(pts) => {
                    let pen = CreatePen(PS_SOLID, (3.0 * s).round() as i32, rgb(item.color));
                    let old = SelectObject(dc, pen);
                    let p: Vec<POINT> = pts
                        .iter()
                        .map(|q| POINT {
                            x: q.x as i32,
                            y: q.y as i32,
                        })
                        .collect();
                    Polyline(dc, p.as_ptr(), p.len() as i32);
                    SelectObject(dc, old);
                    DeleteObject(pen);
                }
                Kind::Note { anchor, text, .. } => {
                    SetTextColor(dc, rgb(item.color));
                    let top = (anchor.y - NOTE_RAISE) as i32;
                    let mut r = RECT {
                        left: anchor.x as i32,
                        top,
                        right: anchor.x as i32 + 10,
                        bottom: top + 10,
                    };
                    draw_text(dc, text, &mut r, DT_CALCRECT | DT_NOPREFIX);
                    draw_text(dc, text, &mut r, DT_NOPREFIX | DT_NOCLIP);
                    sizes.push((
                        item.id,
                        (r.right - r.left) as f32,
                        (r.bottom - r.top) as f32,
                    ));
                }
            }
        }
        for (id, nw, nh) in sizes {
            app.board.set_note_size(id, nw, nh);
        }

        // Carets (blinking).
        let (_, line_h) = text_extent(dc, "Ag");
        if app.blink {
            for u in app.board.users.values() {
                let Some(c) = &u.caret else { continue };
                let text = c.note.and_then(|id| app.board.note_text(id)).unwrap_or("");
                let last = text.rsplit('\n').next().unwrap_or("");
                let lines = text.split('\n').count().max(1) as i32;
                let (lw, _) = text_extent(dc, last);
                let x = c.anchor.x as i32 + lw + 1;
                let y = (c.anchor.y - NOTE_RAISE) as i32 + (lines - 1) * line_h;
                fill(
                    dc,
                    &RECT {
                        left: x,
                        top: y,
                        right: x + (2.0 * s).max(2.0) as i32,
                        bottom: y + line_h,
                    },
                    u.color,
                );
            }
        }
        SelectObject(dc, old_font);
        DeleteObject(note_font);

        // Per-user cursors (the local user already has the system cursor).
        let label_font = font(12.0 * s, true);
        let old_font = SelectObject(dc, label_font);
        const ARROW: [(f32, f32); 7] = [
            (0.0, 0.0),
            (0.0, 17.0),
            (4.5, 13.0),
            (7.5, 20.0),
            (10.0, 19.0),
            (7.0, 12.0),
            (13.0, 12.0),
        ];
        for u in app.board.users.values().filter(|u| u.id != LOCAL_USER) {
            let Some(p) = u.pointer else { continue };
            let pts: Vec<POINT> = ARROW
                .iter()
                .map(|(ax, ay)| POINT {
                    x: (p.x + ax * s) as i32,
                    y: (p.y + ay * s) as i32,
                })
                .collect();
            let brush = CreateSolidBrush(rgb(u.color));
            let pen = CreatePen(PS_SOLID, 1, rgb(0xFFFFFF));
            let (ob, op) = (SelectObject(dc, brush), SelectObject(dc, pen));
            Polygon(dc, pts.as_ptr(), pts.len() as i32);
            SelectObject(dc, ob);
            SelectObject(dc, op);
            DeleteObject(brush);
            DeleteObject(pen);
            let label = if u.focused {
                format!("{} ⌨", u.name)
            } else {
                u.name.clone()
            };
            let (tw, th) = text_extent(dc, &label);
            let (lx, ly) = ((p.x + 14.0 * s) as i32, (p.y + 18.0 * s) as i32);
            let pad = (4.0 * s) as i32;
            fill(
                dc,
                &RECT {
                    left: lx,
                    top: ly,
                    right: lx + tw + 2 * pad,
                    bottom: ly + th + pad,
                },
                u.color,
            );
            SetTextColor(dc, rgb(0xFFFFFF));
            let mut r = RECT {
                left: lx + pad,
                top: ly + pad / 2,
                right: lx + pad + tw,
                bottom: ly + pad / 2 + th,
            };
            draw_text(dc, &label, &mut r, DT_NOPREFIX | DT_SINGLELINE);
        }
        SelectObject(dc, old_font);
        DeleteObject(label_font);

        // Bottom bar: status (left), legend chips (right, before the Clear button).
        let top = h - bar;
        fill(
            dc,
            &RECT {
                left: 0,
                top,
                right: w,
                bottom: h,
            },
            BAR_BG,
        );
        let ui_font = font(13.0 * s, false);
        let old_font = SelectObject(dc, ui_font);
        let button_w = (140.0 * s) as i32;
        let mut x = w - button_w;
        let dot = (10.0 * s) as i32;
        let mut chips = Vec::new();
        for u in app.board.users.values() {
            let name = if u.focused {
                format!("{} ⌨", u.name)
            } else {
                u.name.clone()
            };
            let (tw, _) = text_extent(dc, &name);
            x -= tw + dot + (18.0 * s) as i32;
            chips.push((x, name, u.color));
        }
        let legend_left = x;
        for (cx, name, color) in chips {
            let cy = top + bar / 2;
            let b = CreateSolidBrush(rgb(color));
            let ob = SelectObject(dc, b);
            let np = SelectObject(dc, GetStockObject(NULL_PEN));
            Ellipse(dc, cx, cy - dot / 2, cx + dot, cy + dot / 2);
            SelectObject(dc, np);
            SelectObject(dc, ob);
            DeleteObject(b);
            SetTextColor(dc, rgb(0x333333));
            let mut r = RECT {
                left: cx + dot + (5.0 * s) as i32,
                top,
                right: w,
                bottom: h,
            };
            draw_text(dc, &name, &mut r, DT_NOPREFIX | DT_SINGLELINE | DT_VCENTER);
        }
        SetTextColor(dc, rgb(0x333333));
        let status = status_text(app.connected, app.routing, app.denial.as_deref());
        let mut r = RECT {
            left: (12.0 * s) as i32,
            top,
            right: (legend_left - (12.0 * s) as i32).max(0),
            bottom: h,
        };
        draw_text(
            dc,
            &status,
            &mut r,
            DT_NOPREFIX | DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS,
        );
        SelectObject(dc, old_font);
        DeleteObject(ui_font);

        BitBlt(wdc, 0, 0, w, h, dc, 0, 0, SRCCOPY);
        SelectObject(dc, old_bmp);
        DeleteObject(bmp);
        DeleteDC(dc);
        EndPaint(hwnd, &ps);
    }
}

/// Wakes the UI thread to drain SDK events (called from the SDK thread).
fn wake(target: isize) {
    // SAFETY: posting to a window handle; if the window is gone the post fails harmlessly.
    unsafe { PostMessageW(target as HWND, WM_SDK, 0, 0) };
}

fn lparam_pt(l: LPARAM) -> Pt {
    let x = (l & 0xFFFF) as u16 as i16 as f32;
    let y = ((l >> 16) & 0xFFFF) as u16 as i16 as f32;
    Pt::new(x, y)
}

fn key_down(vk: i32) -> bool {
    // SAFETY: no preconditions.
    unsafe { GetKeyState(vk) < 0 }
}

/// Ordinary mouse/keyboard input; used only in local mode (KeyMate-routed input arrives through the SDK).
fn local_input(app: &mut App, msg: u32, w: WPARAM, l: LPARAM) -> bool {
    if app.sdk_mode() {
        return matches!(
            msg,
            WM_MOUSEMOVE | WM_LBUTTONDOWN | WM_LBUTTONUP | WM_RBUTTONDOWN | WM_KEYDOWN | WM_CHAR
        );
    }
    let me = LOCAL_USER;
    match msg {
        WM_MOUSEMOVE => {
            if !app.tracking {
                let mut t = TRACKMOUSEEVENT {
                    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: app.hwnd,
                    dwHoverTime: 0,
                };
                // SAFETY: valid struct.
                app.tracking = unsafe { TrackMouseEvent(&mut t) } != 0;
            }
            app.board.pointer_move(me, lparam_pt(l));
        }
        WM_MOUSELEAVE => {
            app.tracking = false;
            app.board.pointer_left(me);
        }
        WM_LBUTTONDOWN => {
            // SAFETY: our own window.
            unsafe {
                SetFocus(app.hwnd);
                SetCapture(app.hwnd);
            }
            app.board.button(me, Btn::Left, true, lparam_pt(l));
        }
        WM_LBUTTONUP => {
            // SAFETY: no preconditions.
            unsafe { ReleaseCapture() };
            app.board.button(me, Btn::Left, false, lparam_pt(l));
        }
        WM_RBUTTONDOWN => app.board.button(me, Btn::Right, true, lparam_pt(l)),
        WM_KEYDOWN => {
            let vk = w as u32;
            let ctrl = key_down(VK_CONTROL as i32) && !key_down(VK_MENU as i32);
            if matches!(vk, 0x08 | 0x0D | 0x1B) || (ctrl && vk == 0x5A) {
                app.board.key(me, vk, None, if ctrl { MOD_CTRL } else { 0 });
            }
        }
        WM_CHAR => {
            let unit = w as u16;
            let text = if (0xD800..0xDC00).contains(&unit) {
                app.high_surrogate = Some(unit);
                None
            } else if (0xDC00..0xE000).contains(&unit) {
                app.high_surrogate
                    .take()
                    .and_then(|hi| String::from_utf16(&[hi, unit]).ok())
            } else {
                app.high_surrogate = None;
                String::from_utf16(&[unit]).ok()
            };
            if let Some(t) = text.filter(|t| !t.chars().any(char::is_control)) {
                app.board.key(me, 0, Some(&t), 0);
            }
        }
        _ => return false,
    }
    app.invalidate();
    true
}

// SAFETY: called only by Windows for windows of our registered class, on the UI thread that
// created them; every pointer it dereferences is checked or comes from Windows for this message.
unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match msg {
        WM_SDK => {
            with_app(App::drain);
            return 0;
        }
        WM_PAINT => {
            if with_app(paint).is_some() {
                return 0;
            }
        }
        WM_ERASEBKGND => return 1,
        WM_SIZE => {
            with_app(|a| {
                a.layout();
                a.invalidate();
            });
        }
        WM_DPICHANGED => {
            // SAFETY: lparam is the suggested RECT for the new DPI (documented contract of WM_DPICHANGED).
            let r = unsafe { &*(l as *const RECT) };
            // SAFETY: our own window.
            unsafe {
                SetWindowPos(
                    hwnd,
                    std::ptr::null_mut(),
                    r.left,
                    r.top,
                    r.right - r.left,
                    r.bottom - r.top,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                )
            };
            return 0;
        }
        WM_TIMER if w == TIMER_BLINK => {
            with_app(|a| {
                a.blink = !a.blink;
                if a.board.any_caret() {
                    a.invalidate();
                }
            });
            return 0;
        }
        WM_COMMAND if (w & 0xFFFF) == ID_CLEAR => {
            with_app(|a| {
                a.board.clear();
                // SAFETY: return keyboard focus from the button to the board (our own window).
                unsafe { SetFocus(a.hwnd) };
                a.invalidate();
            });
            return 0;
        }
        WM_DESTROY => {
            // Say goodbye to KeyMate (bounded: the client cancels its pipe I/O) before tearing down.
            let app = APP.with(|a| a.borrow_mut().take());
            if let Some(c) = app.and_then(|a| a.client) {
                c.close();
            }
            // SAFETY: no preconditions.
            unsafe { PostQuitMessage(0) };
            return 0;
        }
        _ => {
            if with_app(|a| local_input(a, msg, w, l)) == Some(true) {
                return 0;
            }
        }
    }
    // SAFETY: default processing for our window.
    unsafe { DefWindowProcW(hwnd, msg, w, l) }
}

fn main() {
    // SAFETY: process-wide DPI setting before any window exists; failure (already set) is harmless.
    unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
    let class = wide("KeyMateWhiteboardSample");
    let title = wide("KeyMate Whiteboard (sample)");
    let button = wide("BUTTON");
    let clear_text = wide("Clear board");
    // SAFETY: standard window class registration and creation with NUL-terminated strings; handles are owned by
    // this thread and destroyed when the window closes.
    unsafe {
        let hinst = GetModuleHandleW(std::ptr::null());
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(wndproc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinst,
            hIcon: LoadIconW(std::ptr::null_mut(), IDI_APPLICATION),
            hCursor: LoadCursorW(std::ptr::null_mut(), IDC_ARROW),
            hbrBackground: std::ptr::null_mut(),
            lpszMenuName: std::ptr::null(),
            lpszClassName: class.as_ptr(),
            hIconSm: std::ptr::null_mut(),
        };
        RegisterClassExW(&wc);
        let hwnd = CreateWindowExW(
            0,
            class.as_ptr(),
            title.as_ptr(),
            WS_OVERLAPPEDWINDOW,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            1100,
            720,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            hinst,
            std::ptr::null(),
        );
        if hwnd.is_null() {
            return;
        }
        let s = GetDpiForWindow(hwnd).max(96) as f32 / 96.0;
        SetWindowPos(
            hwnd,
            std::ptr::null_mut(),
            0,
            0,
            (1100.0 * s) as i32,
            (720.0 * s) as i32,
            SWP_NOMOVE | SWP_NOZORDER,
        );
        let clear = CreateWindowExW(
            0,
            button.as_ptr(),
            clear_text.as_ptr(),
            WS_CHILD | WS_VISIBLE | BS_PUSHBUTTON as u32,
            0,
            0,
            100,
            28,
            hwnd,
            ID_CLEAR as _,
            hinst,
            std::ptr::null(),
        );
        let ui_font = font(13.0 * s, false);
        SendMessageW(clear, WM_SETFONT, ui_font as WPARAM, 1);

        let (tx, rx) = channel();
        let target = hwnd as isize;
        let tx = std::sync::Mutex::new(tx);
        let options = client_options();

        // Without a client (event creation failed) the board simply stays in local mode.
        let client = KeyMateClient::new(options, move |ev| {
            if matches!(ev, ClientEvent::Message(_)) {
                return;
            }
            let sent = tx
                .lock()
                .map(|t| t.send(ev.clone()).is_ok())
                .unwrap_or(false);
            if sent {
                wake(target);
            }
        })
        .ok();
        if let Some(c) = &client {
            c.start();
        }
        APP.with(|a| {
            let mut app = App {
                hwnd,
                clear,
                board: Board::new(),
                connected: false,
                routing: false,
                denial: None,
                sdk_users: Vec::new(),
                rx,
                blink: true,
                high_surrogate: None,
                tracking: false,
                client,
            };
            app.sync_users();
            app.layout();
            *a.borrow_mut() = Some(app);
        });
        SetTimer(hwnd, TIMER_BLINK, 530, None);
        ShowWindow(hwnd, SW_SHOW);
        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        DeleteObject(ui_font);
    }
}
