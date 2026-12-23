# Changelog

## 0.1.0

First version. Bulwark started as a C++ prototype; this is a rewrite in Rust with the same JSON profile format and
the same C API (`libbulwark.so.0`, `bw_*`).

- Added: every setting that the vendor app stores for the G7 Pro can be read and written: button, L2 and R2 mapping,
  A/B and X/Y swap, stick, trigger and gyro response, gyro as stick, buttons or mouse with a target per direction,
  vibration, polling rate, resolution, dock and standby settings.
- Added: turbo per button, and the light around the Xbox button: off, steady, breathing or colour cycle.
- Added: a backup of everything the controller stores before the first change, and a way to restore it.
- Added: guided calibration of sticks, triggers and motion sensor that can be cancelled.
- Added: battery level, USB mode and live input with gyro and accelerometer (`bulwark-cli status`, `monitor`, and the
  GUI's test page).
- Added: `bulwark-cli bridge`, a virtual gamepad with the back paddles, M and Share, and a motion sensor device. Buttons
  mapped to keyboard keys or mouse buttons work with it.
- Added: the 2.4 GHz dongle, with the root service `bulwark-dongle-guard.service`. It is the controller's gamepad with
  vibration, paddles, M, Share and gyro, and lends it to Bulwark for changes without dropping the radio link.
- Added: bash, zsh and fish completions, a desktop entry, AppStream metadata, an install script.
- Changed: the GUI has a header bar and a sidebar and looks the way the system theme says. It connects by itself and
  stores changes when you press Apply; `--read-only` turns that off.
- Changed: `bulwark-cli` needs no `--allow-writes` for commands that exist to change something, only for `raw`.
- Fixed: after Bulwark had been used, the controller was often no gamepad any more until it was unplugged, its gyro stood
  still and it took only one change per connection. Bulwark now restarts it at the end, which takes about three
  seconds, and also frees a controller that was left in that state.
- Fixed: stick and trigger calibration were swapped.
- Fixed: the direction targets of sticks and gyro were stored in the wrong order.
- Fixed: a change that got no answer was sent again.
- Fixed: button functions set on the controller itself were lost when Bulwark wrote the profile.
