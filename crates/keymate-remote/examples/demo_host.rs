//! Streams this screen to the KeyMate Remote Desktop page without injecting anything: prints the code, auto-approves the
//! first person with full access and logs the input it receives. For trying the viewer.
//!
//! `cargo run -p keymate-remote --example demo_host [port]`

use std::sync::Arc;
use std::time::Duration;

use keymate_remote::host::{Host, HostConfig, SeatInput, SeatSink};
use keymate_remote::proto::Permission;

struct Print;

impl SeatSink for Print {
    fn apply(&mut self, input: &SeatInput) -> Result<(), String> {
        println!("input: {input:?}");
        Ok(())
    }
    fn color(&self) -> Option<String> {
        Some("#30A46C".into())
    }
}

fn main() {
    let port = std::env::args()
        .nth(1)
        .and_then(|p| p.parse().ok())
        .unwrap_or(keymate_remote::DEFAULT_PORT);
    let cfg = HostConfig {
        port,
        ..HostConfig::default()
    };
    let host = Host::start(
        cfg,
        Arc::new(|_n: &str| Ok(Box::new(Print) as Box<dyn SeatSink>)),
    )
    .expect("listen");
    let inv = host.invite(Permission::FullInput);
    println!("listening on port {} code {}", host.port(), inv.code);
    loop {
        for p in host.pending() {
            println!("approving {}", p.name);
            host.approve(p.id, Permission::FullInput);
        }
        for e in host.take_events() {
            println!("event: {e:?}");
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}
