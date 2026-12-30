//! Deciding how this copy of KeyMate is updated, and handing over to the detached helper.

use crate::manifest::Asset;
use crate::Result;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Kind {
    /// Windows, installed from the MSI: run the new MSI.
    WinInstaller,
    /// Windows, a folder (portable zip): swap the files.
    WinPortable,
    /// macOS, KeyMate.app: swap the bundle at the same path.
    MacApp,
}

impl Kind {
    /// The manifest asset kind this install needs.
    pub fn asset_kind(self) -> &'static str {
        match self {
            Kind::WinInstaller => "installer",
            Kind::WinPortable => "portable",
            Kind::MacApp => "app-zip",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    pub kind: Kind,
    /// Install folder (Windows) or the `.app` bundle (macOS).
    pub target: PathBuf,
}

fn same_path(a: &Path, b: &Path) -> bool {
    let n = |p: &Path| {
        std::fs::canonicalize(p)
            .unwrap_or_else(|_| p.to_path_buf())
            .to_string_lossy()
            .trim_start_matches(r"\\?\")
            .trim_end_matches(['\\', '/'])
            .to_lowercase()
    };
    n(a) == n(b)
}

fn dir_writable(dir: &Path) -> bool {
    let probe = dir.join(format!(".keymate-write-test-{}", std::process::id()));
    let ok = std::fs::write(&probe, b"x").is_ok();
    let _ = std::fs::remove_file(&probe);
    ok
}

/// How the running executable `exe` gets updated.
pub fn plan(exe: &Path, data_dir: &Path) -> Result<Plan> {
    if cfg!(windows) {
        let dir = exe
            .parent()
            .ok_or("cannot find the install folder")?
            .to_path_buf();
        if same_path(&dir, &data_dir.join("Application")) {
            return Ok(Plan {
                kind: Kind::WinInstaller,
                target: dir,
            });
        }
        if !dir_writable(&dir) {
            return Err(format!(
                "{} is not writable: update this copy by hand",
                dir.display()
            ));
        }
        Ok(Plan {
            kind: Kind::WinPortable,
            target: dir,
        })
    } else if cfg!(target_os = "macos") {
        let bundle = exe
            .ancestors()
            .find(|p| p.extension().is_some_and(|e| e == "app"))
            .ok_or("KeyMate is not running from a .app bundle: update it by hand")?;
        let parent = bundle.parent().ok_or("cannot find the app folder")?;
        if !dir_writable(parent) {
            return Err(format!(
                "{} is not writable: update KeyMate by hand",
                parent.display()
            ));
        }
        Ok(Plan {
            kind: Kind::MacApp,
            target: bundle.to_path_buf(),
        })
    } else {
        Err("automatic updates are only available on Windows and macOS".into())
    }
}

/// Everything the helper needs, written as JSON so the command line stays trivial.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Job {
    pub pid: u32,
    pub kind: Kind,
    pub target: PathBuf,
    pub asset_path: PathBuf,
    pub asset_name: String,
    pub size: u64,
    pub sha256: String,
    pub data_dir: PathBuf,
    pub version: String,
    pub build: u32,
    /// Executable to start afterwards (`<target>/KeyMate.exe`, or the bundle path on macOS).
    pub relaunch: PathBuf,
    /// Arguments for the relaunch (empty in production; used by the test-source self-test).
    #[serde(default)]
    pub relaunch_args: Vec<String>,
}

#[cfg(feature = "test-source")]
fn test_relaunch_args() -> Vec<String> {
    std::env::var("KEYMATE_UPDATE_RELAUNCH_ARGS")
        .map(|v| v.split('|').map(str::to_string).collect())
        .unwrap_or_default()
}
#[cfg(not(feature = "test-source"))]
fn test_relaunch_args() -> Vec<String> {
    Vec::new()
}

/// Starts the helper as a detached copy of this executable and returns. The caller then quits the app.
/// Copies the running KeyMate somewhere the update will not replace and returns the executable to run.
/// On macOS the whole `.app` is copied: a main executable taken out of its signed bundle no longer matches its
/// signature and the kernel kills it at launch ("Code Signature Invalid").
fn stage_helper(exe: &Path, dir: &Path) -> Result<PathBuf> {
    let name = exe.file_name().ok_or("bad executable name")?;
    let bundle = exe
        .parent()
        .and_then(Path::parent)
        .and_then(Path::parent)
        .filter(|b| b.extension().is_some_and(|e| e == "app"));
    if let (true, Some(bundle)) = (cfg!(target_os = "macos"), bundle) {
        let copy = dir.join(bundle.file_name().ok_or("bad bundle name")?);
        let ok = std::process::Command::new("/usr/bin/ditto")
            .arg(bundle)
            .arg(&copy)
            .status()
            .map_err(|e| format!("cannot stage the update helper: {e}"))?
            .success();
        if !ok {
            return Err("cannot stage the update helper: ditto failed".into());
        }
        return Ok(copy.join("Contents").join("MacOS").join(name));
    }
    let helper = dir.join(name);
    std::fs::copy(exe, &helper).map_err(|e| format!("cannot stage the update helper: {e}"))?;
    Ok(helper)
}

pub fn launch_helper(
    plan: &Plan,
    asset_path: &Path,
    asset: &Asset,
    data_dir: &Path,
    version: &str,
    build: u32,
) -> Result<()> {
    let exe = std::env::current_exe().map_err(|e| format!("cannot find KeyMate: {e}"))?;
    let dir = data_dir
        .join("updates")
        .join(format!("helper-{}", std::process::id()));
    std::fs::create_dir_all(&dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    let helper = stage_helper(&exe, &dir)?;
    let relaunch = match plan.kind {
        Kind::MacApp => plan.target.clone(),
        _ => plan
            .target
            .join(exe.file_name().ok_or("bad executable name")?),
    };
    let job = Job {
        pid: std::process::id(),
        kind: plan.kind,
        target: plan.target.clone(),
        asset_path: asset_path.to_path_buf(),
        asset_name: asset.name.clone(),
        size: asset.size,
        sha256: asset.sha256.clone(),
        data_dir: data_dir.to_path_buf(),
        version: version.to_string(),
        build,
        relaunch,
        relaunch_args: test_relaunch_args(),
    };
    let job_path = dir.join("job.json");
    std::fs::write(
        &job_path,
        serde_json::to_vec_pretty(&job).map_err(|e| e.to_string())?,
    )
    .map_err(|e| format!("cannot write the update job: {e}"))?;
    let mut cmd = std::process::Command::new(&helper);
    cmd.arg("--apply-update").arg(&job_path);
    cmd.stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP | CREATE_BREAKAWAY_FROM_JOB
        cmd.creation_flags(0x0000_0008 | 0x0000_0200 | 0x0100_0000);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    let first = cmd.spawn().map(|_| ());
    // A job object without breakaway permission rejects CREATE_BREAKAWAY_FROM_JOB.
    #[cfg(windows)]
    if let Err(e) = &first {
        use std::os::windows::process::CommandExt;
        let mut c = std::process::Command::new(&helper);
        c.arg("--apply-update")
            .arg(&job_path)
            .creation_flags(0x0000_0008 | 0x0000_0200);
        return c
            .spawn()
            .map(|_| ())
            .map_err(|e2| format!("cannot start the update helper: {e2} ({e})"));
    }
    first.map_err(|e| format!("cannot start the update helper: {e}"))
}

/// Removes staged downloads and helper copies from earlier updates. Call at start-up, not while updating.
pub fn clean_staging(data_dir: &Path, keep_build: Option<u32>) {
    let root = data_dir.join("updates");
    let Ok(rd) = std::fs::read_dir(&root) else {
        return;
    };
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        let keep = keep_build.is_some_and(|b| name == format!("build-{b}"));
        if !keep {
            let _ = std::fs::remove_dir_all(e.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn windows_plan_picks_installer_only_for_the_installed_folder() {
        let d = std::env::temp_dir().join(format!("km-plan-{}", std::process::id()));
        let app = d.join("Application");
        let portable = d.join("portable");
        std::fs::create_dir_all(&app).unwrap();
        std::fs::create_dir_all(&portable).unwrap();
        let p = plan(&app.join("KeyMate.exe"), &d).unwrap();
        assert_eq!(p.kind, Kind::WinInstaller);
        let p = plan(&portable.join("KeyMate.exe"), &d).unwrap();
        assert_eq!(p.kind, Kind::WinPortable);
        assert_eq!(p.target, portable);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn asset_kinds() {
        assert_eq!(Kind::WinInstaller.asset_kind(), "installer");
        assert_eq!(Kind::WinPortable.asset_kind(), "portable");
        assert_eq!(Kind::MacApp.asset_kind(), "app-zip");
    }

    #[test]
    fn staging_cleanup_keeps_the_wanted_build() {
        let d = std::env::temp_dir().join(format!("km-stage-{}", std::process::id()));
        std::fs::create_dir_all(d.join("updates/build-5")).unwrap();
        std::fs::create_dir_all(d.join("updates/build-6")).unwrap();
        std::fs::create_dir_all(d.join("updates/helper-1")).unwrap();
        clean_staging(&d, Some(6));
        assert!(d.join("updates/build-6").exists());
        assert!(!d.join("updates/build-5").exists() && !d.join("updates/helper-1").exists());
        let _ = std::fs::remove_dir_all(&d);
    }
}
