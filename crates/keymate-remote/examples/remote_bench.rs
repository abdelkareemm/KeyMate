//! `cargo run --release -p keymate-remote --example remote_bench [seconds]`: the Remote Desktop benchmark matrix.
use keymate_remote::bench::run_matrix;

fn main() {
    let seconds = std::env::args()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(8);
    for (o, r) in run_matrix(seconds) {
        match r {
            Ok(r) => println!("{}", r.line(&o)),
            Err(e) => println!("rtt {} ms, link {} k: {e}", o.rtt_ms, o.bandwidth_kbps),
        }
    }
}
