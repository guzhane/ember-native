#!/usr/bin/env bash
# Rebuild Armbian's Orange Pi 3 LTS U-Boot (linux-u-boot-orangepi3-lts-current 26.11.3) in a Debian
# trixie container, once unchanged (control) and once with the boot-time changes for ember.
# Nothing is written to any SD card or eMMC: this only produces files. See docs/emmc-install.md.
#
#   tools/pi/build-uboot.sh                    # stock binary + config fetched from the Pi (HOST)
#   tools/pi/build-uboot.sh --stock DIR        # ...or from DIR (u-boot-sunxi-with-spl.bin + u-boot-config-target-1)
#
# Output (build/pi/u-boot/):
#   u-boot-sunxi-with-spl-stock.bin       Armbian's binary, as shipped (sha256 pinned below)
#   u-boot-sunxi-with-spl-control.bin     our rebuild of it, same .config (proves the recipe)
#   u-boot-sunxi-with-spl-bootdelay0.bin  CONFIG_BOOTDELAY=0, no "usb start" preboot
#   SHA256SUMS, compare.txt (per-component comparison against the stock binary), *.config
#
# Same inputs as Armbian's build:
#   U-Boot v2026.10 (commit pinned), Armbian's patches from armbian/build at the commit in the Pi's
#   /etc/armbian-release (BUILD_REPOSITORY_COMMIT=0bf4c8e96), applied the way Armbian's patcher
#   orders them (family dir + board_orangepi3-lts, sorted by file name), Armbian's full .config
#   (/usr/lib/linux-u-boot-current-orangepi3-lts/u-boot-config-target-1), trixie's
#   aarch64-linux-gnu-gcc 14.2.0-19 (the stock binary says it was built with it), and
#   SOURCE_DATE_EPOCH = the stock binary's build banner (Nov 25 2026 14:12:01 UTC).
#   BL31 (TF-A lts-v2.14.11, DEBUG=1) and SCP (crust) are NOT rebuilt: they are extracted from the
#   stock binary's FIT, so they are byte-identical by construction. Only SPL and U-Boot proper are
#   compiled here.
#
# The ember build changes exactly two options (everything else stays Armbian's):
#   CONFIG_BOOTDELAY=0     no 1 s autoboot countdown. Still interruptible: with 0 U-Boot checks the
#                          serial console once, so holding a key at power-on stops it. (-2 would not.)
#   CONFIG_PREBOOT=""      Armbian's preboot is "usb start": it brings up xHCI/EHCI/OHCI and scans the
#                          bus (the 2.4 GHz remote dongle) on every boot before boot.scr is even looked
#                          for. Nothing in the normal path needs USB; the usb0 boot target still runs
#                          "usb start" itself if mmc fails, so USB boot as a rescue path still works.
#                          (ARCH_SUNXI selects USE_PREBOOT, so the string is emptied instead; with ""
#                          PREBOOT_DEFINED goes off and there is no preboot variable at all.)
#   Not changed: boot_targets (fel mmc_auto usb0 pxe dhcp). mmc_auto boots from the device U-Boot was
#   loaded from, so network and USB are only reached after mmc fails; they are the recovery path.
#   Ethernet is probed at "Net:" init (no DHCP); removing CONFIG_NET would also drop pxe/dhcp rescue.
set -euo pipefail
cd "$(dirname "$0")/../.."
root=$PWD
work=target/uboot
out=build/pi/u-boot
mkdir -p "$work" "$out"

STOCK_SHA256=f264448fe78d0e92efa25e91d85b94a2068c092c65588ba15b46108a11d69f13
STOCK_CONFIG_SHA256=f773d3e6f17130d6fe20f29281b6698a3315750c5902eb2347d89e1ae100cf8e
UBOOT_TAG=v2026.10
UBOOT_COMMIT=5508406582f6f7120dce0c4b3059819a41788db2
ARMBIAN_COMMIT=0bf4c8e966d7eb4fc80189fa88d95ae0f5a74084
BOARD=orangepi3-lts
PATCHDIR=v2026.10-sunxi64
EPOCH=1795615921 # "Nov 25 2026 - 14:12:01 +0000", the stock SPL/U-Boot banner
host=${HOST:-ember@192.168.1.140}
ssh_opts=(-i ~/.ssh/id_ember_dev -o IdentitiesOnly=yes -o UserKnownHostsFile=~/.ssh/known_hosts_ember_dev)

die() { echo "build-uboot: $*" >&2; exit 1; }

stock_dir=""
while [[ $# -gt 0 ]]; do
	case $1 in
	--stock) stock_dir=${2:?--stock DIR}; shift 2 ;;
	-h | --help) sed -n '2,36p' "$0"; exit 0 ;;
	*) die "unknown argument: $1" ;;
	esac
done

# ---- stock binary + config ------------------------------------------------------------------------
mkdir -p "$work/stock"
if [[ -n $stock_dir ]]; then
	cp "$stock_dir/u-boot-sunxi-with-spl.bin" "$stock_dir/u-boot-config-target-1" "$work/stock/"
elif ! echo "$STOCK_SHA256  $work/stock/u-boot-sunxi-with-spl.bin" | sha256sum -c --status 2>/dev/null; then
	d=/usr/lib/linux-u-boot-current-$BOARD
	for f in u-boot-sunxi-with-spl.bin u-boot-config-target-1; do
		ssh "${ssh_opts[@]}" "$host" "cat $d/$f" >"$work/stock/$f.tmp" && mv "$work/stock/$f.tmp" "$work/stock/$f"
	done
fi
echo "$STOCK_SHA256  $work/stock/u-boot-sunxi-with-spl.bin" | sha256sum -c --status ||
	die "stock u-boot-sunxi-with-spl.bin is not the pinned 26.11.3 one (Armbian upgraded? re-pin after checking)"
echo "$STOCK_CONFIG_SHA256  $work/stock/u-boot-config-target-1" | sha256sum -c --status ||
	die "stock u-boot-config-target-1 does not match the pinned sha256"

# ---- container --------------------------------------------------------------------------------------
image=ember-uboot-xbuild:trixie
docker build -q -t "$image" - >/dev/null <<'DOCKERFILE'
FROM debian:trixie
RUN apt-get update -qq && DEBIAN_FRONTEND=noninteractive apt-get install -y -qq --no-install-recommends \
      gcc-aarch64-linux-gnu binutils-aarch64-linux-gnu gcc make bc bison flex python3 python3-dev \
      python3-setuptools python3-pyelftools python3-libfdt swig libssl-dev libgnutls28-dev uuid-dev \
      device-tree-compiler u-boot-tools git ca-certificates patch file >/dev/null && \
    rm -rf /var/lib/apt/lists/*
DOCKERFILE

docker run --rm -i -u "$(id -u):$(id -g)" -e HOME=/tmp -v "$root:/w" -w /w \
	-e UBOOT_TAG="$UBOOT_TAG" -e UBOOT_COMMIT="$UBOOT_COMMIT" -e ARMBIAN_COMMIT="$ARMBIAN_COMMIT" \
	-e BOARD="$BOARD" -e PATCHDIR="$PATCHDIR" -e EPOCH="$EPOCH" -e WORK="$work" -e OUT="$out" \
	"$image" bash -s <<'IN_CONTAINER'
set -euo pipefail
cd "/w/$WORK"
echo "compiler: $(aarch64-linux-gnu-gcc --version | head -1)"

# Sources, pinned by commit.
if [[ ! -d u-boot.git ]]; then
	git clone -q --bare --depth 1 --branch "$UBOOT_TAG" https://github.com/u-boot/u-boot u-boot.git
fi
[[ $(git -C u-boot.git rev-parse "$UBOOT_TAG^{commit}") == "$UBOOT_COMMIT" ]] || { echo "u-boot $UBOOT_TAG is not $UBOOT_COMMIT" >&2; exit 1; }
if [[ ! -d armbian ]]; then
	git init -q armbian
	git -C armbian remote add origin https://github.com/armbian/build
	git -C armbian config core.sparseCheckout true
	printf '%s\n' "/patch/u-boot/$PATCHDIR/" >armbian/.git/info/sparse-checkout
fi
if [[ $(git -C armbian rev-parse HEAD 2>/dev/null) != "$ARMBIAN_COMMIT" ]]; then
	git -C armbian fetch -q --depth 1 --filter=blob:none origin "$ARMBIAN_COMMIT"
	git -C armbian checkout -q "$ARMBIAN_COMMIT"
fi

# BL31 and SCP straight out of the stock FIT (at 32 KiB, after the 32 KiB eGON SPL).
mkdir -p blobs
dd if=stock/u-boot-sunxi-with-spl.bin of=blobs/stock-fit.itb bs=1k skip=32 status=none
dumpimage -T flat_dt -p 1 -o blobs/bl31.bin blobs/stock-fit.itb >/dev/null # image 1 = atf
dumpimage -T flat_dt -p 2 -o blobs/scp.bin blobs/stock-fit.itb >/dev/null  # image 2 = scp
file blobs/bl31.bin blobs/scp.bin | sed 's/^/  /'

# Armbian's patch order: unique file names from the family dir and the board dir, sorted (LC_ALL=C),
# the board's copy winning on a name clash (lib/functions/compilation/patch/patching.sh).
pd=armbian/patch/u-boot/$PATCHDIR
mapfile -t names < <( { (cd "$pd" && ls -1 ./*.patch 2>/dev/null); (cd "$pd/board_$BOARD" && ls -1 ./*.patch 2>/dev/null); } |
	sed 's#^\./##' | LC_ALL=C sort -u)

build() { # name, extra scripts/config args...
	local name=$1; shift
	local src=src-$name
	rm -rf "$src"
	git clone -q --shared u-boot.git "$src" 2>/dev/null || git clone -q u-boot.git "$src"
	git -C "$src" checkout -q "$UBOOT_COMMIT"
	local n p
	for n in "${names[@]}"; do
		p=$pd/board_$BOARD/$n
		[[ -f $p ]] || p=$pd/$n
		git -C "$src" apply --whitespace=nowarn "$PWD/$p" 2>/dev/null ||
			patch -d "$src" -p1 -s -N --no-backup-if-mismatch <"$p" ||
			{ echo "patch failed: $p" >&2; exit 1; }
	done
	[[ $name == control ]] && printf '  applied %s\n' "${names[@]}"
	# Drop git metadata: in a git tree, scripts/setlocalversion appends "-dirty" (uncommitted patches)
	# or "+" (commits past the tag) to the version string, which shifts everything after it.
	rm -rf "$src/.git"
	cp stock/u-boot-config-target-1 "$src/.config"
	local cflags="-fdiagnostics-color=never -Wno-error=maybe-uninitialized -Wno-error=misleading-indentation -Wno-error=attributes -Wno-error=address-of-packed-member -Wno-error=implicit-function-declaration -Wno-error=implicit-int -Wno-error=int-conversion -Wno-error=incompatible-pointer-types -Wno-error=array-parameter"
	local mk=(make -C "$src" -j"$(nproc)" CROSS_COMPILE=aarch64-linux-gnu- BL31="$PWD/blobs/bl31.bin" SCP="$PWD/blobs/scp.bin")
	"${mk[@]}" olddefconfig >/dev/null
	if ! diff -q <(grep -v '^#' stock/u-boot-config-target-1 | sort) <(grep -v '^#' "$src/.config" | sort) >/dev/null; then
		echo "  NOTE: olddefconfig changed the stock .config:"; diff <(grep -v '^#' stock/u-boot-config-target-1 | sort) <(grep -v '^#' "$src/.config" | sort) | sed 's/^/    /' || true
	fi
	if [[ $# -gt 0 ]]; then
		"$src/scripts/config" --file "$src/.config" "$@"
		"${mk[@]}" olddefconfig >/dev/null
	fi
	echo "== $name: config vs stock"
	diff <(grep -v '^#' stock/u-boot-config-target-1 | sort) <(grep -v '^#' "$src/.config" | sort) | sed 's/^/  /' || true
	env -i PATH="$PATH" HOME=/tmp SOURCE_DATE_EPOCH="$EPOCH" CFLAGS="$cflags" KCFLAGS="$cflags" \
		"${mk[@]}" BINMAN_ALLOW_MISSING=1 >"build-$name.log" 2>&1 || { tail -30 "build-$name.log" >&2; exit 1; }
	cp "$src/u-boot-sunxi-with-spl.bin" "/w/$OUT/u-boot-sunxi-with-spl-$name.bin"
	cp "$src/.config" "/w/$OUT/$name.config"
	grep -iE 'missing|warning: .*blob' "build-$name.log" | sed 's/^/  build: /' || true
}

build control
build bootdelay0 --set-val BOOTDELAY 0 --set-str PREBOOT ""
cp stock/u-boot-sunxi-with-spl.bin "/w/$OUT/u-boot-sunxi-with-spl-stock.bin"
cp stock/u-boot-config-target-1 "/w/$OUT/stock.config"

# Per-component comparison: SPL (eGON, first 32 KiB) and each FIT image's payload.
cd "/w/$OUT"
python3 - <<'PY' | tee compare.txt
import hashlib, struct, libfdt
def parts(path):
    d = open(path, 'rb').read()
    spl_len = struct.unpack('<I', d[16:20])[0]
    out = {'file': d, 'spl (eGON)': d[:spl_len]}
    fit = d[0x8000:]
    fdt = libfdt.Fdt(fit)
    hdr = struct.unpack('>I', fit[4:8])[0]
    base = (hdr + 3) & ~3
    out['fit timestamp'] = struct.pack('>I', fdt.getprop(0, 'timestamp').as_uint32())
    images = fdt.path_offset('/images')
    node = fdt.first_subnode(images)
    while True:
        name = fdt.get_name(node)
        try:
            off = fdt.getprop(node, 'data-offset').as_uint32(); size = fdt.getprop(node, 'data-size').as_uint32()
            data = fit[base + off: base + off + size]
        except libfdt.FdtException:
            data = bytes(fdt.getprop(node, 'data'))
        out['fit ' + name] = data
        try: node = fdt.next_subnode(node)
        except libfdt.FdtException: break
    return out
stock = parts('u-boot-sunxi-with-spl-stock.bin')
# binman stamps the FIT with SOURCE_DATE_EPOCH (14:12:01); Armbian's FIT was made 8 s after the
# banner (14:12:09). With that one field put back, the whole control file must equal the stock one.
ctl = bytearray(parts('u-boot-sunxi-with-spl-control.bin')['file'])
ts = ctl.find(parts('u-boot-sunxi-with-spl-control.bin')['fit timestamp'], 0x8000)
ctl[ts:ts + 4] = stock['fit timestamp']
same = hashlib.sha256(ctl).hexdigest() == hashlib.sha256(stock['file']).hexdigest()
print(f'control with the stock FIT timestamp: sha256 {hashlib.sha256(ctl).hexdigest()} -> '
      + ('IDENTICAL to stock' if same else 'still differs from stock'))
for name in ('control', 'bootdelay0'):
    other = parts(f'u-boot-sunxi-with-spl-{name}.bin')
    print(f'== {name} vs stock')
    for k in stock:
        a, b = stock[k], other.get(k, b'')
        if a == b:
            print(f'  {k:16} identical ({len(a)} bytes)')
        else:
            n = min(len(a), len(b)); diff = sum(1 for i in range(n) if a[i] != b[i]) + abs(len(a) - len(b))
            print(f'  {k:16} DIFFERS: {len(a)} vs {len(b)} bytes, {diff} bytes differ')
    for s in (b'bootdelay=', b'preboot='):
        for label, d in (('stock', stock['fit uboot']), (name, other['fit uboot'])):
            i = d.find(s)
            print(f'  default env {label:10} ' + (d[i:d.index(b"\0", i)].decode() if i >= 0 else f'(no {s.decode()} variable)'))
PY
IN_CONTAINER

cd "$out"
sha256sum u-boot-sunxi-with-spl-*.bin >SHA256SUMS
cat SHA256SUMS
echo "build-uboot: done -> $out (nothing was written to any device)"
