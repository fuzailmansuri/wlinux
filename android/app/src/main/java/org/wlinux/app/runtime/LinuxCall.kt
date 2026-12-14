package org.wlinux.app.runtime

import android.os.ParcelFileDescriptor
import org.wlinux.app.Native
import java.io.BufferedInputStream
import java.io.ByteArrayOutputStream
import java.io.Closeable
import java.io.FileInputStream
import java.io.FileOutputStream
import java.io.IOException

/** One shell [command] in the running Linux [Machine], as its user. What comes back is not to
 *  be trusted. All of it blocks. */
class LinuxCall(line: Int, command: String) : Closeable {
    private val socket = Native.callLinux(line).let {
        if (it < 0) throw IOException("Linux does not answer. Close the Terminal window and try again")
        ParcelFileDescriptor.adoptFd(it)
    }

    /** What the command reads. */
    val output = FileOutputStream(socket.fileDescriptor)

    /** What it prints. */
    val input = BufferedInputStream(FileInputStream(socket.fileDescriptor))

    init {
        output.write("$command\n".toByteArray())
    }

    /** The next line, or its start: Linux must not fill the app's memory. */
    fun line(): String {
        val line = ByteArrayOutputStream()
        while (true) {
            val c = input.read()
            if (c < 0) throw IOException("Linux was closed")
            if (c == '\n'.code) return line.toString("UTF-8")
            if (line.size() < 1000) line.write(c)
        }
    }

    /** Passes on the lines that are left. Returns whether the command worked. */
    fun finish(onLine: (String) -> Unit = {}): Boolean {
        while (true) {
            val line = line()
            if (line.startsWith("end ")) return line == "end 0"
            onLine(line)
        }
    }

    override fun close() = socket.close()

    companion object {
        /** The lines to Linux: a long install does not hold up the files. */
        const val APPS = 0
        const val FILES = 1
    }
}
