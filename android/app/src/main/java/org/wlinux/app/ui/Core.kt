package org.wlinux.app.ui

import android.content.Context
import android.net.Uri
import android.provider.OpenableColumns
import android.util.Log
import android.widget.Toast
import org.json.JSONArray
import org.json.JSONException
import org.json.JSONObject
import org.wlinux.app.Native
import org.wlinux.app.runtime.Rootfs
import java.io.File

const val LOG_TAG = "wlinux-ui"

data class FsGrant(val path: String, val rw: Boolean)

data class Grants(val fs: List<FsGrant>, val gfx: Boolean, val proc: Boolean, val system: Boolean, val net: Boolean) {
    fun toJson(): JSONObject = JSONObject()
        .put("fs", JSONArray(fs.map { JSONObject().put("path", it.path).put("mode", if (it.rw) "rw" else "ro") }))
        .put("gfx", gfx)
        .put("proc", proc)
        .put("system", system)
        .put("net", net)

    fun summary(): String = buildList {
        fs.forEach { add("${it.path} (${if (it.rw) "read-write" else "read-only"})") }
        if (gfx) add("windows")
        if (proc) add("start programs")
        if (system) add("system")
        if (net) add("network")
    }.joinToString(", ").ifEmpty { "no permissions" }
}

/** An app manifest as listApps / inspectPackage return it; [json] is kept to send it back. */
data class AppInfo(
    val name: String,
    val title: String,
    val version: String,
    val kind: String,
    val icon: String?,
    val launcher: Boolean,
    val grants: Grants,
    val json: JSONObject,
)

data class WindowInfo(val id: Int, val owner: Int, val title: String, val focused: Boolean)

/** optString turns JSON null into "null": treat null and missing alike. */
private fun JSONObject.str(key: String): String? = if (isNull(key)) null else optString(key)

fun parseApp(o: JSONObject): AppInfo {
    val g = o.optJSONObject("grants") ?: JSONObject()
    val fsArray = g.optJSONArray("fs") ?: JSONArray()
    val fs = (0 until fsArray.length()).mapNotNull { i ->
        fsArray.optJSONObject(i)?.let { FsGrant(it.optString("path"), it.optString("mode") == "rw") }
    }
    val name = o.str("name").orEmpty()
    return AppInfo(
        name = name,
        title = o.str("title")?.ifBlank { null } ?: name,
        version = o.str("version").orEmpty(),
        kind = o.str("kind").orEmpty(),
        icon = o.str("icon"),
        launcher = o.optBoolean("launcher"), // only launcher = true apps are listed
        grants = Grants(fs, g.optBoolean("gfx"), g.optBoolean("proc"), g.optBoolean("system"), g.optBoolean("net")),
        json = o,
    )
}

private fun <T> parseList(json: String?, item: (JSONObject) -> T): List<T> = if (json == null) emptyList() else try {
    val a = JSONArray(json)
    (0 until a.length()).mapNotNull { i -> a.optJSONObject(i)?.let(item) }
} catch (e: JSONException) {
    Log.w(LOG_TAG, "bad JSON from the core: $json", e)
    emptyList()
}

/** Blocking: call off the main thread. */
fun loadApps(): List<AppInfo> =
    parseList(Native.listApps(), ::parseApp).filter { it.name.isNotEmpty() }.sortedBy { it.title.lowercase() }

/** Blocking: call off the main thread. */
fun loadWindows(): List<WindowInfo> = parseList(Native.listWindows()) {
    WindowInfo(it.optInt("id"), it.optInt("owner"), it.optString("title"), it.optBoolean("focused"))
}

/** The icon file of an app, if its manifest names one. The name comes from a
 *  (possibly sideloaded) manifest, so it may not leave /usr/share/icons. */
fun Context.appIcon(app: AppInfo): File? =
    app.icon?.takeIf { it.isNotBlank() && '/' !in it && it != ".." }?.let { Rootfs.icon(this, it) }

/** Main thread only. */
fun Context.toast(message: String) = Toast.makeText(this, message, Toast.LENGTH_LONG).show()

/** The display name of a picked document, reduced to a safe single file name. */
fun Context.displayName(uri: Uri): String {
    val raw = contentResolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)?.use {
        if (it.moveToFirst()) it.getString(0) else null
    } ?: uri.lastPathSegment
    return safeName(raw?.substringAfterLast('/')) ?: "imported"
}

/** [name] if it is usable as one file name inside a folder, else null. */
fun safeName(name: String?): String? =
    name?.trim()?.takeIf { it.isNotEmpty() && it != "." && it != ".." && '/' !in it && '\u0000' !in it }

/** Blocking: copy a content (or file) URI to [dest]; more than [maxBytes] is an IOException. */
fun Context.copyIn(uri: Uri, dest: File, maxBytes: Long = Long.MAX_VALUE) {
    val input = contentResolver.openInputStream(uri) ?: throw java.io.IOException("cannot open $uri")
    input.use { i ->
        dest.outputStream().use { o ->
            val buf = ByteArray(64 * 1024)
            var total = 0L
            while (true) {
                val n = i.read(buf)
                if (n < 0) break
                total += n
                if (total > maxBytes) throw java.io.IOException("larger than ${maxBytes / (1024 * 1024)} MiB")
                o.write(buf, 0, n)
            }
        }
    }
}
