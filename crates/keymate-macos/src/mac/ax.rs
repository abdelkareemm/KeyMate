//! Accessibility (AXUIElement) helpers: window frames, raise, focus, actions. All calls need the Accessibility
//! permission; without it they fail with an error instead of hanging. Each element gets a short messaging timeout so
//! a hung app cannot stall the router.

use objc2_app_kit::{NSApplicationActivationOptions, NSRunningApplication, NSWorkspace};

use super::desktop::{RectI, WindowInfo};
use super::ffi::{self, CFTypeRef, Cf};

const TIMEOUT_S: f32 = 0.25;

fn app(pid: u32) -> Option<Cf> {
    // SAFETY: returns an owned AXUIElement (or null).
    let el = Cf::new(unsafe { ffi::AXUIElementCreateApplication(pid as i32) })?;
    // SAFETY: el is a valid element.
    unsafe { ffi::AXUIElementSetMessagingTimeout(el.ptr(), TIMEOUT_S) };
    Some(el)
}

/// Owned copy of an attribute value.
pub(crate) fn attr(el: CFTypeRef, name: &str) -> Option<Cf> {
    let key = ffi::cfstr(name);
    let mut out: CFTypeRef = std::ptr::null();
    // SAFETY: el is a valid element; out receives an owned value on success.
    let err = unsafe { ffi::AXUIElementCopyAttributeValue(el, key.ptr(), &mut out) };
    if err != ffi::kAXErrorSuccess {
        return None;
    }
    Cf::new(out)
}

fn point_of(v: CFTypeRef) -> Option<ffi::CGPoint> {
    let mut p = ffi::CGPoint::default();
    // SAFETY: v is an AXValue; the out buffer matches the requested type.
    (unsafe {
        ffi::AXValueGetValue(
            v,
            ffi::kAXValueCGPointType,
            (&mut p as *mut ffi::CGPoint).cast(),
        )
    } != 0)
        .then_some(p)
}

fn size_of_value(v: CFTypeRef) -> Option<ffi::CGSize> {
    let mut s = ffi::CGSize::default();
    // SAFETY: as above.
    (unsafe {
        ffi::AXValueGetValue(
            v,
            ffi::kAXValueCGSizeType,
            (&mut s as *mut ffi::CGSize).cast(),
        )
    } != 0)
        .then_some(s)
}

/// The app's AX windows (owned).
fn windows_of(pid: u32) -> Vec<Cf> {
    let Some(a) = app(pid) else {
        return Vec::new();
    };
    let Some(list) = attr(a.ptr(), "AXWindows") else {
        return Vec::new();
    };
    ffi::array_items(list.ptr())
        .into_iter()
        .filter_map(|w| {
            // SAFETY: retain a borrowed element so it outlives `list`.
            Cf::new(unsafe { ffi::CFRetain(w) })
        })
        .collect()
}

fn frame_of(w: CFTypeRef) -> Option<RectI> {
    let p = point_of(attr(w, "AXPosition")?.ptr())?;
    let s = size_of_value(attr(w, "AXSize")?.ptr())?;
    Some(RectI {
        left: p.x.round() as i32,
        top: p.y.round() as i32,
        right: (p.x + s.width).round() as i32,
        bottom: (p.y + s.height).round() as i32,
    })
}

/// AX element of a CGWindow: the app window whose frame (and title, if known) matches best.
pub(crate) fn ax_window_of(info: &WindowInfo) -> Option<Cf> {
    ax_window(info)
}

fn ax_window(info: &WindowInfo) -> Option<Cf> {
    let mut best: Option<(i64, Cf)> = None;
    for w in windows_of(info.pid) {
        let Some(f) = frame_of(w.ptr()) else { continue };
        let mut score = (f.left - info.bounds.left).abs() as i64
            + (f.top - info.bounds.top).abs() as i64
            + (f.width() - info.bounds.width()).abs() as i64
            + (f.height() - info.bounds.height()).abs() as i64;
        if let Some(t) = attr(w.ptr(), "AXTitle").and_then(|t| ffi::string_of(t.ptr())) {
            if !t.is_empty() && t == info.title {
                score -= 1000;
            }
        }
        if best.as_ref().map(|(s, _)| score < *s).unwrap_or(true) {
            best = Some((score, w));
        }
    }
    best.map(|(_, w)| w)
}

// libdispatch (libSystem). Accessibility calls into KeyMate's own process run synchronously on the calling thread,
// so pressing one of our own AppKit controls (for example the window's minimise button) from the router thread
// would run AppKit off the main thread, which macOS traps ("Must only be used from the main thread").
#[repr(C)]
struct DispatchQueue {
    _private: [u8; 0],
}
extern "C" {
    static _dispatch_main_q: DispatchQueue;
    fn dispatch_async_f(
        queue: *const DispatchQueue,
        ctx: *mut std::ffi::c_void,
        work: extern "C" fn(*mut std::ffi::c_void),
    );
    fn pthread_main_np() -> i32;
}

type MainJob = Box<dyn FnOnce() + Send>;

extern "C" fn run_main_job(ctx: *mut std::ffi::c_void) {
    // SAFETY: ctx is the Box leaked by `defer_to_main`; reclaimed exactly once here.
    let job = unsafe { Box::from_raw(ctx as *mut MainJob) };
    job();
}

/// True when `el` belongs to this process and we are not on the main thread, so the call must move there.
fn own_off_main(el: CFTypeRef) -> bool {
    // SAFETY: plain libSystem query.
    pid_of(el) == std::process::id() && unsafe { pthread_main_np() } == 0
}

/// Retains `el` (and `value`) and runs `f` with them on the main thread. Reports success optimistically.
fn defer_to_main(
    el: CFTypeRef,
    value: Option<CFTypeRef>,
    f: impl FnOnce(CFTypeRef, CFTypeRef) + Send + 'static,
) -> bool {
    // SAFETY: el (and value) are valid CF objects; the retains are released by Cf's Drop.
    let Some(el) = Cf::new(unsafe { ffi::CFRetain(el) }) else {
        return false;
    };
    let value = value.and_then(|v| Cf::new(unsafe { ffi::CFRetain(v) }));
    let job: MainJob = Box::new(move || {
        f(
            el.ptr(),
            value.as_ref().map_or(std::ptr::null(), |v| v.ptr()),
        )
    });
    let ctx = Box::into_raw(Box::new(job)) as *mut std::ffi::c_void;
    // SAFETY: the main queue is static; run_main_job reclaims ctx.
    unsafe { dispatch_async_f(std::ptr::addr_of!(_dispatch_main_q), ctx, run_main_job) };
    true
}

fn set_value(el: CFTypeRef, name: &str, value: CFTypeRef) -> bool {
    if own_off_main(el) {
        let name = name.to_string();
        return defer_to_main(el, Some(value), move |e, v| {
            set_value(e, &name, v);
        });
    }
    let key = ffi::cfstr(name);
    // SAFETY: el and value are valid CF objects for the call.
    unsafe { ffi::AXUIElementSetAttributeValue(el, key.ptr(), value) == ffi::kAXErrorSuccess }
}

pub(crate) fn set_window_frame(info: &WindowInfo, r: RectI) -> super::Result<()> {
    if !super::permissions::accessibility() {
        return Err(super::Error::Permission("Accessibility"));
    }
    let w = ax_window(info).ok_or(super::Error::Missing("Accessibility window"))?;
    let p = ffi::CGPoint {
        x: r.left as f64,
        y: r.top as f64,
    };
    let s = ffi::CGSize {
        width: r.width() as f64,
        height: r.height() as f64,
    };
    // SAFETY: value buffers match the declared AXValue types; results are owned.
    let pv = Cf::new(unsafe {
        ffi::AXValueCreate(ffi::kAXValueCGPointType, (&p as *const ffi::CGPoint).cast())
    });
    // SAFETY: as above.
    let sv = Cf::new(unsafe {
        ffi::AXValueCreate(ffi::kAXValueCGSizeType, (&s as *const ffi::CGSize).cast())
    });
    let (Some(pv), Some(sv)) = (pv, sv) else {
        return Err(super::Error::Os("AXValueCreate", 0));
    };
    // Size, position, size again: macOS clamps size against the old position.
    let a = set_value(w.ptr(), "AXSize", sv.ptr());
    let b = set_value(w.ptr(), "AXPosition", pv.ptr());
    let c = set_value(w.ptr(), "AXSize", sv.ptr());
    if a || b || c {
        Ok(())
    } else {
        Err(super::Error::Os("AXUIElementSetAttributeValue", -1))
    }
}

pub(crate) fn raise_window(info: &WindowInfo) -> bool {
    let Some(w) = ax_window(info) else {
        return false;
    };
    perform(w.ptr(), "AXRaise")
}

pub(crate) fn perform(el: CFTypeRef, action: &str) -> bool {
    if own_off_main(el) {
        let action = action.to_string();
        return defer_to_main(el, None, move |e, _| {
            perform(e, &action);
        });
    }
    let a = ffi::cfstr(action);
    // SAFETY: el is valid; a short timeout keeps a busy or hung app from stalling the router.
    unsafe { ffi::AXUIElementSetMessagingTimeout(el, TIMEOUT_S) };
    // SAFETY: el valid for the call.
    unsafe { ffi::AXUIElementPerformAction(el, a.ptr()) == ffi::kAXErrorSuccess }
}

/// Activates an app (brings its key window forward). Since macOS 14 a request from an app that is not frontmost
/// may be declined by cooperative activation, so the app is also asked through Accessibility (AXFrontmost), which
/// the target app performs itself.
pub(crate) fn activate_pid(pid: u32) -> bool {
    let Some(running) = NSRunningApplication::runningApplicationWithProcessIdentifier(pid as i32)
    else {
        return false;
    };
    #[allow(deprecated)]
    let asked = running.activateWithOptions(
        NSApplicationActivationOptions::ActivateIgnoringOtherApps
            | NSApplicationActivationOptions::ActivateAllWindows,
    );
    let ax = app(pid).is_some_and(|a| {
        // SAFETY: kCFBooleanTrue is a static CF boolean.
        set_value(a.ptr(), "AXFrontmost", unsafe { ffi::kCFBooleanTrue }
            as CFTypeRef)
    });
    asked || ax
}

/// Moves a window (an AXWindow element) so its top-left corner is at (x, y) in global points.
pub(crate) fn set_window_position(w: CFTypeRef, x: f64, y: f64) -> bool {
    let p = ffi::CGPoint { x, y };
    // SAFETY: the buffer matches kAXValueCGPointType; the result is owned.
    let Some(v) = Cf::new(unsafe {
        ffi::AXValueCreate(ffi::kAXValueCGPointType, (&p as *const ffi::CGPoint).cast())
    }) else {
        return false;
    };
    set_value(w, "AXPosition", v.ptr())
}

/// Minimizes (true) or restores (false) an app window to/from the Dock.
pub(crate) fn set_minimized(w: CFTypeRef, minimized: bool) -> bool {
    // SAFETY: static CF booleans.
    let v = unsafe {
        if minimized {
            ffi::kCFBooleanTrue
        } else {
            ffi::kCFBooleanFalse
        }
    };
    set_value(w, "AXMinimized", v as CFTypeRef)
}

/// The app's minimized windows with their titles (owned elements).
pub(crate) fn minimized_windows(pid: u32) -> Vec<(String, Cf)> {
    windows_of(pid)
        .into_iter()
        .filter(|w| {
            attr(w.ptr(), "AXMinimized")
                .is_some_and(|v| std::ptr::eq(v.ptr(), unsafe { ffi::kCFBooleanTrue } as CFTypeRef))
        })
        .map(|w| {
            let t = attr(w.ptr(), "AXTitle")
                .and_then(|t| ffi::string_of(t.ptr()))
                .unwrap_or_default();
            (t, w)
        })
        .collect()
}

/// Pids of running apps whose name contains `name` (case-insensitive).
pub(crate) fn pids_named(name: &str) -> Vec<u32> {
    let q = name.to_lowercase();
    NSWorkspace::sharedWorkspace()
        .runningApplications()
        .iter()
        .filter(|a| {
            a.localizedName()
                .is_some_and(|n| n.to_string().to_lowercase().contains(&q))
        })
        .map(|a| a.processIdentifier().max(0) as u32)
        .filter(|p| *p != 0)
        .collect()
}

/// Pid of the frontmost (active) app.
pub(crate) fn frontmost_pid() -> u32 {
    NSWorkspace::sharedWorkspace()
        .frontmostApplication()
        .map(|a| a.processIdentifier().max(0) as u32)
        .unwrap_or(0)
}

/// Accessibility element under a screen point (owned), using the system-wide element.
pub(crate) fn element_at(x: f64, y: f64) -> Option<Cf> {
    // SAFETY: returns an owned element.
    let sys = Cf::new(unsafe { ffi::AXUIElementCreateSystemWide() })?;
    // SAFETY: sys is valid.
    unsafe { ffi::AXUIElementSetMessagingTimeout(sys.ptr(), TIMEOUT_S) };
    let mut out: ffi::AXUIElementRef = std::ptr::null();
    // SAFETY: out receives an owned element on success.
    let err =
        unsafe { ffi::AXUIElementCopyElementAtPosition(sys.ptr(), x as f32, y as f32, &mut out) };
    if err != ffi::kAXErrorSuccess {
        return None;
    }
    Cf::new(out)
}

/// Pid of an AX element.
pub(crate) fn pid_of(el: CFTypeRef) -> u32 {
    let mut pid = 0i32;
    // SAFETY: el valid, pid out-pointer valid.
    unsafe { ffi::AXUIElementGetPid(el, &mut pid) };
    pid.max(0) as u32
}

/// Role string of an element.
pub(crate) fn role(el: CFTypeRef) -> String {
    attr(el, "AXRole")
        .and_then(|v| ffi::string_of(v.ptr()))
        .unwrap_or_default()
}

/// Inserts text at the element's selection through AXSelectedText (works for most native text fields without
/// focus changes).
pub(crate) fn insert_text(el: CFTypeRef, text: &str) -> bool {
    if role(el) == "AXSecureTextField" {
        return false;
    }
    let s = ffi::cfstr(text);
    set_value(el, "AXSelectedText", s.ptr())
}

pub(crate) fn set_range_value(el: CFTypeRef, value: f64) -> bool {
    if !value.is_finite() || !matches!(role(el).as_str(), "AXSlider" | "AXScrollBar") {
        return false;
    }
    let number = Cf::new(unsafe {
        ffi::CFNumberCreate(ffi::kCFAllocatorDefault, 6, (&value as *const f64).cast())
    });
    number.is_some_and(|n| set_value(el, "AXValue", n.ptr()))
}
pub(crate) fn set_text_value(el: CFTypeRef, text: &str) -> bool {
    if !matches!(role(el).as_str(), "AXTextField" | "AXTextArea") {
        return false;
    }
    let value = ffi::cfstr(text);
    set_value(el, "AXValue", value.ptr())
}
