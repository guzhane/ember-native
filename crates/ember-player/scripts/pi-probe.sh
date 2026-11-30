#!/usr/bin/env bash
# Cross-builds the ember-probe example for the Pi (aarch64, Debian trixie) against the Pi's own
# libmpv in /opt/ember, copies it to the Pi and runs it on ~/testmedia with hwdec=v4l2request.
#
#   crates/ember-player/scripts/pi-probe.sh [--build-only] [--native] [--secs N] [FILE...]
#
# The sysroot (/opt/ember/lib + include) is pulled from the Pi over ssh, so the binary links
# against exactly what runs there. Files and the binary live under ~/player/ on the Pi.
set -euo pipefail
cd "$(dirname "$0")/../../.."
root=$PWD
host=${EMBER_PI:-ember@192.168.1.140}
ssh_opts=(-i ~/.ssh/id_ember_dev -o IdentitiesOnly=yes -o UserKnownHostsFile=~/.ssh/known_hosts_ember_dev)
target_dir=$root/target/player
sysroot=$target_dir/pi-sysroot

build_only=0
probe_args=()
for a in "$@"; do
	case $a in
	--build-only) build_only=1 ;;
	*) probe_args+=("$a") ;;
	esac
done

# 1. Sysroot: the Pi's /opt/ember (refreshed each run; ~40 MB).
mkdir -p "$sysroot"
ssh "${ssh_opts[@]}" "$host" 'tar -C / -cf - opt/ember/lib opt/ember/include' | tar -C "$sysroot" -xf -

# 2. Toolchain image: ember-xbuild:trixie (tools/pi/cross-build-media.sh: gcc-aarch64 + arm64
#    -dev libs libmpv links against) plus rustup with the aarch64 target.
image=ember-player-xbuild:trixie
docker build -q -t "$image" - >/dev/null <<'DOCKERFILE'
FROM ember-xbuild:trixie
ENV RUSTUP_HOME=/opt/rustup CARGO_HOME=/opt/cargo PATH=/opt/cargo/bin:$PATH
RUN curl -sSf https://sh.rustup.rs | sh -s -- -y -q --profile minimal --no-modify-path \
      --target aarch64-unknown-linux-gnu && chmod -R a+rwX /opt/cargo /opt/rustup
DOCKERFILE

# 3. Build as the invoking user so target/player stays user-owned. libmpv's own deps (libass,
#    libplacebo, ffmpeg in /opt/ember...) are resolved at runtime on the Pi; rpath-link lets the
#    linker see the /opt/ember ones, and the rpath makes the binary find them without env vars.
docker run --rm --user "$(id -u):$(id -g)" \
	-v "$root:/src" -w /src \
	-v "$HOME/.cargo/registry:/opt/cargo/registry" \
	-e CARGO_TARGET_DIR=/src/target/player/aarch64 \
	-e EMBER_MPV_LIB_DIR=/src/target/player/pi-sysroot/opt/ember/lib \
	-e CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER=aarch64-linux-gnu-gcc \
	-e CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_RUSTFLAGS="-C link-arg=-Wl,-rpath-link,/src/target/player/pi-sysroot/opt/ember/lib -C link-arg=-Wl,--allow-shlib-undefined -C link-arg=-Wl,-rpath,/opt/ember/lib" \
	"$image" cargo build --offline --release -p ember-player --example ember-probe --target aarch64-unknown-linux-gnu

bin=$target_dir/aarch64/aarch64-unknown-linux-gnu/release/examples/ember-probe
file "$bin"
[[ $build_only == 1 ]] && exit 0

# 4. Run on the Pi.
ssh "${ssh_opts[@]}" "$host" 'mkdir -p ~/player'
scp -q "${ssh_opts[@]}" "$bin" "$host:player/ember-probe"
has_file=0
for a in "${probe_args[@]}"; do [[ $a == */* || $a == *.* ]] && has_file=1; done
[[ $has_file == 1 ]] || probe_args+=('~/testmedia/*.mkv')
ssh "${ssh_opts[@]}" "$host" "EMBER_PROBE_LOG=${EMBER_PROBE_LOG:-} ~/player/ember-probe ${probe_args[*]}"
