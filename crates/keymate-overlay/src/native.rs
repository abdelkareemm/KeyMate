//! Win32 plumbing: layered click-through windows backed by a DIB section, GDI text masks and
//! per-monitor DPI lookups. Only the overlay render thread touches these handles.

use crate::raster::{Canvas, Mask};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, Ordering};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, CreateFontW, DeleteDC, DeleteObject,
    GetTextExtentPoint32W, MonitorFromPoint, SelectObject, SetBkMode, SetTextColor, TextOutW,
    AC_SRC_ALPHA, AC_SRC_OVER, ANTIALIASED_QUALITY, BITMAPINFO, BITMAPINFOHEADER, BI_RGB,
    BLENDFUNCTION, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DEFAULT_PITCH, DIB_RGB_COLORS, HBITMAP,
    HDC, HGDIOBJ, MONITOR_DEFAULTTONEAREST, OUT_DEFAULT_PRECIS, TRANSPARENT,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::RemoteDesktop::{
    WTSRegisterSessionNotification, WTSUnRegisterSessionNotification, NOTIFY_FOR_THIS_SESSION,
};
use windows_sys::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK};
use windows_sys::Win32::UI::HiDpi::{
    GetDpiForMonitor, SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
    MDT_EFFECTIVE_DPI,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetSystemMetrics, RegisterClassW,
    SetWindowDisplayAffinity, SetWindowPos, ShowWindow, UpdateLayeredWindow,
    UpdateLayeredWindowIndirect, HTTRANSPARENT, HWND_TOPMOST, SM_CXVIRTUALSCREEN,
    SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SWP_NOACTIVATE, SWP_NOMOVE,
    SWP_NOSIZE, SW_HIDE, SW_SHOWNOACTIVATE, ULW_ALPHA, UPDATELAYEREDWINDOWINFO,
    WDA_EXCLUDEFROMCAPTURE, WDA_NONE, WM_MOUSEACTIVATE, WM_NCHITTEST, WNDCLASSW, WS_EX_LAYERED,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

const CLASS: &str = "KeyMate.Overlay";
const MA_NOACTIVATE: LRESULT = 3;
pub const RAISE_FLAGS: u32 = SWP_NOMOVE
    | SWP_NOSIZE
    | SWP_NOACTIVATE
    | windows_sys::Win32::UI::WindowsAndMessaging::SWP_NOOWNERZORDER;
static REASSERT: AtomicBool = AtomicBool::new(false);
static RECOVER: AtomicBool = AtomicBool::new(false);

/// Callbacks only publish flags; window operations stay on the render thread. Own-process
/// events are excluded so raising several pointers cannot cause a reorder feedback loop.
unsafe extern "system" fn event(_: HWINEVENTHOOK, _: u32, _: HWND, _: i32, _: i32, _: u32, _: u32) {
    REASSERT.store(true, Ordering::Release);
}

pub struct ZOrderWatchdog(Vec<HWINEVENTHOOK>);
impl ZOrderWatchdog {
    pub fn new() -> Self {
        use windows_sys::Win32::UI::WindowsAndMessaging::*;
        let hooks = [EVENT_SYSTEM_FOREGROUND, EVENT_OBJECT_REORDER]
            .into_iter()
            .filter_map(|e| {
                let h = unsafe {
                    SetWinEventHook(
                        e,
                        e,
                        null_mut(),
                        Some(event),
                        0,
                        0,
                        WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
                    )
                };
                (!h.is_null()).then_some(h)
            })
            .collect();
        Self(hooks)
    }
    pub fn requested(&self) -> bool {
        REASSERT.swap(false, Ordering::AcqRel)
    }
    pub fn recovery_requested(&self) -> bool {
        RECOVER.swap(false, Ordering::AcqRel)
    }
}
impl Drop for ZOrderWatchdog {
    fn drop(&mut self) {
        for h in self.0.drain(..) {
            unsafe {
                UnhookWinEvent(h);
            }
        }
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_NCHITTEST => HTTRANSPARENT as LRESULT,
        WM_MOUSEACTIVATE => MA_NOACTIVATE,
        // DWM composition change, display topology change, and session unlock/connect.
        0x031E | 0x007E | 0x02B1 => {
            RECOVER.store(true, Ordering::Release);
            REASSERT.store(true, Ordering::Release);
            unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
        }
        // SAFETY: forwarding the unmodified message to the default procedure for this window.
        _ => unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
}

/// Makes the calling thread per-monitor DPI aware and registers the window class.
pub fn init_thread() {
    // SAFETY: plain Win32 calls with valid, NUL-terminated arguments; failures are harmless
    // (class already registered, or DPI context already set by the manifest).
    unsafe {
        SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let name = wide(CLASS);
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: GetModuleHandleW(null()),
            lpszClassName: name.as_ptr(),
            ..std::mem::zeroed()
        };
        RegisterClassW(&wc);
    }
}

/// Effective DPI scale (1.0 = 96 DPI) of the monitor nearest to a physical point.
pub fn scale_at(x: i32, y: i32) -> f32 {
    // SAFETY: MonitorFromPoint never fails with DEFAULTTONEAREST; out-params are local.
    unsafe {
        let mon = MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST);
        let (mut dx, mut dy) = (96u32, 96u32);
        if GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy) != 0 || dx == 0 {
            return 1.0;
        }
        dx as f32 / 96.0
    }
}

/// Virtual desktop rectangle in physical pixels: (x, y, width, height).
pub fn virtual_screen() -> (i32, i32, i32, i32) {
    // SAFETY: GetSystemMetrics has no preconditions.
    unsafe {
        (
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN).max(1),
            GetSystemMetrics(SM_CYVIRTUALSCREEN).max(1),
        )
    }
}

struct Dib {
    dc: HDC,
    bmp: HBITMAP,
    old: HGDIOBJ,
    bits: *mut u32,
    width: usize,
    height: usize,
}

impl Dib {
    fn new(width: usize, height: usize) -> Option<Dib> {
        // SAFETY: the BITMAPINFO lives across the call; the DIB is selected into a DC we own and
        // both are released in Drop. `bits` is valid for width*height u32 while `bmp` lives.
        unsafe {
            let dc = CreateCompatibleDC(null_mut());
            if dc.is_null() {
                return None;
            }
            let mut bi: BITMAPINFO = std::mem::zeroed();
            bi.bmiHeader = BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width as i32,
                biHeight: -(height as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                ..std::mem::zeroed()
            };
            let mut bits: *mut core::ffi::c_void = null_mut();
            let bmp = CreateDIBSection(dc, &bi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
            if bmp.is_null() || bits.is_null() {
                DeleteDC(dc);
                return None;
            }
            let old = SelectObject(dc, bmp);
            Some(Dib {
                dc,
                bmp,
                old,
                bits: bits.cast(),
                width,
                height,
            })
        }
    }

    fn pixels(&mut self) -> &mut [u32] {
        // SAFETY: `bits` points to width*height pixels owned by `bmp`, which outlives the borrow.
        unsafe { std::slice::from_raw_parts_mut(self.bits, self.width * self.height) }
    }
}

impl Drop for Dib {
    fn drop(&mut self) {
        // SAFETY: handles were created by us in `new` and are released exactly once.
        unsafe {
            SelectObject(self.dc, self.old);
            DeleteObject(self.bmp);
            DeleteDC(self.dc);
        }
    }
}

/// One topmost, transparent-to-input, never-activating layered window.
pub struct LayeredWindow {
    hwnd: HWND,
    dib: Option<Dib>,
    pub visible: bool,
    /// Whether the window is hidden from screen captures (see [`LayeredWindow::set_capture_excluded`]).
    pub capture_excluded: bool,
    pub pos: (i32, i32),
    pub size: (i32, i32),
}

// SAFETY: the window is created, used and destroyed on the overlay thread only; the type is
// moved into that thread before any handle is created.
unsafe impl Send for LayeredWindow {}

impl LayeredWindow {
    pub fn new() -> Option<LayeredWindow> {
        let class = wide(CLASS);
        // SAFETY: class registered by `init_thread`; all pointers are valid for the call.
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_LAYERED
                    | WS_EX_TRANSPARENT
                    | WS_EX_NOACTIVATE
                    | WS_EX_TOOLWINDOW
                    | WS_EX_TOPMOST,
                class.as_ptr(),
                null(),
                WS_POPUP,
                0,
                0,
                1,
                1,
                null_mut(),
                null_mut(),
                GetModuleHandleW(null()),
                null(),
            )
        };
        if !hwnd.is_null() {
            unsafe {
                WTSRegisterSessionNotification(hwnd, NOTIFY_FOR_THIS_SESSION);
            }
        }
        (!hwnd.is_null()).then_some(LayeredWindow {
            hwnd,
            dib: None,
            visible: false,
            capture_excluded: false,
            pos: (0, 0),
            size: (0, 0),
        })
    }

    /// Hides the window from screen captures (`WDA_EXCLUDEFROMCAPTURE`, Windows 10 2004+) while it stays
    /// visible on the real screen. Older Windows refuse the flag; the window is then captured as before.
    pub fn set_capture_excluded(&mut self, on: bool) {
        if self.capture_excluded == on {
            return;
        }
        // SAFETY: `hwnd` is our live window; the call only sets a display affinity flag.
        let ok = unsafe {
            SetWindowDisplayAffinity(
                self.hwnd,
                if on { WDA_EXCLUDEFROMCAPTURE } else { WDA_NONE },
            )
        };
        self.capture_excluded = on && ok != 0;
    }

    fn ensure_dib(&mut self, w: usize, h: usize) -> bool {
        let fits = self.dib.as_ref().is_some_and(|d| {
            d.width >= w && d.height >= h && d.width <= w * 2 + 64 && d.height <= h * 2 + 64
        });
        if !fits {
            self.dib = None;
            self.dib = Dib::new(w.max(1), h.max(1));
        }
        self.dib.is_some()
    }

    /// Uploads `canvas` and places the window's top-left at (x, y).
    pub fn present(&mut self, canvas: &Canvas, x: i32, y: i32) -> bool {
        if !self.ensure_dib(canvas.width, canvas.height) {
            return false;
        }
        let Some(dib) = self.dib.as_mut() else {
            return false;
        };
        let stride = dib.width;
        let px = dib.pixels();
        for row in 0..canvas.height {
            px[row * stride..row * stride + canvas.width]
                .copy_from_slice(&canvas.px[row * canvas.width..(row + 1) * canvas.width]);
        }
        let dc = dib.dc;
        self.size = (canvas.width as i32, canvas.height as i32);
        self.pos = (x, y);
        let ok = self.update(dc, None);
        self.show();
        ok
    }

    /// Copies only `dirty` (x, y, w, h in canvas coordinates) and refreshes that region.
    pub fn present_region(
        &mut self,
        canvas: &Canvas,
        x: i32,
        y: i32,
        dirty: (usize, usize, usize, usize),
    ) -> bool {
        let full = self
            .dib
            .as_ref()
            .is_none_or(|d| d.width != canvas.width || d.height != canvas.height)
            || self.size != (canvas.width as i32, canvas.height as i32)
            || self.pos != (x, y);
        if full {
            self.dib = None;
            return self.present(canvas, x, y);
        }
        let Some(dib) = self.dib.as_mut() else {
            return false;
        };
        let (dx, dy, dw, dh) = dirty;
        let x1 = (dx + dw).min(canvas.width);
        let y1 = (dy + dh).min(canvas.height);
        if dx >= x1 || dy >= y1 {
            return true;
        }
        let stride = dib.width;
        let px = dib.pixels();
        for row in dy..y1 {
            px[row * stride + dx..row * stride + x1]
                .copy_from_slice(&canvas.px[row * canvas.width + dx..row * canvas.width + x1]);
        }
        let dc = dib.dc;
        let rect = RECT {
            left: dx as i32,
            top: dy as i32,
            right: x1 as i32,
            bottom: y1 as i32,
        };
        let ok = self.update(dc, Some(rect));
        self.show();
        ok
    }

    fn update(&self, dc: HDC, dirty: Option<RECT>) -> bool {
        let pt = POINT {
            x: self.pos.0,
            y: self.pos.1,
        };
        let size = SIZE {
            cx: self.size.0,
            cy: self.size.1,
        };
        let src = POINT { x: 0, y: 0 };
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        // SAFETY: all structures are locals valid for the duration of the call; `dc` holds the DIB.
        unsafe {
            match dirty {
                None => {
                    UpdateLayeredWindow(
                        self.hwnd,
                        null_mut(),
                        &pt,
                        &size,
                        dc,
                        &src,
                        0,
                        &blend,
                        ULW_ALPHA,
                    ) != 0
                }
                Some(r) => {
                    let info = UPDATELAYEREDWINDOWINFO {
                        cbSize: std::mem::size_of::<UPDATELAYEREDWINDOWINFO>() as u32,
                        hdcDst: null_mut(),
                        pptDst: &pt,
                        psize: &size,
                        hdcSrc: dc,
                        pptSrc: &src,
                        crKey: 0,
                        pblend: &blend,
                        dwFlags: ULW_ALPHA,
                        prcDirty: &r,
                    };
                    UpdateLayeredWindowIndirect(self.hwnd, &info) != 0
                }
            }
        }
    }

    /// Moves without re-uploading pixels.
    pub fn move_to(&mut self, x: i32, y: i32) -> bool {
        if (x, y) == self.pos && self.visible {
            return true;
        }
        self.pos = (x, y);
        let pt = POINT { x, y };
        // SAFETY: with a null source DC the system reuses the window's current bitmap.
        let ok = unsafe {
            UpdateLayeredWindow(
                self.hwnd,
                null_mut(),
                &pt,
                null(),
                null_mut(),
                null(),
                0,
                null(),
                0,
            ) != 0
        };
        self.show();
        ok
    }

    pub fn show(&mut self) {
        if !self.visible {
            // SAFETY: valid window handle owned by this thread.
            unsafe {
                ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
                SetWindowPos(self.hwnd, HWND_TOPMOST, 0, 0, 0, 0, RAISE_FLAGS);
            }
            self.visible = true;
        }
    }

    pub fn raise(&self) {
        if self.visible {
            // SAFETY: valid window handle owned by this thread.
            unsafe { SetWindowPos(self.hwnd, HWND_TOPMOST, 0, 0, 0, 0, RAISE_FLAGS) };
        }
    }

    pub fn hide(&mut self) {
        if self.visible {
            // SAFETY: valid window handle owned by this thread.
            unsafe { ShowWindow(self.hwnd, SW_HIDE) };
            self.visible = false;
        }
    }

    /// Re-upload the retained premultiplied alpha bitmap after compositor/session changes.
    /// SetLayeredWindowAttributes is intentionally avoided: it disables UpdateLayeredWindow
    /// until WS_EX_LAYERED is toggled. ULW_ALPHA already supplies per-pixel transparency.
    pub fn recover_surface(&self) {
        if self.visible {
            if let Some(dib) = &self.dib {
                self.update(dib.dc, None);
            }
            self.raise();
        }
    }

    /// Releases the pixel buffer (large ink layers) while keeping the window.
    pub fn release_pixels(&mut self) {
        self.hide();
        self.dib = None;
        self.size = (0, 0);
    }
}

impl Drop for LayeredWindow {
    fn drop(&mut self) {
        self.dib = None;
        // SAFETY: the handle is ours and destroyed once, on the creating thread.
        unsafe {
            WTSUnRegisterSessionNotification(self.hwnd);
            DestroyWindow(self.hwnd)
        };
    }
}

/// Renders `text` in Segoe UI Semibold at `px` pixels into an 8-bit coverage mask.
pub fn text_mask(text: &str, px: i32) -> Option<Mask> {
    if text.is_empty() {
        return None;
    }
    let face = wide("Segoe UI Semibold");
    let w: Vec<u16> = text.encode_utf16().collect();
    // SAFETY: GDI objects are created, selected and deleted within this block; the DIB memory
    // is read only while the bitmap is alive.
    unsafe {
        let font = CreateFontW(
            -px.max(6),
            0,
            0,
            0,
            600,
            0,
            0,
            0,
            DEFAULT_CHARSET as u32,
            OUT_DEFAULT_PRECIS as u32,
            CLIP_DEFAULT_PRECIS as u32,
            ANTIALIASED_QUALITY as u32,
            DEFAULT_PITCH as u32,
            face.as_ptr(),
        );
        if font.is_null() {
            return None;
        }
        let probe = CreateCompatibleDC(null_mut());
        let old_font = SelectObject(probe, font);
        let mut sz = SIZE { cx: 0, cy: 0 };
        GetTextExtentPoint32W(probe, w.as_ptr(), w.len() as i32, &mut sz);
        SelectObject(probe, old_font);
        DeleteDC(probe);
        let (width, height) = ((sz.cx.max(1) + 2) as usize, (sz.cy.max(1)) as usize);
        let Some(mut dib) = Dib::new(width, height) else {
            DeleteObject(font);
            return None;
        };
        dib.pixels().fill(0);
        let prev = SelectObject(dib.dc, font);
        SetBkMode(dib.dc, TRANSPARENT as i32);
        SetTextColor(dib.dc, 0x00FF_FFFF);
        TextOutW(dib.dc, 1, 0, w.as_ptr(), w.len() as i32);
        SelectObject(dib.dc, prev);
        DeleteObject(font);
        let data = dib
            .pixels()
            .iter()
            .map(|p| ((p >> 8) & 0xFF) as u8)
            .collect();
        Some(Mask {
            width,
            height,
            data,
        })
    }
}

#[cfg(test)]
mod z_order_tests {
    use super::*;
    #[test]
    fn raises_always_preserve_activation_and_owner_order() {
        use windows_sys::Win32::UI::WindowsAndMessaging::SWP_NOOWNERZORDER;
        assert_ne!(RAISE_FLAGS & SWP_NOACTIVATE, 0);
        assert_ne!(RAISE_FLAGS & SWP_NOOWNERZORDER, 0);
    }
    #[test]
    #[ignore = "requires an unlocked interactive desktop; also run by keymate-e2e --isolation"]
    fn competing_topmost_window() {
        crate::verify_topmost_recovery().unwrap();
    }
}
