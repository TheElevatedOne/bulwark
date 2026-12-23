#!/bin/sh
# Installs a release build laid out for PREFIX (default /usr) into DESTDIR.
#   cargo build --release && packaging/install.sh [DESTDIR] [PREFIX]
set -eu
root=$(cd "$(dirname "$0")/.." && pwd)
dest=${1:-}
prefix=${2:-/usr}
target=${CARGO_TARGET_DIR:-$root/target}/release
version=$(sed -n 's/^version = "\(.*\)"/\1/p' "$root/Cargo.toml" | head -1)
major=${version%%.*}
d=$dest$prefix

install -Dm755 "$target/bulwark" "$d/bin/bulwark"
install -Dm755 "$target/bulwark-cli" "$d/bin/bulwark-cli"
install -Dm755 "$target/libbulwark.so" "$d/lib/libbulwark.so.$version"
ln -sf "libbulwark.so.$version" "$d/lib/libbulwark.so.$major"
ln -sf "libbulwark.so.$major" "$d/lib/libbulwark.so"
install -Dm644 "$root/crates/bulwark-capi/include/bulwark/bulwark.h" "$d/include/bulwark/bulwark.h"
mkdir -p "$d/lib/pkgconfig"
sed -e "s|@PREFIX@|$prefix|" -e "s|@VERSION@|$version|" "$root/data/bulwark.pc.in" > "$d/lib/pkgconfig/bulwark.pc"
install -Dm644 "$root/udev/70-bulwark.rules" "$d/lib/udev/rules.d/70-bulwark.rules"
mkdir -p "$d/lib/systemd/system" # for the 2.4 GHz dongle, off until it is enabled
sed "s|@BINDIR@|$prefix/bin|" "$root/data/bulwark-dongle-guard.service" > "$d/lib/systemd/system/bulwark-dongle-guard.service"
install -Dm644 "$root/data/bulwark.desktop" "$d/share/applications/bulwark.desktop"
install -Dm644 "$root/data/io.github.theelevatedone.bulwark.metainfo.xml" \
    "$d/share/metainfo/io.github.theelevatedone.bulwark.metainfo.xml"
install -Dm644 "$root/data/bulwark.svg" "$d/share/icons/hicolor/scalable/apps/bulwark.svg"
for size in 16 24 32; do # simplified drawing for small sizes
    install -Dm644 "$root/data/bulwark-small.svg" "$d/share/icons/hicolor/${size}x${size}/apps/bulwark.svg"
done
for doc in README.md CHANGELOG.md REBUILD.md; do
    install -Dm644 "$root/$doc" "$d/share/doc/bulwark/$doc"
done
install -Dm644 "$root/LICENSE" "$d/share/licenses/bulwark/LICENSE"
for app in bulwark bulwark-cli; do
    install -Dm644 "$root/completions/$app.bash" "$d/share/bash-completion/completions/$app"
    install -Dm644 "$root/completions/_$app" "$d/share/zsh/site-functions/_$app"
    install -Dm644 "$root/completions/$app.fish" "$d/share/fish/vendor_completions.d/$app.fish"
done
