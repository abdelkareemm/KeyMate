//! `KeyMate.Mcp.exe` — stdio MCP server that gives an AI agent (Claude Code, Codex, any MCP client) its own
//! KeyMate seat. Add it with `claude mcp add keymate -- "C:\...\KeyMate\KeyMate.Mcp.exe"`.
//!
//! It connects to the running KeyMate lazily, on the first tool call, and registers a seat; KeyMate shows the
//! person at the PC an Approve / Deny prompt. Nothing happens unless "Allow AI agents and remote seats" is on.

mod remote_seat;

#[cfg(windows)]
mod live {
    use keymate_ipc::seat::{SeatButton, SeatKind, SeatRect, SeatStatus, SeatWindow};
    use keymate_ipc::{SeatClient, SeatError};
    use keymate_mcp::Seat;
    use std::time::Duration;

    pub struct LiveSeat {
        pub name: String,
        pub kind: SeatKind,
        client: Option<SeatClient>,
    }

    impl LiveSeat {
        pub fn new(name: String, kind: SeatKind) -> LiveSeat {
            LiveSeat {
                name,
                kind,
                client: None,
            }
        }

        fn client(&mut self) -> Result<&mut SeatClient, String> {
            if self.client.is_none() {
                let mut c =
                    SeatClient::connect(Duration::from_secs(3)).map_err(|e| e.to_string())?;
                eprintln!(
                    "keymate-mcp: asking KeyMate to approve seat \"{}\"",
                    self.name
                );
                let info = c
                    .register(&self.name, self.kind, Duration::from_secs(125))
                    .map_err(|e| format!("KeyMate did not give this agent a seat: {e}"))?;
                eprintln!(
                    "keymate-mcp: seat {} approved ({}, {})",
                    info.seat, info.name, info.color
                );
                self.client = Some(c);
            }
            Ok(self.client.as_mut().expect("just set"))
        }

        fn run<T>(
            &mut self,
            f: impl FnOnce(&mut SeatClient) -> Result<T, SeatError>,
        ) -> Result<T, String> {
            let r = f(self.client()?);
            match r {
                Ok(v) => Ok(v),
                Err(e @ (SeatError::Disconnected | SeatError::Unavailable)) => {
                    // the seat is gone (KeyMate exited, the person removed it, or seats were turned off);
                    // reconnect and ask again on the next call
                    self.client = None;
                    Err(format!(
                        "{e}. The next tool call will ask KeyMate for a seat again."
                    ))
                }
                Err(e) => Err(e.to_string()),
            }
        }
    }

    impl Seat for LiveSeat {
        fn move_to(&mut self, x: i32, y: i32) -> Result<(), String> {
            self.run(|c| c.move_to(x, y))
        }
        fn button(&mut self, b: SeatButton, down: bool) -> Result<(), String> {
            self.run(|c| c.button(b, down))
        }
        fn click(&mut self, b: SeatButton, count: u32) -> Result<(), String> {
            self.run(|c| c.click(b, count))
        }
        fn wheel(&mut self, d: i32, h: bool) -> Result<(), String> {
            self.run(|c| c.wheel(d, h))
        }
        fn key(&mut self, vk: u16, down: bool) -> Result<(), String> {
            self.run(|c| c.key(vk, down))
        }
        fn type_text(&mut self, t: &str) -> Result<(), String> {
            self.run(|c| c.type_text(t))
        }
        fn list_windows(&mut self) -> Result<Vec<SeatWindow>, String> {
            self.run(|c| c.list_windows())
        }
        fn claim(&mut self, h: i64) -> Result<(), String> {
            self.run(|c| c.claim(h))
        }
        fn screenshot(
            &mut self,
            rect: Option<SeatRect>,
            max_width: Option<u32>,
        ) -> Result<(Vec<u8>, SeatRect, u32, u32), String> {
            self.run(|c| c.screenshot(rect, max_width))
        }
        fn status(&mut self) -> Result<SeatStatus, String> {
            self.run(|c| c.status())
        }
        fn pause_ms(&mut self, ms: u64) {
            std::thread::sleep(Duration::from_millis(ms));
        }
    }

    impl Drop for LiveSeat {
        fn drop(&mut self) {
            if let Some(c) = self.client.take() {
                let _ = c.unregister();
            }
        }
    }
}

const HELP: &str = "KeyMate.Mcp.exe - MCP server that gives an AI agent its own KeyMate seat.

Usage: KeyMate.Mcp.exe [--name <seat name>] [--remote <host[:port]> --code <code>]

Speaks MCP (JSON-RPC) on stdin/stdout. Start it from an MCP client, for example:
  claude mcp add keymate -- \"%LOCALAPPDATA%\\Programs\\KeyMate\\KeyMate.Mcp.exe\"
KeyMate must be running with \"Allow AI agents and remote seats\" turned on (Collaboration page);
the first tool call asks the person at the PC to approve the seat.

  --name <name>   Name shown to people (default: $KEYMATE_SEAT_NAME or \"AI agent\")
  --remote <addr> Drive KeyMate on another computer through KeyMate remote instead
                  (host:port on the LAN, or relay://... for an Internet session)
  --code <code>   The pairing code shown on that computer
  --version       Print the version";

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut name = std::env::var("KEYMATE_SEAT_NAME").unwrap_or_else(|_| "AI agent".into());
    let mut remote: Option<String> = None;
    let mut code: Option<String> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" | "/?" => {
                println!("{HELP}");
                return;
            }
            "--version" => {
                println!("KeyMate.Mcp {}", env!("CARGO_PKG_VERSION"));
                return;
            }
            "--name" if i + 1 < args.len() => {
                name = args[i + 1].clone();
                i += 1;
            }
            "--remote" if i + 1 < args.len() => {
                remote = Some(args[i + 1].clone());
                i += 1;
            }
            "--code" if i + 1 < args.len() => {
                code = Some(args[i + 1].clone());
                i += 1;
            }
            other => {
                eprintln!("keymate-mcp: unknown argument {other}\n\n{HELP}");
                std::process::exit(2);
            }
        }
        i += 1;
    }
    let name = keymate_ipc::seat::clean_seat_name(&name);
    let name = if name.is_empty() {
        "AI agent".to_string()
    } else {
        name
    };
    match (remote, code) {
        (Some(addr), Some(code)) => serve(remote_seat::RemoteSeat::new(addr, code, name)),
        (None, None) => run(name),
        _ => {
            eprintln!("keymate-mcp: --remote and --code go together\n\n{HELP}");
            std::process::exit(2);
        }
    }
}

#[cfg(windows)]
fn run(name: String) {
    serve(live::LiveSeat::new(
        name,
        keymate_ipc::seat::SeatKind::Agent,
    ));
}

fn serve(seat: impl keymate_mcp::Seat) {
    use std::io::{BufRead, Write};
    let mut server = keymate_mcp::Server::new(seat);
    let stdin = std::io::stdin();
    let mut out = std::io::stdout().lock();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let reply = match serde_json::from_str::<serde_json::Value>(line) {
            Ok(serde_json::Value::Array(batch)) => {
                let replies: Vec<_> = batch.iter().filter_map(|m| server.handle(m)).collect();
                (!replies.is_empty()).then(|| serde_json::Value::Array(replies))
            }
            Ok(msg) => server.handle(&msg),
            Err(e) => Some(
                serde_json::json!({"jsonrpc": "2.0", "id": null, "error": {"code": -32700, "message": format!("parse error: {e}")}}),
            ),
        };
        if let Some(r) = reply {
            if writeln!(out, "{r}").and_then(|_| out.flush()).is_err() {
                break;
            }
        }
    }
    // stdin closed: the client ended the session; dropping the server unregisters the seat
}

#[cfg(not(windows))]
fn run(_name: String) {
    eprintln!(
        "On this OS KeyMate.Mcp only drives other computers: use --remote <addr> --code <code>"
    );
    std::process::exit(1);
}
