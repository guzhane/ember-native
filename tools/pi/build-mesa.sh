#!/usr/bin/env bash
# Cross-build a lean Mesa (Panfrost only, no LLVM) for the Pi in a Debian trixie container,
# then optionally install it on the Pi under /opt/ember/mesa. The system Mesa is untouched;
# only processes started with the env from /opt/ember/mesa/env use this one.
#
#   tools/pi/build-mesa.sh                 # -> build/pi/ember-mesa-aarch64.tar.xz
#   tools/pi/build-mesa.sh --install HOST  # ...and unpack it into /opt/ember/mesa on HOST
#
# Why: Debian's Mesa links libLLVM into libgallium (for llvmpipe/radeonsi). Loading it costs
# ember-app ~42 MB of RSS in libLLVM clean pages, although Panfrost never uses LLVM.
# See docs/pi-mesa.md.
set -euo pipefail
cd "$(dirname "$0")/../.."
out=build/pi
work=target/mesa-lean/build
mkdir -p "$out" "$work"

# Same version as the Pi's system Mesa (trixie 25.0.7), so the in-tree loader, DRI interface
# and libdrm requirements match what trixie ships.
MESA_VER=25.0.7
MESA_SHA256=592272df3cf01e85e7db300c449df5061092574d099da275d19e97ef0510f8a6
PREFIX=/opt/ember/mesa

image=ember-mesa-xbuild:trixie
docker build -q -t "$image" - >/dev/null <<'DOCKERFILE'
FROM debian:trixie
RUN dpkg --add-architecture arm64 && apt-get update -qq && \
    DEBIAN_FRONTEND=noninteractive apt-get install -y -qq --no-install-recommends \
      crossbuild-essential-arm64 pkgconf pkgconf:arm64 curl ca-certificates xz-utils meson ninja-build python3 \
      python3-mako python3-yaml python3-packaging bison flex glslang-tools \
      libdrm-dev:arm64 libglvnd-dev:arm64 libexpat1-dev:arm64 zlib1g-dev:arm64 libzstd-dev:arm64 && \
    rm -rf /var/lib/apt/lists/*
DOCKERFILE

docker run --rm --user "$(id -u):$(id -g)" -e HOME=/tmp -e JOBS="$(nproc)" \
	-e MESA_VER="$MESA_VER" -e MESA_SHA256="$MESA_SHA256" -e PREFIX="$PREFIX" \
	-v "$PWD/$work:/work" -v "$PWD/$out:/out" -w /work -i "$image" bash -euo pipefail -s <<'BUILD'
tarball=mesa-$MESA_VER.tar.xz
[[ -f $tarball ]] || curl -sSfLO "https://archive.mesa3d.org/$tarball"
echo "$MESA_SHA256  $tarball" | sha256sum -c --quiet
rm -rf "mesa-$MESA_VER" build stage
tar xf "$tarball"
cat > cross.ini <<EOC
[binaries]
c = 'aarch64-linux-gnu-gcc'
cpp = 'aarch64-linux-gnu-g++'
ar = 'aarch64-linux-gnu-ar'
nm = 'aarch64-linux-gnu-nm'
strip = 'aarch64-linux-gnu-strip'
pkg-config = 'aarch64-linux-gnu-pkg-config'
[host_machine]
system = 'linux'
cpu_family = 'aarch64'
cpu = 'cortex-a53'
endian = 'little'
EOC
# GBM + EGL (surfaceless/drm come with GBM; no X11/Wayland), GLES2 + desktop GL through
# glvnd like the system Mesa, Panfrost (kmsro is built with it for sun4i-drm), no LLVM.
meson setup build "mesa-$MESA_VER" --cross-file cross.ini \
	--prefix="$PREFIX" --libdir=lib --buildtype=release -Db_ndebug=true -Dstrip=true \
	-Dllvm=disabled -Dgallium-drivers=panfrost -Dvulkan-drivers= -Dplatforms= \
	-Dgbm=enabled -Degl=enabled -Dglvnd=enabled -Dglx=disabled -Dgles1=disabled -Dgles2=enabled \
	-Dopengl=true -Dgallium-va=disabled -Dgallium-vdpau=disabled -Dgallium-xa=disabled \
	-Dgallium-nine=false -Dgallium-opencl=disabled -Dgallium-rusticl=false -Dvideo-codecs= \
	-Dvalgrind=disabled -Dlibunwind=disabled -Dlmsensors=disabled -Dselinux=false \
	-Dzstd=enabled -Dexpat=enabled -Dshader-cache=enabled -Dbuild-tests=false -Dtools= \
	-Dteflon=false -Dperfetto=false -Dandroid-libbacktrace=disabled | tail -n 60
ninja -C build -j"$JOBS" | tail -n 40
DESTDIR=/work/stage ninja -C build install >/dev/null
root=stage$PREFIX
# Point the glvnd vendor file at the absolute library so no search path is needed for EGL.
vendor=$root/share/glvnd/egl_vendor.d/50_mesa.json
sed -i "s|\"libEGL_mesa.so.0\"|\"$PREFIX/lib/libEGL_mesa.so.0\"|" "$vendor"
# The env a process needs to use this Mesa instead of the system one.
cat > "$root/env" <<EOV
LD_LIBRARY_PATH=$PREFIX/lib
__EGL_VENDOR_LIBRARY_FILENAMES=$PREFIX/share/glvnd/egl_vendor.d/50_mesa.json
GBM_BACKENDS_PATH=$PREFIX/lib/gbm
EOV
rm -rf "$root/include" "$root/lib/pkgconfig"
tar -C stage --owner=0 --group=0 --numeric-owner -cJf /out/ember-mesa-aarch64.tar.xz "${PREFIX#/}"
find "$root" -type f -o -type l | sed "s|^$root/||" | sort
BUILD
ls -l "$out/ember-mesa-aarch64.tar.xz"

if [[ ${1:-} == --install ]]; then
	host=${2:?--install needs a host}
	ssh_opts=(-i ~/.ssh/id_ember_dev -o IdentitiesOnly=yes -o UserKnownHostsFile=~/.ssh/known_hosts_ember_dev)
	# Replace only /opt/ember/mesa; the system Mesa in /usr is never touched. ($PREFIX expands here.)
	# shellcheck disable=SC2029
	ssh "${ssh_opts[@]}" "$host" "sudo rm -rf $PREFIX && sudo tar -C / -xJf -" < "$out/ember-mesa-aarch64.tar.xz"
	# shellcheck disable=SC2029
	ssh "${ssh_opts[@]}" "$host" "cat $PREFIX/env; ls $PREFIX/lib"
fi
