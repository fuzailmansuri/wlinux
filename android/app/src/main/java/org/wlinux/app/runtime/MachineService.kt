package org.wlinux.app.runtime

import android.app.Service
import android.content.Intent
import android.os.Bundle
import android.os.Handler
import android.os.IBinder
import android.os.Looper
import android.os.Messenger
import android.os.ParcelFileDescriptor
import android.os.Process
import java.util.TimeZone
import kotlin.concurrent.thread
import org.wlinux.app.Native

/**
 * Runs the Linux machine in a process of its own, as a user without any rights
 * (android:isolatedProcess). [Machine] binds it and sends it what it may use.
 */
class MachineService : Service() {
    private val messenger = Messenger(Handler(Looper.getMainLooper()) { message ->
        run(message.data, message.arg1)
        true
    })

    override fun onBind(intent: Intent): IBinder = messenger.binder

    private fun run(data: Bundle, memoryMib: Int) {
        @Suppress("DEPRECATION")
        val passed = data.getParcelableArrayList<ParcelFileDescriptor>(Machine.FDS).orEmpty()
        val parts = listOf(Machine.kernel(this)!!, Machine.BOOT, Machine.SYSTEM).map(assets::openFd)
        val fds = passed + parts.map { it.parcelFileDescriptor }
        val ranges = parts.flatMap { listOf(it.startOffset, it.length) }
        thread(name = "linux-main") {
            Native.runLinux(fds.map { it.detachFd() }.toIntArray(), ranges.toLongArray(), memoryMib, TimeZone.getDefault().id)
            // The next machine gets a new process. This one's end also frees the disk.
            Process.killProcess(Process.myPid())
        }
    }
}
