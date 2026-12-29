//! Development/test build of the recovery commands. Not shipped: users run `KeyMate.exe --recovery ...`.
//! scripts/test-recovery-rust.ps1 stages it next to a crash fixture named KeyMate.exe.

fn main() -> std::process::ExitCode {
    keymate_recovery::cli_main(&std::env::args().skip(1).collect::<Vec<_>>())
}
