package org.wlinux.app.runtime

import android.app.Application

/** Starts [WlinuxService], which owns the core for the life of the process. */
class WlinuxApp : Application() {
    override fun onCreate() {
        super.onCreate()
        WlinuxService.start(this)
    }
}
