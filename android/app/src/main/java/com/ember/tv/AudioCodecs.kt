package com.ember.tv

import android.content.Context
import android.util.Log
import androidx.annotation.OptIn
import androidx.media3.common.AudioAttributes
import androidx.media3.common.C
import androidx.media3.common.MimeTypes
import androidx.media3.common.util.UnstableApi
import androidx.media3.decoder.ffmpeg.FfmpegLibrary
import androidx.media3.exoplayer.audio.AudioCapabilities
import androidx.media3.exoplayer.mediacodec.MediaCodecUtil
import org.json.JSONArray

/**
 * Audio codecs this device can play through ExoPlayer: a MediaCodec decoder exists, or the
 * current audio route (HDMI) accepts the bitstream for passthrough.
 *
 * The page sends the list to ember-web (`/api/play?audio=`) so Jellyfin transcodes only the
 * audio it cannot play (e.g. E-AC3 on a Chromecast HD without a Dolby-capable sink).
 *
 * Computed once, lazily, on whichever thread asks first; never touches the player.
 */
@OptIn(UnstableApi::class)
class AudioCodecs(context: Context) {

    private val appContext = context.applicationContext

    /** JSON array of tokens, e.g. `["aac","ac3","mp3"]`. */
    val json: String by lazy { compute() }

    private class Codec(val token: String, val mime: String, val encoding: Int?)

    private fun compute(): String {
        val out = JSONArray()
        val reasons = ArrayList<String>()
        val caps = try {
            AudioCapabilities.getCapabilities(appContext, PLAYER_AUDIO_ATTRIBUTES, null)
        } catch (e: RuntimeException) {
            Log.w(TAG, "audioCodecs: AudioCapabilities failed: $e")
            null
        }
        val ffmpegAvailable = try {
            FfmpegLibrary.isAvailable()
        } catch (e: Throwable) {
            Log.w(TAG, "audioCodecs: FfmpegLibrary unavailable: $e")
            false
        }
        for (codec in CODECS) {
            val decoder = decoderName(codec.mime)
            val passthrough = codec.encoding != null && caps?.supportsEncoding(codec.encoding) == true
            val ffmpeg = ffmpegAvailable && try {
                FfmpegLibrary.supportsFormat(codec.mime)
            } catch (_: Throwable) {
                false
            }
            if (decoder != null || passthrough || ffmpeg) {
                out.put(codec.token)
                val why = ArrayList<String>()
                if (decoder != null) why.add("decoder=$decoder")
                if (passthrough) why.add("passthrough")
                if (ffmpeg) why.add("ffmpeg")
                reasons.add("${codec.token}(${why.joinToString(",")})")
            } else {
                reasons.add("${codec.token}(none)")
            }
        }
        Log.i(TAG, "audioCodecs: $out — ${reasons.joinToString(" ")}; caps=$caps")
        return out.toString()
    }

    private fun decoderName(mime: String): String? =
        try {
            MediaCodecUtil.getDecoderInfos(mime, false, false).firstOrNull()?.name
        } catch (e: MediaCodecUtil.DecoderQueryException) {
            null
        } catch (e: RuntimeException) {
            null
        }

    companion object {
        private const val TAG = "EmberTV"

        /** Must match NativePlayer's audio attributes so the passthrough answer is the same. */
        val PLAYER_AUDIO_ATTRIBUTES: AudioAttributes = AudioAttributes.Builder()
            .setUsage(C.USAGE_MEDIA)
            .setContentType(C.AUDIO_CONTENT_TYPE_MOVIE)
            .build()

        private val CODECS = listOf(
            Codec("aac", MimeTypes.AUDIO_AAC, null),
            Codec("ac3", MimeTypes.AUDIO_AC3, C.ENCODING_AC3),
            Codec("eac3", MimeTypes.AUDIO_E_AC3, C.ENCODING_E_AC3),
            Codec("dts", MimeTypes.AUDIO_DTS, C.ENCODING_DTS),
            Codec("truehd", MimeTypes.AUDIO_TRUEHD, C.ENCODING_DOLBY_TRUEHD),
            Codec("mp3", MimeTypes.AUDIO_MPEG, null),
            Codec("opus", MimeTypes.AUDIO_OPUS, null),
            Codec("flac", MimeTypes.AUDIO_FLAC, null),
        )
    }
}
