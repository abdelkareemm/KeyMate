# Optional isolation integration

Shared Desktop remains the default and does not depend on virtual machines. Guest isolation is optional and cannot correct a host application's single global keyboard focus by itself.

`KeyMate.exe --recovery --isolation-status` checks whether Windows Sandbox and VMConnect executables exist. This is prerequisite discovery, not proof the features are enabled or licensed. `KeyMate.exe --recovery --sandbox guest.wsb` writes a supported Windows Sandbox configuration with network, clipboard, microphone, camera and printer redirection disabled. Add `--clipboard` only when intentional host/guest clipboard sharing is desired. Double-click the .wsb file to launch after prerequisites are installed by the machine owner.

Sandbox requires a supported Pro/Enterprise/Education Windows edition, enabled virtualization, sufficient memory and the optional Windows Sandbox feature. Guest state is discarded on close. KeyMate does not enable Windows features or change firmware settings automatically. Configuration generation and parsing can be verified without a guest; actual launch remains conditional on the host.

The Sandbox window has a separate guest operating-system focus context, but its host window still receives ordinary host input. The .wsb format does not offer independent dedicated USB keyboard/mouse assignment. Therefore this integration is not a working exclusive multi-seat backend.

Hyper-V enhanced sessions provide supported guest clipboard, display and selected device redirection. They require an installed, legitimately licensed guest and compatible Remote Desktop Services. Supported redirection is device/class dependent; dedicated HID passthrough is not guaranteed. KeyMate does not patch session or licensing restrictions and does not install USB filters. Host/guest exclusive physical HID ownership remains unavailable in this build.

Sources: [Sandbox configuration](https://learn.microsoft.com/en-us/windows/security/application-security/application-isolation/windows-sandbox/windows-sandbox-configure-using-wsb-file), [Sandbox prerequisites](https://learn.microsoft.com/en-us/windows/security/application-security/application-isolation/windows-sandbox/windows-sandbox-install/), [Hyper-V local resources](https://learn.microsoft.com/en-us/windows-server/virtualization/hyper-v/learn-more/Use-local-resources-on-Hyper-V-virtual-machine-with-VMConnect).

