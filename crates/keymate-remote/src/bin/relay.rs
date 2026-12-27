use keymate_remote::relay::{RelayServer, RelayServerConfig};
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let bind = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "127.0.0.1:47412".into())
        .parse()?;
    let relay = RelayServer::start(RelayServerConfig {
        bind,
        ..Default::default()
    })?;
    println!(
        "KeyMate relay listening on {}. Press Enter to stop.",
        relay.local_addr()
    );
    let mut line = String::new();
    std::io::stdin().read_line(&mut line)?;
    Ok(())
}
