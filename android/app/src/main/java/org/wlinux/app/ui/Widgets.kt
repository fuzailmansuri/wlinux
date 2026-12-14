package org.wlinux.app.ui

import android.content.Context
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.util.LruCache
import androidx.annotation.DrawableRes
import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.grid.GridCells
import androidx.compose.foundation.lazy.grid.LazyVerticalGrid
import androidx.compose.foundation.lazy.grid.items
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import org.wlinux.app.R
import org.wlinux.app.ui.theme.Wl
import java.io.File

/** Something the launcher shows: an installed app, or a built-in tile (id starting with '@'). */
data class Tile(val id: String, val title: String, val icon: File? = null, @param:DrawableRes val builtin: Int = 0)

const val TERMINAL = "@terminal"
const val GET_APPS = "@get"
const val CODE = "@code"
const val FILES = "@files"
const val SETTINGS = "@settings"

val builtinTiles = listOf(
    Tile(TERMINAL, "Terminal", builtin = R.drawable.ic_terminal),
    Tile(GET_APPS, "Get apps", builtin = R.drawable.ic_import),
    Tile(CODE, "Code", builtin = R.drawable.ic_code),
    Tile(FILES, "Files", builtin = R.drawable.ic_folder),
    Tile(SETTINGS, "Settings", builtin = R.drawable.ic_settings),
)

fun Context.appTiles(apps: List<AppInfo>): List<Tile> =
    apps.filter { it.launcher }.map { Tile(it.name, it.title, appIcon(it)) }

/** Decode an image no larger than about [max] pixels per side. Blocking. */
fun decodeScaled(file: File, max: Int): Bitmap? {
    val bounds = BitmapFactory.Options().apply { inJustDecodeBounds = true }
    BitmapFactory.decodeFile(file.path, bounds)
    if (bounds.outWidth <= 0 || bounds.outHeight <= 0) return null
    var sample = 1
    while (bounds.outWidth / sample > max || bounds.outHeight / sample > max) sample *= 2
    return BitmapFactory.decodeFile(file.path, BitmapFactory.Options().apply { inSampleSize = sample })
}

private val iconCache = LruCache<String, ImageBitmap>(128)

private fun loadIcon(file: File): ImageBitmap? = iconCache[file.path]
    ?: decodeScaled(file, 192)?.asImageBitmap()?.also { iconCache.put(file.path, it) }

/** An app icon from the rootfs, a built-in icon, or the title's first letter. Decorative:
 *  the caller labels it. */
@Composable
fun TileIcon(tile: Tile, size: Dp = 56.dp, highlighted: Boolean = false) {
    val bitmap by produceState<ImageBitmap?>(null, tile.icon) {
        value = tile.icon?.let { withContext(Dispatchers.IO) { loadIcon(it) } }
    }
    Box(
        Modifier.size(size).clip(RoundedCornerShape(size / 4))
            .background(if (highlighted) Wl.accent else Wl.surface2),
        contentAlignment = Alignment.Center,
    ) {
        val b = bitmap
        val tint = if (highlighted) Wl.background else Wl.accent
        when {
            b != null -> Image(b, null, Modifier.fillMaxSize())
            tile.builtin != 0 -> Icon(painterResource(tile.builtin), null, Modifier.size(size / 2), tint = tint)
            else -> Text(
                tile.title.take(1).uppercase(),
                color = tint,
                fontSize = (size.value * 0.45f).sp,
                fontWeight = FontWeight.Medium,
            )
        }
    }
}

/** Icon and label; tap opens, long-press (if given) pins or unpins. */
@OptIn(ExperimentalFoundationApi::class)
@Composable
fun TileButton(tile: Tile, onOpen: (Tile) -> Unit, modifier: Modifier = Modifier, onLongPress: ((Tile) -> Unit)? = null) {
    Column(
        modifier.clip(RoundedCornerShape(12.dp))
            .combinedClickable(
                onLongClickLabel = if (onLongPress != null) "Pin or unpin" else null,
                onLongClick = onLongPress?.let { { it(tile) } },
                onClick = { onOpen(tile) },
            )
            .padding(8.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
    ) {
        TileIcon(tile)
        Text(
            tile.title,
            Modifier.padding(top = 6.dp),
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
            style = MaterialTheme.typography.bodySmall,
        )
    }
}

/** The app grid with a search field (home drawer and the desktop-mode overlay). */
@Composable
fun AppGrid(tiles: List<Tile>, onOpen: (Tile) -> Unit, modifier: Modifier = Modifier, onLongPress: ((Tile) -> Unit)? = null) {
    var query by rememberSaveable { mutableStateOf("") }
    val q = query.trim()
    val shown = tiles.filter { q.isEmpty() || it.title.contains(q, true) || it.id.contains(q, true) }
    Column(modifier) {
        OutlinedTextField(
            query,
            { query = it },
            Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 8.dp),
            placeholder = { Text("Search apps") },
            leadingIcon = { Icon(painterResource(R.drawable.ic_search), null) },
            singleLine = true,
        )
        if (shown.isEmpty()) {
            Text("No apps found", Modifier.padding(24.dp), color = Wl.muted)
        }
        LazyVerticalGrid(
            GridCells.Adaptive(88.dp),
            contentPadding = PaddingValues(8.dp),
            verticalArrangement = Arrangement.spacedBy(4.dp),
        ) {
            items(shown, key = { it.id }) { TileButton(it, onOpen, onLongPress = onLongPress) }
        }
    }
}

/** A plain top bar: back button, title, actions. Insets are the caller's. */
@Composable
fun TopBar(title: String, onBack: () -> Unit, actions: @Composable RowScope.() -> Unit = {}) {
    Row(Modifier.fillMaxWidth().height(56.dp).padding(horizontal = 4.dp), verticalAlignment = Alignment.CenterVertically) {
        IconButton(onBack) { Icon(painterResource(R.drawable.ic_back), "Back") }
        Text(
            title,
            Modifier.weight(1f).padding(start = 8.dp).semantics { heading() },
            style = MaterialTheme.typography.titleLarge,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
        )
        actions()
    }
}

@Composable
fun SectionHeader(text: String) {
    Text(
        text,
        Modifier.padding(start = 16.dp, top = 24.dp, bottom = 8.dp).semantics { heading() },
        color = Wl.accent,
        style = MaterialTheme.typography.labelLarge,
    )
}
