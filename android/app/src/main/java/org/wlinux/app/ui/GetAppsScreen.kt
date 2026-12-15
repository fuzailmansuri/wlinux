package org.wlinux.app.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.FilledTonalButton
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import org.wlinux.app.R
import org.wlinux.app.runtime.LinuxApp
import org.wlinux.app.runtime.LinuxApps
import org.wlinux.app.ui.theme.Wl

/** Programs to install in Linux. [resumes] changes when the user comes back, maybe from
 *  installing something in Terminal. */
@Composable
fun GetAppsScreen(resumes: Int, onGo: (String) -> Unit, onTerminal: () -> Unit) {
    val context = LocalContext.current.applicationContext
    val state by LinuxApps.state.collectAsState()
    LaunchedEffect(resumes) { if (LinuxApps.state.value.working == null) LinuxApps.load(context) }
    val free = state.installed != null && state.working == null

    Column(Modifier.fillMaxSize().background(Wl.background).windowInsetsPadding(WindowInsets.safeDrawing)) {
        TabBar("Get apps", R.drawable.ic_import) {
            IconButton(onTerminal) { Icon(painterResource(R.drawable.ic_terminal), "Open Terminal") }
        }
        LazyColumn(Modifier.weight(1f).fillMaxWidth()) {
            item {
                val problem = state.problem.takeIf { state.problemApp == null }
                Text(
                    when {
                        problem != null -> "$problem."
                        state.installed == null -> "Starting Linux…"
                        else -> "Free programs for Terminal, from Alpine Linux. They come over your internet connection."
                    },
                    Modifier.padding(16.dp),
                    color = if (problem != null) Wl.danger else Wl.muted,
                    minLines = 2, // so that the buttons stay where they are
                )
            }
            LinuxApps.catalog.forEach { (purpose, apps) ->
                item {
                    Section(purpose) {
                        apps.forEach { app ->
                            val installed = app.name in state.installed.orEmpty()
                            val progress = state.progress.takeIf { state.working == app }
                            AppRow(app, installed, progress, state.problem.takeIf { state.problemApp == app }) {
                                if (installed) {
                                    TextButton({ LinuxApps.remove(context, app) }, enabled = free) { Text("Remove", color = Wl.muted) }
                                } else {
                                    FilledTonalButton({ LinuxApps.install(context, app) }, enabled = free) { Text("Install") }
                                }
                            }
                        }
                    }
                }
            }
            item {
                Text(
                    "There are thousands more. In Terminal, find one with: apk search name, and install it with: apk add name.",
                    Modifier.padding(16.dp),
                    color = Wl.muted,
                    style = MaterialTheme.typography.bodySmall,
                )
            }
        }
        NavBar(GET_APPS, onGo)
    }
}

/** [progress] while it is being installed or removed, instead of the [button]; [problem] if
 *  that did not work. */
@Composable
private fun AppRow(app: LinuxApp, installed: Boolean, progress: String?, problem: String?, button: @Composable () -> Unit) {
    Row(Modifier.cardRow().padding(horizontal = 16.dp, vertical = 12.dp), verticalAlignment = Alignment.CenterVertically) {
        TileIcon(letterTile(app.name, app.title).copy(logo = app.logo), 44.dp)
        Column(Modifier.weight(1f).padding(horizontal = 14.dp)) {
            Text(app.title, fontWeight = FontWeight.SemiBold)
            Text(app.about, color = Wl.muted, style = MaterialTheme.typography.bodySmall)
            Text(
                progress ?: problem ?: if (installed) "✓ Installed · In Terminal, type: ${app.command}" else "About ${app.megabytes} MB",
                color = if (progress != null) Wl.accent else if (problem != null) Wl.danger else if (installed) Wl.ok else Wl.muted,
                style = MaterialTheme.typography.bodySmall,
            )
        }
        if (progress != null) CircularProgressIndicator(Modifier.size(24.dp), strokeWidth = 2.dp) else button()
    }
}
