# Android TV client — tickets

Spec: `docs/specs/android-tv/spec.md`. Models: Haiku (mechanical) / Opus (logic) only;
Haiku escalates to Opus after two failed reviews.

| # | Wave | Model | Title | Status |
|---|---|---|---|---|
| T1 | 1 | Haiku | Gradle project scaffold | todo |
| T2 | 1 | Opus | JS video shim + gated frontend hooks | todo |
| T3 | 2 | Opus | Kotlin host: WebView, bridge, ExoPlayer, keys, lifecycle | todo |
| T4 | 3 | Haiku | Build script, docs, README | todo |

## T1 — Gradle project scaffold (Wave 1, Haiku)

**Owns (create/edit only these):** `android/settings.gradle.kts`, `android/build.gradle.kts`,
`android/gradle.properties`, `android/gradle/**`, `android/gradlew`, `android/gradlew.bat`,
`android/.gitignore`, `android/app/build.gradle.kts`, `android/app/proguard-rules.pro` (optional),
`android/app/src/main/AndroidManifest.xml`, `android/app/src/main/res/**`,
`android/app/src/main/java/com/ember/tv/MainActivity.kt` (**placeholder only**: an empty
`Activity` subclass — T3 replaces it).

- Gradle wrapper 9.9.4 generated with the bootstrap Gradle; AGP 9.5.3; Media3 1.11.1 deps
  (`exoplayer`, `exoplayer-hls`, `ui`); compile/target 36, min 23; versions per spec.
- Web bundling task + `-PemberServer` injection + `versionName` from `webos/appinfo.json`
  exactly as the spec's "Build-time web bundling" section.
- Manifest exactly per "Manifest invariants". Banner 320×180 + launcher icons generated with
  `magick` from `assets/icons/ember_logo.png` and committed as PNGs.
- `android/.gitignore`: `local.properties`, `.gradle/`, `build/`, `app/build/`, `.idea/`, `*.iml`.
- **Done when:** `cd android && ./gradlew assembleDebug` passes, and
  `./gradlew assembleDebug -PemberServer=http://192.168.1.140:8097` produces an APK whose
  `assets/web/index.html` contains the injected script and whose `assets/web/` has `app.js`,
  `app.css`, `assets/fonts/...` but no `appinfo.json`.

## T2 — JS video shim + gated frontend hooks (Wave 1, Opus)

**Owns:** `webos/platform-android.js` (new), `webos/index.html`, `webos/app.js`,
`webos/app.css`, `android/web-tests/**` (new).

- Implement the spec's "JS shim" and "app.js / index.html / app.css changes" sections exactly.
- ES5 only. Zero behaviour change when `window.EmberAndroid` is absent.
- Tests: `node --test android/web-tests/` covering VTT parsing (hh:mm:ss.mmm, mm:ss.mmm,
  multi-line, CRLF, NOTE blocks), activeCues + `oncuechange` firing on `state` events, event
  dispatch order (`loadedmetadata`, `playing`, `timeupdate`, `ended`, `error`), audio track
  selection calling the bridge, `key` → synthetic keydown with correct `keyCode`, `hoststop` →
  `pagehide`, and "no bridge → EmberPlatform undefined".
- **Done when:** tests pass; `node -e` syntax check of `webos/app.js` passes; diff of `app.js`
  is limited to the two gated changes.

## T3 — Kotlin host (Wave 2, Opus)

**Owns:** `android/app/src/main/java/com/ember/tv/**` (replace the placeholder), and
`android/app/src/main/res/layout/**` if used. May *read* T1's files; changing
`android/app/build.gradle.kts` or the manifest only if strictly needed and called out.

- `MainActivity` (FrameLayout: Media3 `PlayerView` with `useController=false` underneath a
  transparent WebView), `EmberBridge` (`@JavascriptInterface`, posts to main),
  `NativePlayer` (ExoPlayer wrapper: HLS detection, cross-protocol redirects, 250 ms state pump,
  event mapping, audio track list/selection), key mapping, lifecycle — exactly per the spec's
  bridge contract, keys and lifecycle sections. JSON via `org.json`.
- **Done when:** `./gradlew assembleDebug assembleRelease lint` passes with no lint errors.

## T4 — Build script, docs, README (Wave 3, Haiku)

**Owns:** `tools/android/build-apk.sh` (new), `docs/android-tv.md` (new), `README.md`.

- `build-apk.sh [--server URL] [--debug] [--out DIR]`: resolves `JAVA_HOME`
  (`mise where java@temurin-21`, else existing env) and `ANDROID_HOME` (`$HOME/Android/Sdk`
  default), writes `android/local.properties`, runs the wrapper (`assembleRelease`, or
  `assembleDebug` with `--debug`), copies to `build/android/ember-tv-<version>.apk`
  (`-debug` suffix for debug), verifies with `unzip -l` that `assets/web/index.html` and
  `assets/web/platform-android.js` exist, prints the size. Style matches
  `tools/webos/package-ipk.sh` (`set -euo pipefail`, `die()`, `--help` from header comment).
- `docs/android-tv.md`: mirror `docs/webos.md` structure — architecture diagram (WebView over
  ExoPlayer, bridge), toolchain setup, build, install via `adb connect <tv-ip>:5555` +
  `adb install -r`, enabling developer options/ADB on Android TV / Google TV, server URL
  configuration, troubleshooting (cleartext, HLS, audio passthrough, remote keys, WebView
  debugging via `chrome://inspect` on debug builds).
- `README.md`: add Android TV to the intro line, architecture table row, and a short
  "Android TV" section linking `docs/android-tv.md`.
- **Done when:** both script invocations from the spec's Verification section succeed.
