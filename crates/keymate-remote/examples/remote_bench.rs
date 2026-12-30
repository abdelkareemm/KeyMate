//! `cargo run --release -p keymate-remote --example remote_bench [seconds]`: the Remote Desktop benchmark matrix.
//! `remote_bench seconds one <h264|jpeg> <rtt_ms> <link_kbps> <view_w> <view_h> [max_kbps]` runs one scenario.
use keymate_remote::bench::{run, run_matrix, BenchOpts};

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let seconds = a.get(1).and_then(|s| s.parse().ok()).unwrap_or(8);
    if a.get(2).map(String::as_str) == Some("one") {
        let n = |i: usize| a.get(i).and_then(|s| s.parse::<u32>().ok()).unwrap_or(0);
        let codec = a.get(3).cloned().unwrap_or_else(|| "h264".into());
        let o = BenchOpts {
            seconds,
            rtt_ms: n(4),
            bandwidth_kbps: n(5),
            codecs: if codec == "h264" {
                vec!["h264".into(), "jpeg".into()]
            } else {
                vec!["jpeg".into()]
            },
            fps: 60,
            view: (n(6), n(7)),
            decode: true,
            max_kbps: n(8),
            ..BenchOpts::default()
        };
        match run(&o) {
            Ok(r) => println!("{}", r.line(&o)),
            Err(e) => println!("failed: {e}"),
        }
        return;
    }
    for (o, r) in run_matrix(seconds) {
        match r {
            Ok(r) => println!("{}", r.line(&o)),
            Err(e) => println!("rtt {} ms, link {} k: {e}", o.rtt_ms, o.bandwidth_kbps),
        }
    }
}
