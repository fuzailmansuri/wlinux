package org.wlinux.app.ui

import android.content.Context
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.util.LruCache
import androidx.annotation.DrawableRes
import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.lazy.grid.GridCells
import androidx.compose.foundation.lazy.grid.LazyVerticalGrid
import androidx.compose.foundation.lazy.grid.items
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.OutlinedTextFieldDefaults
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
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.Role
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
import org.wlinux.app.runtime.Machine
import org.wlinux.app.ui.theme.Wl
import java.io.File

/** Something the launcher shows: an installed app, or a built-in tile (id starting with '@').
 *  [logo]: a program's own logo, in its colours. */
data class Tile(val id: String, val title: String, val icon: File? = null, @param:DrawableRes val builtin: Int = 0, val color: Color = Color(0xFF55555C), @param:DrawableRes val logo: Int = 0)

const val TERMINAL = "@terminal"
const val AI = "@ai"
const val GET_APPS = "@get"
const val CODE = "@code"
const val FILES = "@files"
const val SETTINGS = "@settings"

val builtinTiles = listOf(
    Tile(TERMINAL, "Terminal", builtin = R.drawable.ic_terminal, color = Color(0xFF2B2B2F)),
    Tile(AI, "AI Studio", builtin = R.drawable.ic_ai),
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

/** For the letters of programs: each has always the same one. */
private val letterColors = listOf(0xFF3B82F6, 0xFF2E9E5B, 0xFFE8722A, 0xFFD9413B, 0xFF1799A8, 0xFFC98A12).map { Color(it) }

fun letterTile(id: String, title: String) = Tile(id, title, color = letterColors[id.sumOf { it.code } % letterColors.size])

/** Rows that belong together, in a card, with a line between them: each row is drawn on
 *  [Wl.surface] ([cardRow]) and the gaps show the outline colour. */
@Composable
fun Group(modifier: Modifier = Modifier, content: @Composable ColumnScope.() -> Unit) {
    Column(
        modifier.fillMaxWidth().clip(RoundedCornerShape(16.dp)).background(Wl.outline),
        verticalArrangement = Arrangement.spacedBy(1.dp),
        content = content,
    )
}

/** The background of a row in a [Group]. */
fun Modifier.cardRow() = fillMaxWidth().background(Wl.surface)

/** A title and its rows, in a card. */
@Composable
fun Section(title: String, rows: @Composable ColumnScope.() -> Unit) {
    SectionHeader(title)
    Group(Modifier.padding(horizontal = 12.dp), rows)
}

/** An app icon from the rootfs, a built-in icon, a logo (on white, as logos are made for
 *  it), or the title's first letter, on a rounded square. Decorative: the caller labels it. */
@Composable
fun TileIcon(tile: Tile, size: Dp = 56.dp, highlighted: Boolean = false) {
    val bitmap by produceState<ImageBitmap?>(null, tile.icon) {
        value = tile.icon?.let { withContext(Dispatchers.IO) { loadIcon(it) } }
    }
    val shape = RoundedCornerShape(size * 0.3f)
    val letter = bitmap == null && tile.builtin == 0 && tile.logo == 0
    Box(
        Modifier.size(size).clip(shape)
            .background(if (letter) tile.color else if (tile.logo != 0) Color.White else Wl.surface2)
            .then(
                if (highlighted) Modifier.border(2.dp, Wl.accent, shape)
                else if (tile.logo != 0) Modifier.border(1.dp, Wl.outline, shape)
                else Modifier,
            ),
        contentAlignment = Alignment.Center,
    ) {
        val b = bitmap
        when {
            b != null -> Image(b, null, Modifier.size(size * 0.7f))
            tile.builtin != 0 -> Icon(painterResource(tile.builtin), null, Modifier.size(size / 2), tint = Wl.icon)
            tile.logo != 0 -> Image(painterResource(tile.logo), null, Modifier.size(size * 0.62f))
            else -> Text(
                tile.title.take(1).uppercase(),
                color = Color.White,
                fontSize = (size.value * 0.42f).sp,
                fontWeight = FontWeight.SemiBold,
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
            shape = RoundedCornerShape(16.dp),
            colors = OutlinedTextFieldDefaults.colors(
                focusedContainerColor = Wl.surface,
                unfocusedContainerColor = Wl.surface,
                unfocusedBorderColor = Color.Transparent,
            ),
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
            fontWeight = FontWeight.SemiBold,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
        )
        actions()
    }
}

/** The top bar of a screen of the [NavBar]: its icon instead of a back button. */
@Composable
fun TabBar(title: String, @DrawableRes icon: Int, actions: @Composable RowScope.() -> Unit = {}) {
    Row(Modifier.fillMaxWidth().height(64.dp).padding(start = 16.dp, end = 4.dp), verticalAlignment = Alignment.CenterVertically) {
        Icon(painterResource(icon), null, Modifier.size(30.dp), tint = Wl.accent)
        Text(
            title,
            Modifier.weight(1f).padding(start = 14.dp).semantics { heading() },
            style = MaterialTheme.typography.titleLarge,
            fontWeight = FontWeight.SemiBold,
            maxLines = 1,
        )
        actions()
    }
}

const val HOME = "@home"

/** Home, Terminal, Get apps and Settings, at the bottom of those screens. */
@Composable
fun NavBar(current: String, onGo: (String) -> Unit) {
    val context = LocalContext.current
    val items = listOf(
        Triple(HOME, "Home", R.drawable.ic_home),
        Triple(TERMINAL, "Terminal", R.drawable.ic_terminal),
        Triple(AI, "AI", R.drawable.ic_ai),
        Triple(GET_APPS, "Get apps", R.drawable.ic_import),
        Triple(SETTINGS, "Settings", R.drawable.ic_settings),
    ).filter { it.first != GET_APPS || Machine.supported(context) }
    Column(Modifier.fillMaxWidth().background(Wl.background)) {
        HorizontalDivider(color = Wl.outline)
        Row(Modifier.fillMaxWidth().height(68.dp)) {
            items.forEach { (id, label, icon) ->
                val here = id == current
                val color = if (here) Wl.accent else Wl.muted
                Column(
                    Modifier.weight(1f).fillMaxHeight()
                        .selectable(here, role = Role.Tab) { if (!here) onGo(id) },
                    horizontalAlignment = Alignment.CenterHorizontally,
                    verticalArrangement = Arrangement.Center,
                ) {
                    Icon(painterResource(icon), null, Modifier.size(24.dp), tint = color)
                    Text(label, color = color, style = MaterialTheme.typography.labelMedium, modifier = Modifier.padding(top = 2.dp))
                    Box(Modifier.padding(top = 4.dp).width(36.dp).height(3.dp).clip(CircleShape).background(if (here) Wl.accent else Color.Transparent))
                }
            }
        }
    }
}

@Composable
private fun SectionHeader(text: String) {
    Text(
        text,
        Modifier.padding(start = 20.dp, top = 24.dp, bottom = 10.dp).semantics { heading() },
        style = MaterialTheme.typography.titleMedium,
        fontWeight = FontWeight.SemiBold,
    )
}
