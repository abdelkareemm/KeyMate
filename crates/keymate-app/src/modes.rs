//! Helper modes of the one KeyMate executable.
//!
//! KeyMate ships as a single program. Everything that used to be a separate executable is now a mode of
//! `KeyMate.exe` (`KeyMate.app/Contents/MacOS/KeyMate` on macOS), started as its own process:
//!
//! * `--mcp [--name N] [--remote A --code C]`: the MCP stdio server for AI agent seats (crates/keymate-mcp).
//! * `--recovery <command>`: the recovery commands (crates/keymate-recovery). The common ones also work without the
//!   prefix (`--recover`, `--status`, ... see RECOVERY_SHORTCUTS), including `--watch`, which the app uses to start its
//!   own watchdog as a second hidden process, so recovery still runs when the app process crashes.
//! * `--automation-host`: the short-lived, killable UI Automation worker the app starts per request (crates/keymate-uia).
//! * `--relay [bind]`: a KeyMate relay server for Internet sessions (crates/keymate-remote).
//!
//! Helper processes mark themselves (keymate_recovery::helper) so recovery can tell them from the app.
//! The 32-bit keyboard hook host and the hook DLLs stay separate files: Windows loads hook DLLs into other
//! processes, and 32-bit programs can only load a 32-bit DLL from a 32-bit process (see docs/EXECUTABLES.md).

use std::process::ExitCode;

/// Recovery commands accepted without the `--recovery` prefix: every command of the former KeyMate.Recovery.exe,
/// except its `--safe` alias, which is the app's own safe-mode flag.
const RECOVERY_SHORTCUTS: [&str; 10] = [
    "--watch",
    "--recover",
    "--restore-input",
    "--status",
    "--uninstall",
    "--safe-mode",
    "--reset",
    "--isolation-status",
    "--sandbox",
    "--self-test",
];

/// Runs a helper mode when the first argument names one; `None` means "start the app".
pub fn run(args: &[String]) -> Option<ExitCode> {
    let first = args.first()?.to_ascii_lowercase();
    let rest = &args[1..];
    match first.as_str() {
        "--mcp" => {
            mark_helper();
            // An MCP client starts us with redirected stdin/stdout; attach only to show --help in a terminal.
            crate::platform::attach_console();
            Some(mcp(rest))
        }
        "--recovery" => {
            mark_helper();
            if !rest
                .first()
                .is_some_and(|c| c.eq_ignore_ascii_case("--watch"))
            {
                crate::platform::attach_console();
            }
            Some(keymate_recovery::cli_main(rest))
        }
        // The watchdog never attaches to a console: the -dev console belongs to the app, and closing it must not
        // take the watchdog down with it.
        "--watch" => {
            mark_helper();
            Some(keymate_recovery::cli_main(args))
        }
        f if RECOVERY_SHORTCUTS.contains(&f) => {
            mark_helper();
            crate::platform::attach_console();
            Some(keymate_recovery::cli_main(args))
        }
        "--automation-host" => {
            mark_helper();
            Some(keymate_uia::host::worker_main())
        }
        #[cfg(feature = "update-test")]
        "--update-selftest" => Some(update_selftest()),
        #[cfg(feature = "update-test")]
        "--update-selftest-after" => {
            // The relaunched copy proves which build it is.
            let build = keymate_update::check::Current::this_build().build;
            let _ = std::fs::write(
                rest.first()
                    .map(String::as_str)
                    .unwrap_or("update-after.txt"),
                format!("build={build}\n"),
            );
            Some(ExitCode::SUCCESS)
        }
        "--apply-update" => {
            mark_helper();
            Some(match rest.first() {
                Some(job) => {
                    ExitCode::from(keymate_update::apply::run(std::path::Path::new(job)) as u8)
                }
                None => ExitCode::from(2),
            })
        }
        "--relay" => {
            mark_helper();
            crate::platform::attach_console();
            Some(relay(rest))
        }
        _ => None,
    }
}

fn mark_helper() {
    #[cfg(windows)]
    keymate_recovery::helper::mark_current_process();
}

#[cfg(feature = "sdk")]
fn mcp(args: &[String]) -> ExitCode {
    keymate_mcp::cli::main(args)
}

#[cfg(not(feature = "sdk"))]
fn mcp(_args: &[String]) -> ExitCode {
    eprintln!("KeyMate: this build has no seat support, so --mcp is unavailable.");
    ExitCode::from(2)
}

#[cfg(feature = "sdk")]
fn relay(args: &[String]) -> ExitCode {
    keymate_remote::relay::cli_main(args)
}

#[cfg(not(feature = "sdk"))]
fn relay(_args: &[String]) -> ExitCode {
    eprintln!("KeyMate: this build has no remote support, so --relay is unavailable.");
    ExitCode::from(2)
}

#[cfg(test)]
mod tests {
    #[test]
    fn app_arguments_are_not_helper_modes() {
        let v = |s: &[&str]| s.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        assert!(super::run(&[]).is_none());
        assert!(super::run(&v(&["--safe"])).is_none());
        assert!(super::run(&v(&["--connect", "pc:47410"])).is_none());
        assert!(super::run(&v(&["-dev"])).is_none());
    }
}

/// Test builds only (`--features update-test`): one full update from the local source set in KEYMATE_UPDATE_SOURCE
/// without the UI: check, download, verify, then hand over to the detached helper and exit.
#[cfg(feature = "update-test")]
fn update_selftest() -> ExitCode {
    use keymate_update::{check, download, install, manifest};
    let run = || -> Result<(), String> {
        let dd = keymate_core::config::data_dir();
        let cur = check::Current::this_build();
        let mut prefs = keymate_update::prefs::Prefs::default();
        let check::Outcome::Available(m) = check::check(&dd, &mut prefs, &cur)? else {
            return Err("no update available".into());
        };
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let plan = install::plan(&exe, &dd)?;
        let asset = manifest::select_asset(
            &m,
            manifest::current_os(),
            manifest::current_arch(),
            plan.kind.asset_kind(),
        )
        .ok_or("no matching asset")?;
        let cancel = std::sync::atomic::AtomicBool::new(false);
        let path = download::fetch_asset(
            &download::stage_dir(&dd, m.build),
            &m.tag,
            asset,
            &cancel,
            &mut |_| {},
        )?;
        install::launch_helper(&plan, &path, asset, &dd, &m.version, m.build)
    };
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("update selftest: {e}");
            ExitCode::FAILURE
        }
    }
}
