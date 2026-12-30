//! HTTPS through the system `curl` (`curl.exe` ships with Windows 10 1803+ and every macOS).
//!
//! Using the operating system's own TLS keeps a TLS stack out of KeyMate. Every request is HTTPS only (also across
//! redirects), TLS 1.2 or newer, time limited and size limited, ignores any `.curlrc`, and identifies as
//! `KeyMate-Updater`. Nothing else about the person or the computer is sent.

use crate::{Result, USER_AGENT};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

#[derive(Debug)]
pub struct Response {
    pub status: u16,
    pub etag: Option<String>,
    pub body: Vec<u8>,
}

fn curl_path() -> PathBuf {
    #[cfg(windows)]
    {
        let root = std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
        PathBuf::from(root).join("System32").join("curl.exe")
    }
    #[cfg(not(windows))]
    {
        PathBuf::from("/usr/bin/curl")
    }
}

/// A command for `curl` that never opens a console window.
fn curl() -> Command {
    let mut c = Command::new(curl_path());
    c.arg("-q"); // must be first: ignore ~/.curlrc
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    c.stdin(Stdio::null());
    c
}

fn common(c: &mut Command, url: &str, timeout_s: u32) -> Result<()> {
    if !url.starts_with("https://")
        || url
            .bytes()
            .any(|b| b.is_ascii_whitespace() || b.is_ascii_control())
    {
        return Err("refusing a non-HTTPS update address".into());
    }
    c.args([
        "--silent",
        "--show-error",
        "--location",
        "--max-redirs",
        "5",
        "--proto",
        "=https",
        "--proto-redir",
        "=https",
        "--tlsv1.2",
        "--connect-timeout",
        "10",
        "--max-time",
    ])
    .arg(timeout_s.to_string())
    .args(["--user-agent", USER_AGENT])
    .args(["--url", url]);
    Ok(())
}

fn scratch(tag: &str) -> PathBuf {
    let n = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    std::env::temp_dir().join(format!("keymate-upd-{tag}-{}-{n}", std::process::id()))
}

/// GET with an optional `If-None-Match`. A 304 comes back as status 304 with an empty body.
pub fn get(
    url: &str,
    etag: Option<&str>,
    accept: &str,
    max_bytes: u64,
    timeout_s: u32,
) -> Result<Response> {
    let mut c = curl();
    common(&mut c, url, timeout_s)?;
    let body_path = scratch("body");
    let head_path = scratch("head");
    c.args(["-H", &format!("Accept: {accept}")]);
    if let Some(e) = etag.filter(|e| !e.is_empty() && !e.contains(['\r', '\n'])) {
        c.args(["-H", &format!("If-None-Match: {e}")]);
    }
    c.arg("--max-filesize")
        .arg(max_bytes.to_string())
        .arg("-D")
        .arg(&head_path)
        .arg("-o")
        .arg(&body_path)
        .args(["-w", "%{http_code}"]);
    let out = c
        .stderr(Stdio::piped())
        .stdout(Stdio::piped())
        .output()
        .map_err(|e| format!("could not run curl: {e}"));
    let body = std::fs::read(&body_path).unwrap_or_default();
    let head = std::fs::read_to_string(&head_path).unwrap_or_default();
    let _ = std::fs::remove_file(&body_path);
    let _ = std::fs::remove_file(&head_path);
    let out = out?;
    let status: u16 = String::from_utf8_lossy(&out.stdout)
        .trim()
        .parse()
        .unwrap_or(0);
    if !out.status.success() && status == 0 {
        let err = String::from_utf8_lossy(&out.stderr);
        return Err(format!(
            "network error: {}",
            err.trim().lines().next().unwrap_or("curl failed")
        ));
    }
    Ok(Response {
        status,
        etag: parse_etag(&head),
        body,
    })
}

/// The `ETag` of the last response block in a `curl -D` dump (earlier blocks are redirects).
pub fn parse_etag(head: &str) -> Option<String> {
    let block = head
        .rsplit("\r\n\r\n")
        .find(|b| !b.trim().is_empty())
        .unwrap_or(head);
    block.lines().find_map(|l| {
        let (k, v) = l.split_once(':')?;
        k.trim()
            .eq_ignore_ascii_case("etag")
            .then(|| v.trim().to_string())
    })
}

/// Downloads to `dest`, calling `progress(bytes so far)` about every 100 ms. `cancel` stops it early.
pub fn download(
    url: &str,
    dest: &Path,
    max_bytes: u64,
    timeout_s: u32,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(u64),
) -> Result<()> {
    let mut c = curl();
    common(&mut c, url, timeout_s)?;
    c.arg("--fail")
        .arg("--max-filesize")
        .arg(max_bytes.to_string())
        .arg("-o")
        .arg(dest)
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    let mut child = c.spawn().map_err(|e| format!("could not run curl: {e}"))?;
    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None) => {}
            Err(e) => return Err(format!("download failed: {e}")),
        }
        if cancel.load(Ordering::Relaxed) {
            let _ = child.kill();
            let _ = child.wait();
            let _ = std::fs::remove_file(dest);
            return Err("download cancelled".into());
        }
        if started.elapsed() > Duration::from_secs(u64::from(timeout_s) + 15) {
            let _ = child.kill();
            let _ = child.wait();
            let _ = std::fs::remove_file(dest);
            return Err("download timed out".into());
        }
        progress(std::fs::metadata(dest).map(|m| m.len()).unwrap_or(0));
        std::thread::sleep(Duration::from_millis(100));
    };
    if !status.success() {
        let mut err = String::new();
        if let Some(mut e) = child.stderr.take() {
            let _ = e.read_to_string(&mut err);
        }
        let _ = std::fs::remove_file(dest);
        return Err(format!(
            "download failed: {}",
            err.trim().lines().next().unwrap_or("curl error")
        ));
    }
    progress(std::fs::metadata(dest).map(|m| m.len()).unwrap_or(0));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_http_and_odd_urls_are_refused() {
        assert!(get("http://github.com/x", None, "x", 10, 5).is_err());
        assert!(get("ftp://github.com/x", None, "x", 10, 5).is_err());
        assert!(get("https://github.com/x y", None, "x", 10, 5).is_err());
        assert!(get("file:///etc/passwd", None, "x", 10, 5).is_err());
        let cancel = AtomicBool::new(false);
        let e = download(
            "http://example.com/a",
            Path::new("x"),
            10,
            5,
            &cancel,
            &mut |_| {},
        )
        .unwrap_err();
        assert!(e.contains("HTTPS"), "{e}");
    }

    #[test]
    fn etag_from_the_last_block() {
        let head = "HTTP/1.1 302 Found\r\nLocation: x\r\n\r\nHTTP/2 200\r\netag: W/\"abc\"\r\ncontent-type: a\r\n\r\n";
        assert_eq!(parse_etag(head).as_deref(), Some("W/\"abc\""));
        assert_eq!(parse_etag("HTTP/2 304\r\n\r\n"), None);
    }
}
