//! KeyMate.Recovery.exe entry point. See `keymate_recovery::USAGE`.
#![cfg_attr(not(test), windows_subsystem = "console")]

use keymate_recovery::{paths, recover, report, restore, RecoveryError, USAGE};
use std::path::PathBuf;
use std::process::ExitCode;

fn emit<T: serde::Serialize>(value: &T, human: &str, json: bool, healthy: bool) -> ExitCode {
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(value).unwrap_or_else(|_| "{}".into())
        );
    } else {
        println!("{human}");
    }
    if healthy {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    }
}

fn run(args: &[String]) -> Result<ExitCode, RecoveryError> {
    let json = args.iter().any(|a| a.eq_ignore_ascii_case("--json"));
    let has = |f: &str| args.iter().any(|a| a.eq_ignore_ascii_case(f));
    let cmd = args
        .first()
        .map(|s| s.to_ascii_lowercase())
        .ok_or(RecoveryError::Usage)?;
    match cmd.as_str() {
        "--recover" => {
            let keep = has("--keep-app");
            let r = recover("manual --recover", !keep, true, !keep, 0);
            let healthy = r.healthy();
            Ok(emit(&r, &r.human(), json, healthy))
        }
        "--uninstall" => {
            let mut r = recover("msi --uninstall", true, true, true, 0);
            keymate_recovery::uninstall::cleanup(&mut r);
            Ok(emit(&r, &r.human(), json, true))
        }
        "--restore-input" => {
            let r = recover("manual --restore-input", false, true, false, 0);
            let healthy = r.healthy();
            Ok(emit(&r, &r.human(), json, healthy))
        }
        "--status" => {
            let s = keymate_recovery::status();
            let healthy = s.cursor_state != "hidden" && !s.cursor_marker;
            Ok(emit(&s, &s.human(), json, healthy))
        }
        "--watch" => {
            let pid: u32 = args
                .get(1)
                .and_then(|s| s.parse().ok())
                .ok_or(RecoveryError::Usage)?;
            let hb = args
                .get(2)
                .filter(|s| !s.starts_with("--"))
                .map(PathBuf::from);
            let ticks = match args.get(3).filter(|s| !s.starts_with("--")) {
                Some(s) => Some(s.parse::<i64>().map_err(|_| RecoveryError::Usage)?),
                None => None,
            };
            let out = keymate_recovery::watch(pid, hb.as_deref(), ticks)?;
            if let Some(r) = &out.report {
                if json {
                    println!("{}", serde_json::to_string_pretty(r).unwrap_or_default());
                } else if out.hung {
                    println!("Unresponsive KeyMate stopped; normal input restored.");
                } else {
                    println!("KeyMate exited unexpectedly; normal input restored.");
                }
            }
            Ok(ExitCode::SUCCESS)
        }
        "--safe-mode" | "--safe" => {
            let (r, pid) = keymate_recovery::safe_mode()?;
            Ok(emit(
                &r,
                &format!("{}\nKeyMate started in safe mode (pid {pid}).", r.human()),
                json,
                true,
            ))
        }
        "--reset" => {
            match keymate_recovery::reset_settings()? {
                Some(p) => println!(
                    "Settings preserved as a dated backup ({}); next launch uses defaults.",
                    p.display()
                ),
                None => println!("No saved settings; KeyMate already uses defaults."),
            }
            Ok(ExitCode::SUCCESS)
        }
        "--isolation-status" => {
            let sys = PathBuf::from(
                std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into()),
            )
            .join("System32");
            println!(
                "Windows Sandbox: {}",
                if sys.join("WindowsSandbox.exe").exists() {
                    "available"
                } else {
                    "not installed"
                }
            );
            println!(
                "Hyper-V VM Connect: {}",
                if sys.join("vmconnect.exe").exists() {
                    "available"
                } else {
                    "not installed"
                }
            );
            println!(
                "KeyMate shares one Windows desktop; it is not a security boundary. Use a sandbox or VM for untrusted users."
            );
            Ok(ExitCode::SUCCESS)
        }
        "--sandbox" => {
            let out = args
                .get(1)
                .filter(|s| s.to_ascii_lowercase().ends_with(".wsb"))
                .ok_or(RecoveryError::Usage)?;
            std::fs::write(
                out,
                keymate_recovery::sandbox_configuration(has("--clipboard")),
            )?;
            println!("Wrote {out}. Networking, audio/video input, printers and clipboard (unless --clipboard) are disabled.");
            Ok(ExitCode::SUCCESS)
        }
        "--self-test" => {
            let (pass, total, fails) = keymate_recovery::self_test();
            for f in &fails {
                println!("FAIL {f}");
            }
            if pass == total {
                println!("PASS recovery self-test ({pass}/{total} checks)");
                Ok(ExitCode::SUCCESS)
            } else {
                println!("FAIL recovery self-test ({pass}/{total} checks)");
                Ok(ExitCode::from(1))
            }
        }
        _ => Err(RecoveryError::Usage),
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(c) => c,
        Err(RecoveryError::Usage) => {
            println!("{USAGE}");
            if args.is_empty() {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(2)
            }
        }
        Err(e) => {
            // Fail open: whatever went wrong, never leave the cursor hidden.
            restore::restore_cursors();
            restore::append_log(&format!("{} error {e}", report::iso_utc_now()));
            let _ = paths::data_root();
            println!("Recovery could not complete: {e}");
            ExitCode::from(1)
        }
    }
}
