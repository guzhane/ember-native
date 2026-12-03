#!/usr/bin/env bash
# Cross-build ember-web for the Pi (aarch64, Debian trixie glibc) in a container.
#
#   tools/pi/cross-build-web.sh            # -> build/pi/ember-web
#
# Unlike cross-build-app.sh, ember-web is a pure HTTP/API side-service and does not link libmpv,
# libgbm or ALSA, so it needs no media tarball or arm64 graphics/audio dev packages. Builds run as
# the calling user, sharing the cargo registry and target dir under target/pi-aarch64/, so nothing
# root-owned lands in the checkout.
set -euo pipefail
cd "$(dirname "$0")/../.."
rust=$(rustc --version 2>/dev/null | awk '{print $2}')
rust=${rust:-stable}
image=ember-xbuild-web:trixie-$rust
if docker image inspect "ember-xbuild-rust:trixie-$rust" >/dev/null 2>&1; then
	image="ember-xbuild-rust:trixie-$rust"
else
	docker build -q -t "$image" --build-arg RUST="$rust" - >/dev/null <<'DOCKERFILE'
FROM debian:trixie
RUN apt-get update -qq && \
    DEBIAN_FRONTEND=noninteractive apt-get install -y -qq --no-install-recommends \
      crossbuild-essential-arm64 gcc libc6-dev curl ca-certificates && \
    rm -rf /var/lib/apt/lists/*
ARG RUST
ENV RUSTUP_HOME=/opt/rustup CARGO_HOME=/opt/cargo PATH=/opt/cargo/bin:$PATH
RUN curl -sSf https://sh.rustup.rs | sh -s -- -y -q --profile minimal --default-toolchain "$RUST" \
      --target aarch64-unknown-linux-gnu && chmod -R a+rX /opt/rustup /opt/cargo
DOCKERFILE
fi
target=target/pi-aarch64
mkdir -p "$target" build/pi
docker run --rm --user "$(id -u):$(id -g)" -v "$PWD:/work" -w /work \
	-e HOME=/tmp -e CARGO_HOME=/work/$target/cargo-home -e CARGO_TARGET_DIR=/work/$target \
	-e CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER=aarch64-linux-gnu-gcc \
	-e CC_aarch64_unknown_linux_gnu=aarch64-linux-gnu-gcc \
	-e AR_aarch64_unknown_linux_gnu=aarch64-linux-gnu-ar \
	"$image" cargo build --release --target aarch64-unknown-linux-gnu -p ember-web
cp "$target/aarch64-unknown-linux-gnu/release/ember-web" build/pi/ember-web
ls -l build/pi/ember-web
