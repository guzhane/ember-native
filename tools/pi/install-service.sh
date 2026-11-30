#!/usr/bin/env bash
# Install ember-app as a systemd service on an Armbian (Debian trixie) Pi. Idempotent: run it again
# on a fresh install (SD or eMMC) to get the same result. It never starts the app, never reboots and
# never touches the bootloader; enabling only takes effect at the next boot.
#
# On the Pi, as root, from a copy of tools/pi:
#   sudo ./install-service.sh [--bin FILE] [--mesa TARBALL] [--asound]   install/refresh, leave enable state alone
#   sudo ./install-service.sh --enable                     start ember at the next boot (replaces getty on tty1)
#   sudo ./install-service.sh --disable                    back to a login prompt at the next boot
#   sudo ./install-service.sh --uninstall                  remove everything this script installed
#   sudo ./install-service.sh --status
# From the laptop (copies tools/pi to ~/pi-boot on the Pi, plus the binary when --bin is given):
#   tools/pi/install-service.sh --push [--bin build/pi/ember-app] [--mesa build/pi/ember-mesa-aarch64.tar.xz] [...]
#
#   --bin FILE   install FILE as /opt/ember/bin/ember-app (otherwise the existing one is kept)
#   --splash FILE  install FILE as /opt/ember/bin/ember-splash (the boot splash; --push picks
#                build/pi/ember-splash up next to --bin by itself)
#   --mesa TARBALL  install the lean Mesa (tools/pi/build-mesa.sh) as /opt/ember/mesa, which
#                ember.service loads through /opt/ember/mesa/env (unchanged tarball: no-op)
#   --asound     also install tools/pi/asound.conf as /etc/asound.conf (old one backed up)
#   HOST=user@host overrides the --push target (default ember@192.168.1.140).
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
user=ember
bin_dst=/opt/ember/bin/ember-app
splash_dst=/opt/ember/bin/ember-splash
mesa_dst=/opt/ember/mesa
unit_dir=/etc/systemd/system
state=/var/lib/ember-install
# Everything we own, for --uninstall (source -> destination).
files=(
	"ember.service:$unit_dir/ember.service"
	"systemd/ember-splash.service:$unit_dir/ember-splash.service"
	"systemd/ember_side.slice:$unit_dir/ember_side.slice"
	"systemd/ember-side.target:$unit_dir/ember-side.target"
	"systemd/ember-side.timer:$unit_dir/ember-side.timer"
	"systemd/device-timeout.conf:$unit_dir/dev-ember-gpu.device.d/ember.conf"
	"systemd/device-timeout.conf:$unit_dir/dev-ember-cec.device.d/ember.conf"
	"systemd/71-ember.rules:/etc/udev/rules.d/71-ember.rules"
	"systemd/ember-power.sudoers:/etc/sudoers.d/ember-power"
	"systemd/ember-monitor.sh:/opt/ember/bin/ember-monitor"
	"systemd/ember-monitor.service:$unit_dir/ember-monitor.service"
	"systemd/ember-monitor.timer:$unit_dir/ember-monitor.timer"
)

die() { echo "install-service: $*" >&2; exit 1; }

# ---- laptop side -------------------------------------------------------------------------------
if [[ ${1:-} == --push ]]; then
	shift
	host=${HOST:-ember@192.168.1.140}
	ssh_opts=(-i ~/.ssh/id_ember_dev -o IdentitiesOnly=yes -o UserKnownHostsFile=~/.ssh/known_hosts_ember_dev)
	args=()
	while [[ $# -gt 0 ]]; do
		if [[ $1 == --bin ]]; then
			[[ -f ${2:-} ]] || die "--bin: no such file: ${2:-}"
			ssh "${ssh_opts[@]}" "$host" 'mkdir -p ~/pi-boot'
			scp -q "${ssh_opts[@]}" "$2" "$host:pi-boot/ember-app.new"
			args+=(--bin "pi-boot/ember-app.new")
			# The splash binary is built next to the app (cross-build-app.sh).
			sp=$(dirname "$2")/ember-splash
			if [[ -f $sp ]] && ! printf '%s\n' "$@" | grep -qx -- --splash; then
				scp -q "${ssh_opts[@]}" "$sp" "$host:pi-boot/ember-splash.new"
				args+=(--splash "pi-boot/ember-splash.new")
			fi
			shift 2
		elif [[ $1 == --splash ]]; then
			[[ -f ${2:-} ]] || die "--splash: no such file: ${2:-}"
			ssh "${ssh_opts[@]}" "$host" 'mkdir -p ~/pi-boot'
			scp -q "${ssh_opts[@]}" "$2" "$host:pi-boot/ember-splash.new"
			args+=(--splash "pi-boot/ember-splash.new")
			shift 2
		elif [[ $1 == --mesa ]]; then
			[[ -f ${2:-} ]] || die "--mesa: no such file: ${2:-}"
			ssh "${ssh_opts[@]}" "$host" 'mkdir -p ~/pi-boot'
			scp -q "${ssh_opts[@]}" "$2" "$host:pi-boot/ember-mesa.tar.xz"
			args+=(--mesa "pi-boot/ember-mesa.tar.xz")
			shift 2
		else
			args+=("$1")
			shift
		fi
	done
	tar -C "$here" -cf - ember.service install-service.sh boot-trim.sh asound.conf systemd |
		ssh "${ssh_opts[@]}" "$host" 'mkdir -p ~/pi-boot/tools && tar -C ~/pi-boot/tools -xf -'
	quoted=""
	[[ ${#args[@]} -gt 0 ]] && quoted=$(printf '%q ' "${args[@]}")
	# shellcheck disable=SC2029
	ssh "${ssh_opts[@]}" "$host" "cd ~ && sudo ~/pi-boot/tools/install-service.sh $quoted"
	exit
fi

# ---- Pi side -----------------------------------------------------------------------------------
[[ $(id -u) == 0 ]] || die "run as root (sudo)"

status() {
	echo "unit file:   $(systemctl is-enabled ember.service 2>&1 || true)   active: $(systemctl is-active ember.service 2>&1 || true)"
	echo "side timer:  $(systemctl is-enabled ember-side.timer 2>&1 || true)"
	echo "monitor:     $(systemctl is-enabled ember-monitor.timer 2>&1 || true), $(systemctl is-active ember-monitor.timer 2>&1 || true) (~$user/.local/state/ember/monitor.csv)"
	echo "binary:      $(ls -l $bin_dst 2>&1)"
	echo "splash:      $(ls -l $splash_dst 2>&1)   unit: $(systemctl is-active ember-splash.service 2>&1 || true) (runs at boot only)"
	if [[ -x $bin_dst ]]; then
		echo "runpath:     $(readelf -d $bin_dst 2>/dev/null | sed -n 's/.*RUNPATH.*\[\(.*\)\]/\1/p')"
		echo "libmpv:      $(ldd $bin_dst 2>/dev/null | awk '/libmpv/ {print $3}')"
	fi
	if [[ -f $mesa_dst/env ]]; then
		echo "mesa:        $mesa_dst (tarball $(cut -c1-12 "$mesa_dst/.tarball-sha256" 2>/dev/null || echo '?'))"
	else
		echo "mesa:        not installed (system Mesa)"
	fi
	echo "user:        $(id $user 2>&1)"
	for d in /dev/ember/gpu /dev/ember/cec; do echo "$d -> $(readlink -f $d 2>/dev/null || echo 'not yet (rules apply at next boot/hotplug)')"; done
}

install_file() { # src dst mode
	local src=$here/$1 dst=$2 mode=$3
	[[ -f $src ]] || die "missing $src"
	if [[ -f $dst ]] && cmp -s "$src" "$dst"; then
		echo "  unchanged $dst"
	else
		install -D -m "$mode" "$src" "$dst"
		echo "  installed $dst"
	fi
}

# The lean Mesa tarball holds opt/ember/mesa/...; unpack it next to the old one and swap, so a
# running app keeps its mapped files and a failed unpack leaves the old Mesa in place.
install_mesa() { # tarball
	local tb=$1 sum bad tmp
	[[ -f $tb ]] || die "--mesa: no such file: $tb"
	sum=$(sha256sum "$tb" | cut -d' ' -f1)
	if [[ -f $mesa_dst/env && $(cat "$mesa_dst/.tarball-sha256" 2>/dev/null) == "$sum" ]]; then
		echo "  unchanged $mesa_dst"
		return
	fi
	bad=$(tar -tJf "$tb" | grep -v -E '^(opt/|opt/ember/|opt/ember/mesa(/.*)?)$' || true)
	[[ -z $bad ]] || die "--mesa: $tb has files outside opt/ember/mesa"
	mkdir -p /opt/ember
	tmp=$(mktemp -d /opt/ember/.mesa.XXXXXX)
	tar -C "$tmp" --no-same-owner -xJf "$tb"
	[[ -f $tmp/opt/ember/mesa/env ]] || { rm -rf "$tmp"; die "--mesa: $tb has no opt/ember/mesa/env"; }
	echo "$sum" > "$tmp/opt/ember/mesa/.tarball-sha256"
	rm -rf "$mesa_dst.old"
	[[ -e $mesa_dst ]] && mv "$mesa_dst" "$mesa_dst.old"
	mv "$tmp/opt/ember/mesa" "$mesa_dst"
	rm -rf "$tmp" "$mesa_dst.old"
	echo "  installed $mesa_dst (takes effect at the next ember.service start)"
}

do_install() {
	local bin=$1 asound=$2 mesa=$3 splash=$4
	# The service user: the dev image already has it (login user, in all the groups). On a fresh
	# install create it; either way make sure the device groups are there.
	if ! id "$user" >/dev/null 2>&1; then
		useradd --create-home --shell /bin/bash --user-group "$user"
		echo "  created user $user"
	fi
	for g in video render input audio; do
		getent group "$g" >/dev/null || { echo "  group $g missing, skipped"; continue; }
		id -nG "$user" | tr ' ' '\n' | grep -qx "$g" || { usermod -aG "$g" "$user"; echo "  added $user to $g"; }
	done

	if [[ -n $bin ]]; then
		[[ -f $bin ]] || die "--bin: no such file: $bin"
		install -D -m 755 -o root -g root "$bin" "$bin_dst.new" && mv -f "$bin_dst.new" "$bin_dst"
		echo "  installed $bin_dst ($(stat -c %s "$bin_dst") bytes)"
	fi
	[[ -x $bin_dst ]] || echo "  WARNING: $bin_dst missing: pass --bin before enabling"
	if [[ -n $splash ]]; then
		[[ -f $splash ]] || die "--splash: no such file: $splash"
		install -D -m 755 -o root -g root "$splash" "$splash_dst.new" && mv -f "$splash_dst.new" "$splash_dst"
		echo "  installed $splash_dst ($(stat -c %s "$splash_dst") bytes)"
	fi
	# ember.service Wants= the splash; without the binary that unit just fails, ember starts anyway.
	[[ -x $splash_dst ]] || echo "  note: no $splash_dst: no boot splash (pass --splash)"
	if [[ -n $mesa ]]; then
		install_mesa "$mesa"
	elif [[ ! -f $mesa_dst/env ]]; then
		echo "  note: no $mesa_dst: ember runs on the system Mesa (~48 MB more RSS); see --mesa"
	fi

	local f
	for f in "${files[@]}"; do
		case ${f#*:} in
		/etc/sudoers.d/*) mode=440 ;;
		*/bin/*) mode=755 ;;
		*) mode=644 ;;
		esac
		install_file "${f%%:*}" "${f#*:}" "$mode"
	done
	visudo -cf /etc/sudoers.d/ember-power >/dev/null || { rm -f /etc/sudoers.d/ember-power; die "sudoers drop-in failed visudo -c; removed"; }

	if [[ $asound == 1 ]]; then
		mkdir -p "$state"
		if [[ -f /etc/asound.conf ]] && ! cmp -s "$here/asound.conf" /etc/asound.conf && [[ ! -f $state/asound.conf.orig ]]; then
			cp -a /etc/asound.conf "$state/asound.conf.orig"
			echo "  backed up /etc/asound.conf -> $state/asound.conf.orig"
		fi
		install_file asound.conf /etc/asound.conf 644
	fi

	# CPU governor: Armbian's default `ondemand` (200 ms sampling, idles at 480 MHz) makes every
	# key press run at a third of full speed (docs/reports/latency.md: Trex search 74 -> 48 ms with
	# schedutil). schedutil ramps on demand and still idles low.
	if [[ -f /etc/default/cpufrequtils ]] && ! grep -q '^GOVERNOR=schedutil$' /etc/default/cpufrequtils; then
		sed -i 's/^GOVERNOR=.*/GOVERNOR=schedutil/' /etc/default/cpufrequtils
		echo "  set GOVERNOR=schedutil in /etc/default/cpufrequtils"
	fi
	for g in /sys/devices/system/cpu/cpufreq/policy*/scaling_governor; do
		[[ -w $g ]] && grep -qw schedutil "${g%/*}/scaling_available_governors" && echo schedutil > "$g"
	done
	systemctl daemon-reload
	# New rules take effect on the next event for each device (boot, hotplug). No `udevadm trigger`:
	# a synthetic change event on the DRM card would reach the app that is running right now.
	udevadm control --reload-rules
	systemd-analyze verify "$unit_dir/ember.service" "$unit_dir/ember-splash.service" "$unit_dir/ember-side.timer" "$unit_dir/ember_side.slice" \
		"$unit_dir/ember-monitor.service" "$unit_dir/ember-monitor.timer" 2>&1 |
		grep -v -E 'getty@tty1|Command .* is not executable' || true
	# The passive monitor (one CSV line every 10 min, docs/pi-app.md) follows the appliance: on
	# whenever ember.service is enabled.
	if systemctl -q is-enabled ember.service 2>/dev/null; then
		systemctl enable --now ember-monitor.timer 2>&1 | grep -v '^Created symlink' || true
		echo "  ember-monitor.timer: $(systemctl is-active ember-monitor.timer)"
	fi
	echo "installed; ember.service is $(systemctl is-enabled ember.service 2>&1 || true) (nothing started)"
}

bin="" mesa="" splash="" asound=0 action=install
while [[ $# -gt 0 ]]; do
	case $1 in
	--bin) bin=${2:?--bin FILE}; shift 2 ;;
	--mesa) mesa=${2:?--mesa TARBALL}; shift 2 ;;
	--splash) splash=${2:?--splash FILE}; shift 2 ;;
	--asound) asound=1; shift ;;
	--enable | --disable | --uninstall | --status) action=${1#--}; shift ;;
	-h | --help) sed -n '2,21p' "$0"; exit 0 ;;
	*) die "unknown argument: $1" ;;
	esac
done
# Relative --bin from --push is relative to the invoking user's home.
[[ -n $bin && $bin != /* && ! -f $bin && -n ${SUDO_USER:-} ]] && bin=$(getent passwd "$SUDO_USER" | cut -d: -f6)/$bin
[[ -n $splash && $splash != /* && ! -f $splash && -n ${SUDO_USER:-} ]] && splash=$(getent passwd "$SUDO_USER" | cut -d: -f6)/$splash
[[ -n $mesa && $mesa != /* && ! -f $mesa && -n ${SUDO_USER:-} ]] && mesa=$(getent passwd "$SUDO_USER" | cut -d: -f6)/$mesa

case $action in
install) do_install "$bin" "$asound" "$mesa" "$splash" ;;
enable)
	do_install "$bin" "$asound" "$mesa" "$splash"
	[[ -x $bin_dst ]] || die "$bin_dst missing; not enabling"
	systemctl enable ember.service ember-side.timer ember-monitor.timer
	echo "enabled: ember starts on tty1 at the next boot (getty@tty1 is dropped while it runs)."
	echo "to start it now instead: sudo systemctl start ember   (takes DRM master: stop any other instance first)"
	;;
disable)
	systemctl disable ember.service ember-side.timer 2>/dev/null || true
	systemctl disable --now ember-monitor.timer 2>/dev/null || true
	echo "disabled: next boot shows the tty1 login prompt again. A running instance keeps running:"
	echo "  sudo systemctl stop ember && sudo systemctl start getty@tty1"
	;;
uninstall)
	systemctl disable ember.service ember-side.timer 2>/dev/null || true
	systemctl disable --now ember-monitor.timer 2>/dev/null || true
	for f in "${files[@]}"; do
		dst=${f#*:}
		[[ -e $dst ]] && rm -f "$dst" && echo "  removed $dst"
		case $dst in */dev-ember-*.device.d/*) rmdir "$(dirname "$dst")" 2>/dev/null || true ;; esac
	done
	if [[ -f $state/asound.conf.orig ]]; then
		cp -a "$state/asound.conf.orig" /etc/asound.conf && echo "  restored /etc/asound.conf"
	fi
	systemctl daemon-reload
	udevadm control --reload-rules
	echo "uninstalled (kept $bin_dst, $splash_dst, $mesa_dst, the user and its groups; a running instance keeps running)"
	;;
status) status ;;
esac
