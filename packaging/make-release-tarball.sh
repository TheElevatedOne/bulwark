#!/bin/sh
# Builds a release and packs it as bulwark-<version>-linux-x86_64.tar.gz, laid out for /usr.
set -eu
root=$(cd "$(dirname "$0")/.." && pwd)
cd "$root"
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
cargo build --release --locked
stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT
"$root/packaging/install.sh" "$stage" /usr
out="$root/bulwark-$version-linux-x86_64.tar.gz"
tar -C "$stage" --sort=name --owner=0 --group=0 -czf "$out" usr
echo "$out"
