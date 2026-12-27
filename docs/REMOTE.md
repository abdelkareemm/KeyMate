# Remote participants

A person on another computer on a reachable local, VPN or Internet network can join a KeyMate desktop. They see the screen in
**Remote Desktop** in the main KeyMate app (or the optional **KeyMate.Remote.exe** viewer) and, if the person at the PC allows it, get their own coloured pointer and their own keyboard
target, exactly like a local person with their own mouse and keyboard.

## Hosting (the PC running KeyMate)

1. Settings are off by default. On **Collaboration**, turn on **Allow AI agents and remote seats**.
2. Under **Remote people**, choose the access (View only, Pointer only, Pointer and keyboard) and click
   **Invite remote person**. KeyMate shows the address (for example `192.168.1.20:47411`) and a 6-digit code.
3. Tell the other person the address and code (in person or by phone). The code works **once** and expires after
   10 minutes; five wrong codes cancel it.
4. When they connect, KeyMate asks **Remote person wants to join** with their name and address. Pick the access and
   click **Approve** or **Deny**. Nothing is sent before you approve. With pointer access the seat pipe adds them as
   a seat ("Name (remote)") with its own colour.
5. While someone is connected, an orange **Remote: Name** badge stays in the KeyMate window and their pointer is
   drawn with their name. You can change their access or **Remove** them on the Collaboration page.

Everyone is disconnected when you stop sharing, press **Ctrl+Alt+F11**, turn the setting off or close KeyMate.

The first time KeyMate listens, Windows Firewall asks whether to allow it. Allow **Private networks** only. The
per-user installer cannot add a firewall rule (that needs administrator rights), so without this the other computer
cannot connect.

## Joining (the other computer)

Open **Remote Desktop** in the main app, enter the address, the code and
your name, and click **Connect**. You can also start it with
`KeyMate.Remote.exe --connect 192.168.1.20 --code 123456 --name Sam`.

- The picture scales to the window. Your pointer moves your seat's pointer while it is over the picture; clicks,
  drags and the wheel go to the window under it.
- With keyboard access, typing goes to the window you last clicked (your own keyboard target), not to the host
  person's window. Ctrl/Alt shortcuts are sent as key chords; text is sent as Unicode, so your own keyboard layout
  works. The Windows key is never sent. Ctrl+V on the viewer types the text from *your* clipboard.
- The status bar shows the host, your access, frames per second, bandwidth and round-trip time.

## Security

- **Pairing**: SPAKE2 (Ed25519 group) with the 6-digit code as the password, so the code is never sent and a
  network observer cannot test codes offline. Each guess needs a live connection; five wrong guesses revoke the
  invite. Without an active invite the host still runs the handshake with a random code, so it does not reveal
  whether an invite exists.
- **Encryption**: keys from HKDF-SHA256 over the SPAKE2 secret and both handshake messages, one key per direction,
  ChaCha20-Poly1305 with counter nonces. Tampered, replayed, reordered or truncated records end the connection.
- **Network**: by default only private-network addresses (10/8, 172.16/12, 192.168/16, 169.254/16, loopback, IPv6
  unique/link-local) are accepted. At most 8 connections; the handshake must finish within 10 seconds.
- **Approval**: every connection needs the host's approval; the remote person never gets more access than granted.
  Lowering access releases any keys or buttons they hold. The Windows keys are blocked so a remote person cannot open
  the Start menu or lock the PC.
- Names are sanitised; no remote input content is logged (only "joined", "left", "wrong code").

## Limits (honest)

- Direct Internet/VPN hosting is opt-in on Collaboration. Use a reachable address and TCP port. Behind NAT or CGNAT, configure the optional self-hosted relay; see [relay setup](REMOTE-RELAY.md). No public relay is supplied by default.
- Screen capture uses GDI (works in every session, including over Remote Desktop) and JPEG frames of up to
  1600 px wide at up to 15 fps. Unchanged screens are not resent. It is good for working together on documents and
  apps, not for video or games.
- No audio, no file transfer, no clipboard sync (pasting types text instead).
- One stream shows the whole virtual screen (all monitors); there is no per-monitor selection yet.
- Windows that block screen capture (DRM video, some password prompts) appear black, and elevated (administrator)
  windows ignore the remote seat's input, as for every KeyMate seat.
- The remote person's pointer and keys go through the KeyMate router, so they work only while sharing is on.

## Testing

`cargo test -p keymate-remote` runs the handshake, encryption and framing unit tests (wrong code rejected,
tampered/replayed/reordered records rejected, oversized records refused) and loopback host↔client tests on
127.0.0.1 with a recording seat (approval, frames, input, Windows-key block, permission changes, kick, revoke after
five wrong codes, deny, stop all). `cargo run -p keymate-remote --example demo_host` streams the screen to the
viewer without injecting input, for trying the viewer.
