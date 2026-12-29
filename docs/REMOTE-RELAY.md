# Optional self-hosted relay

Run `KeyMate.exe --relay 0.0.0.0:47412` (or, without building the app, `cargo run -p keymate-remote --bin keymate-relay -- 0.0.0.0:47412`) on a publicly reachable server. Permit inbound TCP 47412 on that server. Both desktops connect outbound to the relay; they do not require inbound router forwarding. The relay listens only on loopback when no bind argument is supplied. Press Enter to stop it.

Choose the relay endpoint in the hosting app, create an invite, and wait for **Relay ready**. Give the viewer the `relay://host:47412/room` address plus the separate six-digit pairing code. Existing pairing, host approval, permission limits, and emergency disconnect remain in force. No hosted service is included or deployed.

The relay forwards opaque bytes and cannot decode desktop records. Its endpoint, rendezvous identifiers, peer IPs, byte counts and traffic timing are not hidden from network observers or the relay operator. Rendezvous identifiers are not authentication credentials: the separate end-to-end pairing code and host approval authorize access. Keep using an authenticated channel to exchange invitations.

Defaults bound the server to 128 accepted connections, 64 waiting rooms, a five-second registration deadline, a 60-second waiting-room lifetime and a 60-second tunnel idle timeout. Streams are copied with bounded buffers; stopping the relay closes active sockets. The host retries an interrupted rendezvous while an invitation exists. An interrupted desktop session must be joined again with a new invite.

Direct Internet connections are also supported when the host explicitly allows public peers (`HostConfig.lan_only = false`). Use a reachable IPv4/IPv6 address or DNS name. Public IPv4 hosting commonly requires TCP 47411 port forwarding and a matching firewall rule. LAN-only remains the default. A VPN works when its routing and firewall permit the connection. Relay access still requires outbound TCP to the configured server; blocked networks and captive portals cannot be guaranteed to work.
