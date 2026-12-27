//! LaunchAgent property list for "start with macOS" (pure).

pub const LABEL: &str = "com.keymate.app";

fn esc(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// `~/Library/LaunchAgents/com.keymate.app.plist` contents launching `exe args…` at login.
pub fn launch_agent(exe: &str, args: &[&str]) -> String {
    let mut prog = format!("    <string>{}</string>\n", esc(exe));
    for a in args {
        prog.push_str(&format!("    <string>{}</string>\n", esc(a)));
    }
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
<plist version=\"1.0\">\n<dict>\n  <key>Label</key>\n  <string>{LABEL}</string>\n  <key>ProgramArguments</key>\n  <array>\n{prog}  </array>\n  <key>RunAtLoad</key>\n  <true/>\n  <key>ProcessType</key>\n  <string>Interactive</string>\n</dict>\n</plist>\n"
    )
}

/// The executable a LaunchAgent plist starts (first ProgramArguments string), unescaped.
pub fn program_of(plist: &str) -> Option<String> {
    let after = plist.split("<key>ProgramArguments</key>").nth(1)?;
    let start = after.find("<string>")? + "<string>".len();
    let end = after[start..].find("</string>")? + start;
    Some(
        after[start..end]
            .replace("&quot;", "\"")
            .replace("&gt;", ">")
            .replace("&lt;", "<")
            .replace("&amp;", "&"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        let p = launch_agent(
            "/Applications/KeyMate & Co.app/Contents/MacOS/KeyMate",
            &["--minimized"],
        );
        assert!(p.contains("<string>com.keymate.app</string>"));
        assert!(p.contains("&amp; Co.app"));
        assert!(p.contains("<string>--minimized</string>"));
        assert_eq!(
            program_of(&p).as_deref(),
            Some("/Applications/KeyMate & Co.app/Contents/MacOS/KeyMate")
        );
        assert_eq!(program_of("<plist/>"), None);
    }
}
