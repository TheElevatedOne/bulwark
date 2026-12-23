# Changelog

## 0.1.0

First release: a configuration tool for the GameSir G7 Pro, tested with firmware 2.5.5.

- Added: `bulwark` (GTK 4) and `bulwark-cli` read and write every setting that the vendor app stores on the controller:
  mapping of buttons and triggers, turbo, response of sticks, triggers and gyro, stick or gyro as stick, buttons or
  mouse, vibration, polling rate, resolution, light, dock and standby.
- Added: both the USB cable and the 2.4 GHz dongle. For the dongle there is `bulwark-dongle-guard.service`: it is the
  controller's gamepad with vibration, paddles, M, Share and gyro, and lends it to Bulwark for changes without dropping the
  radio link.
- Added: `bulwark-cli bridge`, the same virtual gamepad for the cable. Buttons mapped to keyboard keys or mouse buttons
  work with it.
- Added: a backup of everything the controller stores before the first change, and a way to restore it.
- Added: guided calibration of sticks, triggers and motion sensor that can be cancelled.
- Added: battery level, USB mode and live input with gyro and accelerometer (`bulwark-cli status`, `monitor`, and the
  GUI's test page).
- Added: profiles as JSON files, a C library (`libbulwark.so.0`, `bw_*`), and completions for bash, zsh and fish.
