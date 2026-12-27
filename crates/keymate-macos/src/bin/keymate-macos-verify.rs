//! Native diagnostics. Input posting requires an explicit PID, text and confirmation flag.
#[cfg(target_os = "macos")]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    use keymate_core::backend::{
        DeviceCaptureBackend, Point, TargetAction, TargetRouterBackend, WindowTarget,
    };
    let args: Vec<String> = std::env::args().collect();
    let arg = |name: &str| {
        args.iter()
            .position(|a| a == name)
            .and_then(|i| args.get(i + 1))
    };
    for (permission, granted) in keymate_macos::permissions::all() {
        println!(
            "{}: {} ({})",
            permission.name(),
            granted,
            permission.settings_url()
        );
    }
    if keymate_macos::permissions::input_monitoring() {
        let service = keymate_macos::RawInputService::start_with(None)?;
        std::thread::sleep(std::time::Duration::from_millis(250));
        for device in service.enumerate()? {
            println!(
                "{:?} {:?} {}",
                device.kind, device.isolation, device.persistent_id
            );
        }
        println!(
            "Secure Input / interception paused: {}",
            service.keyboard_paused()
        );
    }
    let mut router = keymate_macos::backend::TargetRouter;
    if let (Some(x), Some(y)) = (arg("--x"), arg("--y")) {
        let point = Point {
            x: x.parse()?,
            y: y.parse()?,
        };
        println!("Hit target: {:?}", router.hit_test(point)?);
        println!(
            "Semantic control: {:?}",
            router.control_at(point)?.map(|(_, kind)| kind)
        );
    }
    if let (Some(pid), Some(text)) = (arg("--pid"), arg("--text")) {
        if !args.iter().any(|a| a == "--confirm-background-input") {
            return Err(
                "Add --confirm-background-input to post text to the selected test application"
                    .into(),
            );
        }
        let result = router.dispatch_background(
            WindowTarget {
                window: 0,
                pid: pid.parse()?,
            },
            None,
            TargetAction::Text(text),
        )?;
        println!("Text dispatch: {result:?}; verify receipt in the target application manually");
    }
    Ok(())
}
#[cfg(not(target_os = "macos"))]
fn main() {
    eprintln!("Run keymate-macos-verify on macOS.");
}
