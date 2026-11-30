#!/usr/bin/env bash
# Move the running Armbian system (booted from the SD card) onto the Orange Pi 3 LTS eMMC, replacing
# whatever is there (LibreELEC). Dry run by default: it prints exactly what it would do and writes
# nothing. See docs/emmc-install.md for the procedure, the backup and the rollback.
#
#   sudo ./install-emmc.sh                                   # dry run: checks + the full plan
#   sudo ./install-emmc.sh --i-have-a-backup --yes           # do it
#
#   --target DEV       the eMMC (default: the only mmc disk with a boot0 hardware partition that is
#                      not the disk / lives on). Given or found, it must pass the same checks.
#   --uboot stock|bootdelay0|FILE
#                      the bootloader written at 8 KiB of the eMMC (default: stock, Armbian's own
#                      /usr/lib/linux-u-boot-*/u-boot-sunxi-with-spl.bin). bootdelay0 = the
#                      u-boot-sunxi-with-spl-bootdelay0.bin next to this script (tools/pi/build-uboot.sh).
#   --enable-ember     enable ember.service on the eMMC copy only (the SD keeps its own state)
#   --fresh            repartition + mkfs even if the eMMC already holds a previous run's layout
#                      (default: a previous layout is kept and re-synced with rsync --delete)
#   --i-have-a-backup --yes   both required to write anything
#
# What it does (act mode), in this order:
#   1. checks: root, booted from an SD card, target is an eMMC (MMC type + boot0) and not the root
#      disk, eMMC boot partitions not enabled in EXT_CSD, ember-app not running (live SQLite db),
#      the source fits; source preflight (boot files, fstab/armbianEnv ids, config.toml 0600, the
#      install-service.sh files vs tools/pi [drift = warning], boot-trim masks), dry run too.
#   2. unmounts read-only mounts of the target (LibreELEC's /mnt/le-ro), clears the target's
#      read-only flag (blockdev --setrw). Never touches <dev>boot0/boot1 or EXT_CSD.
#   3. fresh layout: wipefs, zero the first 16 MiB (old U-Boot + table), sfdisk a dos table (GPT's
#      entry array would collide with the SPL at 8 KiB) with one bootable ext4 partition at 16 MiB to
#      the end, mkfs.ext4 with the source root's exact feature list (the set this U-Boot reads today).
#      Same layout as Armbian's armbian-install "boot from eMMC" (module_partitioner, FIRSTSECTOR 32768).
#   4. rsync -aHAXx --numeric-ids --delete from a plain bind mount of / (so the on-disk /var/log under
#      log2ram is copied, not the zram, and no other mounts leak in), minus the usual Armbian excludes.
#   5. fix-ups on the copy: the SD's root UUID/PARTUUID -> the eMMC's in /etc/fstab,
#      /boot/armbianEnv.txt, armbianEnv.txt.ember-orig and boot-trim's backup of it (so a later
#      `boot-trim.sh undo --boot` on the eMMC points at the eMMC, not the SD). Marker file
#      /etc/ember-emmc-install. Optional: systemctl --root enable ember.
#   6. verification of the copy (boot files, fstab/armbianEnv agree with blkid, ember pieces present
#      with their modes, the install-service.sh files identical to the SD's, boot-trim state carried).
#      A failed check stops here, BEFORE the bootloader is written: an eMMC without U-Boot does not
#      boot, so the board keeps booting whatever SD card is in it.
#   7. dd the U-Boot binary to 8 KiB of the eMMC user area, read it back and compare.
#
# Testing only: --test-loop allows a loop device (major 7) as --target and needs --source DIR (a staged
# root tree instead of /). SOURCE_UUID / SOURCE_PARTUUID override the source ids in that mode.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
START=32768     # first partition at 16 MiB (sectors of 512 B)
UBOOT_SEEK_KIB=8
FS_LABEL=armbi_emmc
marker=/etc/ember-emmc-install
# Paths never copied (relative to /). Same spirit as /usr/lib/armbian-install/exclude.txt; /boot is
# copied here because it lives on the root filesystem. Directories stay, their contents don't.
EXCLUDES=('/dev/*' '/proc/*' '/sys/*' '/run/*' '/tmp/*' '/mnt/*' '/media/*' '/var/log/journal/*'
	'/var/log.hdd/*' '/var/tmp/*' '/var/cache/apt/archives/*.deb' '/swapfile' '/ddbr/*')
# Where the SD's root UUID/PARTUUID may be written down (fstab, armbianEnv.txt, its .ember-orig copy,
# boot-trim's backup of it, armbian-tuning's fstab backups): every text file there naming them is
# rewritten to the eMMC's ids on the copy. UUIDs are unique strings, so this cannot hit anything else.
ID_DIRS=(/etc /boot /var/lib/ember-boot-trim)
# boot-trim's masked units (tools/pi/boot-trim.sh MASK=): carried over as /dev/null symlinks.
MASKED=(keyboard-setup.service console-setup.service systemd-binfmt.service)

die() { echo "install-emmc: ERROR: $*" >&2; exit 1; }
note() { echo "  $*"; }
hdr() { echo; echo "== $*"; }

orig_args=("$@")
target="" uboot=stock enable=0 fresh=0 backup=0 yes=0 test_loop=0 source_dir=""
while [[ $# -gt 0 ]]; do
	case $1 in
	--target) target=${2:?--target DEV}; shift 2 ;;
	--uboot) uboot=${2:?--uboot stock|bootdelay0|FILE}; shift 2 ;;
	--enable-ember) enable=1; shift ;;
	--fresh) fresh=1; shift ;;
	--i-have-a-backup) backup=1; shift ;;
	--yes) yes=1; shift ;;
	--dry-run) shift ;; # the default; accepted for clarity
	--test-loop) test_loop=1; shift ;;
	--source) source_dir=${2:?--source DIR}; shift 2 ;;
	-h | --help) sed -n '2,46p' "$0"; exit 0 ;;
	*) die "unknown argument: $1" ;;
	esac
done
act=0
((backup && yes)) && act=1
((backup != yes)) && die "acting needs both --i-have-a-backup and --yes (got only one); nothing done"
[[ $(id -u) == 0 ]] || die "run as root (sudo); the dry run needs it too (blkid, EXT_CSD)"
((test_loop)) && [[ -z $source_dir ]] && die "--test-loop needs --source DIR"
[[ -n $source_dir && $test_loop == 0 ]] && die "--source is for --test-loop only"

# The one write gate: every command that changes a disk or a file goes through run/run_sh.
run() { if ((act)); then echo "  + $*"; "$@"; else echo "  [dry-run] $*"; fi; }
run_sh() { if ((act)); then echo "  + $1"; bash -c "$1"; else echo "  [dry-run] $1"; fi; }

# Cleanup on exit: unmount what we mounted, detach test loops.
mnt=/mnt/emmc-install.target src_bind=/mnt/emmc-install.source
loops=() locks=() excl=""
# An exclusive BSD lock on a whole-disk device makes systemd-udevd hold back its probing of it and of
# its partitions until the lock goes (systemd's "Locking Block Device Access" convention for
# partitioning tools), so nothing reads or auto-mounts half-written partitions. util-linux tools take
# no lock of their own unless asked (LOCK_BLOCK_DEVICE), so ours cannot deadlock them.
export LOCK_BLOCK_DEVICE=0
lock_dev() { local fd; exec {fd}<"$1"; flock -x "$fd"; locks+=("$fd"); }
cleanup() {
	if ((act)); then
		mountpoint -q "$mnt" && umount "$mnt"
		mountpoint -q "$src_bind" && umount "$src_bind"
		rmdir "$mnt" "$src_bind" 2>/dev/null || true
	fi
	local l fd
	for l in "${loops[@]}"; do losetup -d "$l" 2>/dev/null || true; done # cleared once our lock fd closes
	for fd in "${locks[@]}"; do exec {fd}<&-; done
	[[ -n $excl ]] && rm -f "$excl"
	return 0
}
trap cleanup EXIT

for c in sfdisk mkfs.ext4 wipefs rsync blkid dumpe2fs e2fsck lsblk findmnt blockdev cmp dd; do
	command -v "$c" >/dev/null || die "missing tool: $c"
done

echo "install-emmc: $( ((act)) && echo 'ACT MODE: the target will be ERASED' || echo 'dry run (nothing is written; add --i-have-a-backup --yes to act)')"

# ---- 1. what are we copying from? -------------------------------------------------------------------
hdr "source"
if ((test_loop)); then
	src_root=$(cd "$source_dir" && pwd)
	src_uuid=${SOURCE_UUID:-$(awk '$2 == "/" { sub(/^UUID=/, "", $1); print $1 }' "$src_root/etc/fstab")}
	src_partuuid=${SOURCE_PARTUUID:-}
	note "TEST: staged tree $src_root (not the running system)"
else
	src_root=/
	src_dev=$(findmnt -no SOURCE /)
	pk=$(lsblk -no PKNAME "$src_dev" 2>/dev/null) || true
	[[ -n $pk ]] || die "/ is on $src_dev, not on a partition of a disk: not the Armbian SD system"
	src_disk=/dev/$pk
	src_uuid=$(blkid -s UUID -o value "$src_dev")
	src_partuuid=$(blkid -s PARTUUID -o value "$src_dev")
	note "/ is $src_dev on $src_disk ($(cat "/sys/block/${src_disk#/dev/}/device/type" 2>/dev/null || echo '?'))"
	# Booted from the SD card: the root disk is an SD card (MMC subsystem type SD, no boot partitions).
	[[ $(cat "/sys/block/${src_disk#/dev/}/device/type" 2>/dev/null) == SD ]] ||
		die "/ is not on an SD card: this must run from the SD system, copying it to the eMMC"
	[[ -e /sys/block/${src_disk#/dev/}boot0 ]] && die "$src_disk has boot partitions: that is an eMMC, not the SD"
	if pgrep -x ember-app >/dev/null; then
		msg="ember-app is running (pid $(pgrep -x ember-app | tr '\n' ' ')): its SQLite db would be copied mid-write"
		((act)) && die "$msg; stop it first (sudo systemctl stop ember, or deploy-app.sh stop)"
		note "WARNING: $msg. Stop it before the real run."
	fi
fi
[[ -n $src_uuid ]] || die "cannot find the source root UUID"
note "root UUID $src_uuid, PARTUUID ${src_partuuid:-?}"
src_used_kib=$(df -k --output=used "$src_root" | tail -1 | tr -d ' ')
((test_loop)) && src_used_kib=$(du -skx "$src_root" | cut -f1)
note "used: $((src_used_kib / 1024)) MiB"

# ---- target ------------------------------------------------------------------------------------------
hdr "target"
if [[ -z $target ]]; then
	((test_loop)) && die "--test-loop needs an explicit --target /dev/loopN"
	cands=()
	for l in /dev/disk/by-path/*-boot0; do
		[[ -e $l ]] || continue
		b=$(basename "$(readlink -f "$l")") # mmcblkXboot0
		d=${b%boot0}
		[[ -n ${src_disk:-} && /dev/$d == "$src_disk" ]] && continue
		cands+=("/dev/$d")
	done
	[[ ${#cands[@]} == 1 ]] || die "expected exactly one eMMC (disk with boot0, not the root disk), found: ${cands[*]:-none}"
	target=${cands[0]}
	note "found $target: the only mmc disk with a boot0 partition that is not the root disk"
fi
[[ -b $target ]] || die "$target is not a block device"
target=$(readlink -f "$target")
tname=$(basename "$target")
if ((test_loop)); then
	[[ $(stat -c %t "$target") == 7 ]] || die "--test-loop: $target is not a loop device (major 7)"
	note "TEST: loop device $target ($(losetup -nO BACK-FILE "$target" 2>/dev/null || echo '?'))"
else
	[[ $(cat "/sys/block/$tname/device/type" 2>/dev/null) == MMC ]] || die "$target is not an eMMC (device/type != MMC)"
	[[ -e /sys/block/${tname}boot0 && -b /dev/${tname}boot0 ]] || die "$target has no ${tname}boot0: not an eMMC"
	[[ $target == "$src_disk" ]] && die "$target is the disk / is on"
	lsblk -lnpo NAME "$target" | grep -qx "$src_dev" && die "/ lives on $target"
	# The H6 boot ROM reads the user area at 8 KiB unless EXT_CSD enables a boot partition
	# (PARTITION_CONFIG bits 3-5). LibreELEC left it at 0x00 and boot0/1 empty; make sure it still is.
	if command -v mmc >/dev/null; then
		pc=$(mmc extcsd read "$target" 2>/dev/null | sed -n 's/.*PARTITION_CONFIG: \(0x[0-9a-fA-F]*\).*/\1/p' | head -1)
		[[ -n $pc ]] || die "could not read EXT_CSD PARTITION_CONFIG of $target"
		(((pc >> 3) & 7)) && die "EXT_CSD PARTITION_CONFIG=$pc enables a boot partition: the boot ROM might load ${tname}boot0/1 instead of what we write. Not handled; see docs/emmc-install.md"
		note "EXT_CSD PARTITION_CONFIG=$pc (no boot partition enabled: the boot ROM reads the user area at 8 KiB)"
	else
		note "WARNING: mmc-utils missing, EXT_CSD not checked (apt install mmc-utils)"
	fi
	note "model $(cat "/sys/block/$tname/device/name" 2>/dev/null), boot0/boot1 left alone"
fi
tsize=$(blockdev --getsize64 "$target")
note "size $tsize bytes ($((tsize / 1024 / 1024)) MiB), read-only flag $(blockdev --getro "$target")"
lsblk -o NAME,SIZE,FSTYPE,LABEL,UUID,MOUNTPOINTS "$target" | sed 's/^/    /'
part_mib=$(((tsize / 512 - START) / 2048))
((src_used_kib / 1024 * 110 / 100 < part_mib)) || die "source ($((src_used_kib / 1024)) MiB + 10%) does not fit the ${part_mib} MiB partition"

# Mounts on the target: read-only ones are unmounted in act mode, a read-write one means someone is
# using it: refuse.
mounts=()
while read -r dev mp opts; do
	[[ -n $mp ]] || continue
	[[ $opts == ro,* || $opts == ro ]] || die "$dev is mounted read-write at $mp; refusing"
	mounts+=("$mp")
done < <(lsblk -lnpo NAME "$target" | tail -n +2 | while read -r p; do findmnt -rno SOURCE,TARGET,OPTIONS -S "$p" 2>/dev/null || true; done)

# Existing layout from an earlier run of this script (kept unless --fresh): a dos table with one
# partition at START holding ext4 labelled FS_LABEL. Probed at the offset (read-only), so it works
# without partition nodes too.
probe() { blkid -p -O $((START * 512)) -s "$1" -o value "$target" 2>/dev/null || true; }
mode=fresh
if ((!fresh)) && [[ $(sfdisk -d "$target" 2>/dev/null | grep -c 'start=') == 1 ]] &&
	sfdisk -d "$target" 2>/dev/null | grep -q "start= *$START," && [[ $(probe LABEL) == "$FS_LABEL" ]]; then
	mode=update
fi
if [[ $mode == update ]]; then
	new_uuid=$(probe UUID)
	labelid=$(sfdisk -d "$target" | sed -n 's/^label-id: 0x//p')
	new_partuuid=$labelid-01
	note "holds a previous install ($FS_LABEL, UUID $new_uuid, PARTUUID $new_partuuid): keep the layout, re-sync (--fresh redoes it)"
else
	new_uuid=$(cat /proc/sys/kernel/random/uuid)
	while :; do
		labelid=$(od -An -N4 -tx4 /dev/urandom | tr -d ' ')
		[[ $labelid != 00000000 && $labelid != "${src_partuuid%-*}" ]] && break
	done
	new_partuuid=$labelid-01
	note "fresh layout: dos label-id 0x$labelid, partition 1 at sector $START (16 MiB) to the end, ext4 UUID $new_uuid"
fi

# ---- U-Boot ------------------------------------------------------------------------------------------
case $uboot in
stock)
	ub=$(ls -1 "$src_root"/usr/lib/linux-u-boot-*/u-boot-sunxi-with-spl.bin 2>/dev/null | head -1)
	[[ -n $ub ]] || die "no stock U-Boot under $src_root/usr/lib/linux-u-boot-*/"
	;;
bootdelay0) ub=$here/u-boot-sunxi-with-spl-bootdelay0.bin ;;
*) ub=$uboot ;;
esac
[[ -f $ub ]] || die "U-Boot binary not found: $ub"
ub_size=$(stat -c %s "$ub")
((ub_size > 32768 && ub_size < (START * 512 - UBOOT_SEEK_KIB * 1024))) || die "$ub: odd size $ub_size"
[[ $(dd if="$ub" bs=1 skip=4 count=8 status=none) == eGON.BT0 ]] || die "$ub has no eGON.BT0 header: not a sunxi SPL image"
ub_sum=$(sha256sum "$ub" | cut -d' ' -f1)
case $ub_sum in
f264448fe78d0e92efa25e91d85b94a2068c092c65588ba15b46108a11d69f13) ub_what="Armbian 26.11.3 stock (bootdelay=1)" ;;
20cc9b94d1d7a7bf21b4450aeb85d0ec4198a33d557e78106e87f0970a946c9f) ub_what="ember bootdelay=0, no usb preboot (build-uboot.sh)" ;;
*) ub_what="unknown build" ;;
esac
hdr "bootloader"
note "$ub"
note "$ub_size bytes, sha256 $ub_sum = $ub_what"
note "written at $UBOOT_SEEK_KIB KiB of $target (user area), last; ${tname}boot0/1 are not touched"

# ---- what the copy will carry, as seen on the source -------------------------------------------------
ember_home=$(awk -F: '$1 == "ember" { print $6 }' "$src_root/etc/passwd")
[[ -n $ember_home ]] || die "no user ember in $src_root/etc/passwd"
hdr "ember pieces on the source (carried by the copy)"
show() { # path
	local p=$src_root/${1#/}
	if [[ -e $p ]]; then note "$(stat -c '%A %U:%G' "$p") $1 $( [[ -d $p ]] && du -sh "$p" | cut -f1)"; else note "MISSING   $1"; fi
}
for p in /opt/ember/bin/ember-app /opt/ember/lib /opt/ember/mesa/env "$ember_home/.config/ember" \
	"$ember_home/.config/ember/config.toml" "$ember_home/.local/share/ember/ember.db" \
	"$ember_home/.local/share/ember/picons" /etc/asound.conf /etc/systemd/system/ember.service \
	/etc/udev/rules.d/71-ember.rules /etc/sudoers.d/ember-power /var/lib/ember-boot-trim/units; do
	show "$p"
done
note "ember.service on the source: $(readlink "$src_root/etc/systemd/system/multi-user.target.wants/ember.service" >/dev/null && echo enabled || echo disabled); on the eMMC: $( ((enable)) && echo 'enabled (--enable-ember)' || echo 'same as the source')"
id_files=()
for d in "${ID_DIRS[@]}"; do
	[[ -d ${src_root%/}$d ]] || continue
	while read -r f; do id_files+=("${f#"${src_root%/}"}"); done < <(grep -rIl -e "$src_uuid" ${src_partuuid:+-e "$src_partuuid"} "${src_root%/}$d" 2>/dev/null)
done
note "files naming the SD's root ids (rewritten on the copy): ${id_files[*]:-none}"
if [[ -f $src_root/boot/fixup.scr ]]; then
	note "boot-trim boot stage is APPLIED on the source (fixup.scr): the eMMC copy gets rootdev=PARTUUID=$new_partuuid"
fi

# Source preflight (dry run too): what the copy needs must already be right on the SD, because the
# copy is only checked against the SD after the eMMC has been erased.
hdr "source preflight"
src_bad=0
pf_ok() { echo "  ok   $*"; }
pf_fail() { echo "  FAIL $*"; src_bad=1; }
pf_warn() { echo "  WARN $*"; }
src_fdt=$(sed -n 's/^fdtfile=//p' "$src_root/boot/armbianEnv.txt" 2>/dev/null)
for f in boot.scr armbianEnv.txt Image uInitrd "dtb/${src_fdt:-allwinner/sun50i-h6-orangepi-3-lts.dtb}"; do
	[[ -s $src_root/boot/$f ]] && pf_ok "/boot/$f" || pf_fail "/boot/$f missing on the source"
done
grep -qE "^UUID=${src_uuid}[[:space:]]+/[[:space:]]" "$src_root/etc/fstab" && pf_ok "fstab mounts / by UUID=$src_uuid" ||
	pf_fail "the source fstab does not mount / by UUID=$src_uuid: the fix-up would not apply"
grep -qE "^rootdev=(UUID=$src_uuid|PARTUUID=${src_partuuid:-none})$" "$src_root/boot/armbianEnv.txt" && pf_ok "armbianEnv.txt $(grep '^rootdev=' "$src_root/boot/armbianEnv.txt")" ||
	pf_fail "armbianEnv.txt rootdev is neither UUID=$src_uuid nor PARTUUID=${src_partuuid:-?}"
cfg=$src_root/${ember_home#/}/.config/ember/config.toml
if [[ -e $cfg ]]; then
	[[ $(stat -c %a "$cfg") == 600 ]] && pf_ok "config.toml 0600" || pf_fail "config.toml is $(stat -c %a "$cfg"), must be 0600 (chmod 600 it first)"
else
	pf_warn "no $ember_home/.config/ember/config.toml on the source (ember would start unconfigured)"
fi
[[ -x $src_root/opt/ember/bin/ember-app ]] && pf_ok "/opt/ember/bin/ember-app" || pf_warn "no /opt/ember/bin/ember-app (install-service.sh --bin before enabling)"
((enable)) && [[ ! -x $src_root/opt/ember/bin/ember-app ]] && pf_fail "--enable-ember without /opt/ember/bin/ember-app"
# The service files and asound.conf: the copy carries what the SD has installed. Drift from tools/pi
# (other workers keep editing ember.service) is reported, not fatal: refresh the SD first with
# `sudo ./install-service.sh` (recommended, it is idempotent), or run it after the first eMMC boot.
svc_pairs=()
if [[ -f $here/install-service.sh ]]; then
	ud=$(sed -n 's/^unit_dir=//p' "$here/install-service.sh")
	while IFS=: read -r s d; do svc_pairs+=("$s:${d//\$unit_dir/$ud}"); done < <(sed -n '/^files=(/,/^)/p' "$here/install-service.sh" | grep -o '"[^"]*:[^"]*"' | tr -d '"')
	[[ -f $src_root/etc/asound.conf ]] && svc_pairs+=("asound.conf:/etc/asound.conf")
	drift=0
	for pr in "${svc_pairs[@]}"; do
		s=${pr%%:*} d=${pr#*:}
		[[ -f $here/$s ]] || continue
		if cmp -s "$here/$s" "$src_root/${d#/}"; then pf_ok "$d == tools/pi/$s"; else pf_warn "$d differs from tools/pi/$s (or is missing)"; drift=1; fi
	done
	((drift)) && pf_warn "the copy carries the SD's installed versions; to carry tools/pi's instead run 'sudo $here/install-service.sh' on the SD first, or after the first eMMC boot"
else
	pf_warn "no install-service.sh next to this script: service files not compared with tools/pi"
fi
for u in "${MASKED[@]}"; do
	[[ $(readlink "$src_root/etc/systemd/system/$u" 2>/dev/null) == /dev/null ]] && pf_ok "$u masked (boot-trim services stage)" ||
		pf_warn "$u not masked on the source: boot-trim's services stage is not applied (run boot-trim.sh apply after the first eMMC boot)"
done
((src_bad == 0)) || { ((act)) && die "source preflight failed; nothing written"; note "source preflight FAILED: the real run would refuse"; }

# ---- 2+3. prepare the target -------------------------------------------------------------------------
hdr "plan: target preparation"
for mp in "${mounts[@]}"; do run umount "$mp"; done
if ((!test_loop)); then
	for d in $(lsblk -lnpo NAME "$target"); do
		[[ $(blockdev --getro "$d") == 1 ]] && run blockdev --setrw "$d"
	done
fi
pdev=""
part_dev() { # -> pdev: partition 1 of the target (or, in a container without partition nodes, an offset loop)
	pdev=""
	local p
	# The kernel (devtmpfs) creates the partition node on the re-read; udev is held off by our lock,
	# so no `udevadm settle` (it would wait for the held-back events).

	if ((act)); then
		# BLKRRPART swaps the whole table at once. If it is refused, drop every old node before adding
		# the new ones: `partx -u` would try to add the new p1 while the old p2 it overlaps still exists.
		if ! blockdev --rereadpt "$target" 2>/dev/null; then
			echo "  re-read refused; partx -d + partx -a"
			partx -d "$target" 2>/dev/null || true
			partx -a "$target" || echo "  WARNING: could not load the new partition table of $target into the kernel"
		fi
		for _ in 1 2 3 4 5 6 7 8 9 10; do [[ -b ${target}p1 || -b ${target}1 ]] && break; sleep 0.5; done
	fi
	for p in "${target}p1" "${target}1"; do
		[[ -b $p ]] || continue
		pdev=$p
		# A stale node (the re-read failed and LibreELEC's p1 at sector 8192 is still there) must
		# never be formatted: the kernel's view has to match the table we just wrote.
		if ((act)) && [[ $(cat "/sys/class/block/$(basename "$p")/start" 2>/dev/null) != "$START" ]]; then
			die "$p starts at sector $(cat "/sys/class/block/$(basename "$p")/start" 2>/dev/null), not $START: the kernel still has the old partition table (re-read failed). The eMMC is already blanked; reboot from the SD and rerun"
		fi
		return
	done
	if ((test_loop)); then
		# Containers get no loopNp1 nodes: a second loop over the partition's byte range, locked
		# before it is attached (a desktop automounter would otherwise grab the new ext4).
		local ro=()
		((act)) || ro=(-r)
		pdev=$(losetup -f)
		lock_dev "$pdev"
		losetup "${ro[@]}" -o $((START * 512)) --sizelimit $((tsize - START * 512)) "$pdev" "$(losetup -nO BACK-FILE "$target")"
		loops+=("$pdev")
		return
	fi
	((act)) && die "partition 1 of $target did not appear"
	pdev=${target}p1
}
((act)) && lock_dev "$target"
if [[ $mode == fresh ]]; then
	for p in $(lsblk -lnpo NAME "$target" | tail -n +2); do run wipefs -a -q "$p"; done
	run wipefs -a -q "$target"
	run dd if=/dev/zero of="$target" bs=1M count=$((START / 2048)) conv=fsync status=none
	table="label: dos
label-id: 0x$labelid
unit: sectors

start=$START, type=83, bootable"
	if ((act)); then
		echo "  + sfdisk -q --no-reread $target <<< '$(echo "$table" | tr '\n' ';')'"
		echo "$table" | sfdisk -q --no-reread -W always "$target"
	else
		echo "  [dry-run] sfdisk $target <<< '$(echo "$table" | tr '\n' ';')'"
	fi
	part_dev
	# The source root's feature list (minus runtime flags): the set U-Boot reads on the SD today.
	if ((test_loop)); then feat=${SOURCE_FEATURES:?--test-loop: set SOURCE_FEATURES (dumpe2fs -h of the SD root)}; else
		feat=$(dumpe2fs -h "$src_dev" 2>/dev/null | sed -n 's/^Filesystem features: *//p')
	fi
	feat=$(echo "$feat" | tr ' ' '\n' | grep -vE '^(needs_recovery|orphan_present|)$' | paste -sd, -)
	run mkfs.ext4 -q -F -L "$FS_LABEL" -U "$new_uuid" -b 4096 -I 256 -m 1 -O "none,$feat" "$pdev"
else
	part_dev
	note "partition table and filesystem kept ($pdev)"
fi

# ---- 4. copy -----------------------------------------------------------------------------------------
hdr "plan: copy"
excl=$(mktemp)
printf '%s\n' "${EXCLUDES[@]}" >"$excl"
run mkdir -p "$mnt"
run mount -t ext4 "$pdev" "$mnt"
((act)) && { mountpoint -q "$mnt" || die "$mnt is not a mountpoint; refusing to rsync onto the SD"; }
if ((test_loop)); then
	from=$src_root
else
	# A plain (non-recursive) bind of / shows the root filesystem alone: the real /var/log under the
	# log2ram zram, empty /tmp, /dev, /proc, ... and nothing from other disks.
	run mkdir -p "$src_bind"
	run mount --bind / "$src_bind"
	run mount -o remount,bind,ro "$src_bind"
	from=$src_bind
fi
note "excludes: ${EXCLUDES[*]}"
rsync_cmd=(rsync -aHAXx --numeric-ids --delete --delete-excluded --info=stats1 --exclude-from="$excl" "$from/" "$mnt/")
if ((act)); then
	echo "  + ${rsync_cmd[*]}"
	rc=0
	"${rsync_cmd[@]}" || rc=$?
	# 24 = some source files vanished during the copy (a live system: logs, caches); like Armbian's engine.
	[[ $rc == 0 || $rc == 24 ]] || die "rsync failed (exit $rc); U-Boot not written"
	((rc == 24)) && note "rsync: some files vanished during the copy (exit 24, harmless on a live system)"
	if ((!test_loop)) && pgrep -x ember-app >/dev/null; then
		die "ember-app was started during the copy: its db may be inconsistent on the eMMC. Stop it and rerun (update mode re-syncs)"
	fi
else
	echo "  [dry-run] ${rsync_cmd[*]}"
fi

# ---- 5. fix-ups ----------------------------------------------------------------------------------------
hdr "plan: fix-ups on the copy"
for f in "${id_files[@]}"; do
	run sed -i -e "s/$src_uuid/$new_uuid/g" ${src_partuuid:+-e "s/$src_partuuid/$new_partuuid/g"} "$mnt$f"
done
run_sh "printf '%s\n' 'installed by tools/pi/install-emmc.sh on $(date -u +%FT%TZ)' 'source root UUID $src_uuid PARTUUID ${src_partuuid:-?}' 'u-boot $ub_sum ($ub_what)' > $mnt$marker"
if ((enable)); then
	if command -v systemctl >/dev/null; then
		run systemctl --root="$mnt" enable ember.service ember-side.timer
	else
		die "--enable-ember needs systemctl"
	fi
fi

# ---- 6. verify -----------------------------------------------------------------------------------------
hdr "verify the copy"
if ((!act)); then
	note "[dry-run] after the copy: boot files, fstab/armbianEnv UUIDs vs blkid, ember pieces + modes,"
	note "          install-service.sh files == tools/pi, boot-trim masks, no leftover SD UUID in /etc /boot"
else
	bad=0
	ok() { echo "  ok   $*"; }
	fail() { echo "  FAIL $*"; bad=1; }
	# Boot files where Armbian's boot.scr looks for them (the fdtfile from armbianEnv.txt).
	fdt=$(sed -n 's/^fdtfile=//p' "$mnt/boot/armbianEnv.txt")
	for f in boot.scr armbianEnv.txt Image uInitrd "dtb/${fdt:-allwinner/sun50i-h6-orangepi-3-lts.dtb}"; do
		[[ -s $mnt/boot/$f ]] && ok "/boot/$f" || fail "/boot/$f missing"
	done
	real_uuid=$(blkid -p -s UUID -o value "$pdev")
	[[ $real_uuid == "$new_uuid" ]] && ok "filesystem UUID $real_uuid" || fail "filesystem UUID $real_uuid != $new_uuid"
	grep -qE "^UUID=${new_uuid}[[:space:]]+/[[:space:]]" "$mnt/etc/fstab" && ok "fstab / -> UUID=$new_uuid" || fail "fstab has no / on UUID=$new_uuid"
	rd=$(sed -n 's/^rootdev=//p' "$mnt/boot/armbianEnv.txt")
	[[ $rd == "UUID=$new_uuid" || $rd == "PARTUUID=$new_partuuid" ]] && ok "armbianEnv rootdev=$rd" || fail "armbianEnv rootdev=$rd (expected UUID=$new_uuid or PARTUUID=$new_partuuid)"
	pu=$(sfdisk -d "$target" | sed -n 's/^label-id: 0x//p')-01
	[[ $pu == "$new_partuuid" ]] && ok "PARTUUID $pu (dos label-id + partition 1)" || fail "PARTUUID $pu != $new_partuuid"
	sfdisk -d "$target" | grep -qE "start= *$START,.*type=83, bootable" && ok "partition 1 at sector $START, type 83, bootable" || fail "partition table: $(sfdisk -d "$target" | tail -1)"
	left=$(for d in "${ID_DIRS[@]}"; do [[ -d $mnt$d ]] && grep -rIl -e "$src_uuid" ${src_partuuid:+-e "$src_partuuid"} "$mnt$d"; done 2>/dev/null | grep -vx "$mnt$marker" || true)
	[[ -z $left ]] && ok "no SD UUID/PARTUUID left in ${ID_DIRS[*]}" || fail "SD ids still in: $left"
	same_stat() { # path: mode/owner equal on source and copy
		local a b
		a=$(stat -c '%a %u:%g' "$src_root/${1#/}" 2>/dev/null) || { echo "  --   $1 (not on the source)"; return; }
		b=$(stat -c '%a %u:%g' "$mnt$1" 2>/dev/null) || { fail "$1 missing on the copy"; return; }
		[[ $a == "$b" ]] && ok "$1 ($b)" || fail "$1: $b on the copy, $a on the source"
	}
	for p in /opt/ember/bin/ember-app /opt/ember/mesa/env "$ember_home" "$ember_home/.config/ember" \
		"$ember_home/.config/ember/config.toml" "$ember_home/.local/share/ember" \
		"$ember_home/.local/share/ember/ember.db" "$ember_home/.local/share/ember/picons" /etc/asound.conf \
		/etc/sudoers.d/ember-power /var/lib/ember-boot-trim/units; do
		same_stat "$p"
	done
	cfg=$mnt$ember_home/.config/ember/config.toml
	[[ ! -e $cfg || $(stat -c %a "$cfg") == 600 ]] && ok "config.toml is 0600 (or absent)" || fail "config.toml is $(stat -c %a "$cfg"), not 0600"
	# What install-service.sh installs: the copy must equal the source (drift from tools/pi was
	# reported in the preflight).
	for pr in "${svc_pairs[@]}"; do
		d=${pr#*:}
		[[ -e $src_root/${d#/} ]] || continue
		cmp -s "$src_root/${d#/}" "$mnt$d" && ok "$d copied" || fail "$d differs between the source and the copy"
	done
	for u in "${MASKED[@]}"; do
		if [[ -L $src_root/etc/systemd/system/$u ]]; then
			[[ $(readlink "$mnt/etc/systemd/system/$u") == /dev/null ]] && ok "$u masked" || fail "$u not masked on the copy"
		fi
	done
	((enable)) && { [[ -L $mnt/etc/systemd/system/multi-user.target.wants/ember.service ]] && ok "ember.service enabled" || fail "ember.service not enabled"; }
	note "copy: $(df -h --output=used,size "$mnt" | tail -1 | xargs) used"
	((bad == 0)) || die "verification failed; U-Boot NOT written (the eMMC will not boot). Fix and rerun."
fi
run umount "$mnt"
((test_loop)) || run umount "$src_bind"
run e2fsck -fn "$pdev"

# ---- 7. bootloader, last -----------------------------------------------------------------------------
hdr "plan: bootloader"
readback() { dd if="$target" bs=1k skip=$UBOOT_SEEK_KIB count=$(((ub_size + 1023) / 1024)) iflag=direct status=none; }
if ((act)) && cmp -s -n "$ub_size" "$ub" <(readback); then
	note "U-Boot at $UBOOT_SEEK_KIB KiB already identical: not rewritten"
else
	run dd if="$ub" of="$target" bs=1k seek=$UBOOT_SEEK_KIB conv=fsync,notrunc status=none
	if ((act)); then
		cmp -n "$ub_size" "$ub" <(readback) || die "U-Boot read-back differs!"
		note "U-Boot read back (O_DIRECT): identical to $ub"
	fi
fi
run sync

hdr "done"
if ((act)); then
	cat <<EOF
  The eMMC holds a copy of this system (UUID $new_uuid). The SD card is unchanged.
  Next: sudo poweroff, REMOVE the SD card (the boot ROM tries SD first), power on.
  After it comes up (ssh is the same: same host keys and machine-id, so the same DHCP lease):
    findmnt /                       # /dev/mmcblk?p1, UUID $new_uuid
    cat $marker
    sudo ~/pi-boot/tools/install-service.sh --status ; sudo ~/pi-boot/tools/boot-trim.sh status
  Rollback: docs/emmc-install.md (restore the LibreELEC image from the laptop backup).
EOF
else
	echo "  dry run only: nothing was written. Real run: sudo $0 ${orig_args[*]} --i-have-a-backup --yes"
fi
