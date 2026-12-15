package org.wlinux.app.ui

import android.annotation.SuppressLint
import android.content.Context
import android.content.Intent
import android.os.Bundle
import android.util.Log
import android.view.KeyEvent
import android.view.inputmethod.InputMethodManager
import androidx.activity.ComponentActivity
import androidx.activity.compose.BackHandler
import androidx.activity.compose.setContent
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.viewinterop.AndroidView
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withContext
import org.wlinux.app.Native
import org.wlinux.app.R
import org.wlinux.app.runtime.Machine
import org.wlinux.app.runtime.WlinuxService
import org.wlinux.app.ui.theme.Wl
import org.wlinux.app.ui.theme.WlinuxTheme
import java.util.concurrent.atomic.AtomicInteger
import kotlin.concurrent.thread
import org.wlinux.app.ui.theme.applyLook

/**
 * The Linux display: one SurfaceView the compositor draws into, plus keyboard, extra keys
 * and the desktop-mode app grid. It only attaches and detaches the surface; leaving it
 * never stops apps (they live in WlinuxService). Rotation does not recreate it (configChanges).
 */
class DisplayActivity : ComponentActivity() {
    private val keys = KeySender()
    private lateinit var surface: DisplaySurface
    private var keyboardShown by mutableStateOf(false)
    private var launcherShown by mutableStateOf(false)
    /** Read on start: the mode only changes in Settings, another activity. */
    private var desktopMode by mutableStateOf(false)
    /** Bumped on every stop, ending that start's shell-event thread. */
    private val listenerGeneration = AtomicInteger()
    /** Whether a window was seen since the activity opened: until then an empty window
     *  list just means the app is still starting. */
    @Volatile private var sawWindows = false

    override fun onCreate(savedInstanceState: Bundle?) {
        Wl.load(this)
        applyLook()
        super.onCreate(savedInstanceState)
        surface = DisplaySurface(this, keys)
        setContent { WlinuxTheme { Screen() } }
        if (savedInstanceState == null) handle(intent)
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        handle(intent)
    }

    override fun onStart() {
        super.onStart()
        applyLook() // it may have changed meanwhile
        // Android may restore this activity in a fresh process.
        WlinuxService.start(this)
        if (WlinuxService.state.value == WlinuxService.State.Ready) desktopMode = Native.isDesktopMode()
        val generation = listenerGeneration.incrementAndGet()
        thread(name = "wlinux-shell-events") {
            while (listenerGeneration.get() == generation) {
                when (Native.waitShellEvent(500)) {
                    "open_launcher" -> runOnUiThread { launcherShown = true }
                    "windows_changed" -> windowsChanged()
                    "show_keyboard" -> runOnUiThread { setKeyboard(true) }
                    "new_terminal" -> newTerminal()
                }
            }
        }
    }

    override fun onStop() {
        listenerGeneration.incrementAndGet()
        // Android may end the app while it is not visible: keep Linux's files safe.
        if (Machine.supported(this)) thread { Native.syncLinux() }
        super.onStop()
    }

    /** Listener thread. Phone mode: home once the last window has closed. */
    private fun windowsChanged() {
        if (loadWindows().isNotEmpty()) sawWindows = true
        else if (sawWindows && !Native.isDesktopMode()) runOnUiThread { goHome() }
    }

    private fun goHome() {
        if (isTaskRoot) startActivity(Intent(this, HomeActivity::class.java))
        finish()
    }

    /** Start what the intent asks for (off the main thread: launching may compile a module). */
    private fun handle(intent: Intent) {
        val app = intent.getStringExtra(EXTRA_APP)
        val window = intent.getIntExtra(EXTRA_WINDOW, -1)
        val terminal = intent.getBooleanExtra(EXTRA_TERMINAL, false)
        if (app == null && window < 0 && !terminal) return
        thread(name = "wlinux-launch") {
            // Opened from home before the core finished starting (the Terminal tile is always there).
            val ready = runBlocking { WlinuxService.state.first { it != WlinuxService.State.Starting } }
            val result = if (ready != WlinuxService.State.Ready) -1 else when {
                // Phones that cannot run Linux have the small shell of the .wasm apps.
                terminal -> if (Machine.supported(this)) Machine.open(applicationContext) else Native.openTerminal()
                app != null -> Native.launch(app)
                else -> { Native.focusWindow(window); 0 }
            }
            if (loadWindows().isNotEmpty()) sawWindows = true
            if (result < 0) {
                Log.w(LOG_TAG, "start ${app ?: "terminal"} failed: errno ${-result}")
                val leave = !sawWindows && !Native.isDesktopMode()
                runOnUiThread {
                    toast("Could not start ${app ?: "a terminal"} (error ${-result})")
                    if (leave) goHome()
                }
            }
        }
    }

    /** The "+" after the tabs: another terminal. */
    private fun newTerminal() = thread(name = "wlinux-new-terminal") {
        // Phones that cannot run Linux have the small shell of the .wasm apps.
        val window = if (Machine.supported(this)) Machine.newTerminal(applicationContext) else Native.openTerminal()
        if (window < 0) runOnUiThread { toast("Could not open another terminal") }
    }

    private fun startTile(tile: Tile) {
        when (tile.id) {
            TERMINAL -> handle(terminal(this))
            else -> handle(launch(this, tile.id))
        }
    }

    // Public Activity API; lint trips over androidx.core's @RestrictTo override of it.
    @SuppressLint("RestrictedApi")
    override fun dispatchKeyEvent(event: KeyEvent): Boolean {
        // The overlay's search field types normally; Back and volume stay with Android.
        if (launcherShown || event.keyCode in systemKeys) return super.dispatchKeyEvent(event)
        keys.onKey(event)
        return true
    }

    private fun setKeyboard(show: Boolean) {
        keyboardShown = show
        val imm = getSystemService(InputMethodManager::class.java)
        if (show) {
            surface.requestFocus()
            surface.post { imm.showSoftInput(surface, 0) }
        } else {
            imm.hideSoftInputFromWindow(surface.windowToken, 0)
        }
    }

    @Composable
    private fun Screen() {
        val status by WlinuxService.state.collectAsState()
        LaunchedEffect(status) {
            surface.coreReady = status == WlinuxService.State.Ready
            desktopMode = surface.coreReady && Native.isDesktopMode()
        }
        BackHandler {
            if (launcherShown) launcherShown = false else goHome()
        }
        // safeDrawing includes the keyboard: the surface shrinks above it, keys row on top of it.
        Box(Modifier.fillMaxSize().background(Wl.background).windowInsetsPadding(WindowInsets.safeDrawing)) {
            Column(Modifier.fillMaxSize()) {
                Box(Modifier.weight(1f).fillMaxWidth()) {
                    AndroidView({ surface }, Modifier.fillMaxSize())
                    if (!keyboardShown) {
                        IconButton(
                            { setKeyboard(true) },
                            // Desktop mode: above the compositor's 40dp taskbar and its clock.
                            Modifier.align(Alignment.BottomEnd)
                                .padding(end = 8.dp, bottom = if (desktopMode) 48.dp else 8.dp).size(40.dp)
                                .clip(CircleShape).background(Wl.surface2.copy(alpha = 0.85f)),
                        ) {
                            Icon(painterResource(R.drawable.ic_keyboard), "Show keyboard", tint = Wl.muted)
                        }
                    }
                }
                if (keyboardShown) ExtraKeys(onHide = { setKeyboard(false) })
            }
            if (launcherShown) LauncherOverlay(onClose = { launcherShown = false })
        }
    }

    @Composable
    private fun ExtraKeys(onHide: () -> Unit) {
        Row(
            Modifier.fillMaxWidth().height(48.dp).background(Wl.background).padding(horizontal = 4.dp, vertical = 5.dp),
            horizontalArrangement = Arrangement.spacedBy(3.dp),
        ) {
            ExtraKey("Esc", "Escape") { keys.tap(KeyEvent.KEYCODE_ESCAPE) }
            ExtraKey("Tab", "Tab") { keys.tap(KeyEvent.KEYCODE_TAB) }
            ExtraKey("Ctrl", "Control, applies to the next key", active = keys.ctrl) { keys.ctrl = !keys.ctrl }
            ExtraKey("Alt", "Alt, applies to the next key", active = keys.alt) { keys.alt = !keys.alt }
            ExtraKey("←", "Left") { keys.tap(KeyEvent.KEYCODE_DPAD_LEFT) }
            ExtraKey("↑", "Up") { keys.tap(KeyEvent.KEYCODE_DPAD_UP) }
            ExtraKey("↓", "Down") { keys.tap(KeyEvent.KEYCODE_DPAD_DOWN) }
            ExtraKey("→", "Right") { keys.tap(KeyEvent.KEYCODE_DPAD_RIGHT) }
            ExtraKey("-", "Minus") { keys.text("-") }
            ExtraKey("/", "Slash") { keys.text("/") }
            ExtraKey("|", "Pipe") { keys.text("|") }
            ExtraKey("~", "Tilde") { keys.text("~") }
            Box(
                Modifier.weight(1f).fillMaxHeight().clickable(onClickLabel = "Hide keyboard", onClick = onHide)
                    .semantics { contentDescription = "Hide keyboard" },
                contentAlignment = Alignment.Center,
            ) {
                Icon(painterResource(R.drawable.ic_keyboard), null, Modifier.size(20.dp), tint = Wl.accent)
            }
        }
    }

    @Composable
    private fun RowScope.ExtraKey(label: String, description: String, active: Boolean = false, onClick: () -> Unit) {
        Box(
            Modifier.weight(1f).fillMaxHeight().clip(RoundedCornerShape(10.dp))
                .background(if (active) Wl.button else Wl.surface)
                .clickable(onClick = onClick)
                .semantics { contentDescription = if (active) "$description, on" else description },
            contentAlignment = Alignment.Center,
        ) {
            Text(label, color = if (active) Color.White else Wl.text, fontSize = 13.sp, maxLines = 1)
        }
    }

    /** The desktop-mode app grid, opened from the taskbar's apps button. */
    @Composable
    private fun LauncherOverlay(onClose: () -> Unit) {
        val context = LocalContext.current
        var apps by remember { mutableStateOf(emptyList<AppInfo>()) }
        LaunchedEffect(Unit) { apps = withContext(Dispatchers.IO) { loadApps() } }
        val tiles = remember(apps) { listOf(builtinTiles[0]) + context.appTiles(apps) }
        Box(Modifier.fillMaxSize()) {
            Box(Modifier.fillMaxSize().background(Wl.scrim).clickable(onClickLabel = "Close", onClick = onClose))
            Surface(
                Modifier.align(Alignment.Center).padding(16.dp).widthIn(max = 640.dp).heightIn(max = 560.dp),
                shape = RoundedCornerShape(16.dp),
                color = Wl.surface,
            ) {
                Column {
                    Row(Modifier.fillMaxWidth().padding(start = 16.dp, end = 4.dp, top = 8.dp), verticalAlignment = Alignment.CenterVertically) {
                        Text("Apps", Modifier.weight(1f).semantics { heading() }, style = MaterialTheme.typography.titleLarge)
                        IconButton(onClose) { Icon(painterResource(R.drawable.ic_close), "Close") }
                    }
                    AppGrid(tiles, onOpen = { onClose(); startTile(it) })
                }
            }
        }
    }

    companion object {
        private const val EXTRA_APP = "org.wlinux.app.extra.APP"
        private const val EXTRA_WINDOW = "org.wlinux.app.extra.WINDOW"
        private const val EXTRA_TERMINAL = "org.wlinux.app.extra.TERMINAL"

        private val systemKeys = setOf(
            KeyEvent.KEYCODE_BACK,
            KeyEvent.KEYCODE_VOLUME_UP,
            KeyEvent.KEYCODE_VOLUME_DOWN,
            KeyEvent.KEYCODE_VOLUME_MUTE,
            KeyEvent.KEYCODE_POWER,
        )

        fun launch(context: Context, app: String): Intent = Intent(context, DisplayActivity::class.java).putExtra(EXTRA_APP, app)
        fun terminal(context: Context): Intent = Intent(context, DisplayActivity::class.java).putExtra(EXTRA_TERMINAL, true)
        fun focus(context: Context, window: Int): Intent = Intent(context, DisplayActivity::class.java).putExtra(EXTRA_WINDOW, window)
    }
}
