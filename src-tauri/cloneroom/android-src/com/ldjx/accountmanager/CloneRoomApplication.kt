package com.ldjx.accountmanager

import android.app.Application
import android.content.Context
import android.util.Log
import java.io.File
import top.niunaijun.blackbox.BlackBoxCore
import top.niunaijun.blackbox.app.configuration.ClientConfiguration

/**
 * MultiDeck CloneRoom (experimental): hosts the official Muse app inside a
 * NewBlackbox container, one container user ("room") per MultiDeck account,
 * mirroring the per-account Chrome profiles on Windows.
 */
class CloneRoomApplication : Application() {
    override fun attachBaseContext(base: Context?) {
        super.attachBaseContext(base)
        if (base == null) return
        // NOTE: lazy main-process init was tried for perf and caused force
        // close on open (2026-12-20); Bcore requires full init at boot.
        BlackBoxCore.setLazyMainInit(false)
        try {
            BlackBoxCore.get().closeCodeInit()
        } catch (t: Throwable) {
            Log.e(TAG, "closeCodeInit failed", t)
        }
        try {
            BlackBoxCore.get().onBeforeMainApplicationAttach(this, base)
        } catch (t: Throwable) {
            Log.e(TAG, "onBeforeMainApplicationAttach failed", t)
        }
        try {
            BlackBoxCore.get().doAttachBaseContext(
                base,
                object : ClientConfiguration() {
                    override fun getHostPackageName(): String = base.packageName
                    override fun isHideRoot(): Boolean = false
                    override fun isEnableDaemonService(): Boolean = false
                    override fun isUseVpnNetwork(): Boolean = false
                    override fun isDisableFlagSecure(): Boolean = false
                    override fun requestInstallPackage(file: File?, userId: Int): Boolean = false
                }
            )
        } catch (t: Throwable) {
            Log.e(TAG, "doAttachBaseContext failed", t)
        }
        try {
            BlackBoxCore.get().onAfterMainApplicationAttach(this, base)
        } catch (t: Throwable) {
            Log.e(TAG, "onAfterMainApplicationAttach failed", t)
        }
    }

    override fun onCreate() {
        super.onCreate()
        try {
            BlackBoxCore.get().doCreate()
        } catch (t: Throwable) {
            Log.e(TAG, "BlackBoxCore.doCreate failed", t)
        }
    }

    companion object {
        private const val TAG = "CloneRoomApp"
    }
}
