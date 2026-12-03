#!/usr/bin/env bash
# Package webos/ into an LG webOS .ipk (e.g. build/webos/com.ember.tv_0.1.0_all.ipk).
#
#   tools/webos/package-ipk.sh                                    # -> build/webos/<id>_<ver>_all.ipk
#   tools/webos/package-ipk.sh --server http://192.168.1.140:8097 # pre-bake default Pi server URL
#   tools/webos/package-ipk.sh [--src DIR] [--out DIR] [--no-ares]
#
# Generates 80x80 icon80.png and 130x130 icon130.png from assets/icons/ember_logo.png into the
# staging directory. Uses `ares-package` when installed, or builds a spec-compliant webOS .ipk
# directly with standard GNU `tar` + `ar` (zero LG SDK required).
set -euo pipefail
cd "$(dirname "$0")/../.."

src=webos
out_dir=build/webos
logo=assets/icons/ember_logo.png
server_url=""
use_ares=1

die() { echo "package-ipk: $*" >&2; exit 1; }

while [[ $# -gt 0 ]]; do
	case $1 in
	--src) src=${2:?--src DIR}; shift 2 ;;
	--out) out_dir=${2:?--out DIR}; shift 2 ;;
	--logo) logo=${2:?--logo PNG}; shift 2 ;;
	--server) server_url=${2:?--server URL}; shift 2 ;;
	--no-ares) use_ares=0; shift ;;
	-h | --help) sed -n '2,10p' "$0"; exit 0 ;;
	*) die "unknown argument: $1" ;;
	esac
done

[[ -d $src ]] || die "source directory missing: $src"
[[ -f $src/appinfo.json ]] || die "missing $src/appinfo.json"
command -v python3 >/dev/null 2>&1 || die "python3 is required"

# Parse metadata from webos/appinfo.json.
IFS=$'\t' read -r app_id app_ver app_title app_vendor app_icon app_large_icon < <(
	python3 - "$src/appinfo.json" <<'PY'
import json, sys
with open(sys.argv[1], "r", encoding="utf-8") as f:
    info = json.load(f)
app_id = str(info.get("id", "")).strip()
version = str(info.get("version", "")).strip()
if not app_id or not version:
    sys.exit("appinfo.json must define non-empty 'id' and 'version'")
title = str(info.get("title") or app_id).replace("\t", " ").replace("\n", " ").strip()
vendor = str(info.get("vendor") or "Ember").replace("\t", " ").replace("\n", " ").strip()
icon = str(info.get("icon") or "icon80.png").strip()
large_icon = str(info.get("largeIcon") or "icon130.png").strip()
print(f"{app_id}\t{version}\t{title}\t{vendor}\t{icon}\t{large_icon}")
PY
)

resize_png() { # src_png dst_png size
	local in_png=$1 out_png=$2 size=$3
	mkdir -p "$(dirname "$out_png")"
	if command -v magick >/dev/null 2>&1; then
		magick "$in_png" -resize "${size}x${size}!" "PNG32:$out_png"
	elif command -v convert >/dev/null 2>&1; then
		convert "$in_png" -resize "${size}x${size}!" "PNG32:$out_png"
	elif python3 -c "import PIL" 2>/dev/null; then
		python3 - "$in_png" "$out_png" "$size" <<'PY'
import sys
from PIL import Image
src, dst, size = sys.argv[1], sys.argv[2], int(sys.argv[3])
im = Image.open(src).convert("RGBA").resize((size, size), Image.Resampling.LANCZOS)
im.save(dst, "PNG")
PY
	elif command -v ffmpeg >/dev/null 2>&1; then
		ffmpeg -y -loglevel error -i "$in_png" -vf "scale=${size}:${size}:flags=lanczos" -frames:v 1 "$out_png"
	else
		echo "package-ipk: warning: no PNG resizer found (magick/convert/PIL/ffmpeg); copying $in_png" >&2
		cp "$in_png" "$out_png"
	fi
}

tmp=$(mktemp -d "${TMPDIR:-/tmp}/ember-webos-ipk.XXXXXX")
trap 'rm -rf "$tmp"' EXIT

stage=$tmp/stage
mkdir -p "$stage" "$out_dir"
tar -C "$src" --exclude='.DS_Store' --exclude='*.ipk' --exclude='.git*' -cf - . | tar -C "$stage" -xf -

# Generate 80x80 and 130x130 icons from assets/icons/ember_logo.png inside staging.
if [[ -f $logo ]]; then
	resize_png "$logo" "$stage/icon80.png" 80
	resize_png "$logo" "$stage/icon130.png" 130
	[[ $app_icon != icon80.png ]] && resize_png "$logo" "$stage/$app_icon" 80
	[[ $app_large_icon != icon130.png ]] && resize_png "$logo" "$stage/$app_large_icon" 130
else
	[[ -f $stage/$app_icon && -f $stage/$app_large_icon ]] ||
		die "logo missing ($logo) and $src lacks $app_icon / $app_large_icon"
fi

# Optionally pre-bake a default Pi server URL into the staged web app.
if [[ -n $server_url ]]; then
	server_url=${server_url%/}
	python3 - "$stage" "$server_url" <<'PY'
import json, os, re, sys

stage, url = sys.argv[1], sys.argv[2]

# 1. Write config.json for runtime fetch or static inspection.
cfg_path = os.path.join(stage, "config.json")
cfg = {}
if os.path.isfile(cfg_path):
    try:
        with open(cfg_path, "r", encoding="utf-8") as f:
            cfg = json.load(f)
    except Exception:
        cfg = {}
cfg["server"] = url
cfg["serverUrl"] = url
with open(cfg_path, "w", encoding="utf-8") as f:
    json.dump(cfg, f, indent=2)
    f.write("\n")

# 2. Inject window.EMBER_DEFAULT_SERVER / window.EMBER_SERVER_URL into index.html before app scripts.
index_path = os.path.join(stage, "index.html")
if os.path.isfile(index_path):
    with open(index_path, "r", encoding="utf-8") as f:
        html = f.read()
    # Replace existing <meta name="ember-server" ...> if present.
    html = re.sub(
        r'(<meta\s+name=["\']ember-server["\']\s+content=["\'])[^"\']*(["\'])',
        lambda m: m.group(1) + url + m.group(2),
        html,
        flags=re.IGNORECASE,
    )
    js_url = json.dumps(url)
    snippet = (
        f'<script>window.EMBER_DEFAULT_SERVER={js_url};'
        f'window.EMBER_SERVER_URL=window.EMBER_SERVER_URL||{js_url};</script>\n'
    )
    if "window.EMBER_DEFAULT_SERVER=" not in html:
        m = re.search(r"<script\b|</head>", html, flags=re.IGNORECASE)
        if m:
            html = html[:m.start()] + snippet + html[m.start():]
        else:
            html = snippet + html
    with open(index_path, "w", encoding="utf-8") as f:
        f.write(html)
PY
	echo "pre-baked default server URL: $server_url"
fi

# Normalize permissions in staging (directories 755, files 644).
find "$stage" -type d -exec chmod 755 {} +
find "$stage" -type f -exec chmod 644 {} +

out_ipk=$out_dir/${app_id}_${app_ver}_all.ipk
rm -f "$out_ipk"

if [[ $use_ares == 1 ]] && command -v ares-package >/dev/null 2>&1; then
	echo "packaging with ares-package..."
	ares-package --no-minify -o "$out_dir" "$stage"
else
	command -v tar >/dev/null 2>&1 || die "tar is required"
	command -v ar >/dev/null 2>&1 || die "ar (binutils) is required"

	installed_size=$(python3 - "$stage" <<'PY'
import os, sys
total = 0
for root, _, files in os.walk(sys.argv[1]):
    for fn in files:
        total += os.path.getsize(os.path.join(root, fn))
print(max(total, 1))
PY
)

	# 1. debian-binary (exact 4 bytes: "2.0\n")
	printf '2.0\n' > "$tmp/debian-binary"

	# 2. data.tar.gz extracting under usr/palm/applications/<id>/ + packageinfo.json
	data_root=$tmp/data
	app_dst=$data_root/usr/palm/applications/$app_id
	pkg_dst=$data_root/usr/palm/packages/$app_id
	mkdir -p "$app_dst" "$pkg_dst"
	cp -a "$stage/." "$app_dst/"
	cat > "$pkg_dst/packageinfo.json" <<EOF
{
  "id": "$app_id",
  "version": "$app_ver",
  "app": "$app_id"
}
EOF
	chmod 755 "$data_root/usr" "$data_root/usr/palm" "$data_root/usr/palm/applications" "$data_root/usr/palm/packages" "$app_dst" "$pkg_dst"
	chmod 644 "$pkg_dst/packageinfo.json"
	tar -C "$data_root" --format=ustar --numeric-owner --owner=0 --group=0 -czf "$tmp/data.tar.gz" usr

	# 3. control.tar.gz containing control
	ctrl_root=$tmp/ctrl
	mkdir -p "$ctrl_root"
	cat > "$ctrl_root/control" <<EOF
Package: $app_id
Version: $app_ver
Section: misc
Priority: optional
Architecture: all
Installed-Size: $installed_size
Maintainer: $app_vendor <nobody@example.com>
Description: $app_title
webOS-Package-Format-Version: 2
webOS-Packager-Version: 1.0.0
EOF
	chmod 644 "$ctrl_root/control"
	tar -C "$ctrl_root" --format=ustar --numeric-owner --owner=0 --group=0 -czf "$tmp/control.tar.gz" control

	# 4. Assemble Debian/webOS ar archive (no GNU trailing '/' in member names; opkg requires this).
	python3 - "$out_ipk" "$tmp/debian-binary" "$tmp/control.tar.gz" "$tmp/data.tar.gz" <<'PY'
import os, sys, time
out_path, members = sys.argv[1], sys.argv[2:]
now = int(time.time())
with open(out_path, "wb") as out:
    out.write(b"!<arch>\n")
    for path in members:
        name = os.path.basename(path).encode("ascii")
        data = open(path, "rb").read()
        hdr = (
            name.ljust(16, b" ")
            + str(now).encode("ascii").ljust(12, b" ")
            + b"0     "
            + b"0     "
            + b"100644  "
            + str(len(data)).encode("ascii").ljust(10, b" ")
            + b"`\n"
        )
        assert len(hdr) == 60
        out.write(hdr)
        out.write(data)
        if len(data) % 2 == 1:
            out.write(b"\n")
PY
fi

# ---- verify output .ipk ------------------------------------------------------------------------
[[ -f $out_ipk ]] || die "expected output not created: $out_ipk"
members=$(ar t "$out_ipk")
for req in debian-binary control.tar.gz data.tar.gz; do
	grep -qx "$req" <<< "$members" || die "verification failed: $req missing from $out_ipk"
done

verify_dir=$tmp/verify
mkdir -p "$verify_dir"
abs_ipk="$(cd "$(dirname "$out_ipk")" && pwd)/$(basename "$out_ipk")"
(cd "$verify_dir" && ar x "$abs_ipk")
[[ $(cat "$verify_dir/debian-binary") == "2.0" ]] || die "verification failed: debian-binary != 2.0"

data_list=$(tar -tzf "$verify_dir/data.tar.gz")
for req in "appinfo.json" "$app_icon" "$app_large_icon"; do
	grep -qE "^(\./)?usr/palm/applications/${app_id}/${req}$" <<< "$data_list" ||
		die "verification failed: usr/palm/applications/${app_id}/${req} missing from data.tar.gz"
done

size_bytes=$(stat -c %s "$out_ipk" 2>/dev/null || wc -c < "$out_ipk")
size_human=$(du -h "$out_ipk" | awk '{print $1}')

echo "verified $out_ipk ($size_human, $size_bytes bytes)"
echo "members:"
while IFS= read -r m; do echo "  $m"; done <<< "$members"
echo "control:"
tar -xOzf "$verify_dir/control.tar.gz" | sed 's/^/  /'
echo "data entries ($(wc -l <<< "$data_list") total):"
head -n 30 <<< "$data_list" | sed 's/^/  /'
if [[ $(wc -l <<< "$data_list") -gt 30 ]]; then
	echo "  ... ($(( $(wc -l <<< "$data_list") - 30 )) more)"
fi
