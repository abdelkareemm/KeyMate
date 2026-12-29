//! Development/test build of the automation worker (tests/worker_e2e.rs). Not shipped: KeyMate.exe runs the same
//! code as `KeyMate.exe --automation-host`.

fn main() -> std::process::ExitCode {
    keymate_uia::host::worker_main()
}
