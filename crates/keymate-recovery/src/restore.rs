//! Native session repairs: system cursor scheme, stuck modifiers/buttons, stray hook host, stale files.

use crate::paths;
use crate::procs::{self, Proc};
use crate::report::RecoveryReport;
use std::ffi::c_void;
use std::fs;
use std::io::Write;
use std::path::Path;
use std::time::Duration;
use windows_sys::Win32::Graphics::Gdi::{DeleteObject, GetBitmapBits, GetObjectW, BITMAP};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT,
    KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MIDDLEUP,
    MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_XUP, MOUSEINPUT,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetIconInfo, GetSystemMetrics, LoadCursorW, SystemParametersInfoW, ICONINFO, IDC_ARROW,
    SM_SWAPBUTTON, SPI_SETCURSORS,
};

/// `dwExtraInfo` marker the KeyMate hook passes through untouched (contract value).
pub const KM_MARK: usize = 0x4B4D_5445;

// ---- cursors -------------------------------------------------------------------------------

/// `"hidden"` when the system arrow is KeyMate's fully transparent monochrome cursor (AND mask all 1s,
/// XOR mask all 0s), `"normal"` otherwise, `"unknown"` if it cannot be read.
pub fn arrow_cursor_state() -> &'static str {
    // SAFETY: shared system cursor; a null instance selects the predefined cursor set.
    let cursor = unsafe { LoadCursorW(std::ptr::null_mut(), IDC_ARROW) };
    if cursor.is_null() {
        return "unknown";
    }
    // SAFETY: ICONINFO is plain data.
    let mut info: ICONINFO = unsafe { std::mem::zeroed() };
    // SAFETY: valid cursor handle and out pointer. GetIconInfo creates two bitmaps we must delete.
    if unsafe { GetIconInfo(cursor, &mut info) } == 0 {
        return "unknown";
    }
    let state = classify(&info);
    // SAFETY: bitmaps were created for us by GetIconInfo; each is deleted once.
    unsafe {
        if !info.hbmMask.is_null() {
            DeleteObject(info.hbmMask);
        }
        if !info.hbmColor.is_null() {
            DeleteObject(info.hbmColor);
        }
    }
    state
}

fn classify(info: &ICONINFO) -> &'static str {
    if !info.hbmColor.is_null() {
        return "normal"; // colour cursors are never KeyMate's blank cursor
    }
    if info.hbmMask.is_null() {
        return "unknown";
    }
    // SAFETY: BITMAP is plain data.
    let mut bmp: BITMAP = unsafe { std::mem::zeroed() };
    // SAFETY: out buffer is exactly sizeof(BITMAP).
    let got = unsafe {
        GetObjectW(
            info.hbmMask,
            std::mem::size_of::<BITMAP>() as i32,
            &mut bmp as *mut BITMAP as *mut c_void,
        )
    };
    if got == 0 || bmp.bmWidthBytes <= 0 || bmp.bmHeight <= 0 {
        return "unknown";
    }
    let len = (bmp.bmWidthBytes as usize).saturating_mul(bmp.bmHeight as usize);
    if len == 0 || len > 4 * 1024 * 1024 {
        return "unknown";
    }
    let mut bits = vec![0u8; len];
    // SAFETY: `bits` has exactly `len` bytes.
    let copied =
        unsafe { GetBitmapBits(info.hbmMask, len as i32, bits.as_mut_ptr() as *mut c_void) };
    if copied as usize != len {
        return "unknown";
    }
    classify_mask(&bits)
}

/// Monochrome cursor mask: AND plane on top, XOR plane below.
pub fn classify_mask(bits: &[u8]) -> &'static str {
    let half = bits.len() / 2;
    if bits[..half].iter().all(|&b| b == 0xFF) && bits[half..].iter().all(|&b| b == 0) {
        "hidden"
    } else {
        "normal"
    }
}

/// Reloads the user's cursor scheme from the registry (`SPI_SETCURSORS`). Always safe.
pub fn restore_cursors() -> bool {
    // SAFETY: SPI_SETCURSORS takes no buffer.
    unsafe { SystemParametersInfoW(SPI_SETCURSORS, 0, std::ptr::null_mut(), 0) != 0 }
}

pub fn read_marker_pid(path: &Path) -> Option<u32> {
    fs::read_to_string(path)
        .ok()
        .and_then(|s| s.trim().parse().ok())
}

/// True when `pid` is a live KeyMate app process (Rust `KeyMate.exe` or legacy `KeyMate.App.exe`).
pub fn is_keymate_app_alive(pid: u32) -> bool {
    let Some(p) = Proc::open(pid) else {
        return false;
    };
    if p.has_exited() {
        return false;
    }
    p.image_path()
        .and_then(|path| path.file_name().map(|n| n.to_string_lossy().to_string()))
        .is_some_and(|n| {
            n.eq_ignore_ascii_case(paths::APP_EXE) || n.eq_ignore_ascii_case(paths::LEGACY_APP_EXE)
        })
}

pub fn restore_cursors_into(r: &mut RecoveryReport, respect_live_owner: bool) {
    let marker = paths::cursor_marker();
    r.cursor_marker_existed = marker.exists();
    if r.cursor_marker_existed {
        r.cursor_marker_pid = read_marker_pid(&marker);
    }
    r.cursor_state_before = arrow_cursor_state().to_string();
    if respect_live_owner {
        if let Some(live) = r.cursor_marker_pid {
            if live != procs::current_pid() && is_keymate_app_alive(live) {
                r.notes.push(format!(
                    "Cursor marker belongs to live KeyMate process {live}; cursors left as that instance set them."
                ));
                r.cursor_state_after = r.cursor_state_before.clone();
                return;
            }
        }
    }
    r.cursor_restore_called = true;
    r.cursor_restore_succeeded = restore_cursors();
    r.cursor_state_after = arrow_cursor_state().to_string();
    if r.cursor_marker_existed && fs::remove_file(&marker).is_ok() {
        r.cleared_files.push(marker.display().to_string());
    }
}

// ---- stuck keys / buttons -----------------------------------------------------------------------

struct Modifier {
    vk: u16,
    name: &'static str,
    extended: bool,
}
const MODIFIERS: [Modifier; 8] = [
    Modifier {
        vk: 0xA0,
        name: "LShift",
        extended: false,
    },
    Modifier {
        vk: 0xA1,
        name: "RShift",
        extended: false,
    },
    Modifier {
        vk: 0xA2,
        name: "LCtrl",
        extended: false,
    },
    Modifier {
        vk: 0xA3,
        name: "RCtrl",
        extended: true,
    },
    Modifier {
        vk: 0xA4,
        name: "LAlt",
        extended: false,
    },
    Modifier {
        vk: 0xA5,
        name: "RAlt",
        extended: true,
    },
    Modifier {
        vk: 0x5B,
        name: "LWin",
        extended: true,
    },
    Modifier {
        vk: 0x5C,
        name: "RWin",
        extended: true,
    },
];
struct Button {
    vk: i32,
    name: &'static str,
    up: u32,
    data: u32,
}
const BUTTONS: [Button; 5] = [
    Button {
        vk: 0x01,
        name: "LeftButton",
        up: MOUSEEVENTF_LEFTUP,
        data: 0,
    },
    Button {
        vk: 0x02,
        name: "RightButton",
        up: MOUSEEVENTF_RIGHTUP,
        data: 0,
    },
    Button {
        vk: 0x04,
        name: "MiddleButton",
        up: MOUSEEVENTF_MIDDLEUP,
        data: 0,
    },
    Button {
        vk: 0x05,
        name: "XButton1",
        up: MOUSEEVENTF_XUP,
        data: 1,
    },
    Button {
        vk: 0x06,
        name: "XButton2",
        up: MOUSEEVENTF_XUP,
        data: 2,
    },
];

fn is_down(vk: i32) -> bool {
    // SAFETY: no preconditions.
    (unsafe { GetAsyncKeyState(vk) } as u16 & 0x8000) != 0
}

/// Names of modifiers and mouse buttons Windows currently reports as down.
pub fn down_inputs() -> Vec<String> {
    let mut v: Vec<String> = MODIFIERS
        .iter()
        .filter(|m| is_down(m.vk as i32))
        .map(|m| m.name.to_string())
        .collect();
    v.extend(
        BUTTONS
            .iter()
            .filter(|b| is_down(b.vk))
            .map(|b| b.name.to_string()),
    );
    v
}

pub fn key_input(vk: u16, flags: u32) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: 0,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: KM_MARK,
            },
        },
    }
}

pub fn mouse_input(flags: u32, data: u32) -> INPUT {
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx: 0,
                dy: 0,
                mouseData: data,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: KM_MARK,
            },
        },
    }
}

/// Pure planning step (unit-testable): which release events to inject for the given down-state.
pub fn plan_release(down: &dyn Fn(i32) -> bool, swapped: bool) -> (Vec<INPUT>, Vec<String>) {
    let mut inputs = Vec::new();
    let mut names = Vec::new();
    let mut menu_sensitive = false;
    for m in &MODIFIERS {
        if !down(m.vk as i32) {
            continue;
        }
        if matches!(m.vk, 0xA4 | 0xA5 | 0x5B | 0x5C) {
            menu_sensitive = true;
        }
        let flags = KEYEVENTF_KEYUP | if m.extended { KEYEVENTF_EXTENDEDKEY } else { 0 };
        inputs.push(key_input(m.vk, flags));
        names.push(m.name.to_string());
    }
    if menu_sensitive {
        // An unassigned key between Win/Alt down and up stops Start menu / menu-bar activation.
        inputs.insert(0, key_input(0xE8, 0));
        inputs.insert(1, key_input(0xE8, KEYEVENTF_KEYUP));
    }
    for b in &BUTTONS {
        if !down(b.vk) {
            continue;
        }
        // SM_SWAPBUTTON: async state is physical, SendInput is logical.
        let up = match (swapped, b.vk) {
            (true, 0x01) => MOUSEEVENTF_RIGHTUP,
            (true, 0x02) => MOUSEEVENTF_LEFTUP,
            _ => b.up,
        };
        inputs.push(mouse_input(up, b.data));
        names.push(b.name.to_string());
    }
    (inputs, names)
}

/// Injects a key-up / button-up for every modifier or mouse button Windows reports down.
/// Injected input carries the KeyMate marker so a running KeyMate hook passes it straight through.
pub fn release_stuck_input(r: &mut RecoveryReport) {
    // SAFETY: no preconditions.
    let swapped = unsafe { GetSystemMetrics(SM_SWAPBUTTON) } != 0;
    let (inputs, names) = plan_release(&is_down, swapped);
    r.released_inputs.extend(names);
    if inputs.is_empty() {
        return;
    }
    // SAFETY: `inputs` is a contiguous slice of correctly sized INPUT structures.
    let sent = unsafe {
        SendInput(
            inputs.len() as u32,
            inputs.as_ptr(),
            std::mem::size_of::<INPUT>() as i32,
        )
    };
    if sent as usize != inputs.len() {
        r.notes.push(format!(
            "SendInput delivered {sent}/{} release events (UIPI may block injection into elevated foreground windows).",
            inputs.len()
        ));
    }
}

// ---- processes / files ---------------------------------------------------------------------------

/// Any live KeyMate app in this session other than `exclude_pid`.
pub fn any_live_app(exclude_pid: u32) -> bool {
    [paths::APP_EXE, paths::LEGACY_APP_EXE]
        .iter()
        .flat_map(|n| procs::by_name_in_session(n))
        .any(|p| p.pid != exclude_pid && Proc::open(p.pid).is_some_and(|h| !h.has_exited()))
}

/// Kills KeyMate.Hook32Host.exe processes in this session. The host normally exits on its own when its
/// parent dies (which unloads the 32-bit hook DLL from every process); this covers a wedged host.
pub fn kill_hook32_hosts(r: &mut RecoveryReport) {
    for p in procs::by_name_in_session(paths::HOOK32_HOST_EXE) {
        match Proc::open(p.pid) {
            Some(h) if !h.has_exited() => {
                if h.terminate(1) {
                    h.wait(Duration::from_secs(3));
                    r.killed_hook32_hosts += 1;
                } else {
                    r.notes.push(format!(
                        "Could not stop KeyMate.Hook32Host {}: access denied.",
                        p.pid
                    ));
                }
            }
            Some(_) => {}
            None => r
                .notes
                .push(format!("Could not open KeyMate.Hook32Host {}.", p.pid)),
        }
    }
}

/// Deletes heartbeat files whose owning process is gone.
pub fn clear_stale_heartbeats(r: &mut RecoveryReport) {
    let Ok(dir) = fs::read_dir(paths::data_root()) else {
        return;
    };
    for entry in dir.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        let Some(id) = heartbeat_pid(&name) else {
            continue;
        };
        if id.is_some_and(is_keymate_app_alive) {
            continue;
        }
        if fs::remove_file(entry.path()).is_ok() {
            r.cleared_files.push(entry.path().display().to_string());
        }
    }
}

/// `Some(Some(pid))` for `heartbeat-<pid>.txt`, `Some(None)` for a malformed heartbeat name, `None` otherwise.
pub fn heartbeat_pid(name: &str) -> Option<Option<u32>> {
    let lower = name.to_ascii_lowercase();
    let rest = lower.strip_prefix("heartbeat-")?.strip_suffix(".txt")?;
    Some(rest.parse().ok())
}

pub fn heartbeat_files() -> Vec<String> {
    let Ok(dir) = fs::read_dir(paths::data_root()) else {
        return Vec::new();
    };
    let mut v: Vec<String> = dir
        .flatten()
        .map(|e| e.file_name().to_string_lossy().to_string())
        .filter(|n| heartbeat_pid(n).is_some())
        .collect();
    v.sort();
    v
}

/// Appends one line to `%LOCALAPPDATA%\KeyMate\logs\recovery.log` (rotated at 256 KiB). Best effort.
pub fn log(r: &RecoveryReport) {
    append_log(&r.log_line());
}

pub fn append_log(line: &str) {
    let dir = paths::logs_dir();
    if fs::create_dir_all(&dir).is_err() {
        return;
    }
    let log = paths::recovery_log();
    if fs::metadata(&log)
        .map(|m| m.len() > 256 * 1024)
        .unwrap_or(false)
    {
        let _ = fs::rename(&log, log.with_extension("log.old"));
    }
    if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(&log) {
        let _ = writeln!(f, "{line}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn input_struct_is_40_bytes_on_x64() {
        #[cfg(target_pointer_width = "64")]
        assert_eq!(std::mem::size_of::<INPUT>(), 40);
        #[cfg(target_pointer_width = "32")]
        assert_eq!(std::mem::size_of::<INPUT>(), 28);
    }

    #[test]
    fn mask_classification() {
        let mut hidden = vec![0xFFu8; 128];
        hidden.extend(vec![0u8; 128]);
        assert_eq!(classify_mask(&hidden), "hidden");
        let mut normal = hidden.clone();
        normal[3] = 0x7F;
        assert_eq!(classify_mask(&normal), "normal");
        let mut xor = hidden.clone();
        xor[200] = 1;
        assert_eq!(classify_mask(&xor), "normal");
    }

    #[test]
    fn arrow_cursor_is_readable() {
        assert!(matches!(arrow_cursor_state(), "normal" | "hidden"));
    }

    #[test]
    fn plan_nothing_down() {
        let (i, n) = plan_release(&|_| false, false);
        assert!(i.is_empty() && n.is_empty());
    }

    #[test]
    fn plan_shift_and_alt_adds_menu_guard() {
        let (i, n) = plan_release(&|vk| vk == 0xA1 || vk == 0xA4, false);
        assert_eq!(n, vec!["RShift", "LAlt"]);
        assert_eq!(i.len(), 4);
        // SAFETY (test): reading the union variant we just wrote.
        unsafe {
            assert_eq!(i[0].Anonymous.ki.wVk, 0xE8);
            assert_eq!(i[1].Anonymous.ki.dwFlags, KEYEVENTF_KEYUP);
            assert_eq!(i[2].Anonymous.ki.wVk, 0xA1);
            assert_eq!(i[2].Anonymous.ki.dwExtraInfo, KM_MARK);
            assert_eq!(i[3].Anonymous.ki.dwFlags, KEYEVENTF_KEYUP);
        }
    }

    #[test]
    fn plan_extended_and_buttons_with_swap() {
        let (i, n) = plan_release(&|vk| vk == 0xA3 || vk == 0x01 || vk == 0x06, true);
        assert_eq!(n, vec!["RCtrl", "LeftButton", "XButton2"]);
        // SAFETY (test): reading union variants we just wrote.
        unsafe {
            assert_eq!(
                i[0].Anonymous.ki.dwFlags,
                KEYEVENTF_KEYUP | KEYEVENTF_EXTENDEDKEY
            );
            assert_eq!(i[1].r#type, INPUT_MOUSE);
            assert_eq!(i[1].Anonymous.mi.dwFlags, MOUSEEVENTF_RIGHTUP);
            assert_eq!(i[2].Anonymous.mi.dwFlags, MOUSEEVENTF_XUP);
            assert_eq!(i[2].Anonymous.mi.mouseData, 2);
            assert_eq!(i[2].Anonymous.mi.dwExtraInfo, KM_MARK);
        }
    }

    #[test]
    fn heartbeat_names() {
        assert_eq!(heartbeat_pid("heartbeat-12.txt"), Some(Some(12)));
        assert_eq!(heartbeat_pid("HEARTBEAT-12.TXT"), Some(Some(12)));
        assert_eq!(heartbeat_pid("heartbeat-x.txt"), Some(None));
        assert_eq!(heartbeat_pid("config.json"), None);
    }

    #[test]
    fn self_is_not_a_keymate_app() {
        assert!(!is_keymate_app_alive(procs::current_pid()));
        assert!(!is_keymate_app_alive(0));
    }
}
