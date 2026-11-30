#!/usr/bin/env bash
# Cross-build the ember-input and ember-sfx examples for the Pi (aarch64, Debian trixie) and
# optionally copy them to HOST:~/$DEST/.
#
#   crates/ember-input/scripts/cross-build-examples.sh               # -> target/$TDIR/aarch64-unknown-linux-gnu/release/examples/
#   crates/ember-input/scripts/cross-build-examples.sh --copy HOST
#   TDIR=hardening DEST=hardening crates/ember-input/scripts/cross-build-examples.sh --copy HOST
#
# TDIR (default input-sfx) is the directory under target/; DEST (default input-sfx) the one in
# the remote home.
# Host gcc is needed for build scripts. Runs as the calling user so nothing root-owned lands in the shared target/ directory.
set -euo pipefail
cd "$(dirname "$0")/../../.."
image=ember-rust-xbuild:trixie
docker build -q -t "$image" - >/dev/null <<'DOCKERFILE'
FROM debian:trixie
RUN dpkg --add-architecture arm64 && apt-get update -qq && \
    DEBIAN_FRONTEND=noninteractive apt-get install -y -qq --no-install-recommends \
      crossbuild-essential-arm64 gcc libc6-dev pkgconf curl ca-certificates libasound2-dev:arm64 && \
    rm -rf /var/lib/apt/lists/*
ENV RUSTUP_HOME=/opt/rustup CARGO_HOME=/opt/cargo PATH=/opt/cargo/bin:$PATH
RUN curl -sSf https://sh.rustup.rs | sh -s -- -y -q --profile minimal --target aarch64-unknown-linux-gnu && \
    chmod -R a+rwX /opt/rustup /opt/cargo
DOCKERFILE
tdir=target/${TDIR:-input-sfx}
dest=${DEST:-input-sfx}
mkdir -p "$tdir/cargo-home"
docker run --rm -u "$(id -u):$(id -g)" -v "$PWD:/src" -w /src \
	-e CARGO_HOME=/src/$tdir/cargo-home -e CARGO_TARGET_DIR=/src/$tdir \
	-e CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER=aarch64-linux-gnu-gcc \
	-e PKG_CONFIG_ALLOW_CROSS=1 -e PKG_CONFIG_LIBDIR=/usr/lib/aarch64-linux-gnu/pkgconfig \
	"$image" cargo build --locked --release --target aarch64-unknown-linux-gnu \
	-p ember-input -p ember-sfx --example ember-input-dump --example ember-sfx-test
out=$tdir/aarch64-unknown-linux-gnu/release/examples
ls -l "$out/ember-input-dump" "$out/ember-sfx-test"
if [[ ${1:-} == --copy ]]; then
	host=${2:?--copy needs a host}
	ssh_opts=(-i ~/.ssh/id_ember_dev -o IdentitiesOnly=yes -o UserKnownHostsFile=~/.ssh/known_hosts_ember_dev)
	ssh "${ssh_opts[@]}" "$host" "mkdir -p ~/$dest"
	scp "${ssh_opts[@]}" "$out/ember-input-dump" "$out/ember-sfx-test" "$host:$dest/"
fi
