//! Development/server build of the relay. Users run `KeyMate.exe --relay [bind]`, which is the same code.

fn main() -> std::process::ExitCode {
    keymate_remote::relay::cli_main(&std::env::args().skip(1).collect::<Vec<_>>())
}
