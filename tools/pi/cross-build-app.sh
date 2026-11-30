#!/usr/bin/env bash
# Cross-build ember-app for the Pi (aarch64, Debian trixie glibc) in a container.
#
#   tools/pi/cross-build-app.sh            # -> build/pi/ember-app, build/pi/ember-splash
#
# The image carries the cross gcc, a native gcc (for build scripts), arm64 libgbm (linked with
# libmpv from build/pi/ember-media-aarch64.tar.xz; EGL/GLES load at run time), arm64 ALSA for
# ember-sfx once the app links it, and a rustup toolchain pinned to the host's rustc
# version. Builds run as the calling user, with the cargo registry and target dir under
# target/pi-aarch64/, so nothing root-owned lands in the checkout.
set -euo pipefail
cd "$(dirname "$0")/../.."
rust=$(rustc --version 2>/dev/null | awk '{print $2}')
rust=${rust:-stable}
image=ember-xbuild-rust:trixie-$rust
docker build -q -t "$image" --build-arg RUST="$rust" - >/dev/null <<'DOCKERFILE'
FROM debian:trixie
RUN dpkg --add-architecture arm64 && apt-get update -qq && \
    DEBIAN_FRONTEND=noninteractive apt-get install -y -qq --no-install-recommends \
      crossbuild-essential-arm64 gcc libc6-dev curl ca-certificates pkgconf libgbm-dev:arm64 libasound2-dev:arm64 && \
    rm -rf /var/lib/apt/lists/*
ARG RUST
ENV RUSTUP_HOME=/opt/rustup CARGO_HOME=/opt/cargo PATH=/opt/cargo/bin:$PATH
RUN curl -sSf https://sh.rustup.rs | sh -s -- -y -q --profile minimal --default-toolchain "$RUST" \
      --target aarch64-unknown-linux-gnu && chmod -R a+rX /opt/rustup /opt/cargo
DOCKERFILE
target=target/pi-aarch64
mkdir -p "$target" build/pi
# ember-player links the Pi's libmpv (V4L2-request build, /opt/ember/lib on the Pi). Link against
# the libraries in the media tarball (tools/pi/cross-build-media.sh); crates/ember-app/build.rs
# then bakes the /opt/ember/lib rpath into the binary. libmpv's own dependencies (libplacebo,
# libass, vulkan, ...) aren't in this image, so the linker resolves libmpv -> FFmpeg through
# -rpath-link and doesn't insist on the rest (they are all on the Pi).
media=build/pi/ember-media-aarch64.tar.xz
mpvlib=$target/media/opt/ember/lib
[[ -f $media ]] || { echo "$media missing: run tools/pi/cross-build-media.sh first" >&2; exit 1; }
if [[ ! -f $mpvlib/libmpv.so || $media -nt $mpvlib/libmpv.so ]]; then
	rm -rf "${target:?}/media" && mkdir -p "$target/media"
	tar -C "$target/media" -xJf "$media" --wildcards 'opt/ember/lib/*.so*'
	touch "$mpvlib/libmpv.so"
fi
docker run --rm --user "$(id -u):$(id -g)" -v "$PWD:/work" -w /work \
	-e HOME=/tmp -e CARGO_HOME=/work/$target/cargo-home -e CARGO_TARGET_DIR=/work/$target \
	-e EMBER_MPV_LIB_DIR=/work/$mpvlib \
	-e CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_RUSTFLAGS="-C link-arg=-Wl,-rpath-link,/work/$mpvlib -C link-arg=-Wl,--allow-shlib-undefined" \
	-e CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER=aarch64-linux-gnu-gcc \
	-e CC_aarch64_unknown_linux_gnu=aarch64-linux-gnu-gcc \
	-e PKG_CONFIG_ALLOW_CROSS=1 -e PKG_CONFIG_PATH=/usr/lib/aarch64-linux-gnu/pkgconfig \
	"$image" cargo build --release --target aarch64-unknown-linux-gnu -p ember-app -p ember-splash
cp "$target/aarch64-unknown-linux-gnu/release/ember-app" build/pi/ember-app
cp "$target/aarch64-unknown-linux-gnu/release/ember-splash" build/pi/ember-splash
ls -l build/pi/ember-app build/pi/ember-splash
