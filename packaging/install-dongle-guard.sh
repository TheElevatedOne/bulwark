#!/bin/sh
# Installs the dongle guard as a root service. Run as root (pkexec or sudo) from anywhere:
#   pkexec /path/to/bulwark/packaging/install-dongle-guard.sh
# Uses target/release/bulwark-cli of this tree (build it first: cargo build --release -p bulwark-cli).
set -eu
here=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
bin="$here/target/release/bulwark-cli"
[ -x "$bin" ] || { echo "missing $bin: run cargo build --release -p bulwark-cli" >&2; exit 1; }
install -Dm755 "$bin" /usr/local/bin/bulwark-cli
install -Dm644 "$here/udev/70-bulwark.rules" /etc/udev/rules.d/70-bulwark.rules
sed 's|@BINDIR@|/usr/local/bin|' "$here/data/bulwark-dongle-guard.service" > /etc/systemd/system/bulwark-dongle-guard.service
chmod 644 /etc/systemd/system/bulwark-dongle-guard.service
udevadm control --reload
udevadm trigger -s usb
pkill -f 'bulwark-cli dongle-guard' || true
systemctl daemon-reload
systemctl enable --now bulwark-dongle-guard.service
systemctl restart bulwark-dongle-guard.service
systemctl --no-pager --lines=3 status bulwark-dongle-guard.service || true
