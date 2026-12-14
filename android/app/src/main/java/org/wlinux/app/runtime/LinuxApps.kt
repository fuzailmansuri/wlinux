package org.wlinux.app.runtime

import android.content.Context
import android.os.ParcelFileDescriptor
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.runBlocking
import org.wlinux.app.Native
import java.io.FileInputStream
import java.io.FileOutputStream
import java.io.IOException
import java.io.Reader
import java.util.concurrent.Executors

/** A program from Alpine Linux. [packages] are apk's names, the first being the program's
 *  own; [command] starts it. */
data class LinuxApp(val title: String, val about: String, val packages: String, val command: String, val megabytes: Int) {
    val name get() = packages.substringBefore(' ')
}

/** Installs and removes programs in the Linux [Machine], for the "Get apps" screen. Works
 *  on when the screen is closed. */
object LinuxApps {
    val catalog = listOf(
        LinuxApp("Python", "Write and run Python programs", "python3", "python3", 43),
        LinuxApp("Node.js", "Run JavaScript, with npm", "nodejs npm", "node", 70),
        LinuxApp("Git", "Keep versions of your code, and get code from GitHub", "git", "git", 13),
        LinuxApp("nano", "An easy text editor", "nano", "nano", 2),
        LinuxApp("Vim", "A powerful text editor. To leave it, type :q", "vim", "vim", 31),
        LinuxApp("tmux", "Several terminals in one", "tmux", "tmux", 2),
        LinuxApp("htop", "See what is running, and how much memory it uses", "htop", "htop", 1),
        LinuxApp("Midnight Commander", "Browse, copy and move files", "mc", "mc", 13),
        LinuxApp("SQLite", "A small database", "sqlite", "sqlite3", 2),
        LinuxApp("Lynx", "Read web pages as text", "lynx", "lynx", 2),
    )

    /** [installed]: package names, null until Linux has told. [working] is being installed or
     *  removed. [problem] is why the last try did not work, with [problemApp] or, if that is
     *  null, with Linux itself. */
    data class State(
        val installed: Set<String>? = null,
        val working: LinuxApp? = null,
        val progress: String = "",
        val problem: String? = null,
        val problemApp: LinuxApp? = null,
    )

    private val _state = MutableStateFlow(State())
    val state: StateFlow<State> = _state

    /** One thing at a time, in order. */
    private val worker = Executors.newSingleThreadExecutor()

    /** Finds out what is installed; starts Linux if it is not running. */
    fun load(context: Context) = work(context, null, null)

    fun install(context: Context, app: LinuxApp) = work(context, app, "add ${app.packages}")

    /** Also as "cmd:", which is how Linux installs a program that is typed in Terminal before
     *  it is there. */
    fun remove(context: Context, app: LinuxApp) = work(context, app, "del ${app.packages} cmd:${app.command}")

    private fun work(context: Context, app: LinuxApp?, command: String?) = worker.execute {
        _state.update { it.copy(working = app, progress = "Starting…", problem = null) }
        val problem = try {
            // Opened from home before the core finished starting.
            runBlocking { WlinuxService.state.first { it != WlinuxService.State.Starting } }
            if (Machine.open(context) < 0) throw IOException("Linux could not start")
            val problem = command?.let(::change)
            val known = catalog.map { it.name }
            val installed = mutableSetOf<String>()
            apk("info -e ${known.joinToString(" ")}") { if (it in known) installed += it }
            _state.update { it.copy(installed = installed) }
            val kept = command?.startsWith("del ") == true && app?.name in installed
            problem ?: if (kept) "Another program needs it" else null
        } catch (e: IOException) {
            e.message
        }
        _state.update { it.copy(working = null, problem = problem, problemApp = app) }
    }

    /** Why it failed, or null. */
    private fun change(command: String): String? {
        var error = "It did not work"
        var offline = false
        val ok = apk(command) { line ->
            step.find(line)?.let { m -> _state.update { it.copy(progress = "Step ${m.groupValues[1]} of ${m.groupValues[2]}") } }
            if (line.startsWith("ERROR: ")) error = line.removePrefix("ERROR: ")
            if (networkTrouble.any { it in line }) offline = true
        }
        return if (ok) null else if (offline) "No internet connection" else error
    }

    /** In apk's messages about a server it cannot reach. */
    private val networkTrouble = listOf("DNS: ", "network", "timed out", "temporary error", "onnection")
    private val step = Regex("""^\( *(\d+)/(\d+)\)""")

    /** Runs `apk [args]` in Linux. [onLine] gets what it prints. Returns whether it worked. */
    private fun apk(args: String, onLine: (String) -> Unit): Boolean {
        val socket = Native.linuxApk()
        if (socket < 0) throw IOException("Linux does not answer. Close the Terminal window and try again")
        ParcelFileDescriptor.adoptFd(socket).use {
            FileOutputStream(it.fileDescriptor).write("$args\n".toByteArray())
            val output = FileInputStream(it.fileDescriptor).bufferedReader()
            while (true) {
                val line = output.line() ?: throw IOException("Linux was closed")
                if (line.startsWith("end ")) return line == "end 0"
                onLine(line)
            }
        }
    }

    /** The next line, or its start: Linux must not fill the app's memory. */
    private fun Reader.line(): String? {
        val line = StringBuilder()
        while (true) {
            val c = read()
            if (c < 0) return null
            if (c == '\n'.code) return line.toString()
            if (line.length < 1000) line.append(c.toChar())
        }
    }
}
