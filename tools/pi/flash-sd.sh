#!/usr/bin/env bash
# Flash Armbian onto the SPARE SD card and preset a headless first boot (SPEC §7, Phase 0).
#
#   sudo tools/pi/flash-sd.sh /dev/mmcblk0 ~/Downloads/armbian-opi3lts/Armbian_*_minimal.img.xz
#
# First boot then runs unattended: user `ember` (sudo) and root both get the key
# ~/.ssh/id_ember_dev.pub; passwords come from ~/.config/ember-native/pi-dev.env (never printed).
# Ethernet stays on DHCP; hostname is `ember-dev`.
#
# This ERASES the whole device. It refuses anything that is not an SD/USB card, is mounted
# as part of the running system, or is smaller than 4 GB / larger than 256 GB.
set -euo pipefail

die() { echo "flash-sd: $*" >&2; exit 1; }

[[ $EUID -eq 0 ]] || die "run with sudo"
[[ $# -eq 2 ]] || die "usage: sudo $0 /dev/mmcblkN|/dev/sdX IMAGE.img.xz"
dev=$1 img=$2
owner=${SUDO_USER:?run via sudo from your own account}
home=$(getent passwd "$owner" | cut -d: -f6)
pubkey="$home/.ssh/id_ember_dev.pub"
creds="$home/.config/ember-native/pi-dev.env"

[[ -b $dev ]] || die "$dev is not a block device"
[[ -f $img && $img == *.img.xz ]] || die "image must be an existing .img.xz"
[[ -f $pubkey ]] || die "missing $pubkey"
[[ -f $creds ]] || die "missing $creds"

name=$(basename "$dev")
tran=$(lsblk -dno TRAN "$dev" | tr -d ' ')
[[ $tran == mmc || $tran == usb || $tran == sd ]] || die "$dev is on '$tran', not an SD/USB card"
size=$(blockdev --getsize64 "$dev")
(( size >= 4*1024**3 && size <= 256*1024**3 )) || die "$dev size $size is outside 4..256 GB"
if lsblk -no MOUNTPOINTS "$dev" | grep -qE '^(/|/boot|/home|/usr|/var)$'; then
	die "$dev holds a system mount point"
fi

echo
lsblk -o NAME,SIZE,TRAN,FSTYPE,LABEL,MOUNTPOINTS "$dev"
echo
read -r -p "ERASE $dev ($((size / 1024**3)) GB) and write $(basename "$img")? Type the device name ($name) to continue: " answer
[[ $answer == "$name" ]] || die "aborted"

# Unmount anything the desktop auto-mounted.
for part in $(lsblk -lnpo NAME "$dev" | tail -n +2); do
	findmnt -rno TARGET -S "$part" >/dev/null && umount "$part"
done

echo "flash-sd: writing..."
xz -dc "$img" | dd of="$dev" bs=4M conv=fsync status=progress
sync
partprobe "$dev" 2>/dev/null || blockdev --rereadpt "$dev"
udevadm settle

root_part=$(lsblk -lnpo NAME "$dev" | tail -n +2 | tail -n 1)
mnt=$(mktemp -d)
trap 'umount "$mnt" 2>/dev/null || true; rmdir "$mnt"' EXIT
mount "$root_part" "$mnt"
[[ -f $mnt/root/.not_logged_in_yet ]] || die "no /root/.not_logged_in_yet on the image: first-boot preset format changed"

# shellcheck disable=SC1090
. "$creds"
install -m 0644 "$pubkey" "$mnt/root/ember_dev.pub"
install -d -m 0700 "$mnt/root/.ssh"
install -m 0600 "$pubkey" "$mnt/root/.ssh/authorized_keys"
umask 077
cat > "$mnt/root/.not_logged_in_yet" <<EOF
PRESET_NET_CHANGE_DEFAULTS="0"
PRESET_ROOT_PASSWORD="$ROOT_PASSWORD"
PRESET_USER_NAME="ember"
PRESET_USER_PASSWORD="$USER_PASSWORD"
PRESET_USER_KEY="file:///root/ember_dev.pub"
PRESET_DEFAULT_REALNAME="Ember"
PRESET_USER_SHELL="bash"
PRESET_LOCALE="en_US.UTF-8"
PRESET_TIMEZONE="Europe/Istanbul"
EOF
umask 022
echo ember-dev > "$mnt/etc/hostname"
sed -i 's/^127\.0\.1\.1.*/127.0.1.1\tember-dev/' "$mnt/etc/hosts"

umount "$mnt"
sync
trap - EXIT
rmdir "$mnt"
echo
echo "flash-sd: done. Move the card to the Orange Pi (power off first), plug in Ethernet + HDMI, boot."
echo "          First boot takes ~2 minutes, then: ssh -i ~/.ssh/id_ember_dev ember@<pi-ip>"
