#!/usr/bin/env bash
# Build FFmpeg + libmpv with V4L2-request (Cedrus / Hantro) hardware decode for the
# Orange Pi 3 LTS, natively on the Pi (Armbian trixie). Installs into /opt/ember.
#
#   tools/pi/build-media.sh            # natively on the Pi (slow: >1 h and it throttles)
#   tools/pi/cross-build-media.sh      # preferred: same recipe, cross-built in Docker on the laptop
#
# With CROSS=1 (set by cross-build-media.sh, inside a Debian trixie amd64 container) it builds
# for aarch64 against Debian's arm64 libraries, i.e. the same ones the Pi runs.
#
# Upstream FFmpeg and mpv don't ship V4L2-request yet (SPEC §7 exit gate), so this uses:
#   - FFmpeg 9.0.2 + LibreELEC's Allwinner patch set (the stack already proven on this board)
#   - mpv 0.41.0 + mpv PR #14690 (0.42 needs libplacebo >= 7.387; trixie has 7.349) (v4l2request hwdec for the drmprime interop)
# Every source is pinned by version, commit and checksum.
set -euo pipefail
# Local patches (tools/pi/mpv-patches/*.patch), resolved before the script changes directory.
PATCHES=$(cd "$(dirname "$0")" && pwd)/mpv-patches

PREFIX=/opt/ember
WORK=${WORK:-$HOME/build-media}
JOBS=${JOBS:-$(nproc)}

FFMPEG_VER=9.0.2
FFMPEG_SHA256=8c3850283eb25fa026482078a04051e0be17347b09ef81a0849bec15a96e002e
# LibreELEC.tv commit whose packages/multimedia/ffmpeg patches we apply ("ffmpeg: disable vulkan support").
LE_COMMIT=a153947816256023c73feb27e821641af087d13b
LE_PATCHES="postproc/0001-postproc.patch libreelec/0001-libreelec.patch
v4l2-request/0001-v4l2-request.patch v4l2-request/0002-v4l2-request-vc1.patch v4l2-request/0003-vc1-mpeg12-backports.patch
v4l2-drmprime/0001-v4l2-drmprime.patch vf-deinterlace-v4l2m2m/0001-vf-deinterlace-v4l2m2m.patch"

MPV_TAG=v0.41.0
# mpv PR #14690, head commit at the time of pinning (2026-11-14).
MPV_PR_COMMITS="1800573999b29a145de3eb303a0b51d840a6b3de beb3771179b45096702c0b15704bf5b0ca5f9d61"
# Plus mpv-patches/*.patch: 0001 backports 0.42's ES2 GL_EXT_texture_rg formats; without it every
# hwdec frame is red on the Mali-T720 (GLES 2.0) because NV12 chroma is sampled as luminance-alpha.

CROSS=${CROSS:-0}
SUDO=sudo
[[ $EUID -eq 0 ]] && SUDO=
LIBS="libdrm-dev libudev-dev zlib1g-dev libssl-dev libass-dev libplacebo-dev libegl-dev libgbm-dev
libgles-dev libasound2-dev libuchardet-dev liblcms2-dev libjpeg-dev libxkbcommon-dev libdisplay-info-dev"

log() { echo "== $(date +%T) $*"; }

log "build dependencies"
if [[ $CROSS == 1 ]]; then
	# cross-build-media.sh bakes these into a cached image; only install when missing.
	if ! command -v aarch64-linux-gnu-gcc >/dev/null; then
		dpkg --add-architecture arm64
		apt-get update -qq
		# shellcheck disable=SC2046,SC2086
		DEBIAN_FRONTEND=noninteractive apt-get install -y -qq --no-install-recommends \
			crossbuild-essential-arm64 pkgconf nasm git curl ca-certificates xz-utils patch meson ninja-build \
			python3 $(printf '%s:arm64 ' $LIBS) >/dev/null
	fi
	export PKG_CONFIG=aarch64-linux-gnu-pkg-config
	FFMPEG_CROSS=(--enable-cross-compile --arch=aarch64 --target-os=linux
		--cross-prefix=aarch64-linux-gnu- --pkg-config=aarch64-linux-gnu-pkg-config)
	cat > "$WORK.cross.ini" <<EOC
[binaries]
c = 'aarch64-linux-gnu-gcc'
cpp = 'aarch64-linux-gnu-g++'
ar = 'aarch64-linux-gnu-ar'
strip = 'aarch64-linux-gnu-strip'
pkg-config = 'aarch64-linux-gnu-pkg-config'
[host_machine]
system = 'linux'
cpu_family = 'aarch64'
cpu = 'cortex-a53'
endian = 'little'
EOC
	MESON_CROSS=(--cross-file "$WORK.cross.ini")
else
	# shellcheck disable=SC2086
	$SUDO env DEBIAN_FRONTEND=noninteractive apt-get install -y -qq --no-install-recommends \
		build-essential pkg-config nasm git curl ca-certificates xz-utils patch meson ninja-build python3 \
		$LIBS >/dev/null
	FFMPEG_CROSS=()
	MESON_CROSS=()
fi

mkdir -p "$WORK"
cd "$WORK"

log "FFmpeg $FFMPEG_VER"
if [[ ! -f ffmpeg-$FFMPEG_VER.tar.xz ]]; then
	curl -fsSLO "https://ffmpeg.org/releases/ffmpeg-$FFMPEG_VER.tar.xz"
fi
echo "$FFMPEG_SHA256  ffmpeg-$FFMPEG_VER.tar.xz" | sha256sum -c --quiet
rm -rf "ffmpeg-$FFMPEG_VER"
tar -xf "ffmpeg-$FFMPEG_VER.tar.xz"
cd "ffmpeg-$FFMPEG_VER"
echo "$FFMPEG_VER-ember" > RELEASE
for p in $LE_PATCHES; do
	curl -fsSL "https://raw.githubusercontent.com/LibreELEC/LibreELEC.tv/$LE_COMMIT/packages/multimedia/ffmpeg/patches/$p" \
		| patch -p1 --forward --quiet || { echo "patch failed: $p" >&2; exit 1; }
done
# Shared libs with an rpath, so nothing in /usr is replaced and Debian's ffmpeg stays usable.
./configure --prefix="$PREFIX" "${FFMPEG_CROSS[@]}" \
	--enable-shared --disable-static --disable-doc --disable-debug \
	--enable-version3 --enable-openssl \
	--enable-libdrm --enable-libudev --enable-v4l2-request --enable-v4l2_m2m --enable-hwaccels \
	--disable-vulkan --disable-vaapi --disable-vdpau --disable-cuda-llvm --disable-ffplay \
	--extra-ldflags="-Wl,-rpath,$PREFIX/lib"
make -j"$JOBS"
$SUDO make install
cd "$WORK"

log "mpv $MPV_TAG + PR #14690"
rm -rf mpv
git clone -q --depth 1 --branch "$MPV_TAG" https://github.com/mpv-player/mpv.git
cd mpv
for c in $MPV_PR_COMMITS; do
	curl -fsSL "https://github.com/mpv-player/mpv/commit/$c.patch" | git apply
done
for p in "$PATCHES"/*.patch; do
	git apply "$p" || { echo "patch failed: $p" >&2; exit 1; }
done
PKG_CONFIG_PATH="$PREFIX/lib/pkgconfig" meson setup build "${MESON_CROSS[@]}" \
	--prefix="$PREFIX" --buildtype=release -Dlibmpv=true -Dcplayer=true \
	-Ddrm=enabled -Dgbm=enabled -Degl-drm=enabled -Dalsa=enabled \
	-Dx11=disabled -Dwayland=disabled -Dpulse=disabled -Dpipewire=disabled -Dlua=disabled \
	-Djavascript=disabled -Dlibarchive=disabled -Dlibbluray=disabled -Ddvdnav=disabled \
	-Dcdda=disabled -Dmanpage-build=disabled \
	-Dc_link_args="-Wl,-rpath,$PREFIX/lib"
ninja -C build -j"$JOBS"
$SUDO ninja -C build install

log "done"
if [[ $CROSS == 1 ]]; then
	grep -q "v4l2request" build/config.h || { echo "mpv was built without v4l2request" >&2; exit 1; }
	tar -C / -cJf "${OUT:-/out}/ember-media-aarch64.tar.xz" "${PREFIX#/}"
	ls -l "${OUT:-/out}/ember-media-aarch64.tar.xz"
else
	"$PREFIX/bin/ffmpeg" -hide_banner -hwaccels
	"$PREFIX/bin/mpv" --hwdec=help | grep -i v4l2request || { echo "mpv has no v4l2request hwdec" >&2; exit 1; }
fi
