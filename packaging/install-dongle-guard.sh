#!/bin/sh
# Installs the service for the 2.4 GHz dongle without the rest of Bulwark: bulwark-cli in /usr/local/bin, the unit and the
# udev rule in /etc. Run as root (pkexec or sudo) from anywhere:
#   pkexec /path/to/bulwark/packaging/install-dongle-guard.sh [--remove]
# Uses target/release/bulwark-cli of this tree (build it first: cargo build --release -p bulwark-cli).
set -eu
here=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
bin="$here/target/release/bulwark-cli"
cli=/usr/local/bin/bulwark-cli
rule=/etc/udev/rules.d/70-bulwark.rules
unit=/etc/systemd/system/bulwark-dongle-guard.service

if [ "${1:-}" = --remove ]; then
    systemctl disable --now bulwark-dongle-guard.service || true
    rm -f "$cli" "$rule" "$unit"
    udevadm control --reload
    systemctl daemon-reload
    exit
fi

[ -x "$bin" ] || { echo "missing $bin: run cargo build --release -p bulwark-cli" >&2; exit 1; }
install -Dm755 "$bin" "$cli"
install -Dm644 "$here/udev/70-bulwark.rules" "$rule"
sed 's|@BINDIR@|/usr/local/bin|' "$here/data/bulwark-dongle-guard.service" > "$unit"
chmod 644 "$unit"
udevadm control --reload
udevadm trigger -s usb
systemctl daemon-reload
systemctl enable bulwark-dongle-guard.service
systemctl restart bulwark-dongle-guard.service
systemctl --no-pager --lines=3 status bulwark-dongle-guard.service || true
