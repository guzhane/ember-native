#!/bin/bash
# Passive health monitor for the live ember.service (run by ember-monitor.timer every 10 min as
# the ember user). Appends one CSV line to ~/.local/state/ember/monitor.csv; past 1 MB the file
# moves to monitor.csv.1 (one generation kept: ~7 weeks per file at 10 min). No config values,
# hosts or IPs are written: provider sockets are counted only. Cost: a few /proc reads, one
# `ss`, one `du`, one DNS lookup: ~0.3 s of CPU on the Pi, at idle priority.
set -u
dir=${EMBER_MONITOR_DIR:-$HOME/.local/state/ember}
out=$dir/monitor.csv
db=$HOME/.local/share/ember/ember.db
cfg=${EMBER_CONFIG:-$HOME/.config/ember/config.toml}
mkdir -p "$dir"
if [[ -f $out && $(stat -c %s "$out") -gt 1048576 ]]; then mv -f "$out" "$out.1"; fi
[[ -s $out ]] || echo "time,uptime_s,active,pid,restarts,rss_kb,pss_kb,pss_anon_kb,threads,fds,cpu_s,tcp_all,tcp_provider,tcp_closewait,db_kb,wal_kb,art_kb,mem_avail_mb" > "$out"

pid=$(systemctl show -p MainPID --value ember.service 2>/dev/null)
active=$(systemctl is-active ember.service 2>/dev/null)
restarts=$(systemctl show -p NRestarts --value ember.service 2>/dev/null)
rss="" pss="" pa="" thr="" fds="" cpu="" all="" prov="" cw=""
if [[ -n $pid && $pid != 0 && -r /proc/$pid/smaps_rollup ]]; then
	read -r rss pss pa < <(awk '/^Rss:/{r=$2} /^Pss:/{p=$2} /^Pss_Anon:/{a=$2} END{print r, p, a}' /proc/$pid/smaps_rollup)
	thr=$(awk '/^Threads:/{print $2}' /proc/$pid/status)
	fds=$(find /proc/$pid/fd -mindepth 1 -maxdepth 1 2>/dev/null | wc -l)
	cpu=$(awk -v hz="$(getconf CLK_TCK)" '{printf "%.1f", ($14 + $15) / hz}' /proc/$pid/stat)
	socks=$(ss -tanpH 2>/dev/null | grep "pid=$pid,")
	all=$(grep -c . <<<"$socks")
	cw=$(grep -c '^CLOSE-WAIT' <<<"$socks")
	# Xtream base_url host -> IPs, compared in memory only.
	host=$(sed -n '/^\[xtream\]/,/^\[/{s/^ *base_url *= *"\([^"]*\)".*/\1/p}' "$cfg" 2>/dev/null | sed -E 's#^[a-z]+://##; s#[:/].*##')
	prov=0
	if [[ -n $host ]]; then
		for ip in $(getent ahosts "$host" 2>/dev/null | awk '{print $1}' | sort -u); do
			n=$(awk '{print $5}' <<<"$socks" | grep -c -F -- "$ip:")
			prov=$((prov + n))
		done
	fi
fi
kb() { [[ -e $1 ]] && echo $(($(stat -c %s "$1") / 1024)) || echo 0; }
art=$(du -sk "$HOME/.cache/ember" 2>/dev/null | cut -f1)
up=$(cut -d. -f1 /proc/uptime)
avail=$(awk '/^MemAvailable:/{print int($2 / 1024)}' /proc/meminfo)
echo "$(date -Is),$up,$active,${pid:-0},$restarts,$rss,$pss,$pa,$thr,$fds,$cpu,$all,$prov,$cw,$(kb "$db"),$(kb "$db-wal"),${art:-0},$avail" >> "$out"
