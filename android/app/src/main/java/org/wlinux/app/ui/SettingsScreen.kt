package org.wlinux.app.ui

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Intent
import android.text.format.DateFormat
import androidx.activity.compose.BackHandler
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.selection.toggleable
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.repeatOnLifecycle
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import org.wlinux.app.Native
import org.wlinux.app.R
import org.wlinux.app.runtime.LinuxBackup
import org.wlinux.app.runtime.Machine
import org.wlinux.app.ui.theme.Wl
import java.io.IOException

private enum class SettingsPage { MAIN, LOG, LICENCES }

/** Share and clipboard intents travel through a ~1 MB binder buffer: keep the newest part. */
private const val MAX_SHARED_CHARS = 200_000

@Composable
fun SettingsScreen(apps: List<AppInfo>, onBack: () -> Unit, onInstall: () -> Unit, onAppsChanged: () -> Unit) {
    var page by rememberSaveable { mutableStateOf(SettingsPage.MAIN) }
    when (page) {
        SettingsPage.LOG -> LogScreen(onBack = { page = SettingsPage.MAIN })
        SettingsPage.LICENCES -> LicencesScreen(onBack = { page = SettingsPage.MAIN })
        SettingsPage.MAIN -> SettingsMain(apps, onBack, onInstall, onAppsChanged, onPage = { page = it })
    }
}

@Composable
private fun SettingsMain(
    apps: List<AppInfo>,
    onBack: () -> Unit,
    onInstall: () -> Unit,
    onAppsChanged: () -> Unit,
    onPage: (SettingsPage) -> Unit,
) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    var uninstalling by remember { mutableStateOf<AppInfo?>(null) }
    var resetting by remember { mutableStateOf(false) }
    val version = remember { context.packageManager.getPackageInfo(context.packageName, 0).versionName.orEmpty() }
    // Apps shipped in the APK (the terminal needs sh and coreutils) cannot be uninstalled.
    val bundled = remember { context.assets.list("rootfs/etc/apps").orEmpty().map { it.removeSuffix(".toml") }.toSet() }

    Column(Modifier.fillMaxSize().background(Wl.background).windowInsetsPadding(WindowInsets.safeDrawing)) {
        TopBar("Settings", onBack)
        LazyColumn(Modifier.fillMaxSize()) {
            item { SectionHeader("Display") }
            item { DesktopModeRow() }
            if (Machine.supported(context)) {
                item { SectionHeader("Linux") }
                item { LocalNetworkRow() }
                item { SpaceRows() }
                item { BackupRows() }
                item { ActionRow("Reset Linux", "Delete every program and file in it and start fresh") { resetting = true } }
            }
            item { SectionHeader("Apps") }
            item { ActionRow("Install a package", "Choose a .wasm file", onInstall) }
            items(apps, key = { it.name }) { app ->
                AppRow(app, onUninstall = if (app.name in bundled) null else ({ uninstalling = app }))
            }
            item { SectionHeader("Diagnostics") }
            item { ActionRow("App log", "View, copy or share this app's log") { onPage(SettingsPage.LOG) } }
            item { SectionHeader("About") }
            item { ActionRow("wlinux", "Version $version") {} }
            item { ActionRow("Licences", "Third-party notices") { onPage(SettingsPage.LICENCES) } }
        }
    }

    if (resetting) {
        AlertDialog(
            onDismissRequest = { resetting = false },
            title = { Text("Reset Linux?") },
            text = { Text("Everything in Linux is deleted: the programs you installed and your files there. This cannot be undone. What is in the Files app stays.") },
            confirmButton = {
                TextButton({
                    resetting = false
                    scope.launch {
                        val ok = withContext(Dispatchers.IO) { Machine.reset(context) }
                        context.toast(if (ok) "Linux was reset" else "Linux is running: close the Terminal window first")
                    }
                }) { Text("Delete everything", color = Wl.danger) }
            },
            dismissButton = { TextButton({ resetting = false }) { Text("Cancel") } },
        )
    }

    uninstalling?.let { app ->
        AlertDialog(
            onDismissRequest = { uninstalling = null },
            title = { Text("Uninstall ${app.title}?") },
            text = { Text("Its program and settings entry are removed. Your files in the home folder stay.") },
            confirmButton = {
                TextButton({
                    uninstalling = null
                    scope.launch {
                        val ok = withContext(Dispatchers.IO) { Native.uninstall(app.name) }
                        context.toast(if (ok) "${app.title} uninstalled" else "Could not uninstall ${app.title}")
                        onAppsChanged()
                    }
                }) { Text("Uninstall", color = Wl.danger) }
            },
            dismissButton = { TextButton({ uninstalling = null }) { Text("Cancel") } },
        )
    }
}

@Composable
private fun DesktopModeRow() {
    val scope = rememberCoroutineScope()
    var desktop by remember { mutableStateOf(false) }
    LaunchedEffect(Unit) { desktop = withContext(Dispatchers.IO) { Native.isDesktopMode() } }
    SwitchRow("Desktop mode", "Floating windows and a taskbar. Apps keep running when you switch.", desktop) { on ->
        desktop = on
        scope.launch(Dispatchers.IO) { Native.setDesktopMode(on) }
    }
}

@Composable
private fun LocalNetworkRow() {
    val context = LocalContext.current
    var allow by remember { mutableStateOf(Machine.localNetwork(context)) }
    SwitchRow(
        "Use the home network",
        "Let Linux reach devices on your Wi-Fi, such as your router or computer. The internet always works.",
        allow,
    ) { on ->
        allow = on
        Machine.setLocalNetwork(context, on)
    }
}

/** How much of the phone Linux takes, and how much it may take. */
@Composable
private fun SpaceRows() {
    val context = LocalContext.current
    val lifecycle = LocalLifecycleOwner.current.lifecycle
    val used by produceState(Machine.storage(context)) {
        lifecycle.repeatOnLifecycle(Lifecycle.State.STARTED) {
            while (true) {
                value = Machine.storage(context)
                delay(1000)
            }
        }
    }
    ActionRow("Storage", "Linux uses ${size(used)} and can grow to 4 GB. This phone has ${size(context.filesDir.usableSpace)} free.") {}
    ActionRow("Memory", "Linux can use up to ${Machine.memoryMib(context)} MB, only while it is open") {}
}

private fun size(bytes: Long) = if (bytes < 1L shl 30) "${bytes shr 20} MB" else "%.1f GB".format(bytes / (1 shl 30).toDouble())

/** "Back up" and "Restore": a question first, then Android's window to choose the file. */
@Composable
private fun BackupRows() {
    val context = LocalContext.current.applicationContext
    val state by LinuxBackup.state.collectAsState()
    var asking by rememberSaveable { mutableStateOf<Boolean?>(null) } // true: to save
    val save = rememberLauncherForActivityResult(ActivityResultContracts.CreateDocument("application/gzip")) { uri ->
        if (uri != null) LinuxBackup.save(context, uri)
    }
    val restore = rememberLauncherForActivityResult(ActivityResultContracts.OpenDocument()) { uri ->
        if (uri != null) LinuxBackup.restore(context, uri)
    }
    ActionRow("Back up", "Save your Linux and your files in one file") { asking = true }
    ActionRow("Restore", "Bring them back from a backup, also on a new phone") { asking = false }

    asking?.let { saving ->
        AlertDialog(
            onDismissRequest = { asking = null },
            title = { Text(if (saving) "Back up Linux?" else "Restore a backup?") },
            text = {
                Text(
                    if (saving) "Everything in Linux and in the Files app is saved in one file. You choose where, for example in Downloads or Google Drive.\n\nLinux is closed for this: save your work in Terminal first."
                    else "The Linux on this phone is replaced: its programs and files are deleted. In the Files app, files with the same names are replaced and the others stay.\n\nOnly restore a backup that you made yourself."
                )
            },
            confirmButton = {
                TextButton({
                    asking = null
                    if (saving) save.launch("wlinux-backup-${DateFormat.format("yyyy-MM-dd", System.currentTimeMillis())}.tar.gz") else restore.launch(arrayOf("*/*"))
                }) { Text(if (saving) "Choose where" else "Choose the backup", color = if (saving) Wl.accent else Wl.danger) }
            },
            dismissButton = { TextButton({ asking = null }) { Text("Cancel") } },
        )
    }

    state?.let { now ->
        val megabytes by produceState(0L, now) {
            while (now.result == null) {
                value = Native.linuxCopied() shr 20
                delay(300)
            }
        }
        AlertDialog(
            onDismissRequest = { if (now.result != null) LinuxBackup.close() },
            title = { Text(if (now.saving) "Back up" else "Restore") },
            text = { Text(now.result ?: "${if (now.saving) "Saving" else "Restoring"}… $megabytes MB") },
            confirmButton = { if (now.result != null) TextButton({ LinuxBackup.close() }) { Text("OK") } },
        )
    }
}

@Composable
private fun SwitchRow(title: String, subtitle: String, on: Boolean, onChange: (Boolean) -> Unit) {
    Row(
        Modifier.fillMaxWidth().toggleable(on, role = Role.Switch, onValueChange = onChange)
            .padding(horizontal = 16.dp, vertical = 12.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Column(Modifier.weight(1f)) {
            Text(title)
            Text(subtitle, color = Wl.muted, style = MaterialTheme.typography.bodySmall)
        }
        Switch(on, null)
    }
}

@Composable
private fun ActionRow(title: String, subtitle: String, onClick: () -> Unit) {
    Column(Modifier.fillMaxWidth().clickable(onClick = onClick).padding(horizontal = 16.dp, vertical = 12.dp)) {
        Text(title)
        Text(subtitle, color = Wl.muted, style = MaterialTheme.typography.bodySmall)
    }
}

@Composable
private fun AppRow(app: AppInfo, onUninstall: (() -> Unit)?) {
    Row(Modifier.fillMaxWidth().padding(start = 16.dp, end = 4.dp, top = 8.dp, bottom = 8.dp), verticalAlignment = Alignment.CenterVertically) {
        Column(Modifier.weight(1f)) {
            Text(app.title)
            Text(
                listOf(app.name, app.version, app.kind).filter { it.isNotEmpty() }.joinToString(" · "),
                color = Wl.muted,
                style = MaterialTheme.typography.bodySmall,
            )
            Text("Can use: ${app.grants.summary()}", color = Wl.muted, style = MaterialTheme.typography.bodySmall)
        }
        if (onUninstall != null) {
            IconButton(onUninstall) { Icon(painterResource(R.drawable.ic_delete), "Uninstall ${app.title}", tint = Wl.danger) }
        }
    }
}

/** Monospace lines, scrolled to [startAtEnd] once loaded. */
@Composable
fun TextLines(lines: List<String>, modifier: Modifier = Modifier, startAtEnd: Boolean = false) {
    val state = rememberLazyListState()
    LaunchedEffect(lines) { if (startAtEnd && lines.isNotEmpty()) state.scrollToItem(lines.size - 1) }
    LazyColumn(modifier.fillMaxSize().padding(horizontal = 12.dp), state) {
        items(lines) { Text(it, fontFamily = FontFamily.Monospace, fontSize = 12.sp, lineHeight = 16.sp) }
    }
}

private fun readOwnLog(): List<String> = try {
    val process = ProcessBuilder("logcat", "-d", "--pid=${android.os.Process.myPid()}").redirectErrorStream(true).start()
    process.inputStream.bufferedReader().use { it.readLines() }.takeLast(5000).also { process.waitFor() }
} catch (e: IOException) {
    listOf("Could not read the log: $e")
}

@Composable
private fun LogScreen(onBack: () -> Unit) {
    BackHandler(onBack = onBack)
    val context = LocalContext.current
    var lines by remember { mutableStateOf<List<String>?>(null) }
    var reloads by remember { mutableIntStateOf(0) }
    LaunchedEffect(reloads) { lines = withContext(Dispatchers.IO) { readOwnLog() } }
    fun text() = lines.orEmpty().joinToString("\n").takeLast(MAX_SHARED_CHARS)

    Column(Modifier.fillMaxSize().background(Wl.background).windowInsetsPadding(WindowInsets.safeDrawing)) {
        TopBar("App log", onBack) {
            IconButton({ reloads++ }) { Icon(painterResource(R.drawable.ic_refresh), "Refresh") }
            IconButton({
                context.getSystemService(ClipboardManager::class.java)
                    .setPrimaryClip(ClipData.newPlainText("wlinux log", text()))
                context.toast("Log copied")
            }) { Icon(painterResource(R.drawable.ic_copy), "Copy log") }
            IconButton({
                val send = Intent(Intent.ACTION_SEND).setType("text/plain")
                    .putExtra(Intent.EXTRA_SUBJECT, "wlinux log")
                    .putExtra(Intent.EXTRA_TEXT, text())
                context.startActivity(Intent.createChooser(send, "Share log"))
            }) { Icon(painterResource(R.drawable.ic_share), "Share log") }
        }
        val l = lines
        if (l == null) Text("Reading…", Modifier.padding(16.dp), color = Wl.muted) else TextLines(l, startAtEnd = true)
    }
}

@Composable
private fun LicencesScreen(onBack: () -> Unit) {
    BackHandler(onBack = onBack)
    val context = LocalContext.current
    var lines by remember { mutableStateOf(emptyList<String>()) }
    LaunchedEffect(Unit) {
        lines = withContext(Dispatchers.IO) {
            try {
                context.assets.open("licenses.txt").bufferedReader().use { it.readLines() }
            } catch (e: IOException) {
                listOf("The licence notices are missing from this build.")
            }
        }
    }
    Column(Modifier.fillMaxSize().background(Wl.background).windowInsetsPadding(WindowInsets.safeDrawing)) {
        TopBar("Licences", onBack)
        TextLines(lines)
    }
}
