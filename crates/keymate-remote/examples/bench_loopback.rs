//! Measures the frame pipeline on this PC over 127.0.0.1: starts a host that streams the desktop (no input is
//! injected), joins it as a viewer, auto-approves, and reports decoded frames per second and kbit/s.
//!
//! `cargo run --release -p keymate-remote --example bench_loopback [fps] [seconds] [max_width]`

use std::sync::Arc;
use std::time::{Duration, Instant};

use keymate_remote::client::{self, ClientEvent};
use keymate_remote::host::{Host, HostConfig, SeatInput, SeatSink};
use keymate_remote::proto::Permission;

struct Null;

impl SeatSink for Null {
    fn apply(&mut self, _input: &SeatInput) -> Result<(), String> {
        Ok(())
    }
}

fn main() {
    let arg = |n: usize, d: u32| {
        std::env::args()
            .nth(n)
            .and_then(|v| v.parse().ok())
            .unwrap_or(d)
    };
    let (fps, secs, width) = (arg(1, 60), arg(2, 8), arg(3, 1600));
    let cfg = HostConfig {
        port: 0,
        bind: std::net::Ipv4Addr::LOCALHOST.into(),
        fps,
        max_width: width as i32,
        ..HostConfig::default()
    };
    let host = Host::start(
        cfg,
        Arc::new(|_n: &str| Ok(Box::new(Null) as Box<dyn SeatSink>)),
    )
    .expect("listen");
    let inv = host.invite(Permission::ViewOnly);
    let addr = format!("127.0.0.1:{}", host.port());
    let c = client::connect(&addr, &inv.code, "Bench", Duration::from_secs(5)).expect("connect");
    let pending = loop {
        if let Some(p) = host.pending().into_iter().next() {
            break p;
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    host.approve(pending.id, Permission::ViewOnly);
    let (mut frames, mut bytes, mut size) = (0u32, 0usize, (0, 0));
    let mut start = None;
    let end = Instant::now() + Duration::from_secs(secs as u64 + 2);
    while Instant::now() < end {
        let Ok(ev) = c.events.recv_timeout(Duration::from_millis(200)) else {
            continue;
        };
        if let ClientEvent::Frame {
            width,
            height,
            bytes: b,
            ..
        } = ev
        {
            let t0 = *start.get_or_insert_with(Instant::now);
            if t0.elapsed() > Duration::from_secs(secs as u64) {
                break;
            }
            frames += 1;
            bytes += b;
            size = (width, height);
        }
    }
    let el = start.map_or(1.0, |t| t.elapsed().as_secs_f64());
    println!(
        "host fps cap {fps}, {}x{}: {:.1} decoded fps, {:.0} kbit/s ({} frames in {:.1}s)",
        size.0,
        size.1,
        frames as f64 / el,
        bytes as f64 * 8.0 / 1000.0 / el,
        frames,
        el
    );
    c.input.disconnect();
    host.stop_all("bench done");
}
