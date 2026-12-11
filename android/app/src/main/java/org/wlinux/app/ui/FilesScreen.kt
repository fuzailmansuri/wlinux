package org.wlinux.app.ui

import android.content.Context
import android.content.Intent
import android.net.Uri
import android.text.format.Formatter
import androidx.activity.compose.BackHandler
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Box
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
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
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
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.core.content.FileProvider
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import org.wlinux.app.R
import org.wlinux.app.runtime.Rootfs
import org.wlinux.app.ui.theme.Wl
import java.io.File
import java.io.IOException
import java.text.DateFormat
import java.util.Date

/** A listed file. [link] marks symbolic links: guest apps can create them, so they are
 *  never followed (opened, entered, shared or recursed into), only renamed or deleted. */
private class Entry(val file: File, val dir: Boolean, val link: Boolean, val size: Long, val modified: Long)

private sealed interface FileDialog {
    data object NewFolder : FileDialog
    data class Rename(val file: File) : FileDialog
    data class Delete(val entry: Entry) : FileDialog
}

private val imageExtensions = setOf("png", "jpg", "jpeg", "gif", "webp", "bmp")
private const val MAX_TEXT_BYTES = 512 * 1024

private fun isLink(f: File): Boolean = try {
    f.canonicalFile != File(f.parentFile!!.canonicalFile, f.name)
} catch (e: IOException) {
    true
}

/** Whether [f] still lies inside [home]: a folder entered earlier, or a listed file,
 *  may since have been swapped for a link (to /bin, or out of the rootfs) by a guest app. */
private fun inHome(f: File, home: File): Boolean = try {
    val h = home.canonicalPath
    f.canonicalPath.let { it == h || it.startsWith("$h/") }
} catch (e: IOException) {
    false
}

private fun listDir(dir: File): List<Entry> = dir.listFiles().orEmpty()
    .map { f ->
        val link = isLink(f)
        Entry(f, f.isDirectory && !link, link, f.length(), f.lastModified())
    }
    .sortedWith(compareBy({ !it.dir }, { it.file.name.lowercase() }))

/** Delete without following links (a link to a folder removes only the link). */
private fun deleteTree(f: File): Boolean {
    if (!isLink(f) && f.isDirectory) f.listFiles().orEmpty().forEach { deleteTree(it) }
    return f.delete()
}

/** [name] in [dir], with " (2)", " (3)"... added if it is taken. */
private fun freeName(dir: File, name: String): File {
    var f = File(dir, name)
    val base = name.substringBeforeLast('.')
    val ext = name.substring(base.length)
    var n = 2
    while (f.exists()) f = File(dir, "$base (${n++})$ext")
    return f
}

private fun Context.shareFile(f: File) {
    val uri = try {
        FileProvider.getUriForFile(this, "$packageName.files", f)
    } catch (e: IllegalArgumentException) {
        toast("Sharing is not available for this file")
        return
    }
    val send = Intent(Intent.ACTION_SEND)
        .setType(contentResolver.getType(uri) ?: "application/octet-stream")
        .putExtra(Intent.EXTRA_STREAM, uri)
        .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
    startActivity(Intent.createChooser(send, "Share ${f.name}"))
}

@Composable
fun FilesScreen(onBack: () -> Unit) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    val home = remember { Rootfs.home(context) }
    var dirPath by rememberSaveable { mutableStateOf(home.path) }
    val dir = File(dirPath)
    var viewing by remember { mutableStateOf<File?>(null) }
    var entries by remember { mutableStateOf(emptyList<Entry>()) }
    var reloads by remember { mutableIntStateOf(0) }
    var dialog by remember { mutableStateOf<FileDialog?>(null) }
    var exporting by remember { mutableStateOf<File?>(null) }
    LaunchedEffect(dirPath, reloads) {
        val listed = withContext(Dispatchers.IO) { if (inHome(dir, home)) listDir(dir) else null }
        if (listed == null) dirPath = home.path else entries = listed
    }

    /** Run a blocking file operation in [dir], report failures, then refresh the list. */
    fun io(failure: String, op: () -> Unit) {
        scope.launch {
            val ok = withContext(Dispatchers.IO) {
                try {
                    if (!inHome(dir, home)) throw IOException("$dir left home")
                    op(); true
                } catch (e: Exception) {
                    false
                }
            }
            if (!ok) context.toast(failure)
            reloads++
        }
    }

    val importer = rememberLauncherForActivityResult(ActivityResultContracts.OpenMultipleDocuments()) { uris: List<Uri> ->
        if (uris.isNotEmpty()) io("Could not import every file") {
            uris.forEach { context.copyIn(it, freeName(dir, context.displayName(it))) }
        }
    }
    val exporter = rememberLauncherForActivityResult(ActivityResultContracts.CreateDocument("application/octet-stream")) { uri ->
        val f = exporting
        exporting = null
        if (uri != null && f != null) io("Could not export ${f.name}") {
            if (!inHome(f, home)) throw IOException("$f left home")
            val out = context.contentResolver.openOutputStream(uri) ?: throw IOException("cannot open $uri")
            out.use { o -> f.inputStream().use { it.copyTo(o) } }
        }
    }

    val v = viewing
    if (v != null) {
        FileViewer(v, home, onBack = { viewing = null })
        return
    }
    BackHandler { if (dir == home) onBack() else dirPath = dir.parent ?: home.path }

    Column(Modifier.fillMaxSize().background(Wl.background).windowInsetsPadding(WindowInsets.safeDrawing)) {
        val title = if (dir == home) "Home" else "~/" + dir.relativeTo(home).path
        TopBar(title, onBack = { if (dir == home) onBack() else dirPath = dir.parent ?: home.path }) {
            IconButton({ dialog = FileDialog.NewFolder }) { Icon(painterResource(R.drawable.ic_add), "New folder") }
            IconButton({ importer.launch(arrayOf("*/*")) }) { Icon(painterResource(R.drawable.ic_import), "Import files") }
        }
        if (entries.isEmpty()) Text("This folder is empty.", Modifier.padding(16.dp), color = Wl.muted)
        LazyColumn(Modifier.fillMaxSize()) {
            items(entries, key = { it.file.name }) { e ->
                FileRow(
                    e,
                    onOpen = {
                        when {
                            e.link -> context.toast("${e.file.name} is a link; links are not opened here")
                            e.dir -> dirPath = e.file.path
                            else -> viewing = e.file
                        }
                    },
                    onRename = { dialog = FileDialog.Rename(e.file) },
                    onDelete = { dialog = FileDialog.Delete(e) },
                    onExport = { exporting = e.file; exporter.launch(e.file.name) },
                    onShare = { context.shareFile(e.file) },
                )
            }
        }
    }

    when (val d = dialog) {
        null -> {}
        FileDialog.NewFolder -> NameDialog("New folder", "", onDismiss = { dialog = null }) { name ->
            dialog = null
            io("Could not create $name") { if (!File(dir, name).mkdir()) throw IOException() }
        }
        is FileDialog.Rename -> NameDialog("Rename", d.file.name, onDismiss = { dialog = null }) { name ->
            dialog = null
            io("Could not rename to $name") {
                val target = File(dir, name)
                if (target.exists() || !d.file.renameTo(target)) throw IOException()
            }
        }
        is FileDialog.Delete -> AlertDialog(
            onDismissRequest = { dialog = null },
            title = { Text("Delete ${d.entry.file.name}?") },
            text = { Text(if (d.entry.dir) "The folder and everything in it will be deleted." else "The file will be deleted.") },
            confirmButton = {
                TextButton({
                    dialog = null
                    io("Could not delete ${d.entry.file.name}") { if (!deleteTree(d.entry.file)) throw IOException() }
                }) { Text("Delete", color = Wl.danger) }
            },
            dismissButton = { TextButton({ dialog = null }) { Text("Cancel") } },
        )
    }
}

@Composable
private fun FileRow(e: Entry, onOpen: () -> Unit, onRename: () -> Unit, onDelete: () -> Unit, onExport: () -> Unit, onShare: () -> Unit) {
    val context = LocalContext.current
    var menu by remember { mutableStateOf(false) }
    val detail = when {
        e.link -> "Link"
        e.dir -> "Folder"
        else -> Formatter.formatShortFileSize(context, e.size) + " · " +
            DateFormat.getDateTimeInstance(DateFormat.MEDIUM, DateFormat.SHORT).format(Date(e.modified))
    }
    Row(
        Modifier.fillMaxWidth().clickable(onClickLabel = if (e.dir) "Open folder" else "Open", onClick = onOpen)
            .padding(start = 16.dp, end = 4.dp, top = 6.dp, bottom = 6.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Icon(
            painterResource(if (e.dir) R.drawable.ic_folder else R.drawable.ic_file),
            null,
            tint = if (e.dir) Wl.accent else Wl.muted,
        )
        Column(Modifier.weight(1f).padding(horizontal = 16.dp)) {
            Text(e.file.name, maxLines = 1, overflow = TextOverflow.Ellipsis)
            Text(detail, color = Wl.muted, style = MaterialTheme.typography.bodySmall)
        }
        Box {
            IconButton({ menu = true }) { Icon(painterResource(R.drawable.ic_more), "Actions for ${e.file.name}") }
            DropdownMenu(menu, { menu = false }) {
                DropdownMenuItem({ Text("Rename") }, { menu = false; onRename() })
                if (!e.dir && !e.link) {
                    DropdownMenuItem({ Text("Export…") }, { menu = false; onExport() })
                    DropdownMenuItem({ Text("Share…") }, { menu = false; onShare() })
                }
                DropdownMenuItem({ Text("Delete", color = Wl.danger) }, { menu = false; onDelete() })
            }
        }
    }
}

@Composable
private fun NameDialog(title: String, initial: String, onDismiss: () -> Unit, onConfirm: (String) -> Unit) {
    var name by remember { mutableStateOf(initial) }
    val valid = safeName(name) != null
    AlertDialog(
        onDismissRequest = onDismiss,
        title = { Text(title) },
        text = {
            OutlinedTextField(
                name,
                { name = it },
                singleLine = true,
                label = { Text("Name") },
                isError = name.isNotEmpty() && !valid,
            )
        },
        confirmButton = { TextButton({ onConfirm(safeName(name)!!) }, enabled = valid) { Text("OK") } },
        dismissButton = { TextButton(onDismiss) { Text("Cancel") } },
    )
}

private sealed interface Preview {
    data object Loading : Preview
    data class Image(val bitmap: ImageBitmap) : Preview
    data class Lines(val lines: List<String>) : Preview
    data object Unsupported : Preview
}

private fun loadPreview(f: File): Preview {
    if (f.extension.lowercase() in imageExtensions) {
        return decodeScaled(f, 2048)?.let { Preview.Image(it.asImageBitmap()) } ?: Preview.Unsupported
    }
    val bytes = f.inputStream().use { input -> input.readNBytesCompat(MAX_TEXT_BYTES) }
    if (bytes.take(4096).any { it == 0.toByte() }) return Preview.Unsupported // binary
    return Preview.Lines(String(bytes, Charsets.UTF_8).lines())
}

/** InputStream.readNBytes needs API 33. */
private fun java.io.InputStream.readNBytesCompat(max: Int): ByteArray {
    val buf = ByteArray(max)
    var n = 0
    while (n < max) {
        val r = read(buf, n, max - n)
        if (r < 0) break
        n += r
    }
    return buf.copyOf(n)
}

@Composable
private fun FileViewer(file: File, home: File, onBack: () -> Unit) {
    BackHandler(onBack = onBack)
    val preview by produceState<Preview>(Preview.Loading, file) {
        value = withContext(Dispatchers.IO) {
            try {
                if (inHome(file, home)) loadPreview(file) else Preview.Unsupported
            } catch (e: IOException) {
                Preview.Unsupported
            }
        }
    }
    Column(Modifier.fillMaxSize().background(Wl.background).windowInsetsPadding(WindowInsets.safeDrawing)) {
        TopBar(file.name, onBack)
        when (val p = preview) {
            Preview.Loading -> Text("Opening…", Modifier.padding(16.dp), color = Wl.muted)
            is Preview.Image -> Image(p.bitmap, file.name, Modifier.fillMaxSize().padding(8.dp), contentScale = ContentScale.Fit)
            is Preview.Lines -> TextLines(p.lines)
            Preview.Unsupported -> Text(
                "No viewer for this file. Use Share or Export to open it in another app.",
                Modifier.padding(16.dp),
                color = Wl.muted,
            )
        }
    }
}
