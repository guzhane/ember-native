#!/usr/bin/env bash
# Install ember-web as a low-priority systemd side-service on the Pi (Armbian / Debian trixie).
# Hangs off ember-side.target (30 s after boot via ember-side.timer) inside ember_side.slice so it
# never slows down ember.service. Idempotent.
#
# On the Pi, as root, from a copy of tools/pi:
#   sudo ./install-web.sh [--bin FILE] [--web-dir DIR] [--no-restart]   install/refresh & restart
#   sudo ./install-web.sh --enable                                       enable under ember-side.target & start
#   sudo ./install-web.sh --disable                                      disable & stop ember-web.service
#   sudo ./install-web.sh --uninstall                                    remove ember-web.service unit
#   sudo ./install-web.sh --status                                       show service, binary and web dir status
# From the laptop (copies tools/pi units, build/pi/ember-web, and optionally webos/ to the Pi):
#   tools/pi/install-web.sh --push [--bin build/pi/ember-web] [--web-dir webos | --no-web] [--enable]
#
#   --bin FILE      install FILE atomically as /usr/local/bin/ember-web
#                   (--push picks up build/pi/ember-web automatically when present)
#   --web-dir DIR   install static web UI files atomically into /usr/share/ember/web so any LAN
#                   browser can open http://<pi-ip>:8097 (--push picks up webos/ automatically)
#   --no-web        skip syncing /usr/share/ember/web during --push
#   --no-restart    install/enable without restarting ember-web.service immediately
#   HOST=user@host overrides the --push target (default ember@192.168.1.140).
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
user=ember
bin_dst=/usr/local/bin/ember-web
web_dst=/usr/share/ember/web
unit_dir=/etc/systemd/system

die() { echo "install-web: $*" >&2; exit 1; }

# ---- laptop side -------------------------------------------------------------------------------
if [[ ${1:-} == --push ]]; then
	shift
	repo=$(cd "$here/../.." && pwd)
	host=${HOST:-ember@192.168.1.140}
	ssh_opts=(-i ~/.ssh/id_ember_dev -o IdentitiesOnly=yes -o UserKnownHostsFile=~/.ssh/known_hosts_ember_dev)
	bin_arg="" web_arg="" no_web=0 push_action=install
	args=()
	while [[ $# -gt 0 ]]; do
		case $1 in
		--bin)
			[[ -f ${2:-} ]] || die "--bin: no such file: ${2:-}"
			bin_arg=$2
			shift 2
			;;
		--web-dir)
			[[ -d ${2:-} ]] || die "--web-dir: no such directory: ${2:-}"
			web_arg=$2
			shift 2
			;;
		--no-web)
			no_web=1
			shift
			;;
		--enable | --disable | --uninstall | --status)
			push_action=${1#--}
			args+=("$1")
			shift
			;;
		-h | --help)
			sed -n '2,21p' "$0"
			exit 0
			;;
		*)
			args+=("$1")
			shift
			;;
		esac
	done

	if [[ $push_action == install || $push_action == enable ]]; then
		if [[ -z $bin_arg && -f $repo/build/pi/ember-web ]]; then
			bin_arg=$repo/build/pi/ember-web
		fi
		if [[ -z $web_arg && $no_web == 0 && -d $repo/webos ]]; then
			web_arg=$repo/webos
		fi
	fi

	ssh "${ssh_opts[@]}" "$host" 'mkdir -p ~/pi-web/tools'
	if [[ -n $bin_arg ]]; then
		scp -q "${ssh_opts[@]}" "$bin_arg" "$host:pi-web/ember-web.new"
		args+=(--bin "pi-web/ember-web.new")
	fi
	if [[ -n $web_arg ]]; then
		ssh "${ssh_opts[@]}" "$host" 'rm -rf ~/pi-web/web && mkdir -p ~/pi-web/web'
		tar -C "$web_arg" --exclude='.DS_Store' --exclude='*.ipk' --exclude='.git*' -cf - . |
			ssh "${ssh_opts[@]}" "$host" 'tar -C ~/pi-web/web -xf -'
		args+=(--web-dir "pi-web/web")
	fi
	tar -C "$here" -cf - install-web.sh \
		systemd/ember-web.service \
		systemd/ember_side.slice \
		systemd/ember-side.target \
		systemd/ember-side.timer |
		ssh "${ssh_opts[@]}" "$host" 'tar -C ~/pi-web/tools -xf -'

	quoted=""
	[[ ${#args[@]} -gt 0 ]] && quoted=$(printf '%q ' "${args[@]}")
	# shellcheck disable=SC2029
	ssh "${ssh_opts[@]}" "$host" "cd ~ && sudo ~/pi-web/tools/install-web.sh $quoted"
	exit
fi

# ---- Pi side -----------------------------------------------------------------------------------
[[ $(id -u) == 0 ]] || die "run as root (sudo)"

status() {
	echo "ember-web:   $(systemctl is-enabled ember-web.service 2>&1 || true)   active: $(systemctl is-active ember-web.service 2>&1 || true)"
	echo "side timer:  $(systemctl is-enabled ember-side.timer 2>&1 || true)   active: $(systemctl is-active ember-side.timer 2>&1 || true)"
	echo "binary:      $(ls -l "$bin_dst" 2>&1)"
	if [[ -d $web_dst ]]; then
		echo "web dir:     $web_dst ($(find "$web_dst" -type f | wc -l) files)"
	else
		echo "web dir:     not installed (API-only; pass --web-dir webos to serve LAN UI)"
	fi
	if [[ -f /etc/ember/web.env ]]; then
		echo "env file:    /etc/ember/web.env"
	else
		echo "env file:    default (0.0.0.0:8097; override via /etc/ember/web.env)"
	fi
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

install_if_missing() { # src dst mode
	local src=$here/$1 dst=$2 mode=$3
	[[ -f $src ]] || die "missing $src"
	if [[ -f $dst ]]; then
		echo "  kept existing $dst"
	else
		install -D -m "$mode" "$src" "$dst"
		echo "  installed $dst"
	fi
}

install_web_dir() { # src_dir
	local src=$1 parent tmp
	[[ -d $src ]] || die "--web-dir: no such directory: $src"
	parent=$(dirname "$web_dst")
	mkdir -p "$parent"
	tmp=$(mktemp -d "$parent/.web.XXXXXX")
	cp -a "$src/." "$tmp/"
	chown -R root:root "$tmp"
	chmod -R a+rX "$tmp"
	rm -rf "$web_dst.old"
	[[ -e $web_dst ]] && mv "$web_dst" "$web_dst.old"
	mv "$tmp" "$web_dst"
	rm -rf "$web_dst.old"
	echo "  installed $web_dst ($(find "$web_dst" -type f | wc -l) files)"
}

do_install() {
	local bin=$1 web_dir=$2
	if ! id "$user" >/dev/null 2>&1; then
		useradd --create-home --shell /bin/bash --user-group "$user"
		echo "  created user $user"
	fi

	if [[ -n $bin ]]; then
		[[ -f $bin ]] || die "--bin: no such file: $bin"
		install -D -m 755 -o root -g root "$bin" "$bin_dst.new" && mv -f "$bin_dst.new" "$bin_dst"
		echo "  installed $bin_dst ($(stat -c %s "$bin_dst") bytes)"
	fi
	[[ -x $bin_dst ]] || echo "  WARNING: $bin_dst missing: pass --bin before enabling"

	if [[ -n $web_dir ]]; then
		install_web_dir "$web_dir"
	fi

	install_file systemd/ember-web.service "$unit_dir/ember-web.service" 644
	install_if_missing systemd/ember_side.slice "$unit_dir/ember_side.slice" 644
	install_if_missing systemd/ember-side.target "$unit_dir/ember-side.target" 644
	install_if_missing systemd/ember-side.timer "$unit_dir/ember-side.timer" 644

	systemctl daemon-reload
	systemd-analyze verify "$unit_dir/ember-web.service" "$unit_dir/ember-side.target" \
		"$unit_dir/ember-side.timer" "$unit_dir/ember_side.slice" 2>&1 |
		grep -v -E 'Command .* is not executable' || true
}

bin="" web_dir="" no_restart=0 action=install
while [[ $# -gt 0 ]]; do
	case $1 in
	--bin) bin=${2:?--bin FILE}; shift 2 ;;
	--web-dir) web_dir=${2:?--web-dir DIR}; shift 2 ;;
	--no-web) shift ;;
	--no-restart) no_restart=1; shift ;;
	--enable | --disable | --uninstall | --status) action=${1#--}; shift ;;
	-h | --help) sed -n '2,21p' "$0"; exit 0 ;;
	*) die "unknown argument: $1" ;;
	esac
done

# Relative paths from --push are relative to the invoking user's home.
[[ -n $bin && $bin != /* && ! -f $bin && -n ${SUDO_USER:-} ]] && bin=$(getent passwd "$SUDO_USER" | cut -d: -f6)/$bin
[[ -n $web_dir && $web_dir != /* && ! -d $web_dir && -n ${SUDO_USER:-} ]] && web_dir=$(getent passwd "$SUDO_USER" | cut -d: -f6)/$web_dir

case $action in
install)
	do_install "$bin" "$web_dir"
	if [[ $no_restart == 0 && -x $bin_dst ]]; then
		systemctl restart ember-web.service
		echo "restarted ember-web.service ($(systemctl is-active ember-web.service 2>&1 || true))"
	else
		echo "installed; ember-web.service is $(systemctl is-enabled ember-web.service 2>&1 || true)"
	fi
	;;
enable)
	do_install "$bin" "$web_dir"
	[[ -x $bin_dst ]] || die "$bin_dst missing; not enabling"
	systemctl enable ember-web.service ember-side.timer
	systemctl start ember-side.timer
	if [[ $no_restart == 0 ]]; then
		systemctl restart ember-web.service
	fi
	echo "enabled ember-web.service under ember-side.target (starts 30 s after boot via ember-side.timer)"
	echo "active: $(systemctl is-active ember-web.service 2>&1 || true)"
	;;
disable)
	systemctl disable --now ember-web.service 2>/dev/null || true
	echo "disabled and stopped ember-web.service (ember-side.timer left intact for other side services)"
	;;
uninstall)
	systemctl disable --now ember-web.service 2>/dev/null || true
	[[ -e $unit_dir/ember-web.service ]] && rm -f "$unit_dir/ember-web.service" && echo "  removed $unit_dir/ember-web.service"
	systemctl daemon-reload
	echo "uninstalled ember-web.service (kept $bin_dst, $web_dst, and shared ember-side units)"
	;;
status) status ;;
esac
