# Strudel

Native Rust + GTK4 / libadwaita macOS virtual machine manager for Linux KVM (inspired by GNOME Boxes and Tart).

## Features

- **All-Rust architecture** (no shell script glue):
  - `strudel-core`: Pure, hardware-free state machine (`StrudelModel` + `Event` + `Effect`), Apple `iMac19,1` SMBIOS serial/MLB/UUID/MAC generator, OpenCore `config.plist` XML patcher, pure-Rust GPT + FAT32 EFI partition updater (`fatfs`), QEMU/QMP protocol codec, RFB 3.8 lossless framebuffer codec, Linux evdev -> QEMU XT scancode mapper, and `usbredir` virtual UVC 1.1 webcam protocol engine.
  - `strudel`: Native GTK4 / libadwaita desktop app with VM gallery, one-click new macOS wizard (direct Apple `osrecovery.apple.com` download + SHA-256 chunklist verification), live embedded RFB display widget over local Unix socket, PipeWire audio, and built-in hot-pluggable **PipeWire -> `usb-redir` Virtual UVC Camera** bridge.
- **FaceTime / Apple ID ready out of the box**:
  - Defaults to macOS 14 Sonoma (best KVM Apple ID compatibility).
  - Generates a unique `iMac19,1` SMBIOS and matching Apple-OUI MAC/ROM patched directly into OpenCore EFI.
  - Places virtual Ethernet explicitly at PCI `0x12` so OpenCore marks `en0` as `built-in`.
- **Host Preflight Diagnostics**:
  - Checks `/dev/kvm`, `kvm.ignore_msrs`, QEMU version, and PipeWire cameras/microphones, with a one-click banner action to enable `kvm.ignore_msrs=1` via `pkexec`.

## Building & Installing (Podman)

All compilation and tests run inside a Fedora 45 Podman container with named Cargo cache volumes (`strudel-cargo-home`, `strudel-target`), keeping the host clean:

```bash
just builder   # Build localhost/strudel-builder:f45 container image
just test      # Run unit tests in Podman
just install   # Build release binary and install to ~/.local/bin/strudel + GNOME app menu
```

## Usage

```bash
strudel           # Launch the GTK4 / libadwaita desktop application
strudel doctor    # Check KVM, QEMU, and PipeWire camera/microphone readiness
strudel list      # List configured macOS virtual machines
strudel smbios    # Generate a fresh iMac19,1 SMBIOS identity
```
