# KeyMate programs

Connect to another PC from **Remote Desktop** in the main KeyMate app. Hosting stays on **Collaboration → Remote people**. The optional standalone viewer uses the same connection screen.

| Program | When you run it |
|---|---|
| KeyMate.exe / KeyMate.app | Dashboard, local sharing, remote hosting and remote desktop viewer. |
| KeyMate.Remote.exe / KeyMate Remote.app | Optional standalone viewer; no longer required for connecting. |
| KeyMate.Mcp.exe | Configure in your agent client to expose approved KeyMate seats through MCP. |
| KeyMate.Relay.exe | Optional self-hosted TCP relay on a reachable server for peers behind NAT. See [relay setup](REMOTE-RELAY.md). |
| keymate-sample-whiteboard | Separate SDK demonstration app, not required for normal sharing. |
| KeyMate.Recovery.exe | The main app launches its watchdog automatically. Its recovery and isolation-status CLI commands can also be run manually. |
| KeyMate.AutomationHost.exe | Automatically launched and stopped for accessibility actions. |
| KeyMate.Hook32Host.exe | Automatically managed helper for Windows 32-bit applications. |
| KeyMate.Hook64.dll / KeyMate.Hook32.dll | Automatically loaded routing components, not applications to launch. |
| keymate-e2e | Developer-only functional, compatibility, isolation, performance and stress checks. |

Keep automatically managed helpers beside the application in the release folder. macOS capabilities and packaging differ; see MACOS.md. Remote audio, file transfer, and arbitrary rich clipboard synchronization are not currently provided.
