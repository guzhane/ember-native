# Ember on Android TV (backed by the Orange Pi)

Ember also runs on Android TV and Google TV devices. Like the webOS client, the TV is a thin
front end: the Orange Pi runs `ember-web` and does the library, sync and artwork work, and the
Android app (`com.ember.tv`) shows the same `webos/` UI. The one difference is video: playback
uses a native Media3 ExoPlayer instead of the WebView's `<video>` element, so MKV/TS, several
audio tracks, AC3/EAC3 passthrough and HLS work the way they do in the Pi app.

## Architecture

```
┌──────────────────────────────────────────┐   HTTP/JSON + art proxy   ┌──────────────────────────────┐
│  Android TV / Google TV  (com.ember.tv)  │ ◄──────────────────────► │  Orange Pi (ember-web :8097) │
│                                          │                          │  • Shares Ember SQLite DB    │
│  ┌────────────────────────────────────┐  │                          │  • Serves /usr/share/ember/  │
│  │ WebView (transparent)              │  │                          │    web (same webos/ UI)      │
│  │  shared webos/ UI, HTML OSD, subs  │  │                          └──────────────────────────────┘
│  │  platform-android.js  ──┐          │  │
│  └─────────────────────────┼──────────┘  │   direct / HLS stream
│        window.EmberAndroid │ bridge      │ ◄──────────────────────── (Jellyfin / IPTV / Pi proxy)
│  ┌─────────────────────────▼──────────┐  │
│  │ MainActivity + NativePlayer        │  │
│  │ Media3 ExoPlayer  →  PlayerView    │  │
│  │ (video surface behind the WebView) │  │
│  └────────────────────────────────────┘  │
└──────────────────────────────────────────┘
```

- **WebView**: loads `file:///android_asset/web/index.html`, which is the `webos/` frontend
  copied into the APK at build time. The WebView background is transparent while video plays, so
  the native video surface behind it shows through; the OSD, subtitles and menus are HTML.
- **ExoPlayer**: plays the stream on a surface under the WebView. It reports position, buffering
  and track changes back to the page every 250 ms.
- **Bridge**: `window.EmberAndroid` (JS → native: load, play, pause, seek, select audio) and
  `window.EmberPlatform._onNative()` (native → JS: state and track events). `platform-android.js`
  maps this onto the `<video>` API that `app.js` already uses.
- **Pi side**: unchanged. `ember-web` serves the API, artwork and the same `webos/` files.

## Why native playback

The WebView's `<video>` element on Android TV cannot cover what Ember needs for the library:

- **Containers**: the WebView's media stack does not cover MKV and MPEG-TS for every file.
- **Audio tracks**: switching between several audio tracks in a file is exposed by ExoPlayer,
  not by the WebView.
- **Passthrough**: AC3/EAC3 can be sent bitstream to a receiver over HDMI (ExoPlayer and the
  platform audio stack decide this at runtime).
- **HLS**: ExoPlayer's HLS module handles `.m3u8` and Jellyfin's `master.m3u8` endpoints.

The HTML UI stays in the WebView, so screens, artwork and navigation match the webOS and Pi
clients.

## Toolchain setup

| Tool | Version | Setup |
|---|---|---|
| JDK | Temurin 21 | `mise install java@temurin-21` (the build script finds it with `mise where java@temurin-21`), or set `JAVA_HOME` to a JDK 21 |
| Android SDK | platforms 36, build-tools 36.0.0 | `~/Android/Sdk` (or `ANDROID_HOME` / `ANDROID_SDK_ROOT`) |
| Gradle | 9.9.4 | Not needed globally; the committed wrapper `android/gradlew` is used |

Install the Android command-line tools into `~/Android/Sdk/cmdline-tools/latest` (download
"Command line tools only" from developer.android.com), then:

```sh
export ANDROID_HOME=$HOME/Android/Sdk
$ANDROID_HOME/cmdline-tools/latest/bin/sdkmanager --licenses
$ANDROID_HOME/cmdline-tools/latest/bin/sdkmanager \
  "platforms;android-36" "build-tools;36.0.0" "platform-tools"
```

The Gradle project targets `compileSdk 36`, `targetSdk 36` and `minSdk 23`. Media3 is 1.11.1
and AGP is 9.5.3.

## Build the APK

```sh
tools/android/build-apk.sh                                     # -> build/android/ember-tv-0.1.0.apk
tools/android/build-apk.sh --server http://192.168.1.140:8097  # pre-bake the Pi's URL
tools/android/build-apk.sh --debug                             # -> build/android/ember-tv-0.1.0-debug.apk
tools/android/build-apk.sh --out /tmp/ember-apk                # different output directory
tools/android/build-apk.sh --help
```

The script:
1. Resolves `JAVA_HOME` (existing value if it is a JDK, else `mise where java@temurin-21`) and
   the SDK path (`ANDROID_HOME`, then `ANDROID_SDK_ROOT`, then `~/Android/Sdk`).
2. Writes `android/local.properties` with `sdk.dir=...` (git-ignored).
3. Runs `./gradlew --console=plain assembleRelease` (or `assembleDebug` with `--debug`). Gradle
   copies `webos/` into the APK as `assets/web/`, skipping `appinfo.json` and the webOS icons.
   With `--server`, it also injects `window.EMBER_DEFAULT_SERVER` into `index.html`.
4. Copies the APK to `<out>/ember-tv-<versionName>.apk` (`versionName` comes from
   `webos/appinfo.json`), and checks that `assets/web/index.html`, `app.js` and
   `platform-android.js` are inside it. With `--server`, it also checks the injected URL.

Release and debug APKs are both signed with the Android debug key. There is no release keystore
and no Play Store build.

## Install on the TV

1. **Enable developer options on the TV.** Open **Settings → Device Preferences → About**, select
   **Build** seven times until it says you are a developer.
2. **Turn on network debugging.** Go to **Settings → Device Preferences → Developer options**
   and enable **USB debugging** and **Network debugging** (or **ADB debugging**, depending on the
   build). Note the TV's IP address from **Network & Internet**.
3. **Connect from your computer** (same LAN as the TV) and accept the prompt on the TV:

   ```sh
   adb connect <tv-ip>:5555
   adb install -r build/android/ember-tv-0.1.0.apk
   adb shell am start -n com.ember.tv/.MainActivity
   ```

   `adb install -r` replaces an existing install and keeps its data, including the saved server
   URL.

## Server URL

The app needs the Pi's API address. It can be set in two ways:

- **In the app**: open **Settings** and enter the Orange Pi's URL, for example
  `http://192.168.1.140:8097`. The URL is saved in the WebView's `localStorage` and persists
  across launches.
- **At build time**: `--server URL` pre-bakes the default. The value is used when no URL has been
  saved yet; a URL entered in Settings takes precedence.

## Remote keys

The TV remote's keys reach the app as follows. Arrow keys and OK go straight to the WebView;
the others are intercepted by `MainActivity` and sent to the page as webOS key codes, which the
existing `mapKeyAction()` in `app.js` already understands.

| Remote key (Android keycode) | Ember action | webOS code |
|---|---|---|
| D-pad arrows, OK / Enter | Navigate, select | (WebView) |
| Back (`KEYCODE_BACK`) | Back | 461 |
| Play / Pause (`KEYCODE_MEDIA_PLAY_PAUSE`, `KEYCODE_MEDIA_PLAY`) | Play / pause | 415 |
| Pause (`KEYCODE_MEDIA_PAUSE`) | Pause | 19 |
| Stop (`KEYCODE_MEDIA_STOP`) | Stop | 413 |
| Rewind / Fast forward (`KEYCODE_MEDIA_REWIND`, `KEYCODE_MEDIA_FAST_FORWARD`) | Seek back / forward | 412 / 417 |
| Channel up / down (`KEYCODE_CHANNEL_UP`, `KEYCODE_CHANNEL_DOWN`; also Page Up / Page Down) | Channel up / down | 33 / 34 |
| Info (`KEYCODE_INFO`), Menu (`KEYCODE_MENU`), Guide (`KEYCODE_GUIDE`) | Info / menu | 457 |
| Red (`KEYCODE_PROG_RED`) | Red action | 403 |

Back never exits the app. To quit, use **Settings → Exit**, which calls `EmberAndroid.exit()`.

## Troubleshooting

### Cleartext HTTP to the Pi
- The manifest sets `android:usesCleartextTraffic="true"`, so LAN `http://` URLs work in both the
  WebView and ExoPlayer. If you see network errors for `http://192.168.x.x:8097`, check the
  Pi is reachable from another device on the same network (see the webOS guide's "TV cannot
  reach the Orange Pi" section, which applies here too).

### HLS streams do not start
- `.m3u8` URLs and paths ending in `/hls` are played with the HLS MIME type. Other URLs are
  inferred by ExoPlayer.
- Redirects across protocols are followed (`http` to `https` and back).
- If a Jellyfin direct-play URL fails, use the HLS (`master.m3u8`) endpoint, as described in the
  webOS guide.

### AC3/EAC3 audio is decoded instead of passed through
- Passthrough depends on the HDMI path, not only on the app. The TV, soundbar or AV receiver
  must advertise AC3/EAC3 in its EDID, and the TV's audio output must allow bitstream output.
- When a format is not advertised, the app cannot send it as passthrough; check the TV's audio
  output settings and the receiver's HDMI setup.

### A movie says "Unable to play stream" (audio codec)
- On the first play request the app works out which audio codecs it can play: a decoder exists
  on the device, or the HDMI route accepts the bitstream (AC3/EAC3/DTS/TrueHD passthrough).
  Tokens: `aac`, `ac3`, `eac3`, `dts`, `truehd`, `mp3`, `opus`, `flac`. The result is cached and
  logged once: `adb logcat -s EmberTV` shows `audioCodecs: [...]` with the reason for each codec.
- The page sends the list with every play request (`/api/play/...?audio=aac,ac3`). For Jellyfin,
  `ember-web` then asks for an HLS fallback that transcodes only the audio, so for example a
  Dolby Digital Plus (E-AC3) movie on a Chromecast with Google TV (HD) without a Dolby-capable
  sink plays with AAC/AC3 audio after the direct stream is rejected.
- Trex and Xtream (IPTV) items have no transcode, so a stream whose only audio the device can't
  play still fails. Playback errors are logged with `Log.w` under `EmberTV`, including the
  unsupported track's MIME type and support level.

### WebView is too old or the page does not load
- The app uses the system WebView. Update **Android System WebView** (and Chrome, if it is
  installed) from the Play Store before reporting problems.

### Remote keys do nothing
- Check the key appears in logcat: `adb logcat -s EmberWeb` (see below). The key map above shows
  which Android keycodes are forwarded. Keys not in the table are left to the WebView.

### Debugging
- Native and page logs: `adb logcat -s EmberTV EmberWeb`.
- Page inspector (debug builds only): build with `--debug`, open Chrome on your computer, go to
  `chrome://inspect/#devices` and inspect the **Ember** WebView. WebView debugging is disabled in
  release builds (`setWebContentsDebuggingEnabled(BuildConfig.DEBUG)`).

## UI sounds

The app plays the same Felt tap sounds as the Pi (`webos/assets/sounds/*.wav`, copied from
`assets/sounds/`): `cursor` when the focus moves, `click` on OK, `back` on Back, `out` when an
overlay closes without Back (Home key, Menu key, clicking outside a dialog), and `notify` for a
toast. They are silent while the player is open (video, OSD and Up-next keys), like the Pi.

On Android the page calls `EmberAndroid.sound(name)`, which plays the sample through a low-latency
`SoundPool` (sonification usage). `webos/assets/sounds/` holds copies of `assets/sounds/` with the
Pi's ×3.5 mix gain baked in (SoundPool cannot amplify), so they play at the Pi's level. On webOS and
in LAN browsers the page plays the same files through Web Audio at unity gain; when Web Audio is not
available, there are no sounds.

## Shared frontend

`webos/` is the only frontend source. The Android build copies it into the APK at build time and
never keeps a second copy in git. `webos/platform-android.js` is loaded by every build but does
nothing unless the Android bridge (`window.EmberAndroid`) is present, so the webOS `.ipk`
(`tools/webos/package-ipk.sh`) and LAN browsers behave exactly as before. Changes to the UI
belong in `webos/`, and both clients pick them up.
