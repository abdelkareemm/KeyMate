#[cfg(target_os = "macos")]
mod main_macos;
#[cfg(windows)]
mod main_windows;

fn main() -> std::process::ExitCode {
    #[cfg(windows)]
    {
        main_windows::main()
    }
    #[cfg(target_os = "macos")]
    {
        main_macos::main()
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        eprintln!("Recovery is available on Windows and macOS.");
        std::process::ExitCode::from(2)
    }
}
