#!/usr/bin/env bash
# Build the Ember Android TV APK (com.ember.tv) -> build/android/ember-tv-<ver>.apk.
#
#   tools/android/build-apk.sh                                    # assembleRelease
#   tools/android/build-apk.sh --server http://192.168.1.140:8097 # pre-bake default Pi server URL
#   tools/android/build-apk.sh --debug                            # assembleDebug -> ember-tv-<ver>-debug.apk
#   tools/android/build-apk.sh [--out DIR] [--server URL] [--debug] [--help]
#
# Needs JDK 21 (JAVA_HOME, else `mise where java@temurin-21`) and the Android SDK (ANDROID_HOME,
# ANDROID_SDK_ROOT, else ~/Android/Sdk). Writes android/local.properties (git-ignored), then runs
# android/gradlew, which bundles webos/ into assets/web/ at build time.
set -euo pipefail
cd "$(dirname "$0")/../.."

out_dir=build/android
server_url=""
debug=0

die() { echo "build-apk: $*" >&2; exit 1; }

while [[ $# -gt 0 ]]; do
	case $1 in
	--server) server_url=${2:?--server URL}; shift 2 ;;
	--debug) debug=1; shift ;;
	--out) out_dir=${2:?--out DIR}; shift 2 ;;
	-h | --help) sed -n '2,11p' "$0"; exit 0 ;;
	*) die "unknown argument: $1" ;;
	esac
done

[[ -x android/gradlew ]] || die "missing android/gradlew (run from a complete checkout)"
command -v python3 >/dev/null 2>&1 || die "python3 is required"
command -v unzip >/dev/null 2>&1 || die "unzip is required"

if [[ -n $server_url ]]; then
	[[ $server_url =~ ^https?:// ]] || die "--server must be an http:// or https:// URL"
	server_url=${server_url%/}
fi

# JDK: keep an existing JAVA_HOME if it is a real JDK, otherwise ask mise for Temurin 21.
is_jdk() { [[ -n ${1:-} && -x $1/bin/java ]]; }
if ! is_jdk "${JAVA_HOME:-}"; then
	jdk=""
	if command -v mise >/dev/null 2>&1; then
		jdk=$(mise where java@temurin-21 2>/dev/null || true)
	fi
	is_jdk "$jdk" || die "no JDK found: set JAVA_HOME to a JDK 21, or run: mise install java@temurin-21"
	export JAVA_HOME=$jdk
fi

# Android SDK: ANDROID_HOME, then ANDROID_SDK_ROOT, then the default ~/Android/Sdk.
sdk=${ANDROID_HOME:-${ANDROID_SDK_ROOT:-$HOME/Android/Sdk}}
[[ -d $sdk/platforms ]] ||
	die "Android SDK not found at $sdk: set ANDROID_HOME, or install platforms;android-36 with sdkmanager"
sdk=$(cd "$sdk" && pwd)
printf 'sdk.dir=%s\n' "$sdk" > android/local.properties

# Version from webos/appinfo.json (the same source the Gradle build reads).
version=$(python3 -I - webos/appinfo.json <<'PY'
import json, sys
with open(sys.argv[1], "r", encoding="utf-8") as f:
    version = str(json.load(f).get("version", "")).strip()
if not version:
    sys.exit("appinfo.json has no 'version'")
print(version)
PY
)

if [[ $debug == 1 ]]; then
	variant=debug
	task=assembleDebug
	suffix=-debug
else
	variant=release
	task=assembleRelease
	suffix=
fi

gradle_args=(--console=plain "$task")
[[ -n $server_url ]] && gradle_args+=("-PemberServer=$server_url")

echo "JAVA_HOME=$JAVA_HOME"
echo "ANDROID_HOME=$sdk"
echo "gradle: ./gradlew ${gradle_args[*]}"
(cd android && ./gradlew "${gradle_args[@]}")

apk_src=android/app/build/outputs/apk/$variant/app-$variant.apk
[[ -f $apk_src ]] || die "expected APK not produced: $apk_src"

mkdir -p "$out_dir"
apk=$out_dir/ember-tv-${version}${suffix}.apk
cp "$apk_src" "$apk"

# ---- verify APK contents ----------------------------------------------------------------------
names=$(unzip -l "$apk" | awk '{print $NF}')
for req in assets/web/index.html assets/web/app.js assets/web/platform-android.js; do
	grep -qxF "$req" <<< "$names" || die "verification failed: $req missing from $apk"
done

if [[ -n $server_url ]]; then
	index_html=$(unzip -p "$apk" assets/web/index.html)
	grep -qF "EMBER_DEFAULT_SERVER" <<< "$index_html" ||
		die "verification failed: EMBER_DEFAULT_SERVER not injected into index.html"
	grep -qF "$server_url" <<< "$index_html" ||
		die "verification failed: server URL $server_url not present in index.html"
fi

size_bytes=$(stat -c %s "$apk" 2>/dev/null || wc -c < "$apk")
size_human=$(du -h "$apk" | awk '{print $1}')

echo "verified $apk ($size_human, $size_bytes bytes)"
echo "install: adb connect <tv-ip>:5555 && adb install -r $apk"
