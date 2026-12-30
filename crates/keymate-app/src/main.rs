//! KeyMate: several people share one Windows desktop, each with their own mouse and keyboard.
#![cfg_attr(not(test), windows_subsystem = "windows")]
#![cfg_attr(not(feature = "router"), allow(dead_code))]

#[macro_use]
mod devlog;
mod app;
mod automation;
mod collab;
mod config;
mod findpointer;
mod host;
mod icon;
mod logic;
mod modes;
mod os;
#[cfg(target_os = "macos")]
mod own_input_mac;
mod ownership;
mod pages;
#[cfg(target_os = "macos")]
mod permissions;
#[cfg(windows)]
mod platform;
#[cfg(not(windows))]
#[path = "platform_unix.rs"]
mod platform;
mod platform_text;
mod power;
mod remote;
mod sdk;
#[cfg(all(feature = "router", feature = "sdk"))]
mod seat_windows;
mod seats;
#[cfg(all(windows, feature = "router", feature = "sdk"))]
mod seats_bench;
#[cfg(all(windows, feature = "router", feature = "sdk"))]
mod seats_selftest;
#[cfg(all(target_os = "macos", feature = "router", feature = "sdk"))]
mod seats_selftest_macos;
#[cfg(windows)]
mod selftest;
#[cfg(all(target_os = "macos", feature = "router"))]
mod selftest_macos;
mod theme;
mod tray;
mod updates;
mod wizard;

use std::path::PathBuf;

struct Args {
    selftest: Option<PathBuf>,
    seat_selftest: Option<(PathBuf, Option<PathBuf>)>,
    /// `--bench`: run the seat latency benchmark instead of the seat self-test; `--iterations N` sets the sample count.
    seat_bench: Option<usize>,
    theme: Option<config::Theme>,
    safe: bool,
    capture: Option<PathBuf>,
    dev: bool,
    connect: Option<String>,
    code: Option<String>,
    name: Option<String>,
}

fn parse_args(args: impl Iterator<Item = String>) -> Result<Args, String> {
    let mut a = Args {
        selftest: None,
        seat_selftest: None,
        seat_bench: None,
        theme: None,
        safe: false,
        capture: None,
        dev: false,
        connect: None,
        code: None,
        name: None,
    };
    let mut it = args.peekable();
    while let Some(arg) = it.next() {
        match arg.to_ascii_lowercase().as_str() {
            "--selftest-routing" => {
                let next = it.next_if(|n| !n.starts_with("--"));
                a.selftest = Some(
                    next.map(PathBuf::from)
                        .unwrap_or_else(|| PathBuf::from("keymate-selftest.json")),
                );
            }
            "--selftest-seats" => {
                let report = it
                    .next_if(|n| !n.starts_with("--"))
                    .map(PathBuf::from)
                    .unwrap_or_else(|| PathBuf::from("keymate-seat-selftest.json"));
                let e2e = it.next_if(|n| !n.starts_with("--")).map(PathBuf::from);
                a.seat_selftest = Some((report, e2e));
            }
            "--bench" => {
                if a.seat_bench.is_none() {
                    a.seat_bench = Some(30);
                }
            }
            "--iterations" => {
                let v = it.next().ok_or("--iterations needs a number")?;
                a.seat_bench = Some(v.parse().map_err(|_| format!("Bad --iterations '{v}'."))?);
            }
            "--theme" => {
                let v = it.next().ok_or("--theme needs Light, Dark or System")?;
                a.theme = Some(match v.to_ascii_lowercase().as_str() {
                    "light" => config::Theme::Light,
                    "dark" => config::Theme::Dark,
                    "system" => config::Theme::System,
                    _ => return Err(format!("Unknown theme '{v}'. Use Light, Dark or System.")),
                });
            }
            "--safe" => a.safe = true,
            d if devlog::is_dev_arg(d) => a.dev = true,
            "--capture" => {
                a.capture = Some(PathBuf::from(it.next().ok_or("--capture needs a folder")?))
            }
            "--connect" => {
                a.connect = Some(
                    it.next()
                        .ok_or("--connect needs host[:port] or relay://...")?,
                )
            }
            "--code" => a.code = Some(it.next().ok_or("--code needs the pairing code")?),
            "--name" => a.name = Some(it.next().ok_or("--name needs your name")?),
            other => return Err(format!("Unknown argument '{other}'.")),
        }
    }
    Ok(a)
}

/// Smallest window size (logical points) the pages are laid out for.
const MIN_SIZE: [f32; 2] = [900.0, 560.0];

fn main() -> std::process::ExitCode {
    // Helper modes (--mcp, --recovery/--watch, --automation-host, --relay) run before anything else: they are
    // separate processes of this same executable and must never open a window or take the single-instance lock.
    let raw: Vec<String> = std::env::args().skip(1).collect();
    if let Some(code) = modes::run(&raw) {
        return code;
    }
    run_app();
    std::process::ExitCode::SUCCESS
}

fn run_app() {
    let started = std::time::Instant::now();
    let args = match parse_args(std::env::args().skip(1)) {
        Ok(a) => a,
        Err(e) => {
            platform::attach_console();
            let prog = if cfg!(windows) {
                "KeyMate.exe"
            } else {
                "KeyMate"
            };
            eprintln!("KeyMate: {e}\nUsage: {prog} [-dev] [--safe] [--theme Light|Dark|System] [--selftest-routing <report.json>] [--selftest-seats <report.json> [keymate-e2e.exe]] [--capture <folder>] [--connect <host[:port]> [--code <code>] [--name <name>]]\n       {prog} --mcp [--name N] [--remote A --code C] | --recovery <command> | --recover | --restore-input | --status | --relay [bind]");
            std::process::exit(2);
        }
    };
    if args.dev {
        devlog::enable();
        dev!(
            "start",
            "arguments: {:?}",
            std::env::args().skip(1).collect::<Vec<_>>()
        );
    }
    if let Some(report) = args.selftest {
        platform::attach_console();
        #[cfg(windows)]
        std::process::exit(selftest::run(&report));
        #[cfg(all(target_os = "macos", feature = "router"))]
        std::process::exit(selftest_macos::run(&report));
        #[cfg(not(any(windows, all(target_os = "macos", feature = "router"))))]
        {
            eprintln!("KeyMate: the routing self-test drives Windows test windows; on this OS run `cargo test` and the live checks in docs/TESTING.md. Report not written: {}", report.display());
            std::process::exit(2);
        }
    }
    if let Some((report, _e2e)) = args.seat_selftest {
        platform::attach_console();
        #[cfg(all(windows, feature = "router", feature = "sdk"))]
        std::process::exit(match args.seat_bench {
            Some(n) => seats_bench::run(&report, _e2e, n.max(3)),
            None => seats_selftest::run(&report, _e2e),
        });
        #[cfg(all(target_os = "macos", feature = "router", feature = "sdk"))]
        {
            if args.seat_bench.is_some() {
                eprintln!("KeyMate: the seat bench (--bench) drives Windows test windows; on macOS run --selftest-seats without it.");
                std::process::exit(2);
            }
            std::process::exit(seats_selftest_macos::run(&report));
        }
        #[cfg(not(any(
            all(windows, feature = "router", feature = "sdk"),
            all(target_os = "macos", feature = "router", feature = "sdk")
        )))]
        {
            eprintln!(
                "KeyMate: this build has no seat support ({})",
                report.display()
            );
            std::process::exit(2);
        }
    }
    let _instance = if args.capture.is_none() {
        match platform::SingleInstance::acquire() {
            Some(g) => Some(g),
            None => {
                dev!(
                    "start",
                    "KeyMate is already running; showing that window instead."
                );
                return;
            }
        }
    } else {
        None
    };
    std::panic::set_hook(Box::new(|info| {
        host::emergency_restore();
        dev!("crash", "{info}");
        let _ = std::fs::write(config::data_dir().join("last-crash.txt"), info.to_string());
    }));
    let icon = egui_icon();
    let mut size = [1280.0, 860.0];
    let mut min = MIN_SIZE;
    if args.capture.is_some() {
        // Visual QA: KEYMATE_CAPTURE_SIZE=WxH captures at another window size (down to MIN_SIZE).
        if let Some((w, h)) = std::env::var("KEYMATE_CAPTURE_SIZE")
            .ok()
            .and_then(|v| {
                v.split_once('x')
                    .map(|(w, h)| (w.parse::<f32>(), h.parse::<f32>()))
            })
            .and_then(|(w, h)| Some((w.ok()?, h.ok()?)))
        {
            size = [w.max(MIN_SIZE[0]), h.max(MIN_SIZE[1])];
            min = size;
        }
    }
    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_title(platform::WINDOW_TITLE)
            .with_inner_size(size)
            .with_min_inner_size(min)
            .with_icon(icon),
        renderer: eframe::Renderer::Glow,
        multisampling: 0,
        depth_buffer: 0,
        stencil_buffer: 0,
        hardware_acceleration: eframe::HardwareAcceleration::Preferred,
        ..Default::default()
    };
    let opts = app::Options {
        theme: args.theme,
        safe: args.safe,
        capture: args.capture,
        connect: args.connect.map(|addr| app::Connect {
            addr,
            code: args.code,
            name: args.name,
        }),
    };
    dev!(
        "start",
        "opening the main window ({}x{} logical points)",
        size[0],
        size[1]
    );
    let result = eframe::run_native(
        platform::WINDOW_TITLE,
        options,
        Box::new(move |cc| Ok(Box::new(app::App::new(cc, opts, started)))),
    );
    host::emergency_restore();
    dev!(
        "exit",
        "window closed; input restored ({:?})",
        result.as_ref().map(|_| ())
    );
    if let Err(e) = result {
        platform::confirm_error(
            "KeyMate could not start",
            &format!("The window could not be created: {e}"),
        );
        std::process::exit(1);
    }
}

fn egui_icon() -> eframe::egui::IconData {
    let n = 64u32;
    eframe::egui::IconData {
        rgba: icon::icon_rgba(n),
        width: n,
        height: n,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(v: &[&str]) -> Result<Args, String> {
        parse_args(v.iter().map(|s| s.to_string()))
    }

    #[test]
    fn arguments() {
        let a = parse(&[
            "--selftest-routing",
            "out.json",
            "--theme",
            "dark",
            "--safe",
        ])
        .unwrap();
        assert_eq!(a.selftest, Some(PathBuf::from("out.json")));
        assert_eq!(a.theme, Some(config::Theme::Dark));
        assert!(a.safe);
        assert_eq!(
            parse(&["--selftest-routing"]).unwrap().selftest,
            Some(PathBuf::from("keymate-selftest.json"))
        );
        assert!(parse(&["--theme", "neon"]).is_err());
        assert!(parse(&["--bogus"]).is_err());
        assert!(parse(&["-dev"]).unwrap().dev);
        assert!(parse(&["--DEV", "--safe"]).unwrap().dev);
        assert!(!parse(&["--safe"]).unwrap().dev);
        assert_eq!(
            parse(&["--capture", "x"]).unwrap().capture,
            Some(PathBuf::from("x"))
        );
    }
}
