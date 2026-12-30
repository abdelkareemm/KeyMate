//! User-visible words that differ per OS: the computer's name, where settings live, the emergency combo,
//! application-picker wording. One place instead of `cfg`s scattered through the pages.

/// "this PC" on Windows, "this Mac" on macOS (lower case, for use inside a sentence).
pub fn computer() -> &'static str {
    if cfg!(target_os = "macos") {
        "this Mac"
    } else {
        "this PC"
    }
}

/// The operating system's name.
pub fn os_name() -> &'static str {
    if cfg!(target_os = "macos") {
        "macOS"
    } else {
        "Windows"
    }
}

/// Where KeyMate keeps its settings, as the user would type it.
pub fn data_dir_display() -> &'static str {
    if cfg!(target_os = "macos") {
        "~/Library/Application Support/KeyMate"
    } else {
        "%LOCALAPPDATA%\\KeyMate"
    }
}

/// Where the action log of the shared-desktop service is written.
pub fn seat_log_display() -> String {
    if cfg!(target_os = "macos") {
        format!("{}/logs/seat-actions.log", data_dir_display())
    } else {
        format!("{}\\logs\\seat-actions.log", data_dir_display())
    }
}

/// The key combination that always stops sharing (see `keymate-macos` router and `keymate-win32` hotkey).
pub fn emergency_combo() -> &'static str {
    if cfg!(target_os = "macos") {
        "Ctrl+Option+F11"
    } else {
        "Ctrl+Alt+F11"
    }
}

/// What the application pickers choose: `(label, pattern)` for the file dialog.
pub fn program_filter() -> (&'static str, &'static str) {
    if cfg!(target_os = "macos") {
        ("Applications", "*.app")
    } else {
        ("Programs", "*.exe")
    }
}

/// Placeholder for the "add an application rule" box.
pub fn program_hint() -> &'static str {
    if cfg!(target_os = "macos") {
        "Application, e.g. TextEdit"
    } else {
        "Program, e.g. notepad.exe"
    }
}

/// Placeholder for the preferred-apps box.
pub fn preferred_apps_hint() -> &'static str {
    if cfg!(target_os = "macos") {
        "e.g. TextEdit, Safari"
    } else {
        "e.g. notepad, chrome"
    }
}

/// Placeholder for "path to a program to launch".
pub fn launch_hint() -> &'static str {
    if cfg!(target_os = "macos") {
        "Path to an application"
    } else {
        "Path to a program"
    }
}

/// An example program for the "type into a window" hints.
pub fn example_app() -> &'static str {
    if cfg!(target_os = "macos") {
        "TextEdit"
    } else {
        "Notepad"
    }
}

/// "Start with Windows" / "Start at login".
pub fn autostart_label() -> &'static str {
    if cfg!(target_os = "macos") {
        "Start at login"
    } else {
        "Start with Windows"
    }
}

/// Header of the "holds the system pointer" column.
pub fn pointer_header() -> &'static str {
    if cfg!(target_os = "macos") {
        "macOS pointer"
    } else {
        "Windows pointer"
    }
}

/// Switch label for hiding the system pointer.
pub fn hide_pointer_label() -> &'static str {
    if cfg!(target_os = "macos") {
        "Hide the macOS pointer while sharing"
    } else {
        "Hide the Windows pointer while sharing"
    }
}

/// Where the tray lives.
/// An example personal shortcut, in the OS's modifier names.
pub fn shortcut_example() -> &'static str {
    if cfg!(target_os = "macos") {
        "Ctrl+Option+L"
    } else {
        "Ctrl+Alt+L"
    }
}

pub fn tray_area() -> &'static str {
    if cfg!(target_os = "macos") {
        "menu bar"
    } else {
        "notification area"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn texts_follow_the_os() {
        let mac = cfg!(target_os = "macos");
        assert_eq!(computer().ends_with("Mac"), mac);
        assert_eq!(data_dir_display().starts_with('~'), mac);
        assert_eq!(emergency_combo().contains("Option"), mac);
        assert_eq!(program_filter().1 == "*.app", mac);
        assert!(seat_log_display().ends_with("seat-actions.log"));
    }
}
