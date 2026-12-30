//! The detached `--apply-update <job.json>` helper.
//!
//! It runs from a copy of the executable in the data folder, so nothing it needs is replaced under it. The app has
//! already stopped sharing, restored input and exited (its own exit path kills the recovery watchdog); the helper
//! only proceeds once that process is gone, re-verifies the download, swaps, checks that the new copy starts
//! (`--status`, a read-only command), and relaunches. Any failure rolls back to the old
//! version and relaunches that, then records the reason in `update-result.json` for the app to show.

use crate::download::verify_file;
use crate::install::{Job, Kind};
use crate::manifest::Asset;
use crate::{swap, Result};
use serde::{Deserialize, Serialize};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// What the next start of the app tells the person.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateResult {
    pub ok: bool,
    pub version: String,
    pub build: u32,
    pub message: String,
}

pub fn result_path(data_dir: &Path) -> PathBuf {
    data_dir.join("update-result.json")
}

/// Reads and deletes the result of the last update, if there was one.
pub fn take_result(data_dir: &Path) -> Option<UpdateResult> {
    let p = result_path(data_dir);
    let r = std::fs::read(&p)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok());
    let _ = std::fs::remove_file(&p);
    r
}

struct Log(Option<std::fs::File>);

impl Log {
    fn open(data_dir: &Path) -> Log {
        let dir = data_dir.join("logs");
        let _ = std::fs::create_dir_all(&dir);
        Log(std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(dir.join("update.log"))
            .ok())
    }
    fn line(&mut self, s: &str) {
        if let Some(f) = &mut self.0 {
            let _ = writeln!(f, "{} {s}", stamp());
        }
    }
}

fn stamp() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    format!("[{secs}]")
}

/// Waits until process `pid` is gone. False on timeout.
pub fn wait_for_exit(pid: u32, timeout: Duration) -> bool {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::{CloseHandle, WAIT_TIMEOUT};
        use windows_sys::Win32::System::Threading::{
            OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE,
        };
        // SAFETY: plain handle calls; the handle is closed on every path.
        unsafe {
            let h = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
            if h.is_null() {
                return true; // already gone
            }
            let r = WaitForSingleObject(h, timeout.as_millis().min(u32::MAX as u128 - 1) as u32);
            CloseHandle(h);
            r != WAIT_TIMEOUT
        }
    }
    #[cfg(unix)]
    {
        let start = Instant::now();
        loop {
            // SAFETY: signal 0 only checks that the process exists.
            let alive = unsafe { libc::kill(pid as i32, 0) } == 0;
            if !alive {
                return true;
            }
            if start.elapsed() > timeout {
                return false;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

fn run_with_timeout(mut cmd: Command, timeout: Duration) -> Result<i32> {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("cannot start {:?}: {e}", cmd.get_program()))?;
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(s)) => return Ok(s.code().unwrap_or(-1)),
            Ok(None) => {}
            Err(e) => return Err(e.to_string()),
        }
        if start.elapsed() > timeout {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!("{:?} timed out", cmd.get_program()));
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn sysdir(name: &str) -> PathBuf {
    #[cfg(windows)]
    {
        let root = std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
        PathBuf::from(root).join("System32").join(name)
    }
    #[cfg(not(windows))]
    {
        PathBuf::from("/usr/bin").join(name)
    }
}

/// Unzips `zip` into the fresh folder `dest`.
fn extract(zip: &Path, dest: &Path) -> Result<()> {
    let _ = std::fs::remove_dir_all(dest);
    std::fs::create_dir_all(dest).map_err(|e| e.to_string())?;
    let mut cmd;
    if cfg!(windows) {
        cmd = Command::new(sysdir("tar.exe"));
        cmd.arg("-xf").arg(zip).arg("-C").arg(dest);
    } else {
        cmd = Command::new("/usr/bin/ditto");
        cmd.args(["-x", "-k"]).arg(zip).arg(dest);
    }
    let code = run_with_timeout(cmd, Duration::from_secs(300))?;
    if code != 0 {
        return Err(format!("unpacking the update failed (exit {code})"));
    }
    Ok(())
}

/// The directory below `root` that holds `marker` (a file or folder name), breadth first.
pub fn find_root(root: &Path, marker: &str) -> Option<PathBuf> {
    let mut queue = vec![root.to_path_buf()];
    while !queue.is_empty() {
        let mut next = Vec::new();
        for d in queue {
            if d.join(marker).exists() {
                return Some(d);
            }
            if let Ok(rd) = std::fs::read_dir(&d) {
                for e in rd.flatten() {
                    if e.file_type().is_ok_and(|t| t.is_dir())
                        && e.path().extension().is_none_or(|x| x != "app")
                    {
                        next.push(e.path());
                    }
                }
            }
        }
        queue = next;
    }
    None
}

fn spawn_detached(exe: &Path, args: &[String]) -> Result<()> {
    let mut cmd;
    if cfg!(target_os = "macos") {
        cmd = Command::new("/usr/bin/open");
        cmd.arg("-n").arg(exe);
        if !args.is_empty() {
            cmd.arg("--args").args(args);
        }
    } else {
        cmd = Command::new(exe);
        cmd.args(args);
        if let Some(d) = exe.parent() {
            cmd.current_dir(d);
        }
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0000_0008 | 0x0000_0200);
    }
    cmd.spawn()
        .map(|_| ())
        .map_err(|e| format!("cannot start KeyMate: {e}"))
}

/// Proves the new executable starts: `--status` is read-only and always available. Only a failure to start, a hang or
/// a crash (an NTSTATUS-style code or a signal) counts; a plain non-zero code is an ordinary answer.
fn start_check(exe: &Path) -> Result<()> {
    let mut cmd = Command::new(exe);
    cmd.arg("--status");
    let code = run_with_timeout(cmd, Duration::from_secs(20))?;
    if code < 0 {
        return Err(format!(
            "the new KeyMate crashed on its first start (exit {code})"
        ));
    }
    Ok(())
}

/// After a rollback: make sure the person's keyboard and mouse are back to normal, whatever state we are in.
fn restore_input(exe: &Path) {
    // The test-source builds run on developer machines next to a possibly live KeyMate: never release input there.
    if cfg!(feature = "test-source") {
        return;
    }
    let mut cmd = Command::new(exe);
    cmd.arg("--restore-input");
    let _ = run_with_timeout(cmd, Duration::from_secs(20));
}

fn exe_in(job: &Job) -> PathBuf {
    match job.kind {
        Kind::MacApp => job.target.join("Contents").join("MacOS").join("KeyMate"),
        _ => job.relaunch.clone(),
    }
}

fn do_windows_installer(job: &Job, log: &mut Log) -> Result<()> {
    let msi_log = job.data_dir.join("logs").join("update-msi.log");
    let mut cmd = Command::new(sysdir("msiexec.exe"));
    cmd.arg("/i")
        .arg(&job.asset_path)
        .args(["/passive", "/norestart", "/l*v"])
        .arg(&msi_log);
    let code = run_with_timeout(cmd, Duration::from_secs(900))?;
    log.line(&format!("msiexec exit {code}"));
    // 3010 and 1641 mean success with a restart request; KeyMate needs none.
    if !matches!(code, 0 | 3010 | 1641) {
        return Err(format!(
            "the installer failed (exit {code}); the old version stays (log: {})",
            msi_log.display()
        ));
    }
    Ok(())
}

fn do_portable(job: &Job, log: &mut Log) -> Result<()> {
    let stage = job
        .data_dir
        .join("updates")
        .join(format!("build-{}", job.build))
        .join("unpacked");
    extract(&job.asset_path, &stage)?;
    let root = find_root(&stage, "KeyMate.exe").ok_or("the update does not contain KeyMate.exe")?;
    let mut journal = swap::swap_tree(&root, &job.target)?;
    log.line("files swapped");
    if let Err(e) = start_check(&job.target.join("KeyMate.exe")) {
        log.line(&format!(
            "new version failed its start check: {e}; rolling back"
        ));
        journal.rollback();
        restore_input(&job.target.join("KeyMate.exe"));
        return Err(e);
    }
    // The `.old` files stay until the new version has started; KeyMate removes them on its first start.
    Ok(())
}

fn do_mac(job: &Job, log: &mut Log) -> Result<()> {
    let stage = job
        .data_dir
        .join("updates")
        .join(format!("build-{}", job.build))
        .join("unpacked");
    extract(&job.asset_path, &stage)?;
    let new_app = find_root(&stage, "KeyMate.app")
        .map(|d| d.join("KeyMate.app"))
        .ok_or("the update does not contain KeyMate.app")?;
    // The download was verified against the signed manifest; this only clears the quarantine flag it may have gained.
    let _ = run_with_timeout(
        {
            let mut c = Command::new("/usr/bin/xattr");
            c.arg("-cr").arg(&new_app);
            c
        },
        Duration::from_secs(60),
    );
    let verify = {
        let mut c = Command::new("/usr/bin/codesign");
        c.args(["--verify", "--deep", "--strict"]).arg(&new_app);
        run_with_timeout(c, Duration::from_secs(120))?
    };
    if verify != 0 {
        return Err("the new KeyMate.app has an invalid code signature".into());
    }
    // Same folder as the target so the swap is two renames.
    let sibling = job.target.with_file_name("KeyMate.app.new");
    let _ = std::fs::remove_dir_all(&sibling);
    let copy = {
        let mut c = Command::new("/usr/bin/ditto");
        c.arg(&new_app).arg(&sibling);
        run_with_timeout(c, Duration::from_secs(300))?
    };
    if copy != 0 {
        let _ = std::fs::remove_dir_all(&sibling);
        return Err("could not copy the new KeyMate.app next to the old one".into());
    }
    let mut journal = swap::swap_dir(&sibling, &job.target)?;
    log.line("bundle swapped");
    if let Err(e) = start_check(&exe_in(job)) {
        log.line(&format!(
            "new version failed its start check: {e}; rolling back"
        ));
        journal.rollback();
        restore_input(&exe_in(job));
        return Err(e);
    }
    journal.commit();
    Ok(())
}

fn write_result(data_dir: &Path, r: &UpdateResult) {
    if let Ok(b) = serde_json::to_vec_pretty(r) {
        let _ = std::fs::write(result_path(data_dir), b);
    }
}

/// Entry point of `--apply-update <job.json>`. Returns the process exit code.
pub fn run(job_path: &Path) -> i32 {
    // A GUI-subsystem process that starts a broken exe would otherwise block on a system error dialog nobody sees.
    #[cfg(windows)]
    // SAFETY: only changes this process's error mode.
    unsafe {
        windows_sys::Win32::System::Diagnostics::Debug::SetErrorMode(
            windows_sys::Win32::System::Diagnostics::Debug::SEM_FAILCRITICALERRORS
                | windows_sys::Win32::System::Diagnostics::Debug::SEM_NOGPFAULTERRORBOX,
        );
    }
    let job: Job = match std::fs::read(job_path)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
    {
        Some(j) => j,
        None => return 2,
    };
    let mut log = Log::open(&job.data_dir);
    log.line(&format!(
        "update to build {} ({:?}) for {}",
        job.build,
        job.kind,
        job.target.display()
    ));
    let fail = |log: &mut Log, msg: String, relaunch: bool| {
        log.line(&format!("FAILED: {msg}"));
        write_result(
            &job.data_dir,
            &UpdateResult {
                ok: false,
                version: job.version.clone(),
                build: job.build,
                message: msg,
            },
        );
        if relaunch {
            let _ = spawn_detached(&job.relaunch, &job.relaunch_args);
        }
        1
    };
    let asset = Asset {
        name: job.asset_name.clone(),
        size: job.size,
        sha256: job.sha256.clone(),
        os: String::new(),
        arch: String::new(),
        kind: String::new(),
    };
    if let Err(e) = verify_file(&job.asset_path, &asset) {
        return fail(&mut log, e, true);
    }
    if !wait_for_exit(job.pid, Duration::from_secs(60)) {
        return fail(
            &mut log,
            "KeyMate did not close in time; nothing was changed".into(),
            false,
        );
    }
    // Let the OS release file locks on the exe and the hook DLLs.
    std::thread::sleep(Duration::from_millis(500));
    let outcome = match job.kind {
        Kind::WinInstaller => do_windows_installer(&job, &mut log),
        Kind::WinPortable => do_portable(&job, &mut log),
        Kind::MacApp => do_mac(&job, &mut log),
    };
    match outcome {
        Ok(()) => {
            log.line("update installed");
            write_result(
                &job.data_dir,
                &UpdateResult {
                    ok: true,
                    version: job.version.clone(),
                    build: job.build,
                    message: String::new(),
                },
            );
            if let Err(e) = spawn_detached(&job.relaunch, &job.relaunch_args) {
                log.line(&e);
            }
            0
        }
        Err(e) => fail(&mut log, e, true),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_folder_with_the_marker() {
        let d = std::env::temp_dir().join(format!("km-root-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("KeyMate-Portable/docs")).unwrap();
        std::fs::write(d.join("KeyMate-Portable/KeyMate.exe"), b"x").unwrap();
        assert_eq!(
            find_root(&d, "KeyMate.exe"),
            Some(d.join("KeyMate-Portable"))
        );
        assert_eq!(find_root(&d, "nothing"), None);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn result_round_trip_is_consumed_once() {
        let d = std::env::temp_dir().join(format!("km-res-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        write_result(
            &d,
            &UpdateResult {
                ok: false,
                version: "0.4.0".into(),
                build: 9,
                message: "boom".into(),
            },
        );
        let r = take_result(&d).unwrap();
        assert!(!r.ok && r.message == "boom" && r.build == 9);
        assert!(take_result(&d).is_none());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_dead_pid_counts_as_exited() {
        assert!(wait_for_exit(u32::MAX - 7, Duration::from_millis(300)));
    }

    #[test]
    fn a_tampered_download_stops_the_helper_before_touching_anything() {
        let d = std::env::temp_dir().join(format!("km-job-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("target")).unwrap();
        std::fs::write(d.join("target/KeyMate.exe"), b"old").unwrap();
        std::fs::write(d.join("asset.zip"), b"evil").unwrap();
        let job = Job {
            pid: u32::MAX - 7,
            kind: Kind::WinPortable,
            target: d.join("target"),
            asset_path: d.join("asset.zip"),
            asset_name: "asset.zip".into(),
            size: 4,
            sha256: "00".repeat(32),
            data_dir: d.clone(),
            version: "0.4.0".into(),
            build: 3,
            relaunch: d.join("nonexistent.exe"),
            relaunch_args: Vec::new(),
        };
        let jp = d.join("job.json");
        std::fs::write(&jp, serde_json::to_vec(&job).unwrap()).unwrap();
        assert_eq!(run(&jp), 1);
        assert_eq!(std::fs::read(d.join("target/KeyMate.exe")).unwrap(), b"old");
        let r = take_result(&d).unwrap();
        assert!(!r.ok && r.message.contains("checksum"));
        let _ = std::fs::remove_dir_all(&d);
    }
}
