package org.wlinux.app.ui

import android.Manifest
import android.content.ContentResolver
import android.content.Intent
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Build
import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.BackHandler
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.compose.setContent
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.saveable.rememberSaveableStateHolder
import androidx.compose.runtime.setValue
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import org.wlinux.app.Native
import org.wlinux.app.runtime.WlinuxService
import org.wlinux.app.ui.theme.Wl
import org.wlinux.app.ui.theme.WlinuxTheme
import org.wlinux.app.ui.theme.applyLook

/** The launcher: home screen, app grid, task switcher, settings, files, Linux programs and sideloading. */
class HomeActivity : ComponentActivity() {
    private enum class Screen { HOME, AI, SETTINGS, FILES, GET_APPS, CODE }

    private var resumes by mutableIntStateOf(0)
    private var sideload by mutableStateOf<Uri?>(null)
    /** Opened only to install a package (from another app): close when done. */
    private var openedToSideload = false
    private var pinned by mutableStateOf(emptySet<String>())

    private val prefs by lazy { getSharedPreferences("home", MODE_PRIVATE) }

    /** Once granted, start the service again so it posts its notification. */
    private val askNotifications = registerForActivityResult(ActivityResultContracts.RequestPermission()) { granted ->
        if (granted) WlinuxService.start(this)
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        Wl.load(this)
        applyLook()
        super.onCreate(savedInstanceState)
        pinned = prefs.getStringSet("pinned", null) ?: setOf(TERMINAL, AI, GET_APPS, CODE, FILES, SETTINGS)
        if (savedInstanceState == null) {
            sideload = viewedPackage(intent)
            openedToSideload = sideload != null
            // Android 13+: without it the "wlinux is running" notification is hidden.
            if (Build.VERSION.SDK_INT >= 33 && !openedToSideload &&
                checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) != PackageManager.PERMISSION_GRANTED
            ) askNotifications.launch(Manifest.permission.POST_NOTIFICATIONS)
        }
        setContent { WlinuxTheme { Root() } }
    }

    override fun onStart() {
        super.onStart()
        WlinuxService.start(this)
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        viewedPackage(intent)?.let { sideload = it }
    }

    override fun onStop() {
        super.onStop()
        Editor.saveAll(this) // Android may end the app while it is not visible
    }

    override fun onResume() {
        super.onResume()
        resumes++
    }

    /** Only content URIs: a file:// URI could name this app's own private files. */
    private fun viewedPackage(intent: Intent): Uri? =
        intent.data?.takeIf { intent.action == Intent.ACTION_VIEW && it.scheme == ContentResolver.SCHEME_CONTENT }

    private fun togglePin(tile: Tile) {
        val now = if (tile.id in pinned) pinned - tile.id else pinned + tile.id
        prefs.edit().putStringSet("pinned", now).apply()
        pinned = now
        toast(if (tile.id in now) "${tile.title} pinned" else "${tile.title} unpinned")
    }

    private fun setLight(light: Boolean) {
        Wl.choose(this, light)
        applyLook()
        Editor.restyle(this)
    }

    @Composable
    private fun Root() {
        val status by WlinuxService.state.collectAsState()
        var screen by rememberSaveable { mutableStateOf(Screen.HOME) }
        /** Whether going back from the editor leads to Files, at the folder that was open. */
        var fromFiles by rememberSaveable { mutableStateOf(false) }
        val places = rememberSaveableStateHolder()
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
        /** A built-in tile or the bottom bar's item [id], or else an app. */
        val go: (String) -> Unit = { id ->
            when (id) {
                HOME -> screen = Screen.HOME
                TERMINAL -> startActivity(DisplayActivity.terminal(this))
                AI -> screen = Screen.AI
                GET_APPS -> screen = Screen.GET_APPS
                CODE -> {
                    fromFiles = false
                    screen = Screen.CODE
                }
                FILES -> screen = Screen.FILES
                SETTINGS -> screen = Screen.SETTINGS
                else -> startActivity(DisplayActivity.launch(this, id))
            }
        }

        val pending = sideload
        when {
            pending != null -> SideloadScreen(pending, onDone = {
                sideload = null
                reloads++
                if (openedToSideload) finish()
            })
            screen == Screen.AI -> AiScreen(
                onGo = go,
                onTerminal = { startActivity(DisplayActivity.terminal(this)) },
            )
            screen == Screen.SETTINGS -> SettingsScreen(
                apps,
                onGo = go,
                onLight = ::setLight,
                onInstall = { picker.launch(arrayOf("*/*")) },
                onAppsChanged = { reloads++ },
            )
            screen == Screen.FILES -> places.SaveableStateProvider(Screen.FILES) {
                FilesScreen(
                    resumes,
                    onEdit = {
                        fromFiles = true
                        screen = Screen.CODE
                    },
                    onBack = {
                        places.removeState(Screen.FILES)
                        screen = Screen.HOME
                    },
                )
            }
            screen == Screen.CODE -> EditorScreen(
                onFiles = { screen = Screen.FILES },
                onTerminal = { startActivity(DisplayActivity.terminal(this)) },
                onBack = { screen = if (fromFiles) Screen.FILES else Screen.HOME },
            )
            screen == Screen.GET_APPS -> GetAppsScreen(
                resumes,
                onGo = go,
                onTerminal = { startActivity(DisplayActivity.terminal(this)) },
            )
            else -> HomeScreen(
                apps,
                desktop,
                status,
                pinned,
                onLight = ::setLight,
                onGo = go,
                onOpen = { go(it.id) },
                onTogglePin = ::togglePin,
                onWindow = { startActivity(DisplayActivity.focus(this, it.id)) },
            )
        }
    }
}
