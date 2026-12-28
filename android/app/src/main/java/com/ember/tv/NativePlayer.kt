package com.ember.tv

import android.content.Context
import android.net.Uri
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.util.Log
import androidx.annotation.OptIn
import androidx.media3.common.C
import androidx.media3.common.MediaItem
import androidx.media3.common.MimeTypes
import androidx.media3.common.PlaybackException
import androidx.media3.common.Player
import androidx.media3.common.TrackGroup
import androidx.media3.common.TrackSelectionOverride
import androidx.media3.common.Tracks
import androidx.media3.common.util.UnstableApi
import androidx.media3.datasource.DefaultHttpDataSource
import androidx.media3.exoplayer.DefaultRenderersFactory
import androidx.media3.exoplayer.ExoPlayer
import androidx.media3.exoplayer.source.DefaultMediaSourceFactory
import org.json.JSONArray
import org.json.JSONObject
import java.util.Locale

/**
 * ExoPlayer wrapper that implements the native half of the bridge contract.
 *
 * Main thread only. Every event for the page is handed to [emit] as a JSONObject; the activity
 * forwards it to `window.EmberPlatform._onNative`.
 *
 * Media events are only emitted while [hasMedia] is true (between [load] and [stop] / an error /
 * [release]), so teardown never produces spurious `pause` / `ended` events.
 */
@OptIn(UnstableApi::class)
class NativePlayer(
    context: Context,
    private val emit: (JSONObject) -> Unit,
    private val onPlayingChanged: (Boolean) -> Unit,
) {
    val exoPlayer: ExoPlayer
    private val handler = Handler(Looper.getMainLooper())

    private var hasMedia = false
    private var metadataSent = false
    private var unsupportedReported = false
    private var released = false
    private var tickerRunning = false

    /** Snapshot of the audio list last sent in a `tracks` event: index -> (group, track). */
    private var audioTracks: List<Pair<TrackGroup, Int>> = emptyList()

    private val ticker = object : Runnable {
        override fun run() {
            if (!tickerRunning) return
            if (!hasMedia || released) {
                tickerRunning = false
                return
            }
            emitState()
            handler.postDelayed(this, TICK_MS)
        }
    }

    init {
        val userAgent = "EmberTV/${BuildConfig.VERSION_NAME} (Linux; Android ${Build.VERSION.RELEASE}) " +
            "AndroidXMedia3"
        val httpFactory = DefaultHttpDataSource.Factory()
            .setUserAgent(userAgent)
            .setAllowCrossProtocolRedirects(true)
            .setConnectTimeoutMs(HTTP_CONNECT_TIMEOUT_MS)
            .setReadTimeoutMs(HTTP_READ_TIMEOUT_MS)
        val mediaSourceFactory = DefaultMediaSourceFactory(context).setDataSourceFactory(httpFactory)
        // Default renderers + FFmpeg audio extension: hardware decoders and HDMI passthrough are
        // still preferred (EXTENSION_RENDERER_MODE_ON), and FFmpeg decodes AC3/EAC3/DTS/TrueHD in
        // software when the device/sink cannot.
        val renderersFactory = DefaultRenderersFactory(context)
            .setExtensionRendererMode(DefaultRenderersFactory.EXTENSION_RENDERER_MODE_ON)
            .setEnableDecoderFallback(true)

        exoPlayer = ExoPlayer.Builder(context, renderersFactory)
            .setMediaSourceFactory(mediaSourceFactory)
            .build()
        exoPlayer.setAudioAttributes(AudioCodecs.PLAYER_AUDIO_ATTRIBUTES, /* handleAudioFocus = */ true)
        // Subtitles are external WebVTT rendered by the page; never let ExoPlayer auto-select
        // (default/forced) embedded text tracks into the PlayerView underneath the WebView.
        exoPlayer.trackSelectionParameters = exoPlayer.trackSelectionParameters.buildUpon()
            .setTrackTypeDisabled(C.TRACK_TYPE_TEXT, true)
            .build()
        exoPlayer.addListener(PlayerListener())
    }

    // ---------------------------------------------------------------------------------------
    // Commands (from EmberBridge, already on the main thread)
    // ---------------------------------------------------------------------------------------

    fun load(url: String, startSecs: Double) {
        if (released) return
        silentStop()

        val builder = MediaItem.Builder().setUri(url)
        if (isHls(url)) builder.setMimeType(MimeTypes.APPLICATION_M3U8)
        val item = builder.build()

        // Audio overrides refer to the previous media's track groups; drop them.
        exoPlayer.trackSelectionParameters = exoPlayer.trackSelectionParameters.buildUpon()
            .clearOverridesOfType(C.TRACK_TYPE_AUDIO)
            .build()

        hasMedia = true
        metadataSent = false
        unsupportedReported = false
        audioTracks = emptyList()

        if (startSecs > 0.0) {
            exoPlayer.setMediaItem(item, (startSecs * 1000.0).toLong())
        } else {
            // Default position: 0 for VOD, the live edge for live streams.
            exoPlayer.setMediaItem(item)
        }
        exoPlayer.playWhenReady = true
        exoPlayer.prepare()
        emitState()
        startTicker()
    }

    fun play() {
        if (released || !hasMedia) return
        if (exoPlayer.playbackState == Player.STATE_ENDED) {
            exoPlayer.seekToDefaultPosition()
        }
        exoPlayer.playWhenReady = true
        emitState()
    }

    fun pause() {
        if (released || !hasMedia) return
        exoPlayer.playWhenReady = false
        emitState()
    }

    fun seekTo(secs: Double) {
        if (released || !hasMedia) return
        var ms = (secs.coerceAtLeast(0.0) * 1000.0).toLong()
        val dur = exoPlayer.duration
        if (dur != C.TIME_UNSET && dur > 0 && ms > dur) ms = dur
        exoPlayer.seekTo(ms)
        emitState()
    }

    /** Stop and clear media. Idempotent. */
    fun stop() {
        if (released) return
        silentStop()
    }

    fun selectAudioTrack(index: Int) {
        if (released || !hasMedia) return
        val entry = audioTracks.getOrNull(index) ?: return
        exoPlayer.trackSelectionParameters = exoPlayer.trackSelectionParameters.buildUpon()
            .setTrackTypeDisabled(C.TRACK_TYPE_AUDIO, false)
            .setOverrideForType(TrackSelectionOverride(entry.first, entry.second))
            .build()
    }

    /** Stop the 250 ms state pump (activity stopping). */
    fun stopTicker() {
        tickerRunning = false
        handler.removeCallbacks(ticker)
    }

    fun release() {
        if (released) return
        silentStop()
        released = true
        handler.removeCallbacksAndMessages(null)
        exoPlayer.release()
    }

    // ---------------------------------------------------------------------------------------
    // Internals
    // ---------------------------------------------------------------------------------------

    /** Stop and clear media without emitting any media events. */
    private fun silentStop() {
        hasMedia = false
        metadataSent = false
        audioTracks = emptyList()
        stopTicker()
        exoPlayer.stop()
        exoPlayer.clearMediaItems()
        onPlayingChanged(false)
    }

    private fun startTicker() {
        if (tickerRunning || released) return
        tickerRunning = true
        handler.postDelayed(ticker, TICK_MS)
    }

    private fun durationSecs(): Double {
        val dur = exoPlayer.duration
        if (dur == C.TIME_UNSET || dur < 0) return -1.0
        if (exoPlayer.isCurrentMediaItemLive) return -1.0
        return dur / 1000.0
    }

    private fun emitState() {
        if (!hasMedia || released) return
        val paused = !exoPlayer.playWhenReady || exoPlayer.playbackState == Player.STATE_ENDED
        val evt = JSONObject()
            .put("type", "state")
            .put("currentTime", finite(exoPlayer.currentPosition.coerceAtLeast(0L) / 1000.0))
            .put("duration", finite(durationSecs(), -1.0))
            .put("paused", paused)
            .put("bufferedEnd", finite(exoPlayer.bufferedPosition.coerceAtLeast(0L) / 1000.0))
        emit(evt)
    }

    private fun emitSimple(type: String) {
        if (!hasMedia || released) return
        emit(JSONObject().put("type", type))
    }

    private fun emitTracks(tracks: Tracks) {
        if (!hasMedia || released) return
        val snapshot = ArrayList<Pair<TrackGroup, Int>>()
        val list = JSONArray()
        for (group in tracks.groups) {
            if (group.type != C.TRACK_TYPE_AUDIO) continue
            for (i in 0 until group.length) {
                if (!group.isTrackSupported(i)) continue
                val format = group.getTrackFormat(i)
                val language = format.language?.takeIf { it.isNotBlank() && it != C.LANGUAGE_UNDETERMINED }
                val position = snapshot.size + 1
                val label = format.label?.takeIf { it.isNotBlank() }
                    ?: language?.let { languageDisplayName(it) }
                    ?: "Track $position"
                list.put(
                    JSONObject()
                        .put("label", label)
                        .put("language", language ?: "")
                        .put("enabled", group.isTrackSelected(i)),
                )
                snapshot.add(group.mediaTrackGroup to i)
            }
        }
        audioTracks = snapshot
        emit(JSONObject().put("type", "tracks").put("audio", list))
    }

    /** For logcat: every track of [type] with its mime, channels and support level. */
    private fun describeTracks(tracks: Tracks, type: Int): String {
        val parts = ArrayList<String>()
        for (group in tracks.groups) {
            if (group.type != type) continue
            for (i in 0 until group.length) {
                val f = group.getTrackFormat(i)
                val support = when (group.getTrackSupport(i)) {
                    C.FORMAT_HANDLED -> "handled"
                    C.FORMAT_EXCEEDS_CAPABILITIES -> "exceeds_capabilities"
                    C.FORMAT_UNSUPPORTED_DRM -> "unsupported_drm"
                    C.FORMAT_UNSUPPORTED_SUBTYPE -> "unsupported_subtype"
                    C.FORMAT_UNSUPPORTED_TYPE -> "unsupported_type"
                    else -> "?"
                }
                parts.add("${f.sampleMimeType} codecs=${f.codecs} ch=${f.channelCount} $support")
            }
        }
        return parts.joinToString("; ")
    }

    private fun languageDisplayName(tag: String): String? {
        val name = Locale.forLanguageTag(tag).getDisplayName(Locale.getDefault())
        return name.takeIf { it.isNotBlank() && !it.equals(tag, ignoreCase = true) } ?: tag
    }

    private inner class PlayerListener : Player.Listener {
        override fun onPlaybackStateChanged(playbackState: Int) {
            if (!hasMedia || released) return
            when (playbackState) {
                // Buffering while paused (seek) must not show the spinner: only `playing` hides it.
                Player.STATE_BUFFERING -> if (exoPlayer.playWhenReady) emitSimple("waiting")
                Player.STATE_READY -> if (!metadataSent) {
                    metadataSent = true
                    emit(
                        JSONObject()
                            .put("type", "loadedmetadata")
                            .put("duration", finite(durationSecs(), -1.0)),
                    )
                }
                Player.STATE_ENDED -> emitSimple("ended")
                else -> Unit
            }
            emitState()
        }

        override fun onIsPlayingChanged(isPlaying: Boolean) {
            onPlayingChanged(isPlaying && hasMedia)
            if (!hasMedia || released) return
            if (isPlaying) {
                emitSimple("playing")
            } else {
                // Only a real pause: not buffering, ended, idle or a focus-loss suppression.
                val state = exoPlayer.playbackState
                if (!exoPlayer.playWhenReady && state != Player.STATE_IDLE && state != Player.STATE_ENDED &&
                    state != Player.STATE_BUFFERING
                ) {
                    emitSimple("pause")
                }
            }
            emitState()
        }

        override fun onPlayWhenReadyChanged(playWhenReady: Boolean, reason: Int) {
            // Paused while buffering: isPlaying was already false, so onIsPlayingChanged will not
            // fire; push the new paused flag through a state event.
            if (playWhenReady && exoPlayer.playbackState == Player.STATE_BUFFERING) emitSimple("waiting")
            emitState()
        }

        override fun onTracksChanged(tracks: Tracks) {
            if (!hasMedia || released) return
            // ExoPlayer silently plays without a track it cannot decode (e.g. DTS-only audio).
            // Report it as an error so the page falls back to fallback_url (Jellyfin HLS).
            if (!unsupportedReported && tracks.groups.isNotEmpty()) {
                val bad = listOf(C.TRACK_TYPE_VIDEO to "video", C.TRACK_TYPE_AUDIO to "audio").firstOrNull { (type, _) ->
                    tracks.containsType(type) && !tracks.isTypeSupported(type)
                }
                if (bad != null) {
                    unsupportedReported = true
                    val message = "Unsupported ${bad.second} format"
                    Log.w(TAG, "error: $message [${describeTracks(tracks, bad.first)}]")
                    emit(JSONObject().put("type", "error").put("message", message))
                    silentStop()
                    return
                }
            }
            emitTracks(tracks)
        }

        override fun onPlayerError(error: PlaybackException) {
            if (!hasMedia || released) return
            val detail = error.message?.takeIf { it.isNotBlank() }
            val message = if (detail != null) "${error.errorCodeName}: $detail" else error.errorCodeName
            Log.w(TAG, "error: $message", error)
            emit(JSONObject().put("type", "error").put("message", message))
            silentStop()
        }
    }

    companion object {
        private const val TAG = "EmberTV"
        private const val TICK_MS = 250L
        private const val HTTP_CONNECT_TIMEOUT_MS = 15_000
        private const val HTTP_READ_TIMEOUT_MS = 30_000

        /** `.m3u8` anywhere in the path, or a path ending in `/hls` (ember's Jellyfin HLS proxy). */
        fun isHls(url: String): Boolean {
            val path = Uri.parse(url).path?.lowercase(Locale.ROOT) ?: return false
            return path.contains(".m3u8") || path.trimEnd('/').endsWith("/hls")
        }

        /** JSONObject.put(String, Double) throws on NaN/Infinity; never let one through. */
        private fun finite(value: Double, fallback: Double = 0.0): Double =
            if (value.isNaN() || value.isInfinite()) fallback else value
    }
}
