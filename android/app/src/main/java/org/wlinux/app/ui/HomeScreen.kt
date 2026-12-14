package org.wlinux.app.ui

import android.content.Context
import android.text.format.DateFormat
import androidx.activity.compose.BackHandler
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.slideInHorizontally
import androidx.compose.animation.slideInVertically
import androidx.compose.animation.slideOutHorizontally
import androidx.compose.animation.slideOutVertically
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.detectHorizontalDragGestures
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxScope
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.WindowInsetsSides
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.only
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.systemGestureExclusion
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.FilledTonalButton
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import org.wlinux.app.Native
import org.wlinux.app.R
import org.wlinux.app.runtime.Machine
import org.wlinux.app.runtime.WlinuxService
import org.wlinux.app.ui.theme.Wl
import java.util.Locale

private enum class Panel { NONE, LAUNCHER, DRAWER, TASKS }

@Composable
fun HomeScreen(
    apps: List<AppInfo>,
    desktop: Boolean,
    status: WlinuxService.State,
    pinned: Set<String>,
    onOpen: (Tile) -> Unit,
    onTogglePin: (Tile) -> Unit,
    onWindow: (WindowInfo) -> Unit,
) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    val builtin = builtinTiles.filter { it.id != GET_APPS || Machine.supported(context) }
    val tiles = remember(apps) { builtin + context.appTiles(apps) }
    val pinnedTiles = tiles.filter { it.id in pinned }
    var panel by rememberSaveable { mutableStateOf(Panel.NONE) }
    var windows by remember { mutableStateOf(emptyList<WindowInfo>()) }
    var windowReloads by remember { mutableIntStateOf(0) }
    LaunchedEffect(panel, windowReloads) {
        if (panel == Panel.LAUNCHER || panel == Panel.TASKS) windows = withContext(Dispatchers.IO) { loadWindows() }
    }
    BackHandler(panel != Panel.NONE) { panel = Panel.NONE }
    val open: (Tile) -> Unit = { panel = Panel.NONE; onOpen(it) }
    val switchTo: (WindowInfo) -> Unit = { panel = Panel.NONE; onWindow(it) }

    Box(Modifier.fillMaxSize().background(Wl.background)) {
        Column(Modifier.fillMaxSize().windowInsetsPadding(WindowInsets.safeDrawing)) {
            IndicatorBar(desktop, onTasks = { panel = Panel.TASKS }, onSettings = { open(builtinTiles.last()) })
            Column(
                Modifier.weight(1f).fillMaxWidth().verticalScroll(rememberScrollState()).padding(horizontal = 24.dp),
                horizontalAlignment = Alignment.CenterHorizontally,
            ) {
                Spacer(Modifier.height(32.dp))
                Clock()
                StatusLine(status)
                Spacer(Modifier.height(32.dp))
                PinnedTiles(pinnedTiles, open, onTogglePin)
            }
            FilledTonalButton({ panel = Panel.DRAWER }, Modifier.align(Alignment.CenterHorizontally).padding(16.dp)) {
                Icon(painterResource(R.drawable.ic_apps), null, Modifier.size(18.dp))
                Spacer(Modifier.width(8.dp))
                Text("All apps")
            }
        }
        EdgeHandle(left = true, "Open the launcher bar") { panel = Panel.LAUNCHER }
        EdgeHandle(left = false, "Open the task switcher") { panel = Panel.TASKS }

        AnimatedVisibility(panel == Panel.LAUNCHER || panel == Panel.TASKS, enter = fadeIn(), exit = fadeOut()) {
            Box(Modifier.fillMaxSize().background(Wl.scrim).clickable(onClickLabel = "Close") { panel = Panel.NONE })
        }
        AnimatedVisibility(
            panel == Panel.LAUNCHER,
            Modifier.align(Alignment.CenterStart),
            enter = slideInHorizontally { -it },
            exit = slideOutHorizontally { -it },
        ) {
            LauncherBar(pinnedTiles, windows, onApps = { panel = Panel.DRAWER }, onOpen = open, onWindow = switchTo)
        }
        AnimatedVisibility(
            panel == Panel.TASKS,
            Modifier.align(Alignment.CenterEnd),
            enter = slideInHorizontally { it },
            exit = slideOutHorizontally { it },
        ) {
            TaskSwitcher(windows, onWindow = switchTo, onClose = { w ->
                scope.launch {
                    withContext(Dispatchers.IO) { Native.closeWindow(w.id) }
                    delay(300) // closing is a request to the app: give it a moment
                    windowReloads++
                }
            })
        }
        AnimatedVisibility(panel == Panel.DRAWER, enter = slideInVertically { it }, exit = slideOutVertically { it }) {
            Drawer(tiles, open, onTogglePin, onClose = { panel = Panel.NONE })
        }
    }
}

@Composable
private fun rememberNow(): Long {
    val now by produceState(System.currentTimeMillis()) {
        while (true) {
            delay(60_000 - System.currentTimeMillis() % 60_000)
            value = System.currentTimeMillis()
        }
    }
    return now
}

private fun format(skeleton: String, time: Long): String =
    DateFormat.format(DateFormat.getBestDateTimePattern(Locale.getDefault(), skeleton), time).toString()

private fun timeSkeleton(context: Context) = if (DateFormat.is24HourFormat(context)) "Hm" else "hm"

@Composable
private fun IndicatorBar(desktop: Boolean, onTasks: () -> Unit, onSettings: () -> Unit) {
    val context = LocalContext.current
    val now = rememberNow()
    Row(Modifier.fillMaxWidth().height(48.dp).padding(start = 16.dp, end = 4.dp), verticalAlignment = Alignment.CenterVertically) {
        Text("wlinux", color = Wl.muted, style = MaterialTheme.typography.labelLarge)
        if (desktop) {
            Icon(
                painterResource(R.drawable.ic_desktop),
                "Desktop mode is on",
                Modifier.padding(start = 8.dp).size(16.dp),
                tint = Wl.accent,
            )
        }
        Spacer(Modifier.weight(1f))
        Text(format(timeSkeleton(context), now), Modifier.padding(end = 4.dp), style = MaterialTheme.typography.labelLarge)
        IconButton(onTasks) { Icon(painterResource(R.drawable.ic_tasks), "Running apps") }
        IconButton(onSettings) { Icon(painterResource(R.drawable.ic_settings), "Settings") }
    }
}

@Composable
private fun Clock() {
    val context = LocalContext.current
    val now = rememberNow()
    Column(Modifier.semantics(mergeDescendants = true) {}, horizontalAlignment = Alignment.CenterHorizontally) {
        Text(format(timeSkeleton(context), now), fontSize = 72.sp, fontWeight = FontWeight.Light)
        Text(format("EEEEMMMMd", now), color = Wl.muted, style = MaterialTheme.typography.titleMedium)
    }
}

@Composable
private fun StatusLine(status: WlinuxService.State) {
    when (status) {
        WlinuxService.State.Starting -> Text("Starting…", Modifier.padding(top = 16.dp), color = Wl.muted)
        is WlinuxService.State.Failed ->
            Text("Could not start: ${status.message}", Modifier.padding(top = 16.dp), color = Wl.danger)
        WlinuxService.State.Ready -> {}
    }
}

@Composable
private fun PinnedTiles(tiles: List<Tile>, onOpen: (Tile) -> Unit, onTogglePin: (Tile) -> Unit) {
    if (tiles.isEmpty()) {
        Text("Long-press an app in All apps to pin it here.", color = Wl.muted)
        return
    }
    BoxWithConstraints(Modifier.fillMaxWidth()) {
        val columns = (maxWidth / 96.dp).toInt().coerceAtLeast(1)
        Column {
            tiles.chunked(columns).forEach { row ->
                Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.Center) {
                    row.forEach { TileButton(it, onOpen, Modifier.width(96.dp), onTogglePin) }
                }
            }
        }
    }
}

/** A visible handle on a screen edge: tap it or swipe inwards from it. Excluded from the
 *  system back gesture so the swipe reaches us. */
@Composable
private fun BoxScope.EdgeHandle(left: Boolean, label: String, onOpen: () -> Unit) {
    val open by rememberUpdatedState(onOpen)
    Box(
        Modifier.align(if (left) Alignment.CenterStart else Alignment.CenterEnd)
            .windowInsetsPadding(WindowInsets.safeDrawing.only(WindowInsetsSides.Horizontal))
            .width(24.dp)
            .height(160.dp)
            .systemGestureExclusion()
            .pointerInput(left) {
                val threshold = 40.dp.toPx()
                var total = 0f
                detectHorizontalDragGestures(onDragStart = { total = 0f }) { _, dx ->
                    total += dx
                    if (left && total > threshold || !left && total < -threshold) {
                        total = Float.NaN // once per swipe
                        open()
                    }
                }
            }
            .clickable(onClickLabel = label) { open() }
            .semantics { contentDescription = label },
        contentAlignment = if (left) Alignment.CenterStart else Alignment.CenterEnd,
    ) {
        Box(
            Modifier.padding(horizontal = 4.dp).width(4.dp).height(56.dp)
                .clip(RoundedCornerShape(2.dp)).background(Wl.muted.copy(alpha = 0.5f))
        )
    }
}

@Composable
private fun LauncherBar(
    pinned: List<Tile>,
    windows: List<WindowInfo>,
    onApps: () -> Unit,
    onOpen: (Tile) -> Unit,
    onWindow: (WindowInfo) -> Unit,
) {
    Surface(Modifier.fillMaxHeight(), color = Wl.surface) {
        Column(
            Modifier.windowInsetsPadding(WindowInsets.safeDrawing.only(WindowInsetsSides.Vertical + WindowInsetsSides.Start))
                .width(80.dp)
                .verticalScroll(rememberScrollState())
                .padding(vertical = 12.dp),
            horizontalAlignment = Alignment.CenterHorizontally,
            verticalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            BarItem(Tile("@all", "All apps", builtin = R.drawable.ic_apps), onClick = onApps)
            pinned.forEach { tile -> BarItem(tile) { onOpen(tile) } }
            if (windows.isNotEmpty()) {
                HorizontalDivider(Modifier.width(40.dp), color = Wl.surface2)
                windows.forEach { w ->
                    BarItem(Tile("#${w.id}", windowTitle(w)), highlighted = w.focused) { onWindow(w) }
                }
            }
        }
    }
}

private fun windowTitle(w: WindowInfo) = w.title.ifBlank { "Window ${w.id}" }

@Composable
private fun BarItem(tile: Tile, highlighted: Boolean = false, onClick: () -> Unit) {
    Box(
        Modifier.clip(RoundedCornerShape(12.dp))
            .clickable(onClick = onClick)
            .semantics { contentDescription = tile.title }
            .padding(4.dp)
    ) {
        TileIcon(tile, 48.dp, highlighted)
    }
}

@Composable
private fun TaskSwitcher(windows: List<WindowInfo>, onWindow: (WindowInfo) -> Unit, onClose: (WindowInfo) -> Unit) {
    Surface(Modifier.fillMaxHeight().widthIn(max = 360.dp).fillMaxWidth(0.9f), color = Wl.surface) {
        Column(
            Modifier.windowInsetsPadding(WindowInsets.safeDrawing.only(WindowInsetsSides.Vertical + WindowInsetsSides.End))
                .padding(16.dp)
        ) {
            Text(
                "Running",
                Modifier.padding(bottom = 12.dp).semantics { heading() },
                style = MaterialTheme.typography.titleLarge,
            )
            if (windows.isEmpty()) Text("Nothing is running.", color = Wl.muted)
            LazyColumn(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                items(windows, key = { it.id }) { w ->
                    val title = windowTitle(w)
                    Row(
                        Modifier.fillMaxWidth().clip(RoundedCornerShape(12.dp))
                            .background(if (w.focused) Wl.surface2 else Wl.background)
                            .clickable(onClickLabel = "Switch to $title") { onWindow(w) }
                            .padding(12.dp),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        TileIcon(Tile("#${w.id}", title), 40.dp, w.focused)
                        Column(Modifier.weight(1f).padding(horizontal = 12.dp)) {
                            Text(title, maxLines = 1, overflow = TextOverflow.Ellipsis)
                            Text(
                                if (w.owner == 0) "Terminal" else "process ${w.owner}", // terminals have owner 0
                                color = Wl.muted,
                                style = MaterialTheme.typography.bodySmall,
                            )
                        }
                        IconButton({ onClose(w) }) {
                            Icon(painterResource(R.drawable.ic_close), "Close $title", tint = Wl.danger)
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun Drawer(tiles: List<Tile>, onOpen: (Tile) -> Unit, onTogglePin: (Tile) -> Unit, onClose: () -> Unit) {
    // A Surface also stops taps reaching the home screen underneath.
    Surface(Modifier.fillMaxSize(), color = Wl.background) {
        Column(Modifier.windowInsetsPadding(WindowInsets.safeDrawing)) {
            Row(Modifier.fillMaxWidth().padding(start = 16.dp, end = 4.dp, top = 8.dp), verticalAlignment = Alignment.CenterVertically) {
                Text("All apps", Modifier.weight(1f).semantics { heading() }, style = MaterialTheme.typography.titleLarge)
                IconButton(onClose) { Icon(painterResource(R.drawable.ic_close), "Close") }
            }
            AppGrid(tiles, onOpen, Modifier.fillMaxSize(), onLongPress = onTogglePin)
        }
    }
}
