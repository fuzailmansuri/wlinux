package org.wlinux.app.ui

import android.content.Intent
import android.net.Uri
import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.BackHandler
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import org.wlinux.app.Native
import org.wlinux.app.runtime.WlinuxService
import org.wlinux.app.ui.theme.WlinuxTheme

/** The launcher: home screen, app grid, task switcher, settings, files and sideloading. */
class HomeActivity : ComponentActivity() {
    private enum class Screen { HOME, SETTINGS, FILES }

    private var resumes by mutableIntStateOf(0)
    private var sideload by mutableStateOf<Uri?>(null)
    /** Opened only to install a package (from another app): close when done. */
    private var openedToSideload = false
    private var pinned by mutableStateOf(emptySet<String>())

    private val prefs by lazy { getSharedPreferences("home", MODE_PRIVATE) }

    override fun onCreate(savedInstanceState: Bundle?) {
        enableEdgeToEdge()
        super.onCreate(savedInstanceState)
        pinned = prefs.getStringSet("pinned", null) ?: setOf(TERMINAL, FILES, SETTINGS)
        if (savedInstanceState == null) {
            sideload = viewedPackage(intent)
            openedToSideload = sideload != null
        }
        setContent { WlinuxTheme { Root() } }
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        viewedPackage(intent)?.let { sideload = it }
    }

    override fun onResume() {
        super.onResume()
        resumes++
    }

    private fun viewedPackage(intent: Intent): Uri? = intent.data?.takeIf { intent.action == Intent.ACTION_VIEW }

    private fun togglePin(tile: Tile) {
        val now = if (tile.id in pinned) pinned - tile.id else pinned + tile.id
        prefs.edit().putStringSet("pinned", now).apply()
        pinned = now
        toast(if (tile.id in now) "${tile.title} pinned" else "${tile.title} unpinned")
    }

    @Composable
    private fun Root() {
        val status by WlinuxService.state.collectAsState()
        var screen by rememberSaveable { mutableStateOf(Screen.HOME) }
        var reloads by remember { mutableIntStateOf(0) }
        var apps by remember { mutableStateOf(emptyList<AppInfo>()) }
        var desktop by remember { mutableStateOf(false) }
        LaunchedEffect(status, resumes, reloads) {
            if (status == WlinuxService.State.Ready) {
                val (a, d) = withContext(Dispatchers.IO) { loadApps() to Native.isDesktopMode() }
                apps = a
                desktop = d
            }
        }
        val picker = rememberLauncherForActivityResult(ActivityResultContracts.OpenDocument()) { uri ->
            if (uri != null) sideload = uri
        }
        BackHandler(screen != Screen.HOME && sideload == null) { screen = Screen.HOME }

        val pending = sideload
        when {
            pending != null -> SideloadScreen(pending, onDone = {
                sideload = null
                reloads++
                if (openedToSideload) finish()
            })
            screen == Screen.SETTINGS -> SettingsScreen(
                apps,
                onBack = { screen = Screen.HOME },
                onInstall = { picker.launch(arrayOf("*/*")) },
                onAppsChanged = { reloads++ },
            )
            screen == Screen.FILES -> FilesScreen(onBack = { screen = Screen.HOME })
            else -> HomeScreen(
                apps,
                desktop,
                status,
                pinned,
                onOpen = { tile ->
                    when (tile.id) {
                        TERMINAL -> startActivity(DisplayActivity.terminal(this))
                        FILES -> screen = Screen.FILES
                        SETTINGS -> screen = Screen.SETTINGS
                        else -> startActivity(DisplayActivity.launch(this, tile.id))
                    }
                },
                onTogglePin = ::togglePin,
                onWindow = { startActivity(DisplayActivity.focus(this, it.id)) },
            )
        }
    }
}
