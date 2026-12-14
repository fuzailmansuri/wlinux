package org.wlinux.app.runtime

import android.content.Context
import java.io.File
import java.io.IOException

/** Linux's home folder for the Files screen. It is on Linux's own disk, so Linux has to be
 *  running, and is started if it is not. All of it blocks and may throw an IOException. */
class LinuxFiles(private val context: Context) {
    /** [modified] is in milliseconds. */
    class Item(val file: File, val folder: Boolean, val size: Long, val modified: Long)

    /** What is in a folder, without hidden files; null if it is not there. Links show as
     *  what they lead to. */
    fun list(folder: File): List<Item>? {
        val items = mutableListOf<Item>()
        var there = false
        call("cd ${quote(folder)} && echo there && stat -L -c '%f %s %Y %n' -- *").use { call ->
            call.finish { line ->
                val parts = line.split(' ', limit = 4)
                if (line == "there") there = true
                if (parts.size == 4 && items.size < MAX_ITEMS) item(folder, parts)?.let(items::add)
            }
        }
        return items.takeIf { there }
    }

    private fun item(folder: File, parts: List<String>): Item? {
        val (mode, size, seconds, name) = parts
        val kind = (mode.toIntOrNull(16) ?: return null) shr 12
        if ((kind != FOLDER && kind != REGULAR) || name in listOf("", ".", "..") || '/' in name) return null
        // The shared folder, which has its own place: deleting it here would empty it there.
        if (folder == HOME && name == "Files") return null
        return Item(File(folder, name), kind == FOLDER, size.toLongOrNull() ?: return null, (seconds.toLongOrNull() ?: return null) * 1000)
    }

    fun newFolder(folder: File) = run("mkdir ${quote(folder)}")

    fun rename(from: File, to: File) = run("[ ! -e ${quote(to)} ] && mv ${quote(from)} ${quote(to)}")

    fun delete(file: File) = run("rm -rf ${quote(file)}")

    /** Copies a file of the app's to a new one in Linux. */
    fun add(from: File, to: File) {
        call("head -c ${from.length()} > ${quote(to)}").use { call ->
            from.inputStream().use { it.copyTo(call.output) }
            if (!call.finish()) throw IOException("$to")
        }
    }

    /** Replaces what is in a file; what was there stays if it does not all arrive. Then it is
     *  on the phone's storage, also if Android ends the app. */
    fun write(file: File, bytes: ByteArray) {
        val command = "f=$(realpath ${quote(file)}) && t=\"\$f.new~\" && { [ ! -e \"\$f\" ] || cp -p \"\$f\" \"\$t\"; }; " +
            "head -c ${bytes.size} > \"\$t\"; [ \"$(stat -c %s \"\$t\")\" = ${bytes.size} ] && mv \"\$t\" \"\$f\" && sync || ! rm -f \"\$t\""
        call(command).use { call ->
            call.output.write(bytes)
            if (!call.finish()) throw IOException("$file")
        }
    }

    /** A copy of the file, or of its first [max] bytes, until the next one is read. */
    fun read(file: File, max: Long): File {
        val folder = File(context.cacheDir, "linux")
        folder.deleteRecursively()
        folder.mkdirs()
        val copy = File(folder, file.name)
        call("stat -L -c %s ${quote(file)} && head -c $max ${quote(file)}").use { call ->
            var left = minOf(call.line().toLongOrNull() ?: throw IOException("$file"), max)
            copy.outputStream().use { out ->
                val buffer = ByteArray(64 shl 10)
                while (left > 0) {
                    val n = call.input.read(buffer, 0, minOf(left, buffer.size.toLong()).toInt())
                    if (n < 0) throw IOException("Linux was closed")
                    out.write(buffer, 0, n)
                    left -= n
                }
            }
            if (!call.finish()) throw IOException("$file")
        }
        return copy
    }

    private fun run(command: String) {
        if (!call(command).use { it.finish() }) throw IOException(command)
    }

    private fun call(command: String): LinuxCall {
        Machine.ensure(context)
        return LinuxCall(LinuxCall.FILES, command)
    }

    /** A path for the shell. */
    fun quote(file: File) = if (file == HOME) "~" else "~/'" + file.relativeTo(HOME).path.replace("'", "'\\''") + "'"

    companion object {
        /** Stands for Linux's `~`; the paths of the others begin with it. */
        val HOME = File("/~")

        /** The first digit of a file's mode, for its kind. */
        private const val FOLDER = 0x4
        private const val REGULAR = 0x8

        /** More would only fill the memory. */
        private const val MAX_ITEMS = 10_000
    }
}
