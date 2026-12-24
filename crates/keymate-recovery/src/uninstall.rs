//! Uninstall cleanup run by the MSI: start-with-Windows registration and leftover marker files.
//! Settings (`config.json` and its backups) and logs are user data and are always preserved.

use crate::paths;
use crate::report::RecoveryReport;
use std::fs;
use windows_sys::Win32::Foundation::ERROR_SUCCESS;
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER,
    KEY_QUERY_VALUE, KEY_SET_VALUE, REG_EXPAND_SZ, REG_SZ,
};

pub const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
pub const RUN_VALUE: &str = "KeyMate";

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// True when a Run command line launches a KeyMate app executable (Rust or legacy name).
/// Anything else stored under the same value name belongs to someone else and is left alone.
pub fn is_keymate_command(cmd: &str) -> bool {
    let exe = command_exe(cmd);
    let name = exe.rsplit(['\\', '/']).next().unwrap_or("");
    name.eq_ignore_ascii_case(paths::APP_EXE) || name.eq_ignore_ascii_case(paths::LEGACY_APP_EXE)
}

/// Executable part of a command line: the quoted prefix, or everything up to the first space.
pub fn command_exe(cmd: &str) -> &str {
    let c = cmd.trim();
    if let Some(rest) = c.strip_prefix('"') {
        rest.split('"').next().unwrap_or("")
    } else {
        c.split(' ').next().unwrap_or("")
    }
}

struct Key(HKEY);
impl Drop for Key {
    fn drop(&mut self) {
        // SAFETY: key opened by RegOpenKeyExW and closed once.
        unsafe { RegCloseKey(self.0) };
    }
}

fn open_run(access: u32) -> Option<Key> {
    let path = wide(RUN_KEY);
    let mut h: HKEY = std::ptr::null_mut();
    // SAFETY: NUL-terminated subkey and valid out pointer.
    let rc = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, path.as_ptr(), 0, access, &mut h) };
    (rc == ERROR_SUCCESS).then_some(Key(h))
}

/// Current HKCU Run "KeyMate" command line, if any.
pub fn run_value() -> Option<String> {
    let key = open_run(KEY_QUERY_VALUE)?;
    let name = wide(RUN_VALUE);
    let mut kind = 0u32;
    let mut buf = vec![0u16; 2048];
    let mut bytes = (buf.len() * 2) as u32;
    // SAFETY: buffer holds `bytes` bytes; Windows writes at most that many and updates the count.
    let rc = unsafe {
        RegQueryValueExW(
            key.0,
            name.as_ptr(),
            std::ptr::null(),
            &mut kind,
            buf.as_mut_ptr().cast(),
            &mut bytes,
        )
    };
    if rc != ERROR_SUCCESS || (kind != REG_SZ && kind != REG_EXPAND_SZ) {
        return None;
    }
    let len = (bytes as usize / 2).min(buf.len());
    let s = &buf[..len];
    let end = s.iter().position(|&c| c == 0).unwrap_or(s.len());
    Some(String::from_utf16_lossy(&s[..end]))
}

/// Removes HKCU Run "KeyMate" when it launches KeyMate. Returns the removed command line.
pub fn remove_run_value() -> Option<String> {
    let cmd = run_value()?;
    if !is_keymate_command(&cmd) {
        return None;
    }
    let key = open_run(KEY_SET_VALUE)?;
    let name = wide(RUN_VALUE);
    // SAFETY: valid key and NUL-terminated value name.
    let rc = unsafe { RegDeleteValueW(key.0, name.as_ptr()) };
    (rc == ERROR_SUCCESS).then_some(cmd)
}

/// Applies uninstall cleanup on top of a completed `recover` report.
pub fn cleanup(r: &mut RecoveryReport) {
    if let Some(cmd) = remove_run_value() {
        r.notes
            .push(format!("Removed start-with-Windows registration ({cmd})."));
    }
    for f in [paths::cursor_marker()] {
        if f.exists() && fs::remove_file(&f).is_ok() {
            r.cleared_files.push(f.display().to_string());
        }
    }
    // KeyMate was stopped by `recover`, so every heartbeat is stale now.
    for name in crate::restore::heartbeat_files() {
        let p = paths::data_root().join(name);
        if fs::remove_file(&p).is_ok() {
            r.cleared_files.push(p.display().to_string());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognises_keymate_run_commands() {
        assert!(is_keymate_command(
            r#""C:\Users\a\AppData\Local\KeyMate\Application\KeyMate.exe" --safe"#
        ));
        assert!(is_keymate_command(r#""C:\x y\KeyMate.App.exe""#));
        assert!(is_keymate_command(r"C:\KM\keymate.exe --minimized"));
        assert!(!is_keymate_command(r#""C:\Other\NotKeyMate.exe" --safe"#));
        assert!(!is_keymate_command(r"C:\KeyMate.exe.bak\evil.exe"));
        assert!(!is_keymate_command(""));
        assert_eq!(command_exe(r#"  "a b\c.exe" -x"#), r"a b\c.exe");
    }

    #[test]
    fn run_value_query_does_not_fail() {
        // Whatever is registered on this machine, reading it must not panic and must round-trip classification.
        if let Some(cmd) = run_value() {
            let _ = is_keymate_command(&cmd);
        }
    }
}
