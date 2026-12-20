package com.ember.tv

import android.os.Handler
import android.os.Looper
import android.webkit.JavascriptInterface
import org.json.JSONObject
import java.util.Locale

/**
 * `window.EmberAndroid` — the JS -> native half of the frozen bridge contract.
 *
 * `@JavascriptInterface` methods run on a WebView binder thread. Everything except [info],
 * [audioCodecs] and [sound] is validated here and then posted to the main looper; nothing here
 * touches the player directly.
 */
class EmberBridge(
    private val host: Host,
    private val codecs: AudioCodecs,
    private val sounds: UiSounds?,
) {

    /** Implemented by the activity; always invoked on the main thread. */
    interface Host {
        val player: NativePlayer?
        fun exitApp()
    }

    private val main = Handler(Looper.getMainLooper())

    @Volatile
    private var detached = false

    /** Drop every pending and future call (activity is being destroyed). */
    fun detach() {
        detached = true
        main.removeCallbacksAndMessages(null)
    }

    private inline fun onMain(crossinline block: () -> Unit) {
        if (detached) return
        main.post {
            if (!detached) block()
        }
    }

    @JavascriptInterface
    fun load(url: String?, startSecs: Double) {
        val clean = url?.trim().orEmpty()
        if (clean.isEmpty() || !isHttpUrl(clean)) return
        val start = if (startSecs.isNaN() || startSecs.isInfinite() || startSecs < 0.0) 0.0 else startSecs
        onMain { host.player?.load(clean, start) }
    }

    @JavascriptInterface
    fun play() = onMain { host.player?.play() }

    @JavascriptInterface
    fun pause() = onMain { host.player?.pause() }

    @JavascriptInterface
    fun seekTo(secs: Double) {
        if (secs.isNaN() || secs.isInfinite()) return
        val target = if (secs < 0.0) 0.0 else secs
        onMain { host.player?.seekTo(target) }
    }

    @JavascriptInterface
    fun stop() = onMain { host.player?.stop() }

    @JavascriptInterface
    fun selectAudioTrack(index: Int) {
        if (index < 0) return
        onMain { host.player?.selectAudioTrack(index) }
    }

    @JavascriptInterface
    fun exit() = onMain { host.exitApp() }

    /** Synchronous; must not touch the player. */
    @JavascriptInterface
    fun info(): String =
        JSONObject()
            .put("platform", "android-tv")
            .put("version", BuildConfig.VERSION_NAME)
            .toString()

    /** Synchronous JSON array of playable audio codec tokens; cached, must not touch the player. */
    @JavascriptInterface
    fun audioCodecs(): String =
        try {
            codecs.json
        } catch (e: RuntimeException) {
            "[]"
        }

    /** UI tap sound (cursor|click|back|out|notify); unknown names ignored; never blocks. */
    @JavascriptInterface
    fun sound(name: String?) {
        if (detached) return
        sounds?.play(name)
    }

    private fun isHttpUrl(url: String): Boolean {
        val colon = url.indexOf(':')
        if (colon <= 0) return false
        val scheme = url.substring(0, colon).lowercase(Locale.ROOT)
        return (scheme == "http" || scheme == "https") && url.length > colon + 3 &&
            url.regionMatches(colon, "://", 0, 3)
    }
}
