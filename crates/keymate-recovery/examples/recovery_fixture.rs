//! Test fixture that impersonates a crashing KeyMate (copied as `KeyMate.exe` next to the development recovery build, scripts/test-recovery-rust.ps1).
//!
//! no args          sleep 60 s (a live "KeyMate" to watch)
//! --hide-cursor    write the hidden-cursor marker and replace system cursors with a blank one, wait 90 s, restore, exit 3
//! --hold-shift     press RShift (released before exit)
//! --clean          hide cursors, sleep 1.5 s, restore, delete marker, exit 0 (clean shutdown: no recovery expected)
//!
//! Killing the process while hidden leaves exactly the mess a KeyMate crash leaves behind.

use keymate_recovery::{paths, restore};
use std::time::Duration;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{SendInput, INPUT, KEYEVENTF_KEYUP};
use windows_sys::Win32::UI::WindowsAndMessaging::{CreateCursor, SetSystemCursor};

const CURSOR_IDS: [u32; 14] = [
    32512, 32513, 32514, 32515, 32516, 32642, 32643, 32644, 32645, 32646, 32648, 32649, 32650,
    32651,
];

fn hide_cursors() {
    let _ = std::fs::create_dir_all(paths::data_root());
    let _ = std::fs::write(paths::cursor_marker(), std::process::id().to_string());
    let and = [0xFFu8; 128];
    let xor = [0u8; 128];
    for id in CURSOR_IDS {
        // SAFETY: masks are 32×32 monochrome (128 bytes each); SetSystemCursor takes ownership of the cursor.
        unsafe {
            let c = CreateCursor(
                std::ptr::null_mut(),
                0,
                0,
                32,
                32,
                and.as_ptr().cast(),
                xor.as_ptr().cast(),
            );
            if !c.is_null() {
                SetSystemCursor(c, id);
            }
        }
    }
}

fn restore_cursors() {
    restore::restore_cursors();
    let _ = std::fs::remove_file(paths::cursor_marker());
}

fn send(i: INPUT) {
    // SAFETY: one correctly sized INPUT.
    unsafe { SendInput(1, &i, std::mem::size_of::<INPUT>() as i32) };
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let has = |f: &str| args.iter().any(|a| a == f);
    if has("--clean") {
        hide_cursors();
        std::thread::sleep(Duration::from_millis(1500));
        restore_cursors();
        std::process::exit(0);
    }
    if !has("--hide-cursor") && !has("--hold-shift") {
        std::thread::sleep(Duration::from_secs(60));
        return;
    }
    if has("--hide-cursor") {
        hide_cursors();
    }
    if has("--hold-shift") {
        // No KeyMate marker: this must look like a real held key, not injected-by-KeyMate input.
        let mut down = restore::key_input(0xA1, 0);
        down.Anonymous.ki.dwExtraInfo = 0;
        send(down);
    }
    std::thread::sleep(Duration::from_secs(90));
    if has("--hold-shift") {
        send(restore::key_input(0xA1, KEYEVENTF_KEYUP));
    }
    restore_cursors();
    std::process::exit(3);
}
