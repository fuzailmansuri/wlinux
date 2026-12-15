package org.wlinux.app.runtime

import android.app.ActivityManager
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.content.ServiceConnection
import android.os.Build
import android.os.Bundle
import android.os.IBinder
import android.os.Message
import android.os.Messenger
import android.os.ParcelFileDescriptor
import android.os.Process
import android.os.RemoteException
import android.system.ErrnoException
import android.system.Os
import android.util.Log
import java.io.File
import java.io.IOException
import kotlin.concurrent.thread
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.runBlocking
import org.wlinux.app.Native

/**
 * The Linux machine: Alpine Linux in terminal windows. Its processor runs in
 * [MachineService], an isolated process that can open no file and no network
 * connection: it has only the sockets and the disk passed to it here. Linux sees
 * the Files app's folder as ~/Files.
 */
object Machine {
    /** The APK's parts of the machine (build.gradle.kts, LinuxAssets). */
    internal const val BOOT = "machine/boot.img"
    internal const val SYSTEM = "machine/alpine.erofs"
    internal const val FDS = "fds"

    /** The kernel compiled for this phone; null if Linux cannot run on it. */
    internal fun kernel(context: Context): String? {
        if (!Process.is64Bit()) return null
        val files = context.assets.list("machine").orEmpty()
        return Build.SUPPORTED_64_BIT_ABIS.map { "kernel-$it.cwz" }.firstOrNull { it in files }?.let { "machine/$it" }
    }

    @Volatile private var supported: Boolean? = null

    fun supported(context: Context): Boolean = supported ?: (kernel(context) != null).also { supported = it }

    internal fun disk(context: Context) = File(context.filesDir, "linux.disk").path

    /** Bytes of the phone's storage that Linux has taken. It may take up to 4 GB, the size
     *  of its disk. */
    fun storage(context: Context): Long = try {
        Os.stat(disk(context)).st_blocks * 512
    } catch (_: ErrnoException) {
        0 // not used yet
    }

    /** What Linux has for its programs. */
    fun memoryMib(context: Context): Int {
        val memory = ActivityManager.MemoryInfo()
        context.getSystemService(ActivityManager::class.java).getMemoryInfo(memory)
        // Half of a small phone's memory would push everything else out.
        return if (memory.totalMem > 3L shl 30) 512 else 256
    }

    private fun prefs(context: Context) = context.getSharedPreferences("linux", Context.MODE_PRIVATE)

    /** Whether Linux may connect to devices in the phone's own network. */
    fun localNetwork(context: Context): Boolean = prefs(context).getBoolean("local_network", false)

    fun setLocalNetwork(context: Context, allow: Boolean) {
        prefs(context).edit().putBoolean("local_network", allow).apply()
        Native.setLinuxLocalNetwork(allow)
    }

    /** Deletes everything in Linux. False if it is running. Blocks. */
    fun reset(context: Context): Boolean = Native.resetLinux(disk(context))

    /** Shows the Linux window, starting the machine if it is not running.
     *  Returns the window id, or -1. Blocks. */
    fun open(context: Context): Int {
        Native.setLinuxLocalNetwork(localNetwork(context))
        val opened = context.assets.openFd(BOOT).use {
            Native.openLinux(disk(context), Rootfs.home(context).path, it.parcelFileDescriptor.fd, it.startOffset, it.length)
        } ?: return -1
        if (opened.size > 1) start(context, ArrayList(opened.drop(1).map(ParcelFileDescriptor::adoptFd)))
        return opened[0]
    }

    /** Another terminal, with a shell of its own; the first if Linux is not running.
     *  Returns the window id, or -1. Blocks. */
    fun newTerminal(context: Context): Int = Native.newLinuxTerminal().let { if (it == -2) open(context) else it }

    /** Has Linux running, for a [LinuxCall]. Blocks. */
    fun ensure(context: Context) {
        // Opened from home before the core finished starting.
        runBlocking { WlinuxService.state.first { it != WlinuxService.State.Starting } }
        if (open(context) < 0) throw IOException("Linux could not start")
    }

    private fun start(context: Context, fds: ArrayList<ParcelFileDescriptor>) {
        // With our copies closed, the sockets tell us when the machine's process ends.
        fun closeOurs() = fds.forEach { it.close() }
        val connection = object : ServiceConnection {
            private var sent = false

            override fun onServiceConnected(name: ComponentName, service: IBinder) {
                if (sent) return // Android restarted the process, but its machine is gone
                sent = true
                val message = Message.obtain(null, 0, memoryMib(context), 0)
                message.data = Bundle().apply { putParcelableArrayList(FDS, fds) }
                try {
                    Messenger(service).send(message)
                } catch (e: RemoteException) {
                    Log.e(WlinuxService.TAG, "the Linux process died", e)
                }
                closeOurs()
            }

            override fun onServiceDisconnected(name: ComponentName) {}
        }
        val intent = Intent(context, MachineService::class.java)
        if (!context.bindService(intent, connection, Context.BIND_AUTO_CREATE or Context.BIND_IMPORTANT)) {
            Log.e(WlinuxService.TAG, "Android refused the Linux process")
            closeOurs()
        }
        thread(name = "linux-output") {
            Native.serveLinux()
            context.unbindService(connection)
        }
    }
}
