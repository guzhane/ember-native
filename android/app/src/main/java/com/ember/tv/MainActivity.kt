package com.ember.tv

import android.annotation.SuppressLint
import android.app.Activity
import android.graphics.Color
import android.os.Build
import android.os.Bundle
import android.os.SystemClock
import android.util.Log
import android.view.KeyEvent
import android.view.View
import android.view.ViewGroup
import android.view.WindowInsets
import android.view.WindowInsetsController
import android.webkit.ConsoleMessage
import android.webkit.RenderProcessGoneDetail
import android.webkit.WebChromeClient
import android.webkit.WebResourceRequest
import android.webkit.WebView
import android.webkit.WebViewClient
import android.widget.FrameLayout
import android.window.OnBackInvokedCallback
import android.window.OnBackInvokedDispatcher
import androidx.annotation.OptIn
import androidx.media3.common.util.UnstableApi
import androidx.media3.ui.AspectRatioFrameLayout
import androidx.media3.ui.PlayerView
import org.json.JSONObject

/**
 * Host activity: a Media3 PlayerView underneath a transparent WebView that runs the bundled
 * webOS frontend. The page talks to [EmberBridge] (`window.EmberAndroid`); native pushes events
 * back through `window.EmberPlatform._onNative`.
 */
class MainActivity : Activity(), EmberBridge.Host {

    private var webView: WebView? = null
    private var playerView: PlayerView? = null
    private var bridge: EmberBridge? = null
    private var sounds: UiSounds? = null

    override var player: NativePlayer? = null
        private set

    private var destroyed = false
    private var lastBackSentAt = 0L
    private var backCallback: Any? = null

    @OptIn(UnstableApi::class)
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)

        val root = FrameLayout(this).apply { setBackgroundColor(Color.BLACK) }
        val matchParent = FrameLayout.LayoutParams(
            ViewGroup.LayoutParams.MATCH_PARENT,
            ViewGroup.LayoutParams.MATCH_PARENT,
        )

        val nativePlayer = NativePlayer(
            this,
            emit = ::sendToPage,
            onPlayingChanged = { playing -> playerView?.keepScreenOn = playing },
        )
        player = nativePlayer

        sounds = try {
            UiSounds(this)
        } catch (e: RuntimeException) {
            Log.w(TAG, "UI sounds unavailable: $e")
            null
        }

        val pv = PlayerView(this).apply {
            useController = false
            resizeMode = AspectRatioFrameLayout.RESIZE_MODE_FIT
            setShutterBackgroundColor(Color.BLACK)
            isFocusable = false
            isFocusableInTouchMode = false
            descendantFocusability = ViewGroup.FOCUS_BLOCK_DESCENDANTS
            this.player = nativePlayer.exoPlayer
        }
        playerView = pv
        root.addView(pv, matchParent)

        val wv = createWebView()
        webView = wv
        root.addView(wv, FrameLayout.LayoutParams(matchParent))

        setContentView(root)
        enterImmersive()
        registerBackCallback()

        wv.loadUrl(START_URL)
        wv.requestFocus()
    }

    @SuppressLint("SetJavaScriptEnabled") // The whole UI is a trusted, bundled JS app.
    private fun createWebView(): WebView {
        WebView.setWebContentsDebuggingEnabled(BuildConfig.DEBUG)
        val wv = WebView(this)
        wv.setBackgroundColor(Color.TRANSPARENT)
        wv.overScrollMode = View.OVER_SCROLL_NEVER
        wv.isVerticalScrollBarEnabled = false
        wv.isHorizontalScrollBarEnabled = false
        wv.isFocusable = true
        wv.isFocusableInTouchMode = true

        with(wv.settings) {
            javaScriptEnabled = true
            domStorageEnabled = true
            allowFileAccess = true
            // file:// origin must reach the LAN API and VTT files (ember-web sends ACAO: *).
            @Suppress("DEPRECATION")
            allowUniversalAccessFromFileURLs = true
            mediaPlaybackRequiresUserGesture = false
        }

        wv.webChromeClient = object : WebChromeClient() {
            override fun onConsoleMessage(consoleMessage: ConsoleMessage): Boolean {
                val line = "${consoleMessage.message()} (${consoleMessage.sourceId()}:${consoleMessage.lineNumber()})"
                when (consoleMessage.messageLevel()) {
                    ConsoleMessage.MessageLevel.ERROR -> Log.e(WEB_TAG, line)
                    ConsoleMessage.MessageLevel.WARNING -> Log.w(WEB_TAG, line)
                    ConsoleMessage.MessageLevel.DEBUG, ConsoleMessage.MessageLevel.TIP -> Log.d(WEB_TAG, line)
                    else -> Log.i(WEB_TAG, line)
                }
                return true
            }
        }

        wv.webViewClient = object : WebViewClient() {
            override fun shouldOverrideUrlLoading(view: WebView, request: WebResourceRequest): Boolean =
                !isAllowedNavigation(request.url.toString())

            @Deprecated("Pre-API 24 path; minSdk is 23")
            override fun shouldOverrideUrlLoading(view: WebView, url: String): Boolean =
                !isAllowedNavigation(url)

            // Only ever invoked on API 26+.
            override fun onRenderProcessGone(view: WebView, detail: RenderProcessGoneDetail): Boolean {
                val crashed = Build.VERSION.SDK_INT >= Build.VERSION_CODES.O && detail.didCrash()
                handleRendererGone(view, crashed)
                return true
            }
        }

        val b = EmberBridge(this, audioCodecs(this), sounds)
        bridge = b
        // Must be registered before loadUrl so it exists when platform-android.js runs.
        wv.addJavascriptInterface(b, BRIDGE_NAME)
        return wv
    }

    private fun isAllowedNavigation(url: String): Boolean = url.startsWith(ASSET_PREFIX)

    private fun handleRendererGone(view: WebView, crashed: Boolean) {
        Log.e(TAG, "WebView renderer gone (crashed=$crashed)")
        // The WebView is unusable now: detach it before anything else can call into it.
        bridge?.detach()
        if (webView === view) webView = null
        (view.parent as? ViewGroup)?.removeView(view)
        view.destroy()
        player?.stop()

        val now = SystemClock.elapsedRealtime()
        val crashLoop = now - lastRendererGoneAt < RENDERER_CRASH_LOOP_MS
        lastRendererGoneAt = now
        if (crashLoop || isFinishing) finish() else recreate()
    }

    // ---------------------------------------------------------------------------------------
    // native -> JS
    // ---------------------------------------------------------------------------------------

    private fun sendToPage(evt: JSONObject) {
        val wv = webView ?: return
        if (destroyed) return
        wv.evaluateJavascript("window.EmberPlatform&&window.EmberPlatform._onNative($evt)", null)
    }

    // ---------------------------------------------------------------------------------------
    // Keys
    // ---------------------------------------------------------------------------------------

    override fun dispatchKeyEvent(event: KeyEvent): Boolean {
        val code = mapKey(event.keyCode) ?: return super.dispatchKeyEvent(event)
        when (event.action) {
            KeyEvent.ACTION_DOWN -> {
                if (code == WEBOS_BACK) lastBackSentAt = SystemClock.uptimeMillis()
                sendKey(code)
            }
            KeyEvent.ACTION_UP -> {
                if (code == WEBOS_BACK) lastBackSentAt = SystemClock.uptimeMillis()
            }
        }
        return true
    }

    private fun sendKey(code: Int) {
        sendToPage(JSONObject().put("type", "key").put("keyCode", code))
    }

    /**
     * Predictive back (targetSdk 36 on Android 16+) delivers BACK here instead of as a key event.
     * Deduped against the key path in case a device delivers both for one press.
     */
    private fun onBackFromSystem() {
        // Only the key path writes lastBackSentAt, so rapid presses on this path are never dropped.
        if (SystemClock.uptimeMillis() - lastBackSentAt < BACK_DEDUP_MS) return
        sendKey(WEBOS_BACK)
    }

    private fun registerBackCallback() {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU) return
        val cb = OnBackInvokedCallback { onBackFromSystem() }
        onBackInvokedDispatcher.registerOnBackInvokedCallback(OnBackInvokedDispatcher.PRIORITY_DEFAULT, cb)
        backCallback = cb
    }

    private fun unregisterBackCallback() {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU) return
        val cb = backCallback as? OnBackInvokedCallback ?: return
        onBackInvokedDispatcher.unregisterOnBackInvokedCallback(cb)
        backCallback = null
    }

    /** BACK must never finish the activity; exit is only via EmberAndroid.exit(). */
    @Deprecated("Legacy back path; BACK is handled in dispatchKeyEvent / OnBackInvokedCallback")
    @SuppressLint("MissingSuperCall", "GestureBackNavigation")
    override fun onBackPressed() {
        onBackFromSystem()
    }

    // ---------------------------------------------------------------------------------------
    // Bridge host
    // ---------------------------------------------------------------------------------------

    override fun exitApp() {
        if (!isFinishing) finish()
    }

    // ---------------------------------------------------------------------------------------
    // Lifecycle
    // ---------------------------------------------------------------------------------------

    override fun onStart() {
        super.onStart()
        webView?.onResume()
    }

    override fun onResume() {
        super.onResume()
        webView?.onResume()
        enterImmersive()
    }

    override fun onWindowFocusChanged(hasFocus: Boolean) {
        super.onWindowFocusChanged(hasFocus)
        if (hasFocus) enterImmersive()
    }

    override fun onStop() {
        // JS first: it reports progress from its cached currentTime and calls EmberAndroid.stop().
        sendToPage(JSONObject().put("type", "hoststop"))
        player?.stop()
        player?.stopTicker()
        playerView?.keepScreenOn = false
        webView?.onPause()
        super.onStop()
    }

    override fun onDestroy() {
        destroyed = true
        unregisterBackCallback()
        bridge?.detach()
        playerView?.player = null
        player?.release()
        player = null
        webView?.let { wv ->
            wv.removeJavascriptInterface(BRIDGE_NAME)
            (wv.parent as? ViewGroup)?.removeView(wv)
            wv.destroy()
        }
        webView = null
        bridge = null
        sounds?.release()
        sounds = null
        super.onDestroy()
    }

    private fun enterImmersive() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            window.insetsController?.let { c ->
                c.hide(WindowInsets.Type.systemBars())
                c.systemBarsBehavior = WindowInsetsController.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE
            }
        } else {
            @Suppress("DEPRECATION")
            window.decorView.systemUiVisibility = (
                View.SYSTEM_UI_FLAG_IMMERSIVE_STICKY or
                    View.SYSTEM_UI_FLAG_FULLSCREEN or
                    View.SYSTEM_UI_FLAG_HIDE_NAVIGATION or
                    View.SYSTEM_UI_FLAG_LAYOUT_STABLE or
                    View.SYSTEM_UI_FLAG_LAYOUT_FULLSCREEN or
                    View.SYSTEM_UI_FLAG_LAYOUT_HIDE_NAVIGATION
                )
        }
    }

    companion object {
        private const val TAG = "EmberTV"
        private const val WEB_TAG = "EmberWeb"
        private const val BRIDGE_NAME = "EmberAndroid"
        private const val ASSET_PREFIX = "file:///android_asset/"
        private const val START_URL = "file:///android_asset/web/index.html"
        private const val WEBOS_BACK = 461
        private const val BACK_DEDUP_MS = 400L
        private const val RENDERER_CRASH_LOOP_MS = 10_000L

        /** Survives recreate() so a renderer crash loop finishes instead of spinning. */
        private var lastRendererGoneAt = 0L

        /** Process-wide: the device's codecs do not change with the activity. */
        @Volatile
        private var codecs: AudioCodecs? = null

        private fun audioCodecs(activity: Activity): AudioCodecs =
            codecs ?: synchronized(this) {
                codecs ?: AudioCodecs(activity.applicationContext).also { codecs = it }
            }

        /** Android KeyEvent -> webOS keyCode understood by app.js mapKeyAction(). */
        fun mapKey(keyCode: Int): Int? = when (keyCode) {
            KeyEvent.KEYCODE_BACK -> WEBOS_BACK
            KeyEvent.KEYCODE_MEDIA_PLAY_PAUSE, KeyEvent.KEYCODE_MEDIA_PLAY -> 415
            KeyEvent.KEYCODE_MEDIA_PAUSE -> 19
            KeyEvent.KEYCODE_MEDIA_STOP -> 413
            KeyEvent.KEYCODE_MEDIA_REWIND -> 412
            KeyEvent.KEYCODE_MEDIA_FAST_FORWARD -> 417
            KeyEvent.KEYCODE_CHANNEL_UP, KeyEvent.KEYCODE_PAGE_UP -> 33
            KeyEvent.KEYCODE_CHANNEL_DOWN, KeyEvent.KEYCODE_PAGE_DOWN -> 34
            KeyEvent.KEYCODE_INFO, KeyEvent.KEYCODE_MENU, KeyEvent.KEYCODE_GUIDE -> 457
            KeyEvent.KEYCODE_PROG_RED -> 403
            else -> null
        }
    }
}
