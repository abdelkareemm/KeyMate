//! KeyMate recovery: restores normal input after KeyMate crashes, hangs or is killed.
//!
//! Shipped inside the app: `KeyMate.exe --recovery <command>` (plus the top-level shortcuts `KeyMate.exe --recover`,
//! `--restore-input`, `--status`, `--uninstall`, `--watch`). The app starts its watchdog as a second, hidden process of
//! its own executable (`KeyMate.exe --watch PID HEARTBEAT START_TICKS`), so recovery still runs when the app crashes.
//!
//! Commands (same surface as the C# 0.2.0 tool so installers, shortcuts and scripts keep working):
//! `--recover [--keep-app]`, `--restore-input`, `--status`, `--watch PID [HEARTBEAT START_TICKS]`,
//! `--safe-mode`, `--uninstall`, `--reset`, `--isolation-status`, `--sandbox OUT.wsb [--clipboard]`, `--self-test`, `--json`.
//! Nothing here ever logs typed text: only cursor states, modifier/button names, counts and process ids.

/// `println!` that ignores a closed or missing stdout. Recovery runs inside the GUI-subsystem KeyMate.exe, and a caller
/// such as PowerShell's `| Out-Null` may close the pipe before the result line is written; by then the work is done, so
/// a failed write must not turn into a panic (std's `println!` panics on write errors).
macro_rules! println {
    ($($arg:tt)*) => {{
        use std::io::Write as _;
        let _ = writeln!(std::io::stdout(), $($arg)*);
    }};
}

#[cfg(windows)]
pub mod helper;
#[cfg(windows)]
pub mod paths;
#[cfg(windows)]
pub mod procs;
#[cfg(windows)]
pub mod report;
#[cfg(windows)]
pub mod restore;
#[cfg(windows)]
pub mod uninstall;
#[cfg(windows)]
mod win;
#[cfg(windows)]
pub use win::*;

#[cfg(target_os = "macos")]
mod cli_macos;
#[cfg(windows)]
mod cli_windows;

/// Runs one recovery command (`args` excludes the program name and any `--recovery` prefix) and returns the exit code.
pub fn cli_main(args: &[String]) -> std::process::ExitCode {
    #[cfg(windows)]
    {
        cli_windows::main(args)
    }
    #[cfg(target_os = "macos")]
    {
        cli_macos::main(args)
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        let _ = args;
        eprintln!("Recovery is available on Windows and macOS.");
        std::process::ExitCode::from(2)
    }
}
