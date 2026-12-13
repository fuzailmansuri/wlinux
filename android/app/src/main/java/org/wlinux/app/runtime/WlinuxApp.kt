package org.wlinux.app.runtime

import android.app.Application
import android.os.Build
import android.os.Process

/** Starts [WlinuxService], which owns the core for the life of the process. */
class WlinuxApp : Application() {
    override fun onCreate() {
        super.onCreate()
        // MachineService's process gets an Application too, but has only the machine.
        val isolated = if (Build.VERSION.SDK_INT >= 28) Process.isIsolated() else Process.myUid() % 100_000 >= 99_000
        if (!isolated) WlinuxService.start(this)
    }
}
