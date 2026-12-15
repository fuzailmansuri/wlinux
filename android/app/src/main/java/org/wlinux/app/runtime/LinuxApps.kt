package org.wlinux.app.runtime

import android.content.Context
import androidx.annotation.DrawableRes
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.update
import org.wlinux.app.R
import java.io.IOException
import java.util.concurrent.Executors

/** A program from Alpine Linux. [packages] are apk's names, the first being the program's
 *  own; [command] starts it. [logo], if its project's logo may be shown: see
 *  third-party-notices.txt. */
data class LinuxApp(val title: String, val about: String, val packages: String, val command: String, val megabytes: Int, @param:DrawableRes val logo: Int = 0) {
    val name get() = packages.substringBefore(' ')
}

/** Installs and removes programs in the Linux [Machine], for the "Get apps" screen. Works
 *  on when the screen is closed. */
object LinuxApps {
    /** Under what they are for. Tried, and too much for a phone: Go (minutes to build one
     *  line), Rust (out of memory). */
    val catalog = mapOf(
        "Programming" to listOf(
            LinuxApp("Python", "Write and run Python programs", "python3", "python3", 43, R.drawable.logo_python),
            LinuxApp("Node.js", "Run JavaScript, with npm", "nodejs npm", "node", 70, R.drawable.logo_nodejs),
            LinuxApp("C and C++", "Build programs with gcc and make", "build-base", "gcc", 240, R.drawable.logo_cplusplus),
            LinuxApp("Java", "Build and run Java programs. Slow on a phone", "openjdk21-jdk", "java", 300, R.drawable.logo_java),
            LinuxApp("PHP", "Run PHP programs", "php84", "php84", 8, R.drawable.logo_php),
            LinuxApp("Ruby", "Run Ruby programs", "ruby", "ruby", 25, R.drawable.logo_ruby),
            LinuxApp("SQLite", "A small database", "sqlite", "sqlite3", 2, R.drawable.logo_sqlite),
        ),
        "Editors" to listOf(
            LinuxApp("micro", "The easiest editor: Ctrl+S saves, Ctrl+Q closes", "micro", "micro", 13, R.drawable.logo_micro),
            LinuxApp("nano", "A small and easy editor", "nano", "nano", 2),
            LinuxApp("Vim", "A powerful text editor. To leave it, type :q", "vim", "vim", 31),
            LinuxApp("Neovim", "A modern Vim", "neovim", "nvim", 31, R.drawable.logo_neovim),
        ),
        "Tools" to listOf(
            LinuxApp("Git", "Keep versions of your code, and get code from GitHub", "git", "git", 13, R.drawable.logo_git),
            LinuxApp("GitHub CLI", "Use GitHub from Terminal", "github-cli", "gh", 53, R.drawable.logo_github),
            LinuxApp("SSH", "Use other computers from here", "openssh-client-default", "ssh", 4),
            LinuxApp("tmux", "Several terminals in one", "tmux", "tmux", 2, R.drawable.logo_tmux),
            LinuxApp("htop", "See what is running, and how much memory it uses", "htop", "htop", 1),
            LinuxApp("Midnight Commander", "Browse, copy and move files", "mc", "mc", 13),
            LinuxApp("curl", "Download from the internet", "curl", "curl", 5, R.drawable.logo_curl),
            LinuxApp("Zip", "Pack files into a zip", "zip", "zip", 1),
            LinuxApp("FFmpeg", "Convert videos, music and pictures", "ffmpeg", "ffmpeg", 104, R.drawable.logo_ffmpeg),
            LinuxApp("Lynx", "Read web pages as text", "lynx", "lynx", 2),
            LinuxApp("fastfetch", "Show your Linux in one picture", "fastfetch", "fastfetch", 3),
        ),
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
            Machine.ensure(context)
            val problem = command?.let(::change)
            val known = catalog.values.flatten().map { it.name }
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
    private fun apk(args: String, onLine: (String) -> Unit): Boolean =
        LinuxCall(LinuxCall.APPS, "sudo apk --wait 30 $args 2>&1").use { it.finish(onLine) }
}
