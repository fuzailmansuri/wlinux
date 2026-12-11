package org.wlinux.app.runtime

import android.content.Context
import android.content.res.AssetManager
import android.os.Build
import android.util.Log
import java.io.File
import java.io.IOException

/**
 * The Linux root filesystem: `<filesDir>/rootfs`, shipped in the APK as
 * `assets/rootfs` (docs/ARCHITECTURE.md, "Root filesystem").
 */
object Rootfs {
    /** The directory guests see as "/". */
    fun root(context: Context): File = File(context.filesDir, "rootfs")

    /** "/home/user": the user's files (read-write for apps granted it). */
    fun home(context: Context): File = File(root(context), "home/user")

    /** An app icon: [name] is the manifest's `icon` field, in /usr/share/icons. */
    fun icon(context: Context, name: String): File = File(root(context), "usr/share/icons/$name")

    /**
     * Extract assets/rootfs when the installed APK changed (version code or
     * install time), overwriting /bin, /etc and /usr but never existing files
     * in /home or /tmp. Runs before [org.wlinux.app.Native.init], which empties
     * /tmp without following links (File.deleteRecursively follows them: a guest's
     * /tmp/x -> ../home/user would wipe the user's files).
     */
    internal fun prepare(context: Context) {
        val root = root(context)
        val info = context.packageManager.getPackageInfo(context.packageName, 0)
        val version = if (Build.VERSION.SDK_INT >= 28) info.longVersionCode
        else @Suppress("DEPRECATION") info.versionCode.toLong()
        val stamp = "$version:${info.lastUpdateTime}"
        // Outside the rootfs, so guests never see it.
        val stampFile = File(context.filesDir, "rootfs.stamp")
        if (!stampFile.exists() || stampFile.readText() != stamp) {
            Log.i(WlinuxService.TAG, "extracting rootfs for $stamp")
            extract(context.assets, "rootfs", root, "", root.canonicalFile)
            stampFile.writeText(stamp) // last: an interrupted extraction is redone
        }
        for (dir in listOf(File(root, "tmp"), home(context))) {
            if (!dir.isDirectory && !dir.mkdirs()) throw IOException("cannot create $dir")
        }
    }

    /** Copy asset [path] to [dest]; [rel] is its rootfs path ("" for the root). */
    private fun extract(assets: AssetManager, path: String, dest: File, rel: String, canonicalRoot: File) {
        val children = assets.list(path).orEmpty()
        if (children.isNotEmpty()) { // asset directories are never empty
            for (child in children) {
                val childRel = if (rel.isEmpty()) child else "$rel/$child"
                extract(assets, "$path/$child", File(dest, child), childRel, canonicalRoot)
            }
            return
        }
        val userData = rel.startsWith("home/") || rel.startsWith("tmp/")
        // Guests can plant links in /home and /tmp (home/user/x -> ../../bin): never write through one.
        if (userData && (dest.exists() || dest.canonicalFile != File(canonicalRoot, rel))) return
        dest.parentFile?.let { if (!it.isDirectory && !it.mkdirs()) throw IOException("cannot create $it") }
        // Write beside, then rename: a crash never leaves a truncated module.
        val part = File(dest.path + ".part")
        part.delete() // a leftover, or a planted link: never write through it
        assets.open(path).use { input -> part.outputStream().use { input.copyTo(it) } }
        if (!part.renameTo(dest)) throw IOException("cannot replace $dest")
    }
}
