package com.ldjx.accountmanager

import android.app.Activity
import android.app.ActivityManager
import android.app.AlertDialog
import android.app.Application
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.os.Process
import android.os.SystemClock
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
        startAnrWatchdog()
        // Dialog only in host main process; in room (:pN) processes it would
        // steal focus from the Muse app inside the container.
        if (isMainProcess()) showLastCrashOnce()
    }

    // ANR watchdog: heartbeat on main looper, background thread captures
    // full stacks if it stalls >5s. Diag is per-process (main + each room
    // :pN writes its own file, no overwrite race) and labelled startup vs
    // runtime so a cold-start stall is not mistaken for a wedged room.
    // Armed only after the first heartbeat actually runs on the main
    // looper. In a fresh room (:pN) process the container can take >5s
    // before the main looper pumps (main thread still NEW, only daemons
    // alive); counting stall from Application construction reported a
    // false ANR on every cold room start (GILANG diag 2026-12-21 p1).
    @Volatile private var lastHeartbeat = 0L
    @Volatile private var heartbeatArmed = false
    @Volatile private var mainIdle = false
    // Idle main looper is not a stall: stack is just
    // MessageQueue.nativePollOnce/next + Looper.loop waiting for work.
    // Heartbeat can still be delayed seconds when the process is
    // backgrounded/frozen by Android (GILANG diag 2026-12-21 23:01,
    // main idle, stall 8.6s, recovered 3ms). Only a main thread
    // blocked in app/framework work is a real ANR signal.
    private fun mainIsIdle(): Boolean {
        if (mainIdle) return true
        return try {
            val frames = Looper.getMainLooper().thread.stackTrace
            frames.isNotEmpty() && frames.take(6).all {
                it.className.startsWith("android.os.MessageQueue") ||
                    it.className.startsWith("android.os.Looper") ||
                    it.className.startsWith("android.app.ActivityThread") ||
                    it.className.startsWith("java.lang.reflect") ||
                    it.className.startsWith("com.android.internal.os")
            } && frames.any { it.methodName == "nativePollOnce" || it.methodName == "next" }
        } catch (_: Throwable) { false }
    }
    private fun processInBackground(): Boolean = try {
        val am = getSystemService(Context.ACTIVITY_SERVICE) as ActivityManager
        val info = ActivityManager.RunningAppProcessInfo()
        ActivityManager.getMyMemoryState(info)
        // > VISIBLE means background/cached: heartbeat delays are
        // scheduling/freezer, not user-visible ANR.
        info.importance > ActivityManager.RunningAppProcessInfo.IMPORTANCE_VISIBLE
    } catch (_: Throwable) { false }
    private val processStartElapsed = SystemClock.elapsedRealtime()
    private fun processSuffix(): String = try {
        val name = getProcessName() ?: return "main"
        if (name.contains(":")) name.substringAfter(":") else "main"
    } catch (_: Throwable) { "main" }
    private fun isMainProcess(): Boolean = processSuffix() == "main"
    private fun captureStacks(label: String, stall: Long): String {
        val sb = StringBuilder()
        val uptime = SystemClock.elapsedRealtime() - processStartElapsed
        val phase = if (uptime < 20000) "startup" else "runtime"
        val rt = Runtime.getRuntime()
        sb.append("time=${System.currentTimeMillis()} proc=${try { getProcessName() } catch (_: Throwable) { "?" }}")
            .append(" pid=${Process.myPid()} stallMs=$stall phase=$phase procUptimeMs=$uptime")
            .append(" memUsedMb=${(rt.totalMemory() - rt.freeMemory()) / 1048576}")
            .append(" memMaxMb=${rt.maxMemory() / 1048576} sample=$label\n")
        val main = Looper.getMainLooper().thread
        sb.append("== main thread state=${main.state} ==\n")
        main.stackTrace.take(40).forEach { sb.append("  at $it\n") }
        try {
            // Cheap capture: main stack is the signal. Skip daemon threads
            // (ReferenceQueue/Finalizer etc. are always WAITING noise) and
            // the watchdog itself; cap threads/frames so capturing during
            // a stall does not add its own load to the room process.
            var shown = 0
            for ((t, frames) in Thread.getAllStackTraces()) {
                if (shown >= 10) break
                if (t == main || t.isDaemon || frames.isEmpty()) continue
                if (t.name == "multideck-anr-watchdog") continue
                shown++
                sb.append("== thread ${t.name} state=${t.state} ==\n")
                frames.take(25).forEach { sb.append("  at $it\n") }
            }
        } catch (_: Throwable) {}
        return sb.toString()
    }
    private fun startAnrWatchdog() {
        try {
            val handler = Handler(Looper.getMainLooper())
            val beat = object : Runnable {
                override fun run() {
                    lastHeartbeat = SystemClock.elapsedRealtime()
                    heartbeatArmed = true
                    mainIdle = false
                    handler.postDelayed(this, 1000)
                }
            }
            handler.post(beat)
            // Idle handler: queue empty = main thread provably not
            // blocked. Keep heartbeat fresh while idle so a delayed
            // delayed-message in background never looks like a stall.
            try {
                Looper.getMainLooper().queue.addIdleHandler {
                    mainIdle = true
                    lastHeartbeat = SystemClock.elapsedRealtime()
                    heartbeatArmed = true
                    true // keep handler registered
                }
            } catch (_: Throwable) {}
            Thread {
                var reportedAt = 0L
                while (true) {
                    Thread.sleep(1000)
                    // Not armed yet: main looper has not pumped once
                    // (room container still starting). Never a stall.
                    if (!heartbeatArmed) continue
                    val mainState = Looper.getMainLooper().thread.state
                    if (mainState == Thread.State.NEW || mainState == Thread.State.TERMINATED) {
                        lastHeartbeat = SystemClock.elapsedRealtime()
                        continue
                    }
                    // Startup gets a longer leash: Muse cold start in
                    // the container legitimately blocks main for seconds.
                    val uptime = SystemClock.elapsedRealtime() - processStartElapsed
                    val threshold = if (uptime < 20000) 8000L else 5000L
                    val stall = SystemClock.elapsedRealtime() - lastHeartbeat
                    if (stall > threshold) {
                        // Idle looper / background process: heartbeat
                        // delay is scheduling, not ANR. Suppress and
                        // reset so it cannot accumulate into a dialog.
                        if (mainIsIdle() || processInBackground()) {
                            lastHeartbeat = SystemClock.elapsedRealtime()
                            continue
                        }
                    }
                    if (stall > threshold && SystemClock.elapsedRealtime() - reportedAt > 30000) {
                        reportedAt = SystemClock.elapsedRealtime()
                        try {
                            val first = captureStacks("detect", stall)
                            Thread.sleep(1000)
                            val stall2 = SystemClock.elapsedRealtime() - lastHeartbeat
                            // Recovered (or idle on recheck): not a
                            // user-visible ANR, write nothing, no dialog.
                            if (stall2 <= threshold || mainIsIdle()) {
                                lastHeartbeat = SystemClock.elapsedRealtime()
                                continue
                            }
                            val second = "\n" + captureStacks("still-stalled", stall2)
                            File(filesDir, "anr-diag-${processSuffix()}.txt")
                                .writeText((first + second).take(40000))
                            Log.e(TAG, "ANR watchdog stall=${stall}ms proc=${processSuffix()}")
                        } catch (_: Throwable) {}
                    }
                }
            }.apply { isDaemon = true; name = "multideck-anr-watchdog" }.start()
        } catch (_: Throwable) {}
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
                    File(base.filesDir, "last-crash-${processSuffix()}.txt").writeText(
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
            // Drop known false-positive ANR diags silently: pre-arming
            // watchdog (main NEW) and idle-looper heartbeat delays
            // (nativePollOnce + recovered) are not real ANRs.
            filesDir.listFiles { f -> f.name.startsWith("anr-diag") }?.forEach { f ->
                try {
                    val t = f.readText()
                    if (t.contains("main thread state=NEW") ||
                        (t.contains("nativePollOnce") && t.contains("recovered"))
                    ) f.delete()
                } catch (_: Throwable) {}
            }
            val file = filesDir.listFiles { f ->
                f.name.startsWith("last-crash") || f.name.startsWith("anr-diag")
            }?.maxByOrNull { it.lastModified() } ?: return
            val full = try { file.readText() } catch (_: Throwable) { return }
            val text = full.take(20000)
            if (text.isBlank()) return
            registerActivityLifecycleCallbacks(object : ActivityLifecycleCallbacks {
                private var shown = false
                override fun onActivityResumed(activity: Activity) {
                    if (shown || activity.isFinishing) return
                    shown = true
                    try {
                        AlertDialog.Builder(activity)
                            .setTitle("Crash terakhir / Last crash")
                            .setMessage(text.take(3000) + if (text.length > 3000) "\n…(Copy = full diag)" else "")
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
        private const val ANR_FILE = "anr-diag.txt"
    }
}
