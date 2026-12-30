//! Thin Win32 helpers used by the UI: single instance, theme detection, autostart, dialogs,
//! process metrics, monitors, top-level windows and the recovery watchdog.

use crate::config::RectD;
use crate::logic::Monitor;
use std::ffi::{OsStr, OsString};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};

use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, FILETIME, HANDLE, HWND, LPARAM, RECT, TRUE,
};
use windows_sys::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFOEXW,
};
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegDeleteValueW, RegGetValueW, RegOpenKeyExW, RegSetValueExW, HKEY,
    HKEY_CURRENT_USER, KEY_SET_VALUE, REG_SZ, RRF_RT_REG_DWORD, RRF_RT_REG_SZ,
};
use windows_sys::Win32::System::Threading::{
    CreateMutexW, GetCurrentProcess, GetProcessTimes, OpenProcess, QueryFullProcessImageNameW,
    PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, FindWindowW, GetWindowLongW, GetWindowRect, GetWindowTextLengthW, GetWindowTextW,
    GetWindowThreadProcessId, IsIconic, IsWindowVisible, MessageBoxW, SetForegroundWindow,
    SetWindowPos, ShowWindow, GWL_EXSTYLE, IDYES, MB_ICONWARNING, MB_YESNO, SWP_NOACTIVATE,
    SWP_NOZORDER, SW_RESTORE, SW_SHOW, WS_EX_TOOLWINDOW,
};

pub const WINDOW_TITLE: &str = "KeyMate";
/// Tray / menu-bar emergency item.
pub const EMERGENCY_MENU_LABEL: &str = "Emergency restore (Ctrl+Alt+F11)";
/// Reason logged when the tray emergency item is picked.
pub const EMERGENCY_TRAY_REASON: &str =
    "Emergency restore from the notification area. Normal Windows input is restored.";

pub fn wide(s: impl AsRef<OsStr>) -> Vec<u16> {
    s.as_ref().encode_wide().chain(Some(0)).collect()
}

fn from_wide(buf: &[u16]) -> String {
    let n = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    OsString::from_wide(&buf[..n])
        .to_string_lossy()
        .into_owned()
}

/// Process-wide mutex; `None` means another KeyMate already runs (and was brought forward).
pub struct SingleInstance(HANDLE);

impl SingleInstance {
    pub fn acquire() -> Option<SingleInstance> {
        let name = wide("Local\\KeyMate.Rust.SingleInstance");
        // SAFETY: valid NUL-terminated name; null security attributes.
        let h = unsafe { CreateMutexW(std::ptr::null(), TRUE, name.as_ptr()) };
        // SAFETY: reads the calling thread's last-error value.
        let already = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
        if h.is_null() || already {
            if !h.is_null() {
                // SAFETY: closing our own handle.
                unsafe { CloseHandle(h) };
            }
            activate_existing();
            return None;
        }
        Some(SingleInstance(h))
    }
}

impl Drop for SingleInstance {
    fn drop(&mut self) {
        // SAFETY: handle owned by this value.
        unsafe { CloseHandle(self.0) };
    }
}

fn activate_existing() {
    let title = wide(WINDOW_TITLE);
    // SAFETY: valid strings; the window may belong to another process, which these calls allow.
    unsafe {
        let hwnd = FindWindowW(std::ptr::null(), title.as_ptr());
        if !hwnd.is_null() {
            ShowWindow(
                hwnd,
                if IsIconic(hwnd) != 0 {
                    SW_RESTORE
                } else {
                    SW_SHOW
                },
            );
            SetForegroundWindow(hwnd);
        }
    }
}

fn reg_dword(subkey: &str, value: &str) -> Option<u32> {
    let (k, v) = (wide(subkey), wide(value));
    let mut data = 0u32;
    let mut size = 4u32;
    // SAFETY: output buffer is a u32 with matching size.
    let r = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            k.as_ptr(),
            v.as_ptr(),
            RRF_RT_REG_DWORD,
            std::ptr::null_mut(),
            &mut data as *mut u32 as *mut _,
            &mut size,
        )
    };
    (r == 0).then_some(data)
}

fn reg_string(subkey: &str, value: &str) -> Option<String> {
    let (k, v) = (wide(subkey), wide(value));
    let mut buf = vec![0u16; 2048];
    let mut size = (buf.len() * 2) as u32;
    // SAFETY: buffer size in bytes matches the allocation.
    let r = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            k.as_ptr(),
            v.as_ptr(),
            RRF_RT_REG_SZ,
            std::ptr::null_mut(),
            buf.as_mut_ptr() as *mut _,
            &mut size,
        )
    };
    (r == 0).then(|| from_wide(&buf))
}

/// Windows app theme (`AppsUseLightTheme == 0`).
pub fn system_prefers_dark() -> bool {
    reg_dword(
        "Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize",
        "AppsUseLightTheme",
    ) == Some(0)
}

const RUN_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";

pub fn autostart_command() -> String {
    let exe = std::env::current_exe().unwrap_or_default();
    format!("\"{}\" --safe", exe.display())
}

pub fn autostart_enabled() -> bool {
    reg_string(RUN_KEY, "KeyMate").is_some_and(|v| v.to_ascii_lowercase().contains("keymate"))
}

pub fn set_autostart(on: bool) -> Result<(), String> {
    let key = wide(RUN_KEY);
    let name = wide("KeyMate");
    let mut hkey: HKEY = std::ptr::null_mut();
    // SAFETY: opens an existing HKCU key for writing; closed below.
    let r = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, key.as_ptr(), 0, KEY_SET_VALUE, &mut hkey) };
    if r != 0 {
        return Err(format!(
            "Could not open the Windows startup list (error {r})."
        ));
    }
    let r = if on {
        let data = wide(autostart_command());
        // SAFETY: REG_SZ data including the terminating NUL, size in bytes.
        unsafe {
            RegSetValueExW(
                hkey,
                name.as_ptr(),
                0,
                REG_SZ,
                data.as_ptr() as *const u8,
                (data.len() * 2) as u32,
            )
        }
    } else {
        // SAFETY: valid key and value name.
        let r = unsafe { RegDeleteValueW(hkey, name.as_ptr()) };
        if r == 2 {
            0
        } else {
            r
        }
    };
    // SAFETY: closing the key opened above.
    unsafe { RegCloseKey(hkey) };
    if r == 0 {
        Ok(())
    } else {
        Err(format!(
            "Could not update the Windows startup list (error {r})."
        ))
    }
}

pub fn confirm(title: &str, text: &str) -> bool {
    let (t, m) = (wide(title), wide(text));
    // SAFETY: modal message box with valid strings; no owner.
    unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            m.as_ptr(),
            t.as_ptr(),
            MB_YESNO | MB_ICONWARNING,
        ) == IDYES
    }
}

/// Native open/save dialog. `filter` pairs are (label, pattern).
pub fn file_dialog(
    save: bool,
    title: &str,
    filter: &[(&str, &str)],
    default_name: Option<&str>,
) -> Option<PathBuf> {
    let default_name = default_name.unwrap_or("");
    use windows_sys::Win32::UI::Controls::Dialogs::{
        GetOpenFileNameW, GetSaveFileNameW, OFN_EXPLORER, OFN_FILEMUSTEXIST, OFN_NOCHANGEDIR,
        OFN_OVERWRITEPROMPT, OFN_PATHMUSTEXIST, OPENFILENAMEW,
    };
    let mut filt: Vec<u16> = Vec::new();
    for (label, pat) in filter {
        filt.extend(OsStr::new(label).encode_wide());
        filt.push(0);
        filt.extend(OsStr::new(pat).encode_wide());
        filt.push(0);
    }
    filt.push(0);
    let mut buf = vec![0u16; 4096];
    for (i, c) in OsStr::new(default_name)
        .encode_wide()
        .take(4000)
        .enumerate()
    {
        buf[i] = c;
    }
    let t = wide(title);
    let ext = filter
        .first()
        .and_then(|f| f.1.rsplit('.').next())
        .map(wide)
        .unwrap_or_else(|| wide(""));
    // SAFETY: zeroed POD struct then filled with valid pointers that outlive the call.
    let mut ofn: OPENFILENAMEW = unsafe { std::mem::zeroed() };
    ofn.lStructSize = std::mem::size_of::<OPENFILENAMEW>() as u32;
    ofn.lpstrFilter = filt.as_ptr();
    ofn.lpstrFile = buf.as_mut_ptr();
    ofn.nMaxFile = buf.len() as u32;
    ofn.lpstrTitle = t.as_ptr();
    ofn.lpstrDefExt = ext.as_ptr();
    ofn.Flags = OFN_EXPLORER
        | OFN_NOCHANGEDIR
        | OFN_PATHMUSTEXIST
        | if save {
            OFN_OVERWRITEPROMPT
        } else {
            OFN_FILEMUSTEXIST
        };
    // SAFETY: `ofn` is fully initialised for the call.
    let ok = unsafe {
        if save {
            GetSaveFileNameW(&mut ofn)
        } else {
            GetOpenFileNameW(&mut ofn)
        }
    };
    (ok != 0).then(|| PathBuf::from(from_wide(&buf)))
}

fn filetime_ms(f: FILETIME) -> f64 {
    (((f.dwHighDateTime as u64) << 32) | f.dwLowDateTime as u64) as f64 / 10_000.0
}

/// (working set MB, private MB, total CPU ms).
pub fn process_metrics() -> (f64, f64, f64) {
    use windows_sys::Win32::System::ProcessStatus::{
        GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX,
    };
    // SAFETY: pseudo-handle of the current process; out-structs are sized correctly.
    unsafe {
        let p = GetCurrentProcess();
        let mut m: PROCESS_MEMORY_COUNTERS_EX = std::mem::zeroed();
        m.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
        GetProcessMemoryInfo(p, &mut m as *mut _ as *mut _, m.cb);
        let (mut c, mut e, mut k, mut u): (FILETIME, FILETIME, FILETIME, FILETIME) =
            std::mem::zeroed();
        GetProcessTimes(p, &mut c, &mut e, &mut k, &mut u);
        (
            m.WorkingSetSize as f64 / 1048576.0,
            m.PrivateUsage as f64 / 1048576.0,
            filetime_ms(k) + filetime_ms(u),
        )
    }
}

/// Process creation time as .NET ticks (UTC), the format the recovery watchdog expects.
pub fn process_start_ticks() -> i64 {
    // SAFETY: pseudo-handle of the current process.
    unsafe {
        let (mut c, mut e, mut k, mut u): (FILETIME, FILETIME, FILETIME, FILETIME) =
            std::mem::zeroed();
        GetProcessTimes(GetCurrentProcess(), &mut c, &mut e, &mut k, &mut u);
        let ft = ((c.dwHighDateTime as i64) << 32) | c.dwLowDateTime as i64;
        ft + 504_911_232_000_000_000
    }
}

pub fn monitors() -> Vec<Monitor> {
    unsafe extern "system" fn cb(h: HMONITOR, _: HDC, _: *mut RECT, data: LPARAM) -> i32 {
        // SAFETY: `data` is the &mut Vec passed below, alive for the enumeration.
        let out = unsafe { &mut *(data as *mut Vec<Monitor>) };
        // SAFETY: MONITORINFOEXW sized correctly.
        let mut mi: MONITORINFOEXW = unsafe { std::mem::zeroed() };
        mi.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
        // SAFETY: valid monitor handle from the enumeration.
        if unsafe { GetMonitorInfoW(h, &mut mi as *mut _ as *mut _) } != 0 {
            let r = mi.monitorInfo.rcMonitor;
            out.push(Monitor {
                id: from_wide(&mi.szDevice),
                bounds: RectD::new(
                    r.left as f64,
                    r.top as f64,
                    (r.right - r.left) as f64,
                    (r.bottom - r.top) as f64,
                ),
                primary: mi.monitorInfo.dwFlags & 1 != 0,
            });
        }
        1
    }
    let mut out: Vec<Monitor> = Vec::new();
    // SAFETY: callback only touches `out` through the LPARAM during this call.
    unsafe {
        EnumDisplayMonitors(
            std::ptr::null_mut(),
            std::ptr::null(),
            Some(cb),
            &mut out as *mut _ as LPARAM,
        )
    };
    out
}

#[derive(Clone, Debug)]
pub struct TopWindow {
    pub hwnd: isize,
    pub pid: u32,
    pub title: String,
    pub exe: String,
    pub bounds: RectD,
}

pub fn exe_of(pid: u32) -> String {
    // SAFETY: handle closed below; buffer length passed in/out.
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return String::new();
        }
        let mut buf = vec![0u16; 1024];
        let mut n = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(h, 0, buf.as_mut_ptr(), &mut n);
        CloseHandle(h);
        if ok == 0 {
            return String::new();
        }
        from_wide(&buf[..n as usize])
    }
}

/// Top-level window under a screen point, or 0.
pub fn top_window_at(x: f64, y: f64) -> isize {
    use windows_sys::Win32::Foundation::POINT;
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetAncestor, WindowFromPoint, GA_ROOT};
    // SAFETY: plain value calls; a null result is handled.
    unsafe {
        let h = WindowFromPoint(POINT {
            x: x.round() as i32,
            y: y.round() as i32,
        });
        if h.is_null() {
            return 0;
        }
        GetAncestor(h, GA_ROOT) as isize
    }
}

/// True while one of KeyMate's own windows is the foreground window.
pub fn self_is_foreground() -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::GetForegroundWindow;
    // SAFETY: no arguments.
    let h = unsafe { GetForegroundWindow() } as isize;
    h != 0 && window_pid(h) == std::process::id()
}

/// True while the handle names an existing window.
pub fn window_exists(hwnd: isize) -> bool {
    // SAFETY: IsWindow accepts any value.
    unsafe { windows_sys::Win32::UI::WindowsAndMessaging::IsWindow(hwnd as HWND) != 0 }
}

/// Process id owning a window (0 for a stale handle).
pub fn window_pid(hwnd: isize) -> u32 {
    let mut pid = 0u32;
    // SAFETY: GetWindowThreadProcessId tolerates stale handles.
    unsafe { GetWindowThreadProcessId(hwnd as HWND, &mut pid) };
    pid
}

/// Tints a window frame (`DWMWA_BORDER_COLOR`, Windows 11) or restores the default with `None`. Best effort.
pub fn set_border_color(hwnd: isize, rgb: Option<(u8, u8, u8)>) -> bool {
    use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
    let v: u32 = match rgb {
        Some((r, g, b)) => r as u32 | (g as u32) << 8 | (b as u32) << 16,
        None => 0xFFFF_FFFF,
    };
    // SAFETY: 4-byte COLORREF passed by pointer; DWM validates the handle.
    unsafe { DwmSetWindowAttribute(hwnd as HWND, 34, &v as *const u32 as *const _, 4) == 0 }
}

/// Visible, titled, non-tool top-level windows of other processes.
pub fn top_windows() -> Vec<TopWindow> {
    unsafe extern "system" fn cb(h: HWND, data: LPARAM) -> i32 {
        // SAFETY: `data` is the &mut Vec passed below.
        let out = unsafe { &mut *(data as *mut Vec<TopWindow>) };
        // SAFETY: plain queries on a window handle supplied by EnumWindows.
        unsafe {
            if IsWindowVisible(h) == 0
                || (GetWindowLongW(h, GWL_EXSTYLE) as u32) & WS_EX_TOOLWINDOW != 0
            {
                return 1;
            }
            let len = GetWindowTextLengthW(h);
            if len <= 0 {
                return 1;
            }
            let mut buf = vec![0u16; len as usize + 1];
            GetWindowTextW(h, buf.as_mut_ptr(), buf.len() as i32);
            let mut pid = 0u32;
            GetWindowThreadProcessId(h, &mut pid);
            if pid == std::process::id() {
                return 1;
            }
            let mut r: RECT = std::mem::zeroed();
            GetWindowRect(h, &mut r);
            if r.right - r.left < 50 || r.bottom - r.top < 30 {
                return 1;
            }
            out.push(TopWindow {
                hwnd: h as isize,
                pid,
                title: from_wide(&buf),
                exe: String::new(),
                bounds: RectD::new(
                    r.left as f64,
                    r.top as f64,
                    (r.right - r.left) as f64,
                    (r.bottom - r.top) as f64,
                ),
            });
        }
        1
    }
    let mut out: Vec<TopWindow> = Vec::new();
    // SAFETY: callback writes only into `out` during the call.
    unsafe { EnumWindows(Some(cb), &mut out as *mut _ as LPARAM) };
    for w in &mut out {
        w.exe = exe_of(w.pid);
    }
    out.retain(|w| {
        !w.exe.is_empty() && !w.exe.to_ascii_lowercase().ends_with("\\textinputhost.exe")
    });
    out
}

pub fn move_window(hwnd: isize, r: RectD) -> bool {
    // SAFETY: SetWindowPos tolerates stale handles (returns 0).
    unsafe {
        SetWindowPos(
            hwnd as HWND,
            std::ptr::null_mut(),
            r.x as i32,
            r.y as i32,
            r.width as i32,
            r.height as i32,
            SWP_NOZORDER | SWP_NOACTIVATE,
        ) != 0
    }
}

/// Starts a program and returns its process id.
pub fn launch(path: &str) -> Result<u32, String> {
    std::process::Command::new(path)
        .spawn()
        .map(|c| c.id())
        .map_err(|e| e.to_string())
}

pub fn open_folder(path: &Path) {
    let _ = std::process::Command::new("explorer.exe").arg(path).spawn();
}

/// Recovery watchdog: a second, hidden process of this same executable,
/// `KeyMate.exe --watch <pid> <heartbeat> <startTicks>`. It outlives a crash of this process and restores input.
pub fn spawn_watchdog(heartbeat: &Path) -> Result<std::process::Child, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    use std::os::windows::process::CommandExt;
    // No console and no inherited -dev console window.
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    std::process::Command::new(exe)
        .arg("--watch")
        .arg(std::process::id().to_string())
        .arg(heartbeat)
        .arg(process_start_ticks().to_string())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map_err(|e| e.to_string())
}

pub fn write_heartbeat(path: &Path) {
    let ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let _ = std::fs::write(path, ms.to_string());
}

/// Restores the Windows pointer scheme when a previous run crashed while it was hidden.
pub fn restore_cursor_if_marker() -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{SystemParametersInfoW, SPI_SETCURSORS};
    let marker = crate::config::data_dir().join("cursor-hidden.marker");
    if !marker.exists() {
        return false;
    }
    // SAFETY: SPI_SETCURSORS reloads the system cursors; no buffers involved.
    unsafe { SystemParametersInfoW(SPI_SETCURSORS, 0, std::ptr::null_mut(), 0) };
    let _ = std::fs::remove_file(marker);
    true
}

/// Dark title bar and rounded corners for our own top-level window.
pub fn style_window(hwnd: isize, dark: bool) {
    use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
    let d: i32 = dark as i32;
    let round: i32 = 2;
    // SAFETY: attribute values are i32 as documented; failures are ignored.
    unsafe {
        DwmSetWindowAttribute(hwnd as HWND, 20, &d as *const i32 as *const _, 4);
        DwmSetWindowAttribute(hwnd as HWND, 33, &round as *const i32 as *const _, 4);
    }
}

pub fn now_tick_ms() -> u64 {
    // SAFETY: no preconditions.
    unsafe { windows_sys::Win32::System::SystemInformation::GetTickCount64() }
}

pub fn cpu_count() -> usize {
    std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1)
}

pub fn font_path(name: &str) -> PathBuf {
    let windir = std::env::var_os("WINDIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("C:\\Windows"));
    windir.join("Fonts").join(name)
}

/// Our own top-level window (by title, in this process).
pub fn own_main_window() -> Option<isize> {
    let title = wide(WINDOW_TITLE);
    // SAFETY: valid string; ownership checked via the window's process id.
    unsafe {
        let mut h = FindWindowW(std::ptr::null(), title.as_ptr());
        while !h.is_null() {
            let mut pid = 0u32;
            GetWindowThreadProcessId(h, &mut pid);
            if pid == std::process::id() {
                return Some(h as isize);
            }
            h = windows_sys::Win32::UI::WindowsAndMessaging::FindWindowExW(
                std::ptr::null_mut(),
                h,
                std::ptr::null(),
                title.as_ptr(),
            );
        }
    }
    None
}

/// Shows, restores and focuses a window (works from another thread of this process).
pub fn bring_to_front(hwnd: isize) {
    let h = hwnd as HWND;
    // SAFETY: plain window-state calls; stale handles fail harmlessly.
    unsafe {
        ShowWindow(
            h,
            if IsIconic(h) != 0 {
                SW_RESTORE
            } else {
                SW_SHOW
            },
        );
        SetForegroundWindow(h);
    }
}

/// Primary monitor bounds (falls back to 1920×1080 at the origin).
pub fn primary_bounds() -> RectD {
    monitors()
        .into_iter()
        .find(|m| m.primary)
        .map(|m| m.bounds)
        .unwrap_or(RectD::new(0.0, 0.0, 1920.0, 1080.0))
}

/// Current UTC time as RFC 3339 (second precision).
pub fn now_rfc3339() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0) as i64;
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // Civil-from-days (Howard Hinnant).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        (rem % 3600) / 60,
        rem % 60
    )
}

/// Attaches to the parent console (if any) so command-line modes (`--selftest-routing`, `--recover`, `--mcp --help`)
/// can print results. KeyMate.exe is a GUI-subsystem program, so it has no console of its own; but when the caller
/// redirected stdout (a pipe from an MCP client, `| Out-String`, `> file`), those handles already work and are kept.
pub fn attach_console() {
    use windows_sys::Win32::System::Console::{
        AttachConsole, GetStdHandle, ATTACH_PARENT_PROCESS, STD_OUTPUT_HANDLE,
    };
    // SAFETY: GetStdHandle only reads the process parameters; AttachConsole is harmless without a parent console.
    unsafe {
        let out = GetStdHandle(STD_OUTPUT_HANDLE);
        if out.is_null() || out == windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE {
            AttachConsole(ATTACH_PARENT_PROCESS);
        }
    }
}

/// Opens the `-dev` console: a dedicated terminal window that shows the live developer log.
/// Closing that window stops KeyMate, so input is restored first.
pub fn open_dev_console(_log: &Path) {
    use windows_sys::Win32::System::Console::{
        AllocConsole, FreeConsole, SetConsoleCtrlHandler, SetConsoleOutputCP, SetConsoleTitleW,
    };
    unsafe extern "system" fn on_close(_kind: u32) -> i32 {
        crate::host::emergency_restore();
        0 // let Windows end the process
    }
    let title = wide("KeyMate developer console");
    // SAFETY: plain console API calls with valid arguments.
    unsafe {
        FreeConsole();
        if AllocConsole() == 0 {
            return;
        }
        SetConsoleTitleW(title.as_ptr());
        SetConsoleOutputCP(65001);
        SetConsoleCtrlHandler(Some(on_close), 1);
    }
}

/// Error message box.
pub fn confirm_error(title: &str, text: &str) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK};
    let (t, m) = (wide(title), wide(text));
    // SAFETY: modal message box with valid strings.
    unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            m.as_ptr(),
            t.as_ptr(),
            MB_OK | MB_ICONERROR,
        )
    };
}
