package org.wlinux.app.ui

import android.content.Context
import android.webkit.JavascriptInterface
import androidx.activity.compose.BackHandler
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.material3.FilledTonalButton
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateListOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.MainScope
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import org.json.JSONObject
import org.wlinux.app.Native
import org.wlinux.app.R
import org.wlinux.app.runtime.LinuxCall
import org.wlinux.app.runtime.LinuxFiles
import org.wlinux.app.runtime.Machine
import org.wlinux.app.ui.theme.Wl
import java.io.File
import java.io.IOException

/** The code editor's open files, also while its screen is not shown. Main thread only. */
object Editor {
    /** [text]: as typed, up to a moment ago. [saved]: what the file has. */
    class Tab(val id: Int, val file: File, val place: Place, var text: String) {
        var saved by mutableStateOf(text)
        var changed by mutableStateOf(false)
    }

    val tabs = mutableStateListOf<Tab>()
    var shown by mutableStateOf<Tab?>(null)
        private set
    var page by mutableStateOf<Page?>(null)
        private set

    private val scope = MainScope()
    private var lastId = 0

    /** Shows a file with this [text]. */
    fun open(context: Context, file: File, place: Place, text: String) {
        val old = tabs.find { it.file == file }
        // It may have changed in Terminal; but what was typed here stays.
        if (old != null && (old.changed || old.text == text)) return show(old)
        old?.let { close(context, it) }
        val tab = Tab(++lastId, file, place, text)
        tabs += tab
        if (page == null) load(context.applicationContext) else tell(tab)
        show(tab)
    }

    /** Makes an empty file, in Linux's home folder where there is a Linux. */
    fun new(context: Context, name: String) {
        val app = context.applicationContext
        val place = if (Machine.supported(app)) LinuxHome(app) else SharedFiles(app)
        val file = File(place.root, name)
        scope.launch {
            try {
                val made = withContext(Dispatchers.IO) {
                    val free = place.list(place.root).orEmpty().none { it.file == file }
                    if (free) place.write(file, ByteArray(0))
                    free
                }
                if (made) open(app, file, place, "") else app.toast("$name is there already. Open it from Files")
            } catch (_: IOException) {
                app.toast("Could not make $name")
            }
        }
    }

    fun show(tab: Tab) {
        shown = tab
        page?.run("window.editor?.show(${tab.id})")
    }

    /** Saves and closes it. */
    fun close(context: Context, tab: Tab) = save(context, tab) {
        val at = tabs.indexOf(tab)
        tabs.remove(tab)
        if (shown == tab) tabs.getOrNull(at.coerceAtMost(tabs.lastIndex))?.let(::show) ?: run { shown = null }
        page?.run("window.editor?.close(${tab.id})")
    }

    fun saveAll(context: Context) = tabs.forEach { save(context, it) }

    /** [then]: if it worked. */
    fun save(context: Context, tab: Tab, then: () -> Unit = {}) = flush {
        val text = tab.text
        if (!tab.changed) return@flush then()
        val app = context.applicationContext
        scope.launch {
            try {
                withContext(Dispatchers.IO) { tab.place.write(tab.file, text.toByteArray()) }
                tab.saved = text
                tab.changed = tab.text != text
                then()
            } catch (_: IOException) {
                app.toast("Could not save ${tab.file.name}")
            }
        }
    }

    /** Saves the shown file, then types in Terminal what runs it. */
    fun run(context: Context, onTerminal: () -> Unit) {
        val tab = shown ?: return
        val app = context.applicationContext
        val runner = runners[tab.file.extension.lowercase()] ?: return
        save(context, tab) {
            scope.launch {
                try {
                    val problem = withContext(Dispatchers.IO) { runInTerminal(app, tab, runner) }
                    if (problem == null) onTerminal() else app.toast(problem)
                } catch (_: IOException) {
                    app.toast("Linux does not answer")
                }
            }
        }
    }

    /** Returns why it cannot. */
    private fun runInTerminal(context: Context, tab: Tab, runner: Runner): String? {
        Machine.ensure(context)
        // A shell that waits for a command is the group in front of its terminal.
        val idle = "awk '$6 == $1 && $7 && $5 == $8 { f = 1 } END { exit !f }' /proc/[0-9]*/stat"
        if (!LinuxCall(LinuxCall.FILES, idle).use { it.finish() }) return "Something is still running in Terminal. Close it first"
        val there = LinuxCall(LinuxCall.FILES, "apk info -e ${runner.packages}").use { it.finish() }
        val file = tab.file.name.replace("'", "'\\''").let { if (it.startsWith("-")) "./'$it'" else "'$it'" }
        val command = "cd ${tab.place.inLinux(tab.file.parentFile!!)} && " +
            (if (there) "" else "sudo apk add ${runner.packages} && ") + runner.command.replace("FILE", file)
        Native.paste(command)
        Native.text("\n")
        return null
    }

    /** [packages]: what it needs from Alpine Linux. */
    private class Runner(val packages: String, val command: String)

    private val runners = mapOf(
        "sh" to Runner("busybox", "sh FILE"),
        "py" to Runner("python3", "python3 FILE"),
        "js" to Runner("nodejs", "node FILE"),
        "mjs" to Runner("nodejs", "node FILE"),
        "rb" to Runner("ruby", "ruby FILE"),
        "php" to Runner("php84", "php84 FILE"),
        "c" to Runner("build-base", "gcc FILE -o /tmp/program -lm && /tmp/program"),
        "cpp" to Runner("build-base", "g++ FILE -o /tmp/program && /tmp/program"),
        "java" to Runner("openjdk21-jdk", "java FILE"),
    )

    fun runs(context: Context, file: File) = file.extension.lowercase() in runners && Machine.supported(context)

    /** First what was typed in the last moment. */
    private fun flush(then: () -> Unit) = page?.run("window.editor?.flush()", then) ?: then()

    private fun tell(tab: Tab) {
        page?.run("window.editor?.open(${tab.id}, ${JSONObject.quote(tab.file.name)}, ${JSONObject.quote(tab.text)})")
    }

    /** Again if Android ends the page. */
    private fun load(context: Context) {
        page?.close()
        page = Page(context, "editor", Host(), onGone = { load(context) })
    }

    /** For the other colours. */
    fun restyle(context: Context) {
        if (page != null) flush { load(context.applicationContext) }
    }

    private class Host {
        @JavascriptInterface
        fun ready() {
            scope.launch {
                tabs.forEach(::tell)
                shown?.let(::show)
            }
        }

        @JavascriptInterface
        fun changed(id: Int, text: String) {
            val tab = tabs.find { it.id == id } ?: return
            tab.text = text
            tab.changed = text != tab.saved
        }
    }
}

/** Writes and runs code. The files are Linux's, or the Files app's. */
@Composable
fun EditorScreen(onFiles: () -> Unit, onTerminal: () -> Unit, onBack: () -> Unit) {
    val context = LocalContext.current
    val tab = Editor.shown
    var naming by remember { mutableStateOf(false) }
    BackHandler {
        Editor.saveAll(context)
        onBack()
    }
    Column(Modifier.fillMaxSize().background(Wl.background).windowInsetsPadding(WindowInsets.safeDrawing)) {
        TopBar("Code", onBack = { Editor.saveAll(context); onBack() }) {
            IconButton({ naming = true }) { Icon(painterResource(R.drawable.ic_add), "New file") }
            IconButton(onFiles) { Icon(painterResource(R.drawable.ic_folder), "Open a file") }
            if (tab != null) IconButton({ Editor.save(context, tab) }, enabled = tab.changed) { Icon(painterResource(R.drawable.ic_save), "Save") }
            if (tab != null && Editor.runs(context, tab.file)) IconButton({ Editor.run(context, onTerminal) }) {
                Icon(painterResource(R.drawable.ic_run), "Run in Terminal", tint = Wl.accent)
            }
        }
        if (tab == null) {
            Column(Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(16.dp)) {
                Text("Make a file, for example hello.py, or open one from Files. The run button runs it in Terminal.", color = Wl.muted)
                FilledTonalButton({ naming = true }) { Text("New file") }
                FilledTonalButton(onFiles) { Text("Open a file") }
            }
        } else {
            Row(Modifier.fillMaxWidth().horizontalScroll(rememberScrollState())) {
                Editor.tabs.forEach { TabButton(it, it == tab) }
            }
            Editor.page?.Show(Modifier.weight(1f).fillMaxWidth())
        }
    }
    if (naming) NameDialog("New file", "", onDismiss = { naming = false }) { name ->
        naming = false
        Editor.new(context, name)
    }
}

@Composable
private fun TabButton(tab: Editor.Tab, shown: Boolean) {
    val context = LocalContext.current
    Row(
        Modifier.height(40.dp).background(if (shown) Wl.surface2 else Wl.surface).clickable { Editor.show(tab) }.padding(start = 12.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(tab.file.name + if (tab.changed) " •" else "", color = if (shown) Wl.text else Wl.muted, maxLines = 1)
        IconButton({ Editor.close(context, tab) }, Modifier.size(40.dp)) {
            Icon(painterResource(R.drawable.ic_close), "Close ${tab.file.name}", Modifier.size(16.dp), tint = Wl.muted)
        }
    }
}
