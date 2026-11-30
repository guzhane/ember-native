#!/usr/bin/env bash
# Cross-build FFmpeg + libmpv (V4L2-request) for the Pi in a Debian trixie container, then
# optionally install the result on the Pi.
#
#   tools/pi/cross-build-media.sh                 # -> build/pi/ember-media-aarch64.tar.xz
#   tools/pi/cross-build-media.sh --install HOST  # ...and unpack it into /opt/ember on HOST
set -euo pipefail
cd "$(dirname "$0")/../.."
out=build/pi
mkdir -p "$out"
# Toolchain + arm64 libraries in a cached image (rebuilt only when this list changes).
image=ember-xbuild:trixie
docker build -q -t "$image" - >/dev/null <<'DOCKERFILE'
FROM debian:trixie
RUN dpkg --add-architecture arm64 && apt-get update -qq && \
    DEBIAN_FRONTEND=noninteractive apt-get install -y -qq --no-install-recommends \
      crossbuild-essential-arm64 pkgconf nasm git curl ca-certificates xz-utils patch meson ninja-build python3 \
      libdrm-dev:arm64 libudev-dev:arm64 zlib1g-dev:arm64 libssl-dev:arm64 libass-dev:arm64 libplacebo-dev:arm64 \
      libegl-dev:arm64 libgbm-dev:arm64 libgles-dev:arm64 libasound2-dev:arm64 libuchardet-dev:arm64 \
      liblcms2-dev:arm64 libjpeg-dev:arm64 libxkbcommon-dev:arm64 && \
    rm -rf /var/lib/apt/lists/*
# FFmpeg's configure also needs a native compiler for its build-time helpers.
RUN apt-get update -qq && DEBIAN_FRONTEND=noninteractive apt-get install -y -qq --no-install-recommends \
      gcc libc6-dev make libdisplay-info-dev:arm64 && rm -rf /var/lib/apt/lists/*
DOCKERFILE
docker run --rm -e CROSS=1 -e WORK=/work -e OUT=/out -e JOBS="$(nproc)" \
	-v "$PWD/tools/pi:/tools:ro" -v "$PWD/$out:/out" \
	"$image" bash /tools/build-media.sh
if [[ ${1:-} == --install ]]; then
	host=${2:?--install needs a host}
	ssh_opts=(-i ~/.ssh/id_ember_dev -o IdentitiesOnly=yes -o UserKnownHostsFile=~/.ssh/known_hosts_ember_dev)
	ssh "${ssh_opts[@]}" "$host" 'sudo tar -C / -xJf -' < "$out/ember-media-aarch64.tar.xz"
	ssh "${ssh_opts[@]}" "$host" '/opt/ember/bin/mpv --hwdec=help | grep v4l2request; /opt/ember/bin/ffmpeg -hide_banner -hwaccels'
fi
