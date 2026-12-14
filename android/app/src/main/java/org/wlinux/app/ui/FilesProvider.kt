package org.wlinux.app.ui

import android.database.Cursor
import android.database.MatrixCursor
import android.os.CancellationSignal
import android.os.ParcelFileDescriptor
import android.provider.DocumentsContract
import android.provider.DocumentsContract.Document
import android.provider.DocumentsContract.Root
import android.provider.DocumentsProvider
import android.webkit.MimeTypeMap
import org.wlinux.app.R
import java.io.File
import java.io.FileNotFoundException
import java.io.IOException

/**
 * The shared folder (Linux's ~/Files) as a place in Android's own file picker and Files app,
 * so that every app can open and save files there. Only Android can call this, and an app gets
 * only what the user picks for it. A document's id is its path in the folder, from "/".
 */
class FilesProvider : DocumentsProvider() {
    private val files by lazy { SharedFiles(context!!.applicationContext) }

    override fun onCreate() = true

    override fun queryRoots(projection: Array<String>?): Cursor {
        val cursor = MatrixCursor(projection ?: ROOT_COLUMNS)
        // It is made when wlinux is opened for the first time.
        if (files.root.isDirectory) cursor.newRow()
            .add(Root.COLUMN_ROOT_ID, "/")
            .add(Root.COLUMN_DOCUMENT_ID, "/")
            .add(Root.COLUMN_TITLE, "wlinux")
            .add(Root.COLUMN_SUMMARY, "~/Files in Linux")
            .add(Root.COLUMN_ICON, R.drawable.ic_launcher)
            .add(Root.COLUMN_FLAGS, Root.FLAG_LOCAL_ONLY or Root.FLAG_SUPPORTS_CREATE or Root.FLAG_SUPPORTS_IS_CHILD)
        return cursor
    }

    override fun queryDocument(documentId: String, projection: Array<String>?): Cursor =
        MatrixCursor(projection ?: COLUMNS).also { it.add(entry(documentId)) }

    override fun queryChildDocuments(parentId: String, projection: Array<String>?, sortOrder: String?): Cursor {
        val cursor = MatrixCursor(projection ?: COLUMNS)
        list(file(parentId)).filter { !it.link }.forEach { cursor.add(it) }
        cursor.setNotificationUri(context!!.contentResolver, childrenUri(parentId))
        return cursor
    }

    override fun isChildDocument(parentId: String, documentId: String) =
        documentId.startsWith(parentId.removeSuffix("/") + "/")

    override fun openDocument(documentId: String, mode: String, signal: CancellationSignal?): ParcelFileDescriptor =
        ParcelFileDescriptor.open(entry(documentId).file, ParcelFileDescriptor.parseMode(mode))

    override fun createDocument(parentId: String, mimeType: String, displayName: String): String = change(parentId) {
        val parent = file(parentId)
        val name = freeName(displayName.replace('/', '_'), list(parent).map { it.file.name }.toSet())
        val file = File(parent, name)
        if (mimeType == Document.MIME_TYPE_DIR) files.newFolder(file) else files.write(file, ByteArray(0))
        id(file)
    }

    override fun renameDocument(documentId: String, displayName: String): String = change(parentOf(documentId)) {
        val from = entry(documentId).file
        val to = File(from.parentFile, displayName.replace('/', '_'))
        files.rename(from, to)
        id(to)
    }

    override fun deleteDocument(documentId: String) = change(parentOf(documentId)) {
        files.delete(entry(documentId))
        revokeDocumentPermission(documentId)
    }

    /** What Android shows of a folder is read again after [action]. */
    private fun <T> change(parentId: String, action: () -> T): T = try {
        action().also { context!!.contentResolver.notifyChange(childrenUri(parentId), null) }
    } catch (e: IOException) {
        throw FileNotFoundException(e.message) // what Android expects of these
    }

    private fun childrenUri(id: String) =
        DocumentsContract.buildChildDocumentsUri("${context!!.packageName}.documents", id)

    private fun file(id: String) = File(files.root, id.removePrefix("/"))
    private fun id(file: File) = "/" + file.relativeTo(files.root).path
    private fun parentOf(id: String) = id(file(id).parentFile!!)

    private fun list(folder: File) = files.list(folder) ?: throw FileNotFoundException("$folder")

    /** Found by listing its folder, which shows no more than the folder that is shared. */
    private fun entry(id: String): Entry {
        val file = file(id)
        if (file == files.root) return Entry(file, true, false, 0, file.lastModified())
        return list(file.parentFile!!).find { it.file == file && !it.link } ?: throw FileNotFoundException(id)
    }

    private fun MatrixCursor.add(entry: Entry) {
        val root = entry.file == files.root
        val type = MimeTypeMap.getSingleton().getMimeTypeFromExtension(entry.file.extension.lowercase())
        val flags = (if (entry.dir) Document.FLAG_DIR_SUPPORTS_CREATE else Document.FLAG_SUPPORTS_WRITE) or
            (if (root) 0 else Document.FLAG_SUPPORTS_DELETE or Document.FLAG_SUPPORTS_RENAME)
        newRow()
            .add(Document.COLUMN_DOCUMENT_ID, id(entry.file))
            .add(Document.COLUMN_DISPLAY_NAME, if (root) "wlinux" else entry.file.name)
            .add(Document.COLUMN_MIME_TYPE, if (entry.dir) Document.MIME_TYPE_DIR else type ?: "application/octet-stream")
            .add(Document.COLUMN_SIZE, if (entry.dir) null else entry.size)
            .add(Document.COLUMN_LAST_MODIFIED, entry.modified)
            .add(Document.COLUMN_FLAGS, flags)
    }

    private companion object {
        val ROOT_COLUMNS = arrayOf(
            Root.COLUMN_ROOT_ID, Root.COLUMN_DOCUMENT_ID, Root.COLUMN_TITLE, Root.COLUMN_SUMMARY, Root.COLUMN_ICON, Root.COLUMN_FLAGS,
        )
        val COLUMNS = arrayOf(
            Document.COLUMN_DOCUMENT_ID, Document.COLUMN_DISPLAY_NAME, Document.COLUMN_MIME_TYPE, Document.COLUMN_SIZE,
            Document.COLUMN_LAST_MODIFIED, Document.COLUMN_FLAGS,
        )
    }
}
