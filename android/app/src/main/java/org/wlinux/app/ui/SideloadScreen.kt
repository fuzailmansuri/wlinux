package org.wlinux.app.ui

import android.content.Context
import android.net.Uri
import androidx.activity.compose.BackHandler
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Button
import androidx.compose.material3.Checkbox
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateListOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import org.json.JSONException
import org.json.JSONObject
import org.wlinux.app.Native
import org.wlinux.app.runtime.WlinuxService
import org.wlinux.app.ui.theme.Wl
import java.io.File
import java.io.IOException

private sealed interface Sideload {
    data object Working : Sideload
    data class Review(val file: File, val app: AppInfo, val replaces: AppInfo?) : Sideload
    data class Done(val ok: Boolean, val message: String) : Sideload
}

/** `{"error": "..."}` → the message, else null. Non-JSON counts as an error too. */
private fun errorOf(json: String?): String? = if (json == null) "internal error in the core" else try {
    JSONObject(json).let { if (it.has("error")) it.optString("error") else null }
} catch (e: JSONException) {
    "unexpected answer from the core: $json"
}

/** The core reads a package whole into memory: refuse anything this large. */
private const val MAX_PACKAGE_BYTES = 128L * 1024 * 1024

/** Blocking: copy the package into the cache and ask the core what it is. */
private suspend fun inspect(context: Context, uri: Uri, file: File): Sideload {
    WlinuxService.state.first { it != WlinuxService.State.Starting }
    try {
        context.copyIn(uri, file, MAX_PACKAGE_BYTES)
    } catch (e: IOException) {
        file.delete()
        return Sideload.Done(false, "Could not read the file: ${e.message}")
    } catch (e: SecurityException) {
        return Sideload.Done(false, "Could not read the file: ${e.message}")
    }
    val answer = Native.inspectPackage(file.path)
        ?: return Sideload.Done(false, "The core could not read the package.")
    errorOf(answer)?.let { return Sideload.Done(false, it) }
    val manifest = JSONObject(answer).optJSONObject("manifest")
        ?: return Sideload.Done(false, "The package has no manifest the core could read.")
    val app = parseApp(manifest)
    // Same name = the core replaces that app's program, and a replaced built-in would keep
    // its built-in label (Settings offers no Uninstall for it).
    if (context.assets.list("rootfs/etc/apps")?.contains("${app.name}.toml") == true) {
        return Sideload.Done(false, "Not installed: ${app.name} is the name of a built-in app.")
    }
    return Sideload.Review(file, app, loadApps().find { it.name == app.name })
}

@Composable
fun SideloadScreen(uri: Uri, onDone: () -> Unit) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    val file = remember { File(context.cacheDir, "sideload.wasm") }
    var state by remember(uri) { mutableStateOf<Sideload>(Sideload.Working) }
    LaunchedEffect(uri) { state = withContext(Dispatchers.IO) { inspect(context, uri, file) } }
    val finish = {
        file.delete()
        onDone()
    }
    BackHandler(onBack = finish)

    Column(
        Modifier.fillMaxSize().background(Wl.background).windowInsetsPadding(WindowInsets.safeDrawing)
            .verticalScroll(rememberScrollState()).padding(24.dp),
        verticalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        Text("Install a Linux app", Modifier.semantics { heading() }, style = MaterialTheme.typography.headlineSmall)
        when (val s = state) {
            Sideload.Working -> Text("Reading the package…", color = Wl.muted)
            is Sideload.Done -> {
                Text(s.message, color = if (s.ok) Wl.text else Wl.danger)
                Button(finish) { Text("Done") }
            }
            is Sideload.Review -> GrantsForm(s.app, s.replaces, onCancel = finish) { manifest ->
                state = Sideload.Working
                scope.launch {
                    val answer = withContext(Dispatchers.IO) { Native.installPackage(s.file.path, manifest.toString()) }
                    file.delete()
                    val error = errorOf(answer)
                    state = if (error == null) Sideload.Done(
                        true,
                        if (s.app.launcher) "${s.app.title} is installed. Find it in All apps."
                        else "${s.app.title} is installed. Run it in the Terminal: ${s.app.name}",
                    )
                    else Sideload.Done(false, "Not installed: $error")
                }
            }
        }
    }
}

/** The requested grants, each of which the user may turn off (or reduce to read-only). */
@Composable
private fun GrantsForm(app: AppInfo, replaces: AppInfo?, onCancel: () -> Unit, onInstall: (JSONObject) -> Unit) {
    val g = app.grants
    val fsOn = remember { mutableStateListOf(*Array(g.fs.size) { true }) }
    val fsWrite = remember { mutableStateListOf(*Array(g.fs.size) { g.fs[it].rw }) }
    var gfx by remember { mutableStateOf(g.gfx) }
    var proc by remember { mutableStateOf(g.proc) }
    var system by remember { mutableStateOf(g.system) }
    var net by remember { mutableStateOf(g.net) }

    Text(app.title, style = MaterialTheme.typography.titleLarge)
    Text(listOf(app.name, app.version, app.kind).filter { it.isNotEmpty() }.joinToString(" · "), color = Wl.muted)
    if (replaces != null) {
        Text("It replaces the installed ${replaces.title} ${replaces.version}".trimEnd() + ".", color = Wl.danger)
    }
    val commands = app.json.optJSONArray("commands")?.let { a -> List(a.length()) { a.optString(it) } }.orEmpty()
    if (commands.isNotEmpty()) Text("Terminal commands it adds: ${commands.joinToString(", ")}")
    Text(
        if (g.fs.isEmpty() && !g.gfx && !g.proc && !g.system && !g.net) "It asks for no permissions."
        else "It asks for these permissions. Turn off any you do not want to give:",
    )
    g.fs.forEachIndexed { i, grant ->
        GrantRow("Files in ${grant.path}", if (fsOn[i]) (if (fsWrite[i]) "Read and change" else "Read only") else "No access", fsOn[i]) {
            fsOn[i] = it
        }
        if (grant.rw && fsOn[i]) {
            Row(
                Modifier.fillMaxWidth().padding(start = 16.dp)
                    .toggleable(fsWrite[i], role = Role.Checkbox) { fsWrite[i] = it },
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Checkbox(fsWrite[i], null)
                Spacer(Modifier.width(8.dp))
                Text("Allow changes")
            }
        }
    }
    if (g.gfx) GrantRow("Windows", "Open windows on the display", gfx) { gfx = it }
    if (g.proc) GrantRow("Programs", "Start other programs", proc) { proc = it }
    if (g.system) GrantRow("System", "See every file (read-only) and every process", system) { system = it }
    if (g.net) {
        GrantRow("Network", "Connect to any computer on the internet or your local network, and send it what this app can read", net) {
            net = it
        }
    }

    Row(Modifier.fillMaxWidth().padding(top = 12.dp), horizontalArrangement = Arrangement.spacedBy(12.dp, Alignment.End)) {
        OutlinedButton(onCancel) { Text("Cancel") }
        Button({
            val grants = Grants(
                fs = g.fs.indices.filter { fsOn[it] }.map { FsGrant(g.fs[it].path, g.fs[it].rw && fsWrite[it]) },
                gfx = g.gfx && gfx,
                proc = g.proc && proc,
                system = g.system && system,
                net = g.net && net,
            )
            onInstall(JSONObject(app.json.toString()).put("grants", grants.toJson()))
        }) { Text("Install") }
    }
}

@Composable
private fun GrantRow(title: String, subtitle: String, on: Boolean, onChange: (Boolean) -> Unit) {
    Row(
        Modifier.fillMaxWidth().toggleable(on, role = Role.Switch, onValueChange = onChange).padding(vertical = 8.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Column(Modifier.weight(1f)) {
            Text(title)
            Text(subtitle, color = Wl.muted, style = MaterialTheme.typography.bodySmall)
        }
        Switch(on, null)
    }
}
