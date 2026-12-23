# Bulwark

![Static Badge](https://img.shields.io/badge/CLAUDE-VIBECODED?style=for-the-badge&logo=claude&label=VIBECODED&labelColor=%23333333&color=%23de7356) [![AUR Version](https://img.shields.io/aur/version/bulwark-bin?style=for-the-badge&logo=archlinux)](https://aur.archlinux.org/packages/bulwark-bin) [![AUR Version](https://img.shields.io/aur/version/bulwark-git?style=for-the-badge&logo=archlinux)](https://aur.archlinux.org/packages/bulwark-git)

<p align="center"><img src="data/bulwark.svg" alt="Bulwark icon: a shield with a D-pad cross" width="128"></p>

A Linux configuration tool for the **GameSir G7 Pro** controller: profiles, button mapping, stick and trigger
response, gyro, vibration, light, dock settings, calibration and backups, over the USB cable or the 2.4 GHz dongle. It
was rebuilt from scratch by reverse engineering the vendor's Windows app and its USB traffic; protocol and memory layout
are documented in [REBUILD.md](REBUILD.md).

![Bulwark's home page with the controller drawing, profile name and polling rate](docs/screenshots/home.png)

| Part | Binary / file | Use it for |
|---|---|---|
| GUI | `bulwark` | changing settings (GTK 4) |
| CLI | `bulwark-cli` | scripts, backups, live input, back paddles for Steam |
| Library | `libbulwark.so`, `include/bulwark/bulwark.h`, `bulwark.pc` | other programs (C API, prefix `bw_`) |
| Rust crate | `bulwark-core` | other Rust programs (protocol, profile codec, USB, simulator) |

## Sections

- [**Supported hardware**](#supported-hardware)
- [**What works**](#what-works)
- [**Install**](#install)
- [**Using it**](#using-it)
- [**Back paddles and gyro for games**](#back-paddles-and-gyro-for-games)
- [**2.4 GHz dongle**](#24-ghz-dongle)
- [**Library**](#library)
- [**Development**](#development)

## Supported hardware

| Controller | USB id | State |
|---|---|---|
| GameSir G7 Pro, cable | `3537:109B`, `100A`, `6700` | tested, firmware 2.5.5 |
| GameSir G7 Pro, 2.4 GHz dongle | `3537:0575`, `1022`, `100A`, `109C` | works like the cable with an extra service, see [below](#24-ghz-dongle) |
| Other G7 models | – | in the device table, never tested |

Bulwark does not update the controller's firmware.

## What works

Everything in this table is read from the controller, written to it and checked by reading it back.

| Area | Settings |
|---|---|
| Profiles | four profiles and the Shift layer (held with M): name, polling rate, which one is active |
| Buttons | every button and trigger as another controller button, stick direction, key, mouse button, mic mute, Shift layer or nothing; turbo; hold until pressed again; A/B and X/Y swap, left stick and D-pad swap, D-pad diagonal lock |
| Sticks | dead zone, output range, response curve, output as stick, direction buttons or mouse, X/Y balance, inversion, raw range, resolution |
| Triggers | dead zone, output range, response curve, adaptive or fixed hair trigger |
| Gyro | Aim and Tilt: when it turns on, output as stick, buttons or mouse, axis, inversion, response |
| Vibration | strength per motor, trigger vibration from the game, by depth or like the grips |
| Light | around the Xbox button: off, steady, breathing or colour cycle; colour, speed |
| Dock | turn off on the dock, standby time, dock light |
| Controller | calibration of sticks, triggers and motion sensor, backup and restore, battery, live input |

![Triggers page with dead zone, output range, response curve and hair trigger](docs/screenshots/triggers.png)

Not available: macros, more than one target per button, and the switch between standard and advanced USB mode, which
the controller only accepts from its own buttons (hold View + X for 3 seconds).

## Install

### Arch Linux (AUR)

| Package | Installs |
|---|---|
| [bulwark-bin](https://aur.archlinux.org/packages/bulwark-bin) | the latest release, prebuilt |
| [bulwark-git](https://aur.archlinux.org/packages/bulwark-git) | a build of the current `main` branch |

```sh
yay -S bulwark-bin
sudo systemctl enable --now bulwark-dongle-guard.service   # only for the 2.4 GHz dongle
```

### Release tarball

The [releases](https://github.com/TheElevatedOne/bulwark/releases) have an x86_64 tarball laid out for `/`, built on Arch
Linux. An older distribution may lack its versions of glibc and GTK; build Bulwark yourself there.

```sh
sudo tar -C / --no-same-owner --no-overwrite-dir -xzf bulwark-0.1.0-linux-x86_64.tar.gz
sudo udevadm control --reload && sudo udevadm trigger
```

### Building

Requirements: Rust 1.80, GTK 4.12, libusb 1.0 or newer.

```sh
# Arch: sudo pacman -S rust gtk4 libusb
cargo build --release
sudo packaging/install.sh "" /usr     # programs, library, udev rule, dongle service, completions
sudo udevadm control --reload && sudo udevadm trigger
```

`packaging/install.sh DESTDIR PREFIX` takes a staging directory for packaging, and
`packaging/make-release-tarball.sh` builds `bulwark-<version>-linux-x86_64.tar.gz` laid out for `/usr`.

To run it without installing, only the udev rule is needed, so that your user may open the controller:

```sh
sudo cp udev/70-bulwark.rules /etc/udev/rules.d/
sudo udevadm control --reload && sudo udevadm trigger
```

## Using it

Plug the controller in with its cable and start **Bulwark**. It connects by itself, and **Apply** stores your changes
on the controller. Games get no input from it while Bulwark is connected; close the window or press **Disconnect** and it
is back about three seconds later. If you switched the controller to standard mode (View + X) and
it is no gamepad there, the `xone` driver is installed, which only knows app mode: connect once with Bulwark, or run
`bulwark-cli app-mode`.

The first change after connecting saves a backup of everything the controller stores to
`~/.local/state/bulwark/backups/`. **Controller → Restore…** brings one back.

The command line does the same:

```sh
bulwark-cli status                            # firmware, battery, active profile
bulwark-cli profile dump 1 p1.json            # profile 1 as JSON
bulwark-cli profile write 2 p1.json           # copy it to profile 2
bulwark-cli profile switch 2
bulwark-cli light breathe ff8000              # light around the Xbox button
bulwark-cli dock sleep 15                     # switch off after 15 minutes without input
bulwark-cli calibrate sticks
bulwark-cli backup ~/g7-backup                # and: restore ~/g7-backup
bulwark-cli monitor                           # live input, gyro and battery; --json for scripts
bulwark-cli --sim status                      # a simulated controller, no hardware needed
```

`profile write` also takes a profile exported by the vendor app. `bulwark-cli --help` lists every command.
`bulwark --dry-run` starts the GUI with the simulated controller.

## Back paddles and gyro for games

The kernel drivers do not see the paddles (L4, R4, L5, R5), M and the motion sensor. `bulwark-cli bridge` makes them
usable: it holds the controller and creates a virtual gamepad that has everything the real one has, with the paddles
as paddles 1–4 and M and Share as extra buttons, plus a motion sensor device (accelerometer and gyro). Vibration is
passed on. Buttons that a profile maps to keyboard keys or mouse buttons work too; the controller sends those itself only
in standard mode. Sticks and gyro as mouse or as keys do not work in the bridge. Ctrl+C ends it and gives the controller
back to the kernel driver.

## 2.4 GHz dongle

Without anything extra the dongle is a plain gamepad: no vibration, no paddles, no gyro. A root service changes that. It
is installed with Bulwark, but switched off:

```sh
sudo systemctl enable --now bulwark-dongle-guard.service
```

As soon as the controller links, the service switches it to app mode and is its gamepad: the same virtual gamepad as
from [`bulwark-cli bridge`](#back-paddles-and-gyro-for-games), with vibration, paddles, M, Share and gyro. Bulwark and
`bulwark-cli` borrow the controller from the service, so everything works as on the cable, and the radio link stays up.
The virtual gamepad stays too, it just gets no input meanwhile. The controller still switches itself off after the
standby time (`bulwark-cli dock sleep`). Stopping the service makes it a plain gamepad again within a few seconds.

The virtual gamepad appears 2 to 5 seconds after you switch the controller on. In app mode the dongle passes on about 190
input reports per second at a polling rate of 250 Hz, and about 240 at 1000 Hz.

The service needs root to reserve the USB port of the dongle, wherever it is plugged in. Otherwise the `xone` driver
binds the dongle's app mode and resets it, which starts the dongle over, and the two loop for ever.

To run the service from a source tree without installing Bulwark, use `cargo build --release -p bulwark-cli` and
`sudo packaging/install-dongle-guard.sh`; with `--remove` it takes away again what it installed.

## Library

```c
#include <bulwark/bulwark.h>

bw_device* dev = bw_open_usb(0);              /* 0 = read-only */
char* json = bw_read_profile_json(dev, 1);    /* free with bw_free() */
bw_free(json);
bw_close(dev);                                /* gives the controller back to the kernel driver */
```

Link with `pkg-config --cflags --libs bulwark`.

## Development

```sh
cargo test --workspace                # framing, codec against captured bytes, simulated controller
cargo run --bin bulwark -- --self-test
cargo run --bin bulwark -- --dry-run
```

`tests/golden/` holds bytes captured from the controller and the vendor app; `tools/re/` holds the Python scripts
used to reverse engineer the vendor app.

## License

[GPL-3.0](LICENSE). Not affiliated with or endorsed by GameSir (Guangzhou Chicken Run Network Technology Co., Ltd.);
"GameSir" and "G7 Pro" are used only to name the supported hardware. No vendor code, firmware or artwork is included.
