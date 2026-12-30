//! Displays and windows. Coordinates are CoreGraphics global display coordinates: points, origin at the top-left of
//! the main display, y down (the same orientation as Windows virtual-desktop pixels; points, not pixels).

pub use keymate_platform::geom::{DesktopWindow, Monitor, RectI};

use super::ffi::{self, Cf};

/// No-op on macOS: CoreGraphics coordinates are already resolution independent.
pub fn set_per_monitor_v2() -> bool {
    true
}

fn rect_of(r: ffi::CGRect) -> RectI {
    RectI {
        left: r.origin.x.round() as i32,
        top: r.origin.y.round() as i32,
        right: (r.origin.x + r.size.width).round() as i32,
        bottom: (r.origin.y + r.size.height).round() as i32,
    }
}

/// Active display ids, main display first.
pub fn display_ids() -> Vec<u32> {
    let mut ids = [0u32; 32];
    let mut n = 0u32;
    // SAFETY: buffer of 32 entries, count out-pointer.
    let err = unsafe { ffi::CGGetActiveDisplayList(32, ids.as_mut_ptr(), &mut n) };
    if err != 0 {
        return Vec::new();
    }
    // SAFETY: plain call.
    let main = unsafe { ffi::CGMainDisplayID() };
    let mut v: Vec<u32> = ids[..n as usize].to_vec();
    v.sort_by_key(|d| *d != main);
    v
}

pub fn display_bounds(id: u32) -> RectI {
    // SAFETY: plain call; unknown ids return an empty rect.
    rect_of(unsafe { ffi::CGDisplayBounds(id) })
}

/// Every display. `work` excludes the menu bar on the main display (Dock size is not exposed to CoreGraphics).
pub fn monitors() -> Vec<Monitor> {
    // SAFETY: plain call.
    let main = unsafe { ffi::CGMainDisplayID() };
    let v: Vec<Monitor> = display_ids()
        .into_iter()
        .map(|id| {
            let bounds = display_bounds(id);
            let mut work = bounds;
            if id == main {
                work.top += 25;
            }
            Monitor {
                bounds,
                work,
                primary: id == main,
            }
        })
        .collect();
    if v.is_empty() {
        let r = RectI {
            left: 0,
            top: 0,
            right: 1440,
            bottom: 900,
        };
        return vec![Monitor {
            bounds: r,
            work: r,
            primary: true,
        }];
    }
    v
}

/// Bounding box of all displays.
pub fn virtual_screen() -> RectI {
    let m = monitors();
    let mut r = m[0].bounds;
    for x in &m[1..] {
        r.left = r.left.min(x.bounds.left);
        r.top = r.top.min(x.bounds.top);
        r.right = r.right.max(x.bounds.right);
        r.bottom = r.bottom.max(x.bounds.bottom);
    }
    r
}

/// One on-screen window from the window server.
#[derive(Clone, Debug, Default)]
pub struct WindowInfo {
    pub handle: isize,
    pub pid: u32,
    /// Window title, or the app name when the title is unavailable (no Screen Recording permission).
    pub title: String,
    pub owner: String,
    pub bounds: RectI,
    pub layer: i64,
}

/// All on-screen windows, front to back (every layer).
pub fn window_list() -> Vec<WindowInfo> {
    // SAFETY: returns an owned CFArray of CFDictionaries (or null).
    let arr = Cf::new(unsafe {
        ffi::CGWindowListCopyWindowInfo(
            ffi::kCGWindowListOptionOnScreenOnly | ffi::kCGWindowListExcludeDesktopElements,
            ffi::kCGNullWindowID,
        )
    });
    let Some(arr) = arr else {
        return Vec::new();
    };
    ffi::array_items(arr.ptr())
        .into_iter()
        .filter_map(|d| {
            let handle = ffi::i64_of(ffi::dict_get(d, "kCGWindowNumber"))? as isize;
            let pid = ffi::i64_of(ffi::dict_get(d, "kCGWindowOwnerPID")).unwrap_or(0) as u32;
            let owner = ffi::string_of(ffi::dict_get(d, "kCGWindowOwnerName")).unwrap_or_default();
            let name = ffi::string_of(ffi::dict_get(d, "kCGWindowName")).unwrap_or_default();
            let layer = ffi::i64_of(ffi::dict_get(d, "kCGWindowLayer")).unwrap_or(0);
            let mut r = ffi::CGRect::default();
            let bd = ffi::dict_get(d, "kCGWindowBounds");
            // SAFETY: bd is a borrowed dictionary (or null, which returns false).
            if bd.is_null() || !unsafe { ffi::CGRectMakeWithDictionaryRepresentation(bd, &mut r) } {
                return None;
            }
            let title = if name.is_empty() { owner.clone() } else { name };
            Some(WindowInfo {
                handle,
                pid,
                title,
                owner,
                bounds: rect_of(r),
                layer,
            })
        })
        .collect()
}

/// Normal application windows (layer 0), front to back.
pub fn enumerate_windows() -> Vec<DesktopWindow> {
    let me = super::util::current_pid();
    window_list()
        .into_iter()
        .filter(|w| w.layer == 0 && w.pid != me && w.bounds.width() > 1 && w.bounds.height() > 1)
        .map(|w| DesktopWindow {
            handle: w.handle,
            pid: w.pid,
            title: w.title,
            bounds: w.bounds,
        })
        .collect()
}

pub(crate) fn window_info(h: isize) -> Option<WindowInfo> {
    window_list().into_iter().find(|w| w.handle == h)
}

/// Topmost normal window containing the point (0 when none). KeyMate's own overlays are above layer 0 and are
/// never returned.
pub fn window_at(x: i32, y: i32) -> isize {
    window_list()
        .into_iter()
        .find(|w| w.layer == 0 && w.bounds.contains(x, y))
        .map(|w| w.handle)
        .unwrap_or(0)
}

/// Moves and resizes another app's window through Accessibility.
pub fn move_window(handle: isize, bounds: RectI) -> super::Result<()> {
    let info = window_info(handle).ok_or(super::Error::Missing("Window"))?;
    super::ax::set_window_frame(&info, bounds)
}

/// Raises a window and activates its app (the app's own focus rules decide which control gets focus).
/// Frontmost normal window of the active app (0 when it has none on screen, e.g. Finder with only the desktop).
pub fn foreground_window() -> isize {
    let pid = super::ax::frontmost_pid();
    if pid == 0 {
        return 0;
    }
    window_list()
        .into_iter()
        .find(|w| w.layer == 0 && w.pid == pid && w.bounds.width() > 1 && w.bounds.height() > 1)
        .map(|w| w.handle)
        .unwrap_or(0)
}

/// Sends a window to the Dock (Accessibility AXMinimized).
pub fn minimize_window(handle: isize) -> bool {
    window_info(handle)
        .and_then(|info| super::ax::ax_window_of(&info))
        .is_some_and(|w| super::ax::set_minimized(w.ptr(), true))
}

/// Restores a minimized window of `pid` whose title contains `title` (any when empty), raises it and activates its
/// app. Minimized windows are off screen, so they have no on-screen handle; true when one was restored.
pub fn restore_minimized(pid: u32, title: &str) -> bool {
    let t = title.to_lowercase();
    let Some((_, w)) = super::ax::minimized_windows(pid)
        .into_iter()
        .find(|(name, _)| t.is_empty() || name.to_lowercase().contains(&t))
    else {
        return false;
    };
    let ok = super::ax::set_minimized(w.ptr(), false);
    if ok {
        super::ax::perform(w.ptr(), "AXRaise");
        super::ax::activate_pid(pid);
    }
    ok
}

/// [`restore_minimized`] for the first running app whose name contains `app` (any app when empty is not allowed:
/// an empty name restores nothing).
pub fn restore_minimized_named(app: &str, title: &str) -> bool {
    !app.is_empty()
        && super::ax::pids_named(app)
            .into_iter()
            .any(|pid| restore_minimized(pid, title))
}

pub fn bring_to_front(handle: isize) -> bool {
    match window_info(handle) {
        Some(info) => {
            let raised = super::ax::raise_window(&info);
            super::ax::activate_pid(info.pid) || raised
        }
        None => false,
    }
}
