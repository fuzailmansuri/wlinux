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
import org.wlinux.app.runtime.LinuxFiles
import org.wlinux.app.runtime.Machine
import org.wlinux.app.runtime.Rootfs
import org.wlinux.app.ui.theme.Wl
import java.io.File
import java.io.IOException
import java.text.DateFormat
import java.util.Date

/** A listed file. [link] marks symbolic links: guest apps can create them, so they are
 *  never followed (opened, entered, shared or recursed into), only renamed or deleted. */
class Entry(val file: File, val dir: Boolean, val link: Boolean, val size: Long, val modified: Long)

private sealed interface FileDialog {
    data object NewFolder : FileDialog
    data class Rename(val file: File) : FileDialog
    data class Delete(val entry: Entry) : FileDialog
}

private val imageExtensions = setOf("png", "jpg", "jpeg", "gif", "webp", "bmp")
private const val MAX_TEXT_BYTES = 512 * 1024
private const val MAX_PREVIEW_BYTES = 64L shl 20 // an image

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

private val order = compareBy<Entry>({ !it.dir }, { it.file.name.lowercase() })

private fun listDir(dir: File): List<Entry> = dir.listFiles().orEmpty()
    .map { f ->
        val link = isLink(f)
        Entry(f, f.isDirectory && !link, link, f.length(), f.lastModified())
    }
    .sortedWith(order)

/** Delete without following links (a link to a folder removes only the link). */
private fun deleteTree(f: File): Boolean {
    if (!isLink(f) && f.isDirectory) f.listFiles().orEmpty().forEach { deleteTree(it) }
    return f.delete()
}

/** [name], with " (2)", " (3)"... added if it is taken. */
fun freeName(name: String, taken: Set<String>): String {
    val base = name.substringBeforeLast('.')
    val ext = name.substring(base.length)
    return generateSequence(1) { it + 1 }.map { if (it == 1) name else "$base ($it)$ext" }.first { it !in taken }
}

/** Where the screen's files are. Everything blocks, and may throw an IOException. */
interface Place {
    val root: File
    val title: String
    val empty: String

    /** Null if the folder is gone. */
    fun list(dir: File): List<Entry>?
    fun newFolder(folder: File)
    fun rename(from: File, to: File)
    fun delete(entry: Entry)

    /** Puts a new file in; the old one may be gone then. */
    fun add(from: File, to: File)

    /** The file, or the first [max] bytes of it, where this app can read it. */
    fun read(file: File, max: Long = Long.MAX_VALUE): File

    /** Replaces what is in the file. */
    fun write(file: File, bytes: ByteArray)

    /** The file's name in Linux, for a shell. */
    fun inLinux(file: File): String
}

/** The folder that Linux and the .wasm apps share with this screen. */
class SharedFiles(context: Context) : Place {
    private val linux = LinuxFiles(context)
    override val root = Rootfs.home(context)
    override val title = "Files"
    override val empty = "This folder is empty. In Terminal, it is the folder ~/Files."

    override fun list(dir: File) = if (inHome(dir, root)) listDir(dir) else null
    override fun newFolder(folder: File) = safely(folder.parentFile!!) { folder.mkdir() }
    override fun rename(from: File, to: File) = safely(from.parentFile!!) { !to.exists() && from.renameTo(to) }
    override fun delete(entry: Entry) = safely(entry.file.parentFile!!) { deleteTree(entry.file) }
    override fun add(from: File, to: File) = safely(to.parentFile!!) { from.renameTo(to) }
    override fun read(file: File, max: Long): File {
        safely(file) { true }
        return file
    }

    override fun write(file: File, bytes: ByteArray) = safely(file) {
        val new = File(file.path + ".new~")
        try {
            new.writeBytes(bytes)
            new.setExecutable(file.canExecute())
            new.renameTo(file)
        } finally {
            new.delete()
        }
    }

    override fun inLinux(file: File) = linux.quote(File(LinuxFiles.HOME, "Files/${file.relativeTo(root).path}"))

    private fun safely(f: File, done: () -> Boolean) {
        if (!inHome(f, root) || !done()) throw IOException("$f")
    }
}

/** Linux's own home folder, which only Linux can read. */
class LinuxHome(context: Context) : Place {
    private val linux = LinuxFiles(context)
    override val root = LinuxFiles.HOME
    override val title = "Linux home"
    override val empty = "This folder is empty."

    override fun list(dir: File) = linux.list(dir)
        ?.map { Entry(it.file, it.folder, false, it.size, it.modified) }
        ?.sortedWith(order)
    override fun newFolder(folder: File) = linux.newFolder(folder)
    override fun rename(from: File, to: File) = linux.rename(from, to)
    override fun delete(entry: Entry) = linux.delete(entry.file)
    override fun add(from: File, to: File) = linux.add(from, to)
    override fun read(file: File, max: Long) = linux.read(file, max)
    override fun write(file: File, bytes: ByteArray) = linux.write(file, bytes)
    override fun inLinux(file: File) = linux.quote(file)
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

/** [resumes] changes when the user comes back, maybe from making files in Terminal.
 *  [onEdit] shows the code editor, with the file that was opened. */
@Composable
fun FilesScreen(resumes: Int, onEdit: () -> Unit, onBack: () -> Unit) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    var inLinux by rememberSaveable { mutableStateOf(false) }
    val place = remember(inLinux) { if (inLinux) LinuxHome(context.applicationContext) else SharedFiles(context.applicationContext) }
    var dirPath by rememberSaveable { mutableStateOf(place.root.path) }
    val dir = File(dirPath)
    var viewing by remember { mutableStateOf<File?>(null) }
    var entries by remember { mutableStateOf<List<Entry>?>(null) } // null: not known yet
    var problem by remember { mutableStateOf<String?>(null) }
    var reloads by remember { mutableIntStateOf(0) }
    var dialog by remember { mutableStateOf<FileDialog?>(null) }
    var exporting by remember { mutableStateOf<File?>(null) }
    LaunchedEffect(dirPath, reloads, resumes) {
        problem = null
        try {
            val listed = withContext(Dispatchers.IO) { place.list(dir) }
            if (listed == null) dirPath = place.root.path else entries = listed
        } catch (e: IOException) {
            problem = e.message
        }
    }

    fun open(folder: String, linux: Boolean = inLinux) {
        entries = null
        inLinux = linux
        dirPath = folder
    }

    fun back() = when {
        dir != place.root -> open(dir.parent ?: place.root.path)
        inLinux -> open(Rootfs.home(context).path, linux = false)
        else -> onBack()
    }

    /** Run a blocking file operation, report failures, then refresh the list. */
    fun io(failure: String, op: () -> Unit) {
        scope.launch {
            val ok = withContext(Dispatchers.IO) {
                try {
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
            val taken = place.list(dir).orEmpty().map { it.file.name }.toMutableSet()
            val copy = File.createTempFile("import", null, context.cacheDir)
            try {
                uris.forEach {
                    context.copyIn(it, copy)
                    val name = freeName(context.displayName(it), taken)
                    place.add(copy, File(dir, name))
                    taken += name
                }
            } finally {
                copy.delete()
            }
        }
    }
    val exporter = rememberLauncherForActivityResult(ActivityResultContracts.CreateDocument("application/octet-stream")) { uri ->
        val f = exporting
        exporting = null
        if (uri != null && f != null) io("Could not export ${f.name}") {
            val out = context.contentResolver.openOutputStream(uri) ?: throw IOException("cannot open $uri")
            out.use { o -> place.read(f).inputStream().use { it.copyTo(o) } }
        }
    }

    val v = viewing
    if (v != null) {
        FileViewer(v, place, onEdit, onBack = { viewing = null })
        return
    }
    BackHandler { back() }

    Column(Modifier.fillMaxSize().background(Wl.background).windowInsetsPadding(WindowInsets.safeDrawing)) {
        val title = if (dir == place.root) place.title else (if (inLinux) "~/" else "Files/") + dir.relativeTo(place.root).path
        TopBar(title, onBack = { back() }) {
            IconButton({ dialog = FileDialog.NewFolder }) { Icon(painterResource(R.drawable.ic_add), "New folder") }
            IconButton({ importer.launch(arrayOf("*/*")) }) { Icon(painterResource(R.drawable.ic_import), "Import files") }
        }
        if (!inLinux && dir == place.root && Machine.supported(context)) LinuxHomeRow { open(LinuxFiles.HOME.path, linux = true) }
        val listed = entries.orEmpty()
        val text = when {
            problem != null -> "$problem."
            entries == null -> if (inLinux) "Opening… If Linux is not running, it starts first." else ""
            listed.isEmpty() -> place.empty
            else -> null
        }
        if (text != null) Text(text, Modifier.padding(16.dp), color = if (problem != null) Wl.danger else Wl.muted)
        LazyColumn(Modifier.fillMaxSize()) {
            items(listed, key = { it.file.name }) { e ->
                FileRow(
                    e,
                    onOpen = {
                        when {
                            e.link -> context.toast("${e.file.name} is a link; links are not opened here")
                            e.dir -> open(e.file.path)
                            else -> viewing = e.file
                        }
                    },
                    onRename = { dialog = FileDialog.Rename(e.file) },
                    onDelete = { dialog = FileDialog.Delete(e) },
                    onExport = { exporting = e.file; exporter.launch(e.file.name) },
                    onShare = {
                        scope.launch {
                            try {
                                context.shareFile(withContext(Dispatchers.IO) { place.read(e.file) })
                            } catch (_: IOException) {
                                context.toast("Could not share ${e.file.name}")
                            }
                        }
                    },
                )
            }
        }
    }

    when (val d = dialog) {
        null -> {}
        FileDialog.NewFolder -> NameDialog("New folder", "", onDismiss = { dialog = null }) { name ->
            dialog = null
            io("Could not create $name") { place.newFolder(File(dir, name)) }
        }
        is FileDialog.Rename -> NameDialog("Rename", d.file.name, onDismiss = { dialog = null }) { name ->
            dialog = null
            io("Could not rename to $name") { place.rename(d.file, File(dir, name)) }
        }
        is FileDialog.Delete -> AlertDialog(
            onDismissRequest = { dialog = null },
            title = { Text("Delete ${d.entry.file.name}?") },
            text = { Text(if (d.entry.dir) "The folder and everything in it will be deleted." else "The file will be deleted.") },
            confirmButton = {
                TextButton({
                    dialog = null
                    io("Could not delete ${d.entry.file.name}") { place.delete(d.entry) }
                }) { Text("Delete", color = Wl.danger) }
            },
            dismissButton = { TextButton({ dialog = null }) { Text("Cancel") } },
        )
    }
}

@Composable
private fun LinuxHomeRow(onOpen: () -> Unit) {
    Group(Modifier.padding(horizontal = 12.dp, vertical = 8.dp)) {
        Row(
            Modifier.cardRow().clickable(onClickLabel = "Open folder", onClick = onOpen).padding(horizontal = 16.dp, vertical = 12.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            TileIcon(builtinTiles.first(), 40.dp)
            Column(Modifier.weight(1f).padding(horizontal = 16.dp)) {
                Text("Linux home")
                Text("The files you make in Terminal", color = Wl.muted, style = MaterialTheme.typography.bodySmall)
            }
        }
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
fun NameDialog(title: String, initial: String, onDismiss: () -> Unit, onConfirm: (String) -> Unit) {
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
    /** [whole]: all of the file, without anything lost. */
    data class Text(val text: String, val whole: Boolean) : Preview
    data object Unsupported : Preview
}

private fun loadPreview(f: File): Preview {
    if (f.extension.lowercase() in imageExtensions) {
        return decodeScaled(f, 2048)?.let { Preview.Image(it.asImageBitmap()) } ?: Preview.Unsupported
    }
    val bytes = f.inputStream().use { input -> input.readNBytesCompat(MAX_TEXT_BYTES) }
    if (bytes.take(4096).any { it == 0.toByte() }) return Preview.Unsupported // binary
    val text = String(bytes, Charsets.UTF_8)
    return Preview.Text(text, f.length() <= MAX_TEXT_BYTES && text.toByteArray().contentEquals(bytes))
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
private fun FileViewer(file: File, place: Place, onEdit: () -> Unit, onBack: () -> Unit) {
    BackHandler(onBack = onBack)
    val context = LocalContext.current
    val preview by produceState<Preview>(Preview.Loading, file) {
        value = withContext(Dispatchers.IO) {
            try {
                loadPreview(place.read(file, MAX_PREVIEW_BYTES))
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
            is Preview.Text -> if (p.whole) LaunchedEffect(p) {
                Editor.open(context, file, place, p.text)
                onEdit()
            } else TextLines(remember(p) { p.text.lines().flatMap { it.chunked(1000).ifEmpty { listOf("") } } })
            Preview.Unsupported -> Text(
                "No viewer for this file. Use Share or Export to open it in another app.",
                Modifier.padding(16.dp),
                color = Wl.muted,
            )
        }
    }
}
