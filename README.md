# Bulwark

![Static Badge](https://img.shields.io/badge/CLAUDE-VIBECODED?style=for-the-badge&logo=claude&label=VIBECODED&labelColor=%23333333&color=%23de7356)

<p align="center"><img src="data/bulwark.svg" alt="Bulwark icon: a shield with a D-pad cross" width="128"></p>

> [!WARNING]
> Bulwark is a **prototype**. Reading the controller was tested on hardware with the C++ version; the Rust rewrite
> has not been run on hardware yet. Writes need `--allow-writes`, and the tool refuses any change it cannot write
> exactly. Back up your profiles first (`bulwark-cli profile save`).

A Linux-native configuration tool for the **GameSir G7 Pro** controller: profiles, button remapping, stick and
trigger dead zones and curves, vibration and gyro settings, over USB, while the kernel driver (`xone`) keeps the
controller working as a gamepad. It was rebuilt from scratch by reverse engineering the vendor's Windows app and
its USB traffic; the protocol and profile layout are documented in [REBUILD.md](REBUILD.md).

This is the Rust rewrite of the earlier C++ prototype. Commands, options, JSON profiles, the C API and the GUI
layout are the same.

| Part | Binary / file | Use it for |
|---|---|---|
| GUI | `bulwark` | editing profiles (GTK 4 via gtk4-rs, no libadwaita) |
| CLI | `bulwark-cli` | scripts, backups, inspecting the controller |
| Library | `libbulwark.so`, `include/bulwark/bulwark.h`, `bulwark.pc` | other programs (C API, prefix `bw_`) |
| Rust crate | `bulwark-core` | other Rust programs (protocol, profile codec, USB, simulator) |

## Supported hardware

| Controller | USB id | Mode |
|---|---|---|
| GameSir G7 Pro (cable) | `3537:109B` | GIP "app mode": configuration works here |
| GameSir G7 Pro (cable) | `3537:100A` | XInput mode; Bulwark switches it to app mode the way the vendor app does |

Tested with firmware `0251`. The 2.4 GHz dongle and the other G7 models are in the device table but untested.

## What works

| Area | Read | Write |
|---|---|---|
| Profile name, vibration levels | yes | yes |
| Audio (enable, volume, mixer, mic) | yes | yes |
| Button remapping to controller buttons, keys, mouse buttons, mic mute and the Shift layer | yes | yes |
| Continuous trigger (press once to hold, again to release) | yes | yes |
| L2/R2 dead zones, curves, hair trigger | yes | yes |
| Stick dead zones, curves, output, mouse ratio/DPI, wheel mapping, direction overlap | yes | yes |
| Stick raw trajectory, invert X/Y, joystick resolution | yes | yes |
| Gyro (Aim/Tilt) activation, trigger key, horizontal source, dead zones, curves | yes | yes |
| Gyro invert: Aim Y and yaw, Tilt X and Y | yes | yes |
| Report rate (250/500/1000 Hz), swap left stick and D-pad, D-pad diagonal lock | yes | yes |
| Charging dock: auto on/off, LED brightness (`bulwark-cli dock`) | yes | yes |
| Gyro mode, Aim invert X, Tilt invert yaw | yes | no (bytes not confirmed yet) |
| Calibration of triggers, sticks, motion (`bulwark-cli calibrate`) | – | command sent as captured, not tried on hardware |
| Lighting, turbo | no | no (the vendor app does not offer them for the G7 Pro either) |

### Firmware 2.5.5

- After a session the controller returns in advanced mode (`3537:6700`), not XInput mode. Bulwark switches it
  back to app mode from either.
- The controller accepts **one change per connection** (one write block of at most 55 bytes, or one profile
  switch). Bulwark refuses anything larger before sending it, so change one setting, apply, reconnect. Profiles
  that the vendor app never saved (factory layout) need more than one block and cannot be written yet.

### 2.4 GHz dongle

Configuring through the dongle needs the root service `bulwark-dongle-guard.service` (install it with
`pkexec packaging/install-dongle-guard.sh` after `cargo build --release -p bulwark-cli`). The dongle's app mode
cannot be given to the `xone` driver: xone resets every device it binds, a reset reboots the dongle, and the two
loop forever. The service finds the dongle on whatever port it is plugged into, keeps that port reserved so no
kernel driver binds the app mode, and hands the plain gamepad identity back to the kernel.

- `bulwark-cli` and the GUI then work over the dongle as over the cable (the firmware line shows pad + dongle,
  e.g. `02550147`).
- Once in app mode the dongle stays there until it is replugged. The service then serves the pad itself as the
  virtual gamepad "GameSir G7 Pro (Bulwark)" (the same as `bulwark-cli bridge`, with the back paddles) and steps
  aside whenever Bulwark wants the pad.
- `dongle-guard --power-cycle` returns the plain gamepad by cutting the port's power instead; that drops the
  pad's radio link, and the pad took up to 2 minutes to link again.

### Back paddles for Steam Input

`bulwark-cli bridge` creates a virtual gamepad ("GameSir G7 Pro (Bulwark)") that has everything the real one has plus
L4, R4, L5, R5 (as paddles 1–4), M and Share (extra buttons). It holds the controller in app mode while it runs, so the kernel
driver's gamepad disappears and games see only the virtual one. Stop it with Ctrl+C. Rumble is passed on.

Writing a profile made by the vendor app through Bulwark gives the same bytes the vendor app writes (checked
offline against a captured profile), apart from one byte per button that Bulwark leaves untouched.

## Install

There are no packages yet. Build it from source.

### Building

Requirements: Rust 1.80 or newer, GTK 4.12 or newer, libusb 1.0.

```sh
# Arch: sudo pacman -S rust gtk4 libusb
cargo build --release
sudo packaging/install.sh "" /usr     # binaries, library, header, pkg-config, udev rule, completions
```

`packaging/install.sh DESTDIR PREFIX` takes an optional staging directory for packaging.
`packaging/make-release-tarball.sh` builds `bulwark-<version>-linux-x86_64.tar.gz` laid out for `/usr`.

### Permissions

Install the udev rule so your user can open the controller without root (`install.sh` puts it in
`/usr/lib/udev/rules.d/`):

```sh
sudo cp udev/70-bulwark.rules /etc/udev/rules.d/
sudo udevadm control --reload && sudo udevadm trigger
```

## Using it

While Bulwark talks to the controller it takes the interface from `xone`, so the gamepad is unavailable to games
for that moment. Afterwards it hands it back and, if the controller fell back to XInput mode, switches it to app
mode again. Two sessions are always at least 10 s apart; the controller misbehaved when hammered with them.

```sh
bulwark-cli list                                   # controllers and their mode
bulwark-cli info                                   # firmware, active profile
bulwark-cli profile save 1 profile1.bin            # back up slot 1 (raw 480 bytes)
bulwark-cli profile dump 1 p1.json                 # slot 1 as JSON
bulwark-cli --allow-writes profile write 1 p1.json # write it back (refuses fields it cannot write)
bulwark-cli --allow-writes profile restore 1 profile1.bin
bulwark-cli batch "info" "profile dump 2 p2.json"  # several commands in one session
bulwark-cli --sim profile dump 1                   # the built-in simulated controller, no hardware
```

`bulwark-cli --help` lists every command. The GUI takes `--read-only`, `--allow-writes`, `--dry-run` (built-in
simulated controller), `--page NAME`, `--screenshot FILE`, `--render-art FILE` and `--self-test`. The GUI keeps
its own setting (the drawing's colours) in `~/.config/bulwark/settings.ini`.

## Library

```c
#include <bulwark/bulwark.h>

bw_device* dev = bw_open_usb(0);              /* 0 = read-only */
char* json = bw_read_profile_json(dev, 1);    /* free with bw_free() */
bw_free(json);
bw_close(dev);                                /* hands the controller back to the kernel driver */
```

Link with `pkg-config --cflags --libs bulwark`. The library is built from the `bulwark-capi` crate and has the
same symbols and soname (`libbulwark.so.0`) as the C++ version.

## Development

```sh
cargo test -p bulwark-core          # offline tests: framing, codec against captured bytes, simulator
cargo run --bin bulwark -- --dry-run
cargo run --bin bulwark-cli -- --sim info
```

`tests/golden/` holds bytes captured from the controller and the vendor app; `tools/re/` holds the Python scripts
used to reverse engineer the vendor app.

## License

No license has been chosen yet.

Not affiliated with or endorsed by GameSir (Guangzhou Chicken Run Network Technology Co., Ltd.); "GameSir" and
"G7 Pro" are used only to name the supported hardware. No vendor code, firmware or artwork is included.
