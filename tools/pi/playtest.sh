#!/usr/bin/env bash
# Phase 0 playback check on the Pi: waits for a remote press, then plays each test clip with
# V4L2-request hardware decode and HDMI passthrough, measuring mpv's CPU use and dropped frames.
# The projector shows the clip name, active hwdec, audio codec and drop counter on screen.
#
#   ~/ember-tools/playtest.sh [clip ...]     (default: ~/testmedia/*.mkv)
set -uo pipefail
MPV=/opt/ember/bin/mpv
SECS=${SECS:-25}
OUT=~/playtest
mkdir -p "$OUT"
rm -f "$OUT"/*.log "$OUT"/*.status "$OUT"/summary.txt "$OUT"/done
clips=("$@")
[[ ${#clips[@]} -gt 0 ]] || clips=(~/testmedia/*.mkv)
hz=$(getconf CLK_TCK)

if [[ ${NOW:-0} == 1 ]]; then touch "$OUT/go"; fi
echo "waiting for a remote press..."
for e in /dev/input/event2 /dev/input/event3 /dev/input/event7; do
	sudo timeout 900 evtest "$e" 2>/dev/null | grep -m1 -qE "EV_KEY.*value 1$" && touch "$OUT/go" &
done
until [[ -f $OUT/go ]]; do sleep 0.3; done
sudo pkill -x evtest
sleep 1

for clip in "${clips[@]}"; do
	name=$(basename "$clip" .mkv)
	# shellcheck disable=SC2016 # the ${...} in --term-status-msg are for mpv, not the shell
	"$MPV" --no-config --fs --msg-level=all=error,statusline=status \
		--vo=gpu --gpu-context=drm --hwdec=v4l2request \
		--drm-draw-plane=overlay --drm-drmprime-video-plane=primary \
		--gpu-dumb-mode=yes --fbo-format=rgba8 \
		--audio-device="${AUDIO_DEVICE:-alsa/plughw:CARD=sun9ihdmi,DEV=0}" ${SPDIF:+--audio-spdif=$SPDIF} \
		--length="$SECS" --osd-level=1 \
		--osd-msg1="$name · hwdec \${hwdec-current} · \${audio-codec-name} (\${audio-params/format}) · dropped \${frame-drop-count}/\${decoder-frame-drop-count}" \
		--term-status-msg='STAT hwdec=${hwdec-current} drop=${frame-drop-count} decdrop=${decoder-frame-drop-count} afmt=${audio-params/format} ach=${audio-params/channel-count}\n' \
		--log-file="$OUT/$name.log" "$clip" > "$OUT/$name.status" 2>&1 &
	pid=$!
	# CPU over the steady part of playback (skip start-up, stop before the end).
	sleep 4
	t0=$(awk '{print $14+$15}' "/proc/$pid/stat")
	sleep $((SECS - 8))
	t1=$(awk '{print $14+$15}' "/proc/$pid/stat" 2>/dev/null || echo "$t0")
	wait $pid; rc=$?
	cpu=$(awk -v d=$((t1 - t0)) -v hz="$hz" -v s=$((SECS - 8)) 'BEGIN{printf "%.1f", d*100/(hz*s)}')
	echo "$name rc=$rc cpu=${cpu}% (of one core) $(grep STAT "$OUT/$name.status" | tail -1)" >> "$OUT/summary.txt"
	sleep 2
done
touch "$OUT/done"
