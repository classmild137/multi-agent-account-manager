package com.ldjx.accountmanager

import android.app.Activity
import android.app.AlertDialog
import android.app.Application
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.os.Bundle
import android.util.Log
import java.io.File
import java.io.PrintWriter
import java.io.StringWriter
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
        installCrashCapture(base)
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
        showLastCrashOnce()
    }

    // Crash capture (2026-12-20): force-close on open with no visible cause.
    // Writes the uncaught exception to filesDir/last-crash.txt, then chains to
    // the previous handler so the process still dies normally. Next launch
    // shows it in a dialog with Copy. Every step is guarded; the handler
    // itself must never throw.
    private fun installCrashCapture(base: Context) {
        try {
            val prev = Thread.getDefaultUncaughtExceptionHandler()
            Thread.setDefaultUncaughtExceptionHandler { thread, error ->
                try {
                    val sw = StringWriter()
                    error.printStackTrace(PrintWriter(sw))
                    val proc = try { getProcessName() } catch (_: Throwable) { "?" }
                    File(base.filesDir, CRASH_FILE).writeText(
                        "time=${System.currentTimeMillis()} proc=$proc thread=${thread.name}\n" +
                            sw.toString().take(6000)
                    )
                } catch (_: Throwable) {
                }
                try {
                    prev?.uncaughtException(thread, error)
                } catch (_: Throwable) {
                }
            }
        } catch (_: Throwable) {
        }
    }

    private fun showLastCrashOnce() {
        try {
            val file = File(filesDir, CRASH_FILE)
            if (!file.exists()) return
            val text = try { file.readText().take(4000) } catch (_: Throwable) { return }
            if (text.isBlank()) return
            registerActivityLifecycleCallbacks(object : ActivityLifecycleCallbacks {
                private var shown = false
                override fun onActivityResumed(activity: Activity) {
                    if (shown || activity.isFinishing) return
                    shown = true
                    try {
                        AlertDialog.Builder(activity)
                            .setTitle("Crash terakhir / Last crash")
                            .setMessage(text)
                            .setPositiveButton("Copy") { _, _ ->
                                try {
                                    val cm = activity.getSystemService(Context.CLIPBOARD_SERVICE) as ClipboardManager
                                    cm.setPrimaryClip(ClipData.newPlainText("crash", text))
                                } catch (_: Throwable) {
                                }
                                try { file.delete() } catch (_: Throwable) {}
                            }
                            .setNegativeButton("Tutup") { _, _ ->
                                try { file.delete() } catch (_: Throwable) {}
                            }
                            .show()
                    } catch (_: Throwable) {
                    }
                }
                override fun onActivityCreated(a: Activity, b: Bundle?) {}
                override fun onActivityStarted(a: Activity) {}
                override fun onActivityPaused(a: Activity) {}
                override fun onActivityStopped(a: Activity) {}
                override fun onActivitySaveInstanceState(a: Activity, b: Bundle) {}
                override fun onActivityDestroyed(a: Activity) {}
            })
        } catch (_: Throwable) {
        }
    }

    companion object {
        private const val TAG = "CloneRoomApp"
        private const val CRASH_FILE = "last-crash.txt"
    }
}
