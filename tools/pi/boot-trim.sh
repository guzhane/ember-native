#!/usr/bin/env bash
# Trim the Armbian boot for the ember appliance. Run it on the Pi, as root. Every change is
# recorded and can be undone. Nothing here reboots, starts or stops anything: the changes take
# effect at the next boot. See docs/pi-boot.md for the reasoning and the measured numbers.
#
#   sudo ./boot-trim.sh [plan]           show what `apply` would change (unit states + file diffs)
#   sudo ./boot-trim.sh apply            apply the services stage
#   sudo ./boot-trim.sh undo             revert the services stage
#   sudo ./boot-trim.sh status           what is currently applied
#
# Boot stage (touches /boot; off unless --boot is given, applies at the next boot):
#   sudo ./boot-trim.sh plan  --boot [--no-initrd]
#   sudo ./boot-trim.sh apply --boot [--no-initrd]
#   sudo ./boot-trim.sh undo  --boot
#     --boot       armbianEnv.txt: root by PARTUUID; nothing on the HDMI console: kernel console
#                  on the serial port only (console=serial), quiet, no systemd status, no
#                  fbcon logo, no blinking cursor (ember-splash owns the screen)
#     --no-initrd  also boot without the initramfs (fixup.scr), about -2.5 s. Needs --boot.
#   BOOT_DIR=DIR overrides the boot directory (dry runs on a copy of the boot files).
#
# The services stage keeps networking (networkd, resolved, netplan, Wi-Fi driver), ssh, time
# (timesyncd, fake-hwclock), zram, log2ram (armbian-ramlog + cron jobs) and journald.
set -euo pipefail
state=/var/lib/ember-boot-trim
mark="# ember boot-trim"

# Units masked: they cannot be started even as dependencies.
#   keyboard-setup  0.47 s, Before=local-fs-pre.target: on ember's path. Console keymap only.
#   console-setup   4.1 s of setupcon at boot. Console font only (serial console unaffected).
#   systemd-binfmt  only registers python3.13 .pyc execution.
MASK=(keyboard-setup.service console-setup.service systemd-binfmt.service)
# Units disabled (still startable by hand / by dependencies).
#   bluetooth, sprd-bluetooth  no Bluetooth remote (2.4 GHz dongle + CEC)
#   rsyslog          duplicates journald into /var/log (zram); journald stays and is persistent
#   wpa_supplicant   D-Bus instance with no configured network; netplan Wi-Fi (if the owner adds
#                    it) runs its own netplan-wpa-<iface>.service, not this one
#   e2scrub_*        LVM-only ext4 scrubbing; there is no LVM
#   apt-daily*, man-db.timer   background package downloads / man indexing during playback
DISABLE=(bluetooth.service sprd-bluetooth.service rsyslog.service wpa_supplicant.service
	e2scrub_reap.service e2scrub_all.timer apt-daily.timer apt-daily-upgrade.timer man-db.timer)

die() { echo "boot-trim: $*" >&2; exit 1; }
exists() { local s; s=$(systemctl show -P LoadState "$1" 2>/dev/null) || true; [[ -n $s && $s != not-found ]]; }

# ---- file edits: each prints the new content to stdout -------------------------------------------
# Bluetooth modules out of the UWE5622 list (Wi-Fi driver sprdwl_ng stays for the Wi-Fi backup).
new_modules_uwe() {
	sed -E "s/^(hci_uart|bnep|rfcomm|sprdbt_tty)[[:space:]]*$/#\1 $mark: no Bluetooth/" "$1"
}
# GPU and CEC first: they gate ember.service. Files load in name order, so this runs before the
# UWE5622 list (whose firmware upload took 1 s at the last boot, right before panfrost appeared).
new_modules_ember() {
	printf '%s\n' "$mark: load what ember.service waits on before anything slow" panfrost dw_hdmi_cec
}
# Armbian's motd update check runs `apt` at every boot.
new_cron_updates() {
	sed -E "s/^(@reboot[[:space:]].*armbian-apt-updates.*)$/#\1 $mark/" "$1"
}
# No unit status lines at all, not even [FAILED] (the boot stage moves the console to serial,
# so they would only reach ttyS0 anyway). Failures stay in the journal: journalctl -b -p err.
new_system_conf() {
	printf '%s\n' "$mark" "[Manager]" "ShowStatus=no"
}

# path:generator  (generator gets the current file as $1 when it exists)
FILES=(
	"/etc/modules-load.d/uwe5622-wireless.conf:new_modules_uwe"
	"/etc/modules-load.d/ember.conf:new_modules_ember"
	"/etc/cron.d/armbian-updates:new_cron_updates"
	"/etc/systemd/system.conf.d/ember-boot.conf:new_system_conf"
)

# ---- boot stage -----------------------------------------------------------------------------------
boot_dir() {
	local d
	# BOOT_DIR: test on a copy of boot.cmd/boot.scr/armbianEnv.txt (it must be on / or /boot).
	local dirs=(/boot "")
	[[ -n ${BOOT_DIR:-} ]] && dirs=("$BOOT_DIR")
	for d in "${dirs[@]}"; do
		[[ -f $d/boot.scr && -f $d/armbianEnv.txt ]] && { echo "${d:-/}"; return; }
	done
	die "no Armbian boot.scr + armbianEnv.txt found (not an Armbian u-boot layout)"
}
root_partuuid() {
	local p
	p=$(findmnt -no PARTUUID /) || true
	[[ -n $p ]] || p=$(blkid -s PARTUUID -o value "$(findmnt -no SOURCE /)") || true
	[[ -n $p ]] || die "cannot find the PARTUUID of /"
	echo "$p"
}
# Kernel arguments appended to extraargs (each only if missing):
#   vt.global_cursor_default=0  no blinking cursor on tty1
#   quiet                       console loglevel 4 (note: after Armbian's loglevel=1 on the
#                               cmdline, so serial now also shows warnings, useful for debug)
#   systemd.show_status=false   no unit status lines (also ShowStatus=no, services stage)
#   logo.nologo                 no Tux if fbcon ever takes over tty1
EXTRAARGS=(vt.global_cursor_default=0 quiet systemd.show_status=false logo.nologo)
# armbianEnv.txt:
#   rootdev=PARTUUID=...  the kernel resolves PARTUUID itself; UUID needs an initramfs
#   console=serial        Armbian's boot.cmd turns this into "console=ttyS0,115200" (its
#                         default "both" adds console=tty1, the projector). It is the supported
#                         knob: boot.cmd sets the consoleargs from it, nothing else reads it.
#   extraargs+=...        $EXTRAARGS
new_armbian_env() { # needs $PU (set by the boot_* functions)
	local f=$1
	awk -v pu="$PU" -v extra="${EXTRAARGS[*]}" '
		function add(v,   n, i, a, pad) {
			n = split(extra, a, " ")
			for (i = 1; i <= n; i++) {
				pad = " " v " "
				if (index(pad, " " a[i] " ") == 0) v = (v == "" ? "" : v " ") a[i]
			}
			return v
		}
		/^rootdev=/ { print "rootdev=PARTUUID=" pu; seen_root=1; next }
		/^console=/ { print "console=serial"; seen_console=1; next }
		/^extraargs=/ { print "extraargs=" add(substr($0, 11)); seen_extra=1; next }
		{ print }
		END {
			if (!seen_root) print "rootdev=PARTUUID=" pu
			if (!seen_console) print "console=serial"
			if (!seen_extra) print "extraargs=" add("")
		}' "$f"
}
# boot.cmd sources ${prefix}fixup.scr after the DT is ready and bootargs are set, and before it
# loads uInitrd. Booting from here skips the initramfs. If booti fails it returns, and boot.cmd
# carries on with the normal initramfs boot.
new_fixup_cmd() {
	cat <<EOF
$mark: boot without the initramfs (root=PARTUUID from armbianEnv.txt).
# Undo: sudo boot-trim.sh undo --boot   (or delete fixup.scr and fixup.cmd from this directory)
echo "ember: booting without initramfs"
load \${devtype} \${devnum} \${kernel_addr_r} \${prefix}Image
booti \${kernel_addr_r} - \${fdt_addr_r}
echo "ember: booti without initramfs failed; normal boot"
EOF
}

# ---- helpers --------------------------------------------------------------------------------------
show_diff() { # path new-content-file
	local path=$1 new=$2
	if [[ -f $path ]]; then
		diff -u --label "$path" --label "$path (new)" "$path" "$new" || true
	else
		diff -u --label /dev/null --label "$path (new)" /dev/null "$new" || true
	fi
}
gen() { # generator path -> tmpfile with new content, or empty if the edit does not apply
	local fn=$1 path=$2 tmp
	tmp=$(mktemp)
	case $fn in
	new_modules_uwe | new_cron_updates)
		[[ -f $path ]] || { rm -f "$tmp"; return; }
		"$fn" "$path" >"$tmp"
		;;
	new_armbian_env) "$fn" "$path" >"$tmp" ;;
	*) "$fn" >"$tmp" ;;
	esac
	echo "$tmp"
}
backup() { # path -> records the original (or its absence) once
	local path=$1 b=$state/files$1
	[[ -e $b || -e $b.absent ]] && return
	mkdir -p "$(dirname "$b")"
	if [[ -e $path ]]; then cp -a "$path" "$b"; else touch "$b.absent"; fi
}
restore() { # path
	local path=$1 b=$state/files$1
	if [[ -e $b.absent ]]; then
		rm -f "$path" && echo "  removed $path"
		rm -f "$b.absent"
	elif [[ -e $b ]]; then
		cp -a "$b" "$path" && echo "  restored $path"
		rm -f "$b"
	fi
}
unit_plan() {
	local u cur
	for u in "${MASK[@]}"; do
		exists "$u" || { echo "  $u: not installed, skipped"; continue; }
		cur=$(systemctl is-enabled "$u" 2>/dev/null || true)
		[[ $cur == masked ]] && echo "  $u: masked already" || echo "  $u: $cur -> masked"
	done
	for u in "${DISABLE[@]}"; do
		exists "$u" || { echo "  $u: not installed, skipped"; continue; }
		cur=$(systemctl is-enabled "$u" 2>/dev/null || true)
		case $cur in
		enabled | enabled-runtime) echo "  $u: $cur -> disabled" ;;
		*) echo "  $u: $cur (unchanged)" ;;
		esac
	done
}

services_plan() {
	echo "== services stage: unit changes (take effect at next boot; nothing is stopped now)"
	unit_plan
	echo "== services stage: file changes"
	local f path tmp
	for f in "${FILES[@]}"; do
		path=${f%%:*}
		tmp=$(gen "${f#*:}" "$path")
		[[ -n $tmp ]] || { echo "  $path: not present, skipped"; continue; }
		if [[ -f $path ]] && cmp -s "$path" "$tmp"; then echo "  $path: already applied"; else show_diff "$path" "$tmp"; fi
		rm -f "$tmp"
	done
}

services_apply() {
	mkdir -p "$state"
	local u cur f path tmp
	for u in "${MASK[@]}" "${DISABLE[@]}"; do
		exists "$u" || continue
		cur=$(systemctl is-enabled "$u" 2>/dev/null || true)
		# Remember the state before our first change only.
		grep -q "^$u " "$state/units" 2>/dev/null || echo "$u $cur" >>"$state/units"
	done
	for u in "${MASK[@]}"; do
		exists "$u" || continue
		[[ $(systemctl is-enabled "$u" 2>/dev/null) == masked ]] || systemctl mask "$u"
	done
	for u in "${DISABLE[@]}"; do
		exists "$u" || continue
		case $(systemctl is-enabled "$u" 2>/dev/null || true) in
		enabled | enabled-runtime) systemctl disable "$u" ;;
		esac
	done
	for f in "${FILES[@]}"; do
		path=${f%%:*}
		tmp=$(gen "${f#*:}" "$path")
		[[ -n $tmp ]] || continue
		if ! { [[ -f $path ]] && cmp -s "$path" "$tmp"; }; then
			backup "$path"
			install -D -m 644 "$tmp" "$path"
			echo "  wrote $path"
		fi
		rm -f "$tmp"
	done
	systemctl daemon-reload
	echo "services stage applied (next boot). Undo: $0 undo"
}

services_undo() {
	local u prev f
	if [[ -f $state/units ]]; then
		while read -r u prev; do
			case $prev in
			masked) ;;
			*) [[ $(systemctl is-enabled "$u" 2>/dev/null) == masked ]] && systemctl unmask "$u" ;;
			esac
			case $prev in
			enabled | enabled-runtime) systemctl enable "$u" ;;
			esac
		done <"$state/units"
		rm -f "$state/units"
	fi
	for f in "${FILES[@]}"; do restore "${f%%:*}"; done
	systemctl daemon-reload
	echo "services stage undone (next boot)"
}

# Sets env/fix/scr (paths) and PU (root PARTUUID) in the caller's scope; dies on a non-Armbian layout.
boot_setup() {
	local d
	d=$(boot_dir)
	env=$d/armbianEnv.txt fix=$d/fixup.cmd scr=$d/fixup.scr
	PU=$(root_partuuid)
}
boot_check_writable() {
	local d src opts
	d=$(dirname "$env")
	src=$(findmnt -no SOURCE -T "$d") opts=$(findmnt -no OPTIONS -T "$d")
	[[ $opts == rw,* || $opts == rw ]] || die "$d is on $src mounted read-only ($opts); refusing"
	[[ $src == $(findmnt -no SOURCE /) || $(findmnt -no TARGET -T "$d") == /boot ]] ||
		die "$d is on $src, which is neither / nor /boot; refusing"
}

boot_plan() {
	local noinitrd=$1 env fix scr tmp
	boot_setup
	echo "== boot stage (writes $(dirname "$env") on $(findmnt -no SOURCE -T "$env"); next boot)"
	tmp=$(gen new_armbian_env "$env")
	if cmp -s "$env" "$tmp"; then echo "  $env: already applied"; else show_diff "$env" "$tmp"; fi
	rm -f "$tmp"
	if [[ $noinitrd == 1 ]]; then
		tmp=$(gen new_fixup_cmd "$fix")
		if [[ -f $fix ]] && cmp -s "$fix" "$tmp"; then echo "  $fix: already applied"; else show_diff "$fix" "$tmp"; fi
		[[ -f $fix && ! $(head -1 "$fix") == "$mark"* ]] && echo "  WARNING: $fix exists and is not ours: --no-initrd would refuse"
		echo "  + mkimage -C none -A arm -T script -d $fix $scr"
		rm -f "$tmp"
	fi
	echo "  (u-boot bootdelay: compiled in, not changed here; see docs/pi-boot.md)"
}

boot_apply() {
	local noinitrd=$1 env fix scr tmp
	boot_setup
	boot_check_writable
	mkdir -p "$state"
	tmp=$(gen new_armbian_env "$env")
	if ! cmp -s "$env" "$tmp"; then
		backup "$env"
		# A second copy next to the file, so the SD/eMMC can be fixed from another machine.
		[[ -f $env.ember-orig ]] || cp -a "$env" "$env.ember-orig"
		cat "$tmp" >"$env"
		echo "  wrote $env (original: $env.ember-orig)"
	fi
	rm -f "$tmp"
	if [[ $noinitrd == 1 ]]; then
		command -v mkimage >/dev/null || die "mkimage missing (apt install u-boot-tools)"
		[[ -f $fix && ! $(head -1 "$fix") == "$mark"* ]] && die "$fix exists and is not ours; refusing"
		[[ -f $scr && ! -f $fix ]] && die "$scr exists without $fix (not ours); refusing"
		grep -q 'fixup.scr' "$(dirname "$env")/boot.cmd" || die "boot.cmd does not source fixup.scr; refusing"
		backup "$fix"
		backup "$scr"
		new_fixup_cmd >"$fix"
		mkimage -C none -A arm -T script -d "$fix" "$scr" >/dev/null
		echo "  wrote $fix and $scr"
	fi
	sync
	echo "boot stage applied (next boot). Undo: $0 undo --boot"
}

boot_undo() {
	local env fix scr
	boot_setup
	boot_check_writable
	restore "$env"
	[[ -f $env.ember-orig ]] && cmp -s "$env" "$env.ember-orig" && rm -f "$env.ember-orig"
	restore "$fix"
	restore "$scr"
	sync
	echo "boot stage undone (next boot)"
}

status() {
	echo "== units"
	unit_plan
	echo "== recorded original states: $(cat $state/units 2>/dev/null | tr '\n' ';' || echo none)"
	echo "== backups"
	(cd "$state/files" 2>/dev/null && find . -type f | sed 's#^\.#  #') || echo "  none"
	local d
	d=$(boot_dir)
	echo "== boot: $(grep -E '^(rootdev|console|extraargs)=' "$d/armbianEnv.txt" | tr '\n' ' ')"
	[[ -f $d/fixup.scr ]] && echo "   fixup.scr present: $(head -1 "$d/fixup.cmd" 2>/dev/null)" || echo "   no fixup.scr (initramfs boot)"
	echo "== current kernel cmdline: $(cat /proc/cmdline)"
}

cmd=${1:-plan}
[[ $# -gt 0 ]] && shift
boot=0 noinitrd=0
while [[ $# -gt 0 ]]; do
	case $1 in
	--boot) boot=1 ;;
	--no-initrd) noinitrd=1 ;;
	-h | --help) sed -n '2,27p' "$0"; exit 0 ;;
	*) die "unknown argument: $1" ;;
	esac
	shift
done
[[ $noinitrd == 1 && $boot == 0 ]] && die "--no-initrd needs --boot"
[[ $cmd == plan || $cmd == status || $(id -u) == 0 ]] || die "run as root (sudo)"

case $cmd in
plan) if [[ $boot == 1 ]]; then boot_plan "$noinitrd"; else services_plan; fi ;;
apply) if [[ $boot == 1 ]]; then boot_apply "$noinitrd"; else services_apply; fi ;;
undo) if [[ $boot == 1 ]]; then boot_undo; else services_undo; fi ;;
status) status ;;
*) die "unknown command: $cmd (plan|apply|undo|status)" ;;
esac
