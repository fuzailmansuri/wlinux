package org.wlinux.app.ui

import android.annotation.SuppressLint
import android.content.Context
import android.content.MutableContextWrapper
import android.util.Log
import android.view.ViewGroup
import android.webkit.ConsoleMessage
import android.webkit.RenderProcessGoneDetail
import android.webkit.WebChromeClient
import android.webkit.WebResourceRequest
import android.webkit.WebResourceResponse
import android.webkit.WebView
import android.webkit.WebViewClient
import androidx.compose.runtime.Composable
import androidx.compose.runtime.key
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.toArgb
import androidx.compose.ui.viewinterop.AndroidView
import org.wlinux.app.ui.theme.Wl
import java.io.ByteArrayInputStream
import java.io.IOException

/**
 * One of the app's own pages (android/pages), which calls [host] as `Host`. It can load
 * nothing but them. It lives on when the screen that shows it is closed, until [close].
 * Main thread only.
 */
@SuppressLint("SetJavaScriptEnabled", "JavascriptInterface")
class Page(context: Context, name: String, host: Any, private val onGone: () -> Unit) {
    private val context = MutableContextWrapper(context.applicationContext)
    private val assets = context.applicationContext.assets
    private val view = WebView(this.context)

    init {
        view.settings.javaScriptEnabled = true
        view.settings.allowFileAccess = false
        view.settings.allowContentAccess = false
        view.setBackgroundColor(Wl.background.toArgb())
        // Otherwise a page is as high as its text, not as its screen.
        view.layoutParams = ViewGroup.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT)
        view.addJavascriptInterface(host, "Host")
        view.webViewClient = Client()
        view.webChromeClient = object : WebChromeClient() {
            override fun onConsoleMessage(message: ConsoleMessage): Boolean {
                Log.i(LOG_TAG, "$name: ${message.message()}")
                return true
            }
        }
        view.loadUrl("$ORIGIN$name.html${if (Wl.light) "#light" else ""}")
    }

    fun run(script: String, then: () -> Unit = {}) = view.evaluateJavascript(script) { then() }

    fun close() {
        detach()
        view.destroy()
    }

    private fun detach() {
        (view.parent as? ViewGroup)?.removeView(view)
        context.baseContext = context.applicationContext
    }

    @Composable
    fun Show(modifier: Modifier) = key(this) {
        AndroidView({ activity ->
            detach() // from an activity that Android has replaced
            context.baseContext = activity
            view
        }, modifier)
    }

    private inner class Client : WebViewClient() {
        override fun shouldInterceptRequest(view: WebView, request: WebResourceRequest): WebResourceResponse {
            val path = request.url.toString().removePrefix(ORIGIN).substringBefore('#')
            val type = when (path.substringAfterLast('.')) {
                "html" -> "text/html"
                "js" -> "text/javascript"
                else -> "application/octet-stream"
            }
            return try {
                WebResourceResponse(type, "utf-8".takeIf { "text" in type }, assets.open("pages/$path"))
            } catch (_: IOException) {
                WebResourceResponse("text/plain", null, 404, "Not found", null, ByteArrayInputStream(ByteArray(0)))
            }
        }

        override fun shouldOverrideUrlLoading(view: WebView, request: WebResourceRequest) = true

        /** Android may end a page's process to free memory, and would then end the app too. */
        override fun onRenderProcessGone(view: WebView, detail: RenderProcessGoneDetail): Boolean {
            onGone()
            return true
        }
    }

    private companion object {
        /** An address that exists nowhere. */
        const val ORIGIN = "https://wlinux.invalid/"
    }
}
