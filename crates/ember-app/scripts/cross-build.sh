#!/usr/bin/env bash
# Cross-build ember-app for the Pi (aarch64, Debian trixie) linked against the Pi's own libmpv
# in /opt/ember (V4L2-request build), with /opt/ember/lib baked in as rpath (crates/ember-app/build.rs).
#
#   crates/ember-app/scripts/cross-build.sh            # -> $OUT (default build/integrate/ember-app)
#
# Reuses the toolchain image of tools/pi/cross-build-app.sh (cross gcc, arm64 libgbm/ALSA, rustup).
# The libmpv sysroot (/opt/ember/lib + include, ~40 MB) is pulled from the Pi once into
# $TARGET/pi-sysroot; delete it to refresh. HOST, TARGET and OUT override the defaults.
set -euo pipefail
cd "$(dirname "$0")/../../.."
root=$PWD
host=${HOST:-ember@192.168.1.140}
target=${TARGET:-target/integrate-aarch64}
out=${OUT:-build/integrate/ember-app}
ssh_opts=(-i ~/.ssh/id_ember_dev -o IdentitiesOnly=yes -o UserKnownHostsFile=~/.ssh/known_hosts_ember_dev)

rust=$(rustc --version 2>/dev/null | awk '{print $2}')
rust=${rust:-stable}
image=ember-xbuild-rust:trixie-$rust
if ! docker image inspect "$image" >/dev/null 2>&1; then
	echo "toolchain image $image missing: run tools/pi/cross-build-app.sh once" >&2
	exit 1
fi

sysroot=$target/pi-sysroot
if [[ ! -e $sysroot/opt/ember/lib/libmpv.so ]]; then
	mkdir -p "$sysroot"
	ssh "${ssh_opts[@]}" "$host" 'tar -C / -cf - opt/ember/lib opt/ember/include' | tar -C "$sysroot" -xf -
fi

mkdir -p "$target" "$(dirname "$out")"
docker run --rm --user "$(id -u):$(id -g)" -v "$root:/work" -w /work \
	-e HOME=/tmp -e CARGO_HOME=/work/$target/cargo-home -e CARGO_TARGET_DIR=/work/$target \
	-e CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER=aarch64-linux-gnu-gcc \
	-e CC_aarch64_unknown_linux_gnu=aarch64-linux-gnu-gcc \
	-e PKG_CONFIG_ALLOW_CROSS=1 -e PKG_CONFIG_PATH=/usr/lib/aarch64-linux-gnu/pkgconfig \
	-e EMBER_MPV_LIB_DIR=/work/$sysroot/opt/ember/lib \
	-e CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_RUSTFLAGS="-C link-arg=-Wl,-rpath-link,/work/$sysroot/opt/ember/lib -C link-arg=-Wl,--allow-shlib-undefined" \
	"$image" cargo build --release --target aarch64-unknown-linux-gnu -p ember-app
cp "$target/aarch64-unknown-linux-gnu/release/ember-app" "$out"
ls -l "$out"
