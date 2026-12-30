//! `cargo run --release -p keymate-remote --example viewer_bench [seconds]`: the real eframe viewer against a host on
//! 127.0.0.1 that captures a vsync-paced animation window; prints the viewer's own fps counters once a second.
use std::sync::Arc;
use std::time::Duration;

use eframe::egui;
use keymate_remote::bench::{Discard, Motion};
use keymate_remote::host::{Host, HostConfig};
use keymate_remote::proto::Permission;
use keymate_remote::viewer::Viewer;

struct App {
    viewer: Viewer,
    started: std::time::Instant,
    seconds: u64,
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE)
            .show(ctx, |_| {});
        self.viewer.show(ctx);
        if self.started.elapsed() > Duration::from_secs(self.seconds) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }
}

fn main() -> eframe::Result {
    let seconds = std::env::args()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(12);
    // keep the person's saved viewer settings out of this
    let scratch = std::env::temp_dir().join("keymate-viewer-bench");
    let _ = std::fs::create_dir_all(&scratch);
    std::env::set_var("LOCALAPPDATA", &scratch);
    std::env::set_var("KEYMATE_REMOTE_STATS", "1");
    std::env::set_var("KEYMATE_REMOTE_FORCE_FRAMES", "1");
    let _motion = Motion::start();
    let cfg = HostConfig {
        port: 0,
        bind: std::net::Ipv4Addr::LOCALHOST.into(),
        fps: 60,
        approval_timeout: Duration::from_secs(20),
        ..HostConfig::default()
    };
    let host =
        Arc::new(Host::start(cfg, Arc::new(|_: &str| Ok(Box::new(Discard) as _))).expect("host"));
    let inv = host.invite(Permission::ViewOnly);
    let h2 = host.clone();
    std::thread::spawn(move || loop {
        if let Some(p) = h2.pending().into_iter().next() {
            h2.approve(p.id, Permission::ViewOnly);
        }
        std::thread::sleep(Duration::from_millis(20));
    });
    let addr = format!("127.0.0.1:{}", host.port());
    let opts = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1280.0, 760.0])
            .with_title("KeyMate viewer bench"),
        vsync: true,
        ..Default::default()
    };
    eframe::run_native(
        "KeyMate viewer bench",
        opts,
        Box::new(move |cc| {
            let mut viewer = Viewer::load();
            viewer.prefill(
                &cc.egui_ctx,
                Some(addr),
                Some(inv.code.clone()),
                Some("bench".into()),
            );
            Ok(Box::new(App {
                viewer,
                started: std::time::Instant::now(),
                seconds,
            }))
        }),
    )
}
