package org.wlinux.app.runtime

import android.content.Context
import android.net.Uri
import android.provider.DocumentsContract
import android.util.Log
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import org.wlinux.app.Native
import kotlin.concurrent.thread

/** Saves Linux and the Files app's folder in one file that the user chooses, and brings them
 *  back. Goes on when the screen is closed. */
object LinuxBackup {
    /** [result] is what to tell the user at the end, null until then. */
    data class State(val saving: Boolean, val result: String?)

    private val _state = MutableStateFlow<State?>(null)
    val state: StateFlow<State?> = _state

    /** The user has read the result. */
    fun close() {
        _state.value = null
    }

    fun save(context: Context, to: Uri) = work(saving = true) {
        val problem = context.contentResolver.openFileDescriptor(to, "w")!!.use {
            Native.saveLinux(Machine.disk(context), Rootfs.home(context).path, it.fd).orEmpty()
        }
        if (problem.isNotEmpty()) {
            // Half a backup would only look like one.
            try {
                DocumentsContract.deleteDocument(context.contentResolver, to)
            } catch (e: Exception) {
                Log.w(WlinuxService.TAG, "half a backup is left", e)
            }
        }
        problem.ifEmpty { "Your backup is saved. Keep the file private: whoever has it can read what is in it." }
    }

    fun restore(context: Context, from: Uri) = work(saving = false) {
        val problem = context.contentResolver.openFileDescriptor(from, "r")!!.use {
            Native.restoreLinux(Machine.disk(context), Rootfs.home(context).path, it.fd).orEmpty()
        }
        problem.ifEmpty { "Your Linux is back, as it was in the backup." }
    }

    private fun work(saving: Boolean, work: () -> String) {
        if (_state.value?.result == null && _state.value != null) return // busy
        _state.value = State(saving, null)
        thread(name = "linux-backup") {
            // The file comes from another app, which may fail in any way.
            val result = try {
                work()
            } catch (e: Exception) {
                Log.e(WlinuxService.TAG, "backup", e)
                "The file could not be opened."
            }
            _state.value = State(saving, result)
        }
    }
}
