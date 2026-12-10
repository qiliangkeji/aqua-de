# Aqua DE

[中文](README.md)

Aqua DE is a macOS-style desktop environment for Linux. It is not a distribution. The goal is to make Wayland feel like macOS in the parts people actually touch: server-side window decorations with traffic lights, a menu bar, a Dock, Launchpad, Spotlight, Notification Center, Control Center, and a set of small built-in apps.

The motivation is simple: Linux has plenty of desktop environments, but few of them carry macOS's window, menu and keyboard details all the way through. Aqua DE rebuilds those details on Wayland instead of skinning an existing desktop.

The project is written mostly in Rust. The UI is built on iced, and the compositor is based on niri. It targets Debian-based live images and virtual machines; user data can live on a separate state disk, and falls back to memory when none is found. It is still under active development; features and hardware support are improving continuously.

## What is in the repository

| Path | Purpose |
| --- | --- |
| `shell/aqua-shell` | The desktop shell: menu bar, Dock, window management, Spotlight, Launchpad, notifications, Control Center, first-boot setup, and all built-in apps |
| `shell/aqua-ui` | Custom widgets: buttons, icons, glass materials, layout helpers |
| `shell/aqua-theme` | Colors, type scale, spacing and other visual tokens |
| `shell/aqua-niri` | niri IPC types, protocol and client wrapper |
| `crates/aqua-layer` | layer-shell runtime: puts each shell surface on a Wayland layer and handles input, frame timing and software rasterization |
| `crates/aqua-services` | Session services: accounts, network, Bluetooth, power, clipboard, notifications, printing, scanning |
| `crates/aqua-bridge` | Bridge between the shell and the services |
| `crates/aqua-mountd` | Removable media auto-mounting |
| `crates/aqua-logind` | Session and power management |
| `crates/aqua-indexd` | File index used by Spotlight |
| `crates/aqua-portal` | xdg-desktop-portal backend for screenshots, screencasting and similar |
| `crates/aqua-uinject` | uinput injection for acceptance tests |
| `components/ustan` | Package installer for `.deb` files and similar |
| `compositor/` | niri window-decoration patches, manifest and notes |
| `tools/` | rootfs, initramfs and ISO build scripts, plus session helpers |
| `assets/` | Icons, fonts, wallpapers and boot artwork |

## Design decisions

**Window decorations live in the compositor.** On macOS, the title bar and traffic lights are drawn by the window manager, and clients only provide content. niri is client-side-decoration only, so this project carries a patch that reserves space for a title bar, treats the top strip as a title bar in hit testing, closes on red, hides built-in windows in the Dock on yellow (real windows cannot be minimized yet), and toggles full width or restores floating size on green. Every Wayland app gets the same frame, whether it wants one or not.

**The shell is made of layer-shell surfaces, not regular windows.** The menu bar, Dock, wallpaper, notifications and Spotlight are separate layer surfaces, with stacking and input regions controlled by layer rules. This is more moving parts than drawing everything in one big window, but it gives correct stacking, exclusive zones and multi-output behavior.

**Rendering runs on vello-cpu.** Many target machines are VMs or cloud hosts without `/dev/dri`, so Vulkan is not available. CPU rendering is slower, but it runs, and it keeps partial redraw and damage handling under our control. The trade-off is that animations and blur have to be used sparingly.

**Services are separate processes.** Network, power, mounting, indexing and portal functionality live in `crates/aqua-*` and talk to the shell over D-Bus or a small IPC protocol. A shell crash does not take down the whole session, and services can be tested on their own.

## Built-in software

The shell includes Finder (file manager), System Settings, TextEdit, Preview, Photos, Calculator, Calendar, Notes, Screenshot, Emoji & Symbols, and Shelf. They are compiled into the `aqua-shell` binary rather than shipped as separate executables.

The terminal is `foot`. ElyOffice is included in the image for office documents. The package installer is ustan. The rest of the system uses CUPS for printing, SANE for scanning, PipeWire for audio and screen capture, NetworkManager, BlueZ and UPower.

## Building and running

Development build:

```bash
cargo build --release -p aqua-shell
cargo test
```

The iced dependency points at the `aqua-de` branch of `qiliangkeji/iced-master`, so the first build needs access to GitHub. The platform-independent part of `aqua-layer` can be checked on Windows with `cargo check -p aqua-layer --lib`; actually putting surfaces on screen requires Linux, Wayland and niri.

Building an image:

```bash
AQUA_BUILDER=user@build-host bash tools/sync.sh
# on the build host
bash /build/mk-iso.sh <version>
```

`tools/sync.sh` only copies source and build inputs; compilation and packaging happen on the build host. `tools/mk-iso.sh` prepares a Debian rootfs, builds the shell and services, installs the boot theme, and produces a bootable ISO.

## Status

- Linux/Wayland only. There is no X11 session.
- Development happens mostly in VMs and on a small number of physical machines. GPU, audio, fingerprint and some wireless support depend on the kernel and niri.
- The built-in apps cover light everyday work. Heavier documents, spreadsheets and presentations are left to ElyOffice.
- Image updates, rollback and first-boot setup are implemented, but details are still being fixed.
- The project is released under the GPLv3 license (see [LICENSE](LICENSE)).
