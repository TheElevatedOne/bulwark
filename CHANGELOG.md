# Changelog

## 0.1.0

- Rewritten in Rust: `bulwark-core` (protocol, profile codec, USB transport, simulator), `bulwark-cli`, the GTK 4
  GUI on gtk4-rs and `libbulwark.so` with the same C API (`bw_*`) and soname as the C++ prototype.
- Same commands, options, JSON profile format and GUI pages as the C++ prototype.
- Added: `--version` for both programs, `--render-art` listed in the GUI's `--help`, bash/zsh/fish completions,
  an AppStream metainfo file and `packaging/install.sh`.
- Changed: the GUI's window class is `bulwark`; the profile name field's hint says 32 characters, the real limit.
- Removed: `profile dump`'s outdated note that only a few fields are read.
- Added (from the labelled capture of 2026-12-17): writing swap left stick/D-pad, D-pad diagonal lock, joystick
  resolution, stick raw trajectory, stick invert X/Y, direction overlap, the gyro's horizontal source and its
  invert switches; the targets mic mute, Shift layer and all seven mouse targets.
- Added: firmware 2.5.5 support: the advanced mode `3537:6700` is recognised and switched to app mode with the
  vendor's HID rumble sequence; `bulwark-cli` now switches a waiting controller to app mode by itself.
- Added: configuration over the 2.4 GHz dongle, with the root service `bulwark-dongle-guard.service`
  (`bulwark-cli dongle-guard`, `packaging/install-dongle-guard.sh`) that reserves the dongle's USB port.
- Added: `bulwark-cli bridge` (virtual gamepad with the back paddles, M and Share), `dock`, `calibrate`; the GUI
  test page shows L4, R4, L5, R5, M, Share and Xbox.
- Changed: writes are padded to 60 bytes like the vendor app's; vibration is allowed on a read-only connection;
  on firmware 2.5.5 a second change in one connection is refused before it is sent.
- Fixed: D-pad diagonal lock was read from the byte that belongs to the stick/D-pad swap; mouse buttons 4 and 5
  were swapped; the stick output list had a "WASD" entry the controller does not have.
