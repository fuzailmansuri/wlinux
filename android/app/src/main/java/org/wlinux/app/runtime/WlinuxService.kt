package org.wlinux.app.runtime

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.graphics.drawable.Icon
import android.os.Build
import android.os.IBinder
import android.os.Process
import android.util.Log
import java.util.concurrent.atomic.AtomicBoolean
import kotlin.concurrent.thread
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import org.wlinux.app.Native
import org.wlinux.app.R
import org.wlinux.app.ui.theme.Wl

/**
 * Foreground service that keeps the process, and with it every Linux app,
 * alive. On first start in a process it prepares the rootfs and calls
 * [Native.init]; [state] tells the UI when the core is ready.
 */
class WlinuxService : Service() {

    sealed interface State {
        data object Starting : State
        data object Ready : State
        data class Failed(val message: String) : State
    }

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        if (intent?.action == ACTION_STOP) {
            // Linux apps are threads of this process: stopping means ending it.
            Log.i(TAG, "stopped from the notification")
            stopSelf()
            Process.killProcess(Process.myPid())
            return START_NOT_STICKY
        }
        startForeground(NOTIFICATION_ID, notification())
        boot(applicationContext)
        // If Android kills the process the apps are gone; start again when the user opens wlinux.
        return START_NOT_STICKY
    }

    private fun notification(): Notification {
        val builder = if (Build.VERSION.SDK_INT >= 26) {
            val nm = getSystemService(NotificationManager::class.java)
            nm.createNotificationChannel(
                NotificationChannel(CHANNEL, "Running apps", NotificationManager.IMPORTANCE_LOW)
            )
            Notification.Builder(this, CHANNEL)
        } else {
            @Suppress("DEPRECATION")
            Notification.Builder(this)
        }
        val stop = PendingIntent.getService(
            this, 0, Intent(this, WlinuxService::class.java).setAction(ACTION_STOP),
            PendingIntent.FLAG_IMMUTABLE,
        )
        val open = packageManager.getLaunchIntentForPackage(packageName)?.let {
            PendingIntent.getActivity(this, 0, it, PendingIntent.FLAG_IMMUTABLE)
        }
        return builder
            .setSmallIcon(R.drawable.ic_terminal)
            .setContentTitle("wlinux is running")
            .setContentIntent(open)
            .setOngoing(true)
            .addAction(
                Notification.Action.Builder(
                    Icon.createWithResource(this, android.R.drawable.ic_menu_close_clear_cancel),
                    "Stop", stop,
                ).build()
            )
            .build()
    }

    companion object {
        const val TAG = "wlinux"
        private const val CHANNEL = "wlinux"
        private const val NOTIFICATION_ID = 1
        private const val ACTION_STOP = "org.wlinux.app.STOP"

        private val mutableState = MutableStateFlow<State>(State.Starting)

        /** Starting until the rootfs is in place and [Native.init] has returned. */
        val state: StateFlow<State> = mutableState

        private val booted = AtomicBoolean(false)

        fun start(context: Context) {
            val intent = Intent(context, WlinuxService::class.java)
            try {
                if (Build.VERSION.SDK_INT >= 26) context.startForegroundService(intent)
                else context.startService(intent)
            } catch (e: RuntimeException) {
                // Android 12+ refuses foreground services started from the background.
                Log.e(TAG, "cannot start WlinuxService", e)
            }
        }

        /** Once per process: the core outlives any single service start. */
        private fun boot(context: Context) {
            if (!booted.compareAndSet(false, true)) return
            thread(name = "wlinux-boot") {
                mutableState.value = try {
                    Rootfs.prepare(context)
                    Native.init(Rootfs.root(context).path, context.codeCacheDir.path)
                    Wl.load(context)
                    Native.setLight(Wl.light)
                    Log.i(TAG, "core ready")
                    State.Ready
                } catch (t: Throwable) {
                    Log.e(TAG, "start-up failed", t)
                    State.Failed(t.toString())
                }
            }
        }
    }
}
