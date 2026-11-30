#!/usr/bin/env bash
# Copy ember-app (from tools/pi/cross-build-app.sh) and the mockup sample art to the Pi, and
# start or stop it there on DRM/KMS.
#
#   tools/pi/deploy-app.sh              # copy build/pi/ember-app + sample art
#   tools/pi/deploy-app.sh run [--system-mesa] [ARGS]   # copy, then (re)start it in the background
#   tools/pi/deploy-app.sh stop         # stop the instance this script started
#
# HOST (default ember@192.168.1.140) and DIR (default ember-app, under the Pi user's home)
# override the target; SAMPLES the art directory (default ../kodi-skin/design/img); BIN the
# binary to copy (default build/pi/ember-app; it is installed as ember-app).
# `run` stops ember.service first if it is active (both would want DRM master) and loads the lean
# Mesa env (/opt/ember/mesa/env, docs/pi-mesa.md) when the Pi has it, like the service does;
# --system-mesa runs on the system Mesa instead.
# A running instance takes commands on its stdin FIFO, one per line:
#   ssh ... 'echo down > ~/ember-app/cmd'      # key names as for --keys
#   ssh ... 'echo "shot /tmp/s.png" > ~/ember-app/cmd'   # read back the next frame
# and logs to ~/ember-app/ember-app.log. The EMBER_* debug switches listed under `run` below
# are passed on when set (EMBER_LATENCY=1 tools/pi/deploy-app.sh run ...).
set -euo pipefail
cd "$(dirname "$0")/../.."
host=${HOST:-ember@192.168.1.140}
dir=${DIR:-ember-app}
samples=${SAMPLES:-../kodi-skin/design/img}
bin=${BIN:-build/pi/ember-app}
ssh_opts=(-i ~/.ssh/id_ember_dev -o IdentitiesOnly=yes -o UserKnownHostsFile=~/.ssh/known_hosts_ember_dev)
pi() { ssh "${ssh_opts[@]}" "$host" "$@"; }

# Kill by PID only (pkill -f over ssh can match the ssh shell itself).
stop='pid=$(cat ~/'$dir'/ember-app.pid 2>/dev/null) && kill "$pid" 2>/dev/null &&
	for i in $(seq 50); do kill -0 "$pid" 2>/dev/null || break; sleep 0.1; done; rm -f ~/'$dir'/ember-app.pid'

cmd=${1:-copy}
[[ $# -gt 0 ]] && shift
case $cmd in
stop)
	pi "$stop" || true
	exit 0
	;;
copy | run) ;;
*)
	echo "usage: $0 [run [--system-mesa] [ARGS...] | stop]" >&2
	exit 2
	;;
esac

[[ -x $bin ]] || { echo "$bin missing: run tools/pi/cross-build-app.sh" >&2; exit 1; }
[[ -d $samples ]] || { echo "sample art not found: $samples" >&2; exit 1; }
pi "$stop" || true
pi "mkdir -p ~/$dir/img"
tar -C "$(dirname "$bin")" -cf - --transform "s|^$(basename "$bin")\$|ember-app|" "$(basename "$bin")" | pi "tar -C ~/$dir -xf -"
tar -C "$samples" -cf - . | pi "tar -C ~/$dir/img -xf -"
echo "copied to $host:~/$dir"
[[ $cmd == run ]] || exit 0

mesa='[ -f /opt/ember/mesa/env ] && { set -a; . /opt/ember/mesa/env; set +a; echo "mesa: /opt/ember/mesa"; }'
if [[ ${1:-} == --system-mesa ]]; then
	mesa='echo "mesa: system"'
	shift
fi
extra=""
[[ $# -gt 0 ]] && extra=$(printf '%q ' "$@")
# Debug switches set here reach the app: EMBER_LATENCY=1 (key-to-flip log), EMBER_KMS,
# EMBER_GPU_TIMING, EMBER_RENDER, EMBER_RENDER_LOG, EMBER_RENDER_PROF (docs/pi-app.md).
envs=""
for v in EMBER_LATENCY EMBER_KMS EMBER_GPU_TIMING EMBER_RENDER EMBER_RENDER_LOG EMBER_RENDER_PROF; do
	[[ -n ${!v:-} ]] && envs+="$v=$(printf '%q' "${!v}") "
done
# Also between restarts: with Restart=always the unit sits in "activating" while no sink is connected.
pi 'case $(systemctl is-active ember.service) in active | activating | deactivating | reloading)
	sudo -n systemctl stop ember.service && echo "stopped ember.service" ;; esac'
# The FIFO is opened read-write (<>) so the app never sees EOF between writers.
# Only the app goes in the background: `a && b &` would background the whole list in a
# subshell that keeps ssh's stdout open, and ssh would never return.
pi "cd ~/$dir && rm -f cmd && mkfifo cmd || exit 1
	$mesa
	$envs nohup ./ember-app --drm --sample-dir img $extra<>cmd >ember-app.log 2>&1 &
	echo \$! > ember-app.pid; sleep 2; cat ember-app.log; echo pid \$(cat ember-app.pid)"
