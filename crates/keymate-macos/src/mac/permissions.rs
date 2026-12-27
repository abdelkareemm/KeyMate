//! macOS privacy permissions KeyMate needs, with System Settings deep links for the UI.
//!
//! * Accessibility: event tap that can swallow events (kCGHIDEventTap), posting events, AX window moves.
//! * Input Monitoring: IOHIDManager value callbacks (per-device attribution) and listen-only taps.
//! * Screen Recording: other apps' window titles and screen capture for remote viewing / agent screenshots.

use super::ffi;

/// One permission and whether it is granted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Permission {
    Accessibility,
    InputMonitoring,
    ScreenRecording,
}

impl Permission {
    pub const ALL: [Permission; 3] = [
        Permission::Accessibility,
        Permission::InputMonitoring,
        Permission::ScreenRecording,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Permission::Accessibility => "Accessibility",
            Permission::InputMonitoring => "Input Monitoring",
            Permission::ScreenRecording => "Screen Recording",
        }
    }

    /// What KeyMate uses it for (shown next to the switch in the UI).
    pub fn reason(self) -> &'static str {
        match self {
            Permission::Accessibility => {
                "Route everyone's clicks and typing, and move or raise windows."
            }
            Permission::InputMonitoring => {
                "Tell which keyboard, mouse or trackpad each event came from."
            }
            Permission::ScreenRecording => {
                "Read window titles and share the screen with remote people (optional)."
            }
        }
    }

    /// `x-apple.systempreferences:` URL of the matching Privacy & Security pane.
    pub fn settings_url(self) -> &'static str {
        match self {
            Permission::Accessibility => {
                "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility"
            }
            Permission::InputMonitoring => {
                "x-apple.systempreferences:com.apple.preference.security?Privacy_ListenEvent"
            }
            Permission::ScreenRecording => {
                "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture"
            }
        }
    }

    pub fn granted(self) -> bool {
        match self {
            Permission::Accessibility => accessibility(),
            Permission::InputMonitoring => input_monitoring(),
            Permission::ScreenRecording => screen_recording(),
        }
    }

    /// Asks macOS to show its prompt (only shown once per app; afterwards the user must use System Settings).
    pub fn request(self) -> bool {
        match self {
            Permission::Accessibility => request_accessibility(),
            // SAFETY: plain calls.
            Permission::InputMonitoring => unsafe {
                ffi::IOHIDRequestAccess(ffi::kIOHIDRequestTypeListenEvent)
            },
            // SAFETY: plain call.
            Permission::ScreenRecording => unsafe { ffi::CGRequestScreenCaptureAccess() },
        }
    }

    /// Opens System Settings at the pane for this permission.
    pub fn open_settings(self) -> bool {
        std::process::Command::new("/usr/bin/open")
            .arg(self.settings_url())
            .spawn()
            .is_ok()
    }
}

/// Snapshot of every permission.
pub fn all() -> Vec<(Permission, bool)> {
    Permission::ALL.iter().map(|p| (*p, p.granted())).collect()
}

pub fn accessibility() -> bool {
    // SAFETY: plain call.
    unsafe { ffi::AXIsProcessTrusted() }
}

fn request_accessibility() -> bool {
    let d = ffi::new_dict();
    // SAFETY: framework statics.
    unsafe {
        let key = ffi::kAXTrustedCheckOptionPrompt;
        ffi::CFDictionarySetValue(d.ptr() as _, key, ffi::kCFBooleanTrue);
        ffi::AXIsProcessTrustedWithOptions(d.ptr())
    }
}

pub fn input_monitoring() -> bool {
    // SAFETY: plain call.
    unsafe {
        ffi::IOHIDCheckAccess(ffi::kIOHIDRequestTypeListenEvent) == ffi::kIOHIDAccessTypeGranted
    }
}

pub fn screen_recording() -> bool {
    // SAFETY: plain call.
    unsafe { ffi::CGPreflightScreenCaptureAccess() }
}

/// Everything needed to share input (Screen Recording is optional).
pub fn sharing_ready() -> bool {
    accessibility() && input_monitoring()
}

/// Human-readable list of missing required permissions ("" when ready).
pub fn missing_summary() -> String {
    let missing: Vec<&str> = [Permission::Accessibility, Permission::InputMonitoring]
        .iter()
        .filter(|p| !p.granted())
        .map(|p| p.name())
        .collect();
    if missing.is_empty() {
        String::new()
    } else {
        format!(
            "KeyMate needs {} permission in System Settings > Privacy & Security.",
            missing.join(" and ")
        )
    }
}
