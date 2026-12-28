package com.ember.tv

import android.content.Context
import android.media.AudioAttributes
import android.media.SoundPool
import android.util.Log
import java.util.concurrent.ConcurrentHashMap

/**
 * Felt UI tap sounds (cursor / click / back / out / notify) from the bundled web assets.
 *
 * [play] may be called from any thread (the WebView binder thread); it never blocks and is a
 * no-op until the sample has finished loading or after [release].
 */
class UiSounds(context: Context) {

    @Volatile
    private var pool: SoundPool? = null

    /** name -> SoundPool sample id, only once loaded successfully. */
    private val ready = ConcurrentHashMap<String, Int>()
    /** Sounds requested before SoundPool finished decoding them (e.g. "intro" on cold boot). */
    private val queued = ConcurrentHashMap.newKeySet<String>()

    init {
        val attrs = AudioAttributes.Builder()
            .setUsage(AudioAttributes.USAGE_ASSISTANCE_SONIFICATION)
            .setContentType(AudioAttributes.CONTENT_TYPE_SONIFICATION)
            .build()
        val sp = SoundPool.Builder().setMaxStreams(MAX_STREAMS).setAudioAttributes(attrs).build()
        val pending = ConcurrentHashMap<Int, String>()
        sp.setOnLoadCompleteListener { _, sampleId, status ->
            val name = pending.remove(sampleId) ?: return@setOnLoadCompleteListener
            if (status == 0) {
                ready[name] = sampleId
                if (queued.remove(name)) {
                    play(name)
                }
            } else {
                Log.w(TAG, "sound $name: load failed ($status)")
            }
        }
        for (name in NAMES) {
            try {
                context.assets.openFd("$ASSET_DIR/$name.wav").use { afd ->
                    val id = sp.load(afd, 1)
                    if (id != 0) pending[id] = name
                }
            } catch (e: Exception) {
                // Compressed or missing asset: UI sounds are optional.
                Log.w(TAG, "sound $name: $e")
            }
        }
        pool = sp
    }

    fun play(name: String?) {
        val key = name ?: return
        val sp = pool ?: return
        val id = ready[key]
        if (id == null) {
            if (key == "intro") queued.add(key)
            return
        }
        try {
            sp.play(id, VOLUME, VOLUME, 1, 0, 1f)
        } catch (e: RuntimeException) {
            // Released concurrently; ignore.
        }
    }

    fun release() {
        val sp = pool ?: return
        pool = null
        ready.clear()
        queued.clear()
        sp.release()
    }

    companion object {
        private const val TAG = "EmberTV"
        private const val ASSET_DIR = "web/assets/sounds"
        private const val MAX_STREAMS = 4
        // SoundPool caps volume at 1.0 (the Pi mixes these quiet WAVs at gain 3.5).
        private const val VOLUME = 1f
        val NAMES = listOf("cursor", "click", "back", "out", "notify", "intro")
    }
}
