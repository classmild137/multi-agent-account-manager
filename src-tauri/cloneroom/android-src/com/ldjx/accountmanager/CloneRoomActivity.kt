package com.ldjx.accountmanager

import android.app.Activity
import android.app.ActivityManager
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.os.Bundle
import android.util.Log
import android.view.Gravity
import android.widget.Button
import android.widget.LinearLayout
import android.widget.ProgressBar
import android.widget.TextView
import java.io.File
import java.util.concurrent.atomic.AtomicBoolean
import top.niunaijun.blackbox.BlackBoxCore

/**
 * One room per MultiDeck account: the official Muse app (com.facebook.aura)
 * installed into a NewBlackbox container user keyed by the account uuid, so
 * each account keeps its own isolated Muse login/data, like Chrome profiles.
 * The Muse APK is never bundled; the user imports it once from storage and
 * MultiDeck keeps a private copy for installing into each room on demand.
 */
class CloneRoomActivity : Activity() {
    private lateinit var status: TextView
    private lateinit var actionButton: Button
    private var accountUuid: String = ""
    private var accountLabel: String = ""
    private var roomUserId: Int = -1
    @Volatile private var coveredByRoom = false
    @Volatile private var launchInFlight = false
    private val prepareInFlight = AtomicBoolean(false)

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        accountUuid = intent.getStringExtra(EXTRA_UUID).orEmpty()
        accountLabel = intent.getStringExtra(EXTRA_LABEL).orEmpty()
        if (intent.getStringExtra(EXTRA_ACTION) == ACTION_DELETE) {
            deleteRoom()
            finish()
            return
        }
        val pad = (24 * resources.displayMetrics.density).toInt()
        status = TextView(this).apply {
            textSize = 16f
            setPadding(pad, pad, pad, pad)
        }
        actionButton = Button(this).apply { textSize = 16f }
        val spinner = ProgressBar(this).apply { isIndeterminate = true }
        val root = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            gravity = Gravity.CENTER
            setPadding(pad, pad, pad, pad)
            addView(spinner)
            addView(status)
            addView(actionButton)
        }
        setContentView(root)
        prepareRoom()
    }

    override fun onPause() {
        super.onPause()
        // If we get covered while a launch is in flight, the room activity
        // took the foreground: that is proof it is alive, whatever the
        // container's own bookkeeping says.
        if (launchInFlight) coveredByRoom = true
    }

    private fun prefs() = getSharedPreferences(PREFS, MODE_PRIVATE)

    private fun museApkFile(): File = File(filesDir, "cloneroom/muse.apk")

    /** Allocate (or reuse) the container user for this account uuid. */
    private fun roomForAccount(): Int {
        val p = prefs()
        val existing = p.getInt("room_$accountUuid", -1)
        if (existing >= 0) return existing
        val next = p.getInt("next_room", 1)
        p.edit().putInt("room_$accountUuid", next).putInt("next_room", next + 1).apply()
        return next
    }

    private fun setState(text: String, button: String?, onClick: (() -> Unit)?) {
        runOnUiThread {
            status.text = text
            if (button == null || onClick == null) {
                actionButton.visibility = Button.GONE
            } else {
                actionButton.visibility = Button.VISIBLE
                actionButton.text = button
                actionButton.setOnClickListener { onClick() }
            }
        }
    }

    private fun diag(event: String) {
        try {
            val am = getSystemService(Context.ACTIVITY_SERVICE) as ActivityManager
            val procs = am.runningAppProcesses?.filter { it.processName.startsWith(packageName) }
                ?.joinToString(",") { "${it.processName}:${it.pid}" } ?: "?"
            val top = try { am.appTasks.firstOrNull()?.taskInfo?.topActivity?.className } catch (_: Throwable) { null }
            val f = File(filesDir, "cloneroom-diag.txt")
            val line = "${System.currentTimeMillis()} room=$roomUserId $event procs=[$procs] top=$top\n"
            // Append-only: read+rewrite of the whole diag file on every
            // launch event was IO on the launch path. Trim rarely.
            if (f.exists() && f.length() > 65536) f.writeText(f.readText().takeLast(6000))
            f.appendText(line)
            Log.i(TAG, line.trim())
        } catch (_: Throwable) {}
    }

    private fun prepareRoom() {
        if (!prepareInFlight.compareAndSet(false, true)) return
        if (accountUuid.isEmpty()) {
            prepareInFlight.set(false)
            setState("CloneRoom: missing account id.", null, null)
            return
        }
        roomUserId = roomForAccount()
        val title = if (accountLabel.isNotEmpty()) accountLabel else accountUuid.take(8)
        setState("Muse Resmi — $title\nRoom #$roomUserId: menyiapkan…", null, null)
        Thread {
            try {
                val core = BlackBoxCore.get()
                core.createUser(roomUserId)
                if (core.isInstalled(MUSE_PACKAGE, roomUserId)) {
                    launchMuse(title)
                    return@Thread
                }
                val apk = museApkFile()
                if (!apk.exists() || apk.length() == 0L) {
                    setState(
                        "Muse Resmi — $title\nRoom #$roomUserId siap, tapi APK Muse resmi belum diimpor.\n" +
                            "Pilih file Muse.apk sekali saja; MultiDeck menyimpannya untuk semua room akun.",
                        "Import Muse.apk"
                    ) { pickApk() }
                    prepareInFlight.set(false)
                    return@Thread
                }
                installAndLaunch(title, apk)
            } catch (t: Throwable) {
                prepareInFlight.set(false)
                Log.e(TAG, "prepareRoom failed", t)
                setState("CloneRoom gagal menyiapkan room:\n${describe(t)}", "Coba lagi") { prepareRoom() }
            }
        }.start()
    }

    /**
     * Adaptive warm-keep: two Muse container processes OOM/ANR a low-RAM
     * phone (second-account crash), but stopping the previous room on
     * every switch forces a slow cold start. Keep the most recent other
     * room warm only when RAM headroom is clearly high; otherwise stop
     * all others (previous safe behavior). Install always stops all.
     * Room data/login on disk are never touched.
     */
    private fun keepOtherBudget(reason: String): Int {
        if (reason == "install") return 0
        val am = getSystemService(Context.ACTIVITY_SERVICE) as ActivityManager
        val info = ActivityManager.MemoryInfo(); am.getMemoryInfo(info)
        val availMb = info.availMem / (1024 * 1024)
        val keep = if (!info.lowMemory && availMb >= 2200) 1 else 0
        diag("warmBudget reason=$reason availMemMb=$availMb lowMemory=${info.lowMemory} keepOthers=$keep")
        return keep
    }

    private fun touchWarmOrder() {
        val order = prefs().getString("warm_order", "").orEmpty()
            .split(",").mapNotNull { it.toIntOrNull() }.filter { it != roomUserId }
        prefs().edit().putString("warm_order", (listOf(roomUserId) + order).take(4).joinToString(",")).apply()
    }

    private fun stopOtherRooms(reason: String) {
        val keep = keepOtherBudget(reason)
        val order = prefs().getString("warm_order", "").orEmpty()
            .split(",").mapNotNull { it.toIntOrNull() }
        val others = prefs().all.entries
            .filter { it.key.startsWith("room_") }
            .mapNotNull { (it.value as? Int) }
            .filter { it != roomUserId }
            .distinct()
            .sortedBy { val i = order.indexOf(it); if (i < 0) Int.MAX_VALUE else i }
        val toStop = others.drop(keep)
        if (toStop.isEmpty()) { diag("stopOtherRooms none reason=$reason kept=${others.take(keep)}"); return }
        val pidsBefore = roomPids()
        for (other in toStop) {
            try {
                BlackBoxCore.get().stopPackage(MUSE_PACKAGE, other)
                diag("stopOtherRoom room=$other reason=$reason")
            } catch (t: Throwable) {
                diag("stopOtherRoom room=$other failed ${t.javaClass.simpleName}:${t.message}")
            }
        }
        var waited = 0
        while (waited < 2500 && roomPids().intersect(pidsBefore).isNotEmpty()) {
            Thread.sleep(50); waited += 50
        }
        diag("stopOtherRooms done reason=$reason waitedMs=$waited kept=${others.take(keep)} availMemMb=${availMemMb()}")
    }

    private fun availMemMb(): Long = try {
        val am = getSystemService(Context.ACTIVITY_SERVICE) as ActivityManager
        val info = ActivityManager.MemoryInfo()
        am.getMemoryInfo(info)
        info.availMem / (1024 * 1024)
    } catch (_: Throwable) { -1 }

    private fun thisRoomRunning(): Boolean = try {
        BlackBoxCore.isRunningApplication(MUSE_PACKAGE, roomUserId)
    } catch (_: Throwable) { false }

    private fun installAndLaunch(title: String, apk: File) {
        setState("Muse Resmi — $title\nMenginstall Muse resmi ke room #$roomUserId… (sekali per akun)", null, null)
        Thread {
            try {
                // Installing a second room while the first Muse stays
                // warm is the ANR path: free its memory first.
                stopOtherRooms("install")
                val core = BlackBoxCore.get()
                // Muse needs Google services (FCM etc.); best-effort GMS in-room.
                try {
                    if (core.isSupportGms && !core.isInstallGms(roomUserId)) {
                        val gms = core.installGms(roomUserId)
                        Log.i(TAG, "installGms success=${gms.success} msg=${gms.msg}")
                    }
                } catch (t: Throwable) {
                    Log.w(TAG, "installGms failed (continuing)", t)
                }
                val result = core.installPackageAsUser(apk, roomUserId)
                if (result.success) {
                    launchMuse(title)
                } else {
                    setState(
                        "Install Muse ke room gagal: ${result.msg}\n" +
                            "APK mungkin tidak cocok dengan container. Coba import ulang Muse.apk yang lain.",
                        "Import Muse.apk lain"
                    ) { pickApk() }
                    prepareInFlight.set(false)
                }
            } catch (t: Throwable) {
                prepareInFlight.set(false)
                Log.e(TAG, "install failed", t)
                setState("Install Muse ke room gagal: ${t.message}", "Coba lagi") { prepareRoom() }
            }
        }.start()
    }

    private fun launchMuse(title: String) {
        // Warm-reuse first: killing the room on every tap forced a cold
        // Muse start in the container each time (main-thread stall ~6s in
        // :pN, ANR risk). If the room process is still alive, launchApk
        // brings the existing Muse forward. Only a room that does not
        // cover us within 4s (stale/wedged) gets the clean-restart path.
        // stopPackage only kills the process; room data/login untouched.
        setState("Muse Resmi — $title\nMembuka Muse resmi di room #$roomUserId…", null, null)
        Thread {
            val launchStarted = System.currentTimeMillis()
            var running = false
            var attempt = 0
            // attempt 0 = warm (only if THIS room is running; any :pN
            // process may belong to another account's room), then up to
            // 2 clean-restart attempts. Cold path stops other rooms
            // first so two Muse processes never compete for RAM.
            val warmPossible = thisRoomRunning()
            if (!warmPossible) stopOtherRooms("cold-launch")
            diag("launch warmPossible=$warmPossible availMemMb=${availMemMb()}")
            val maxAttempt = if (warmPossible) 2 else 1
            while (attempt <= maxAttempt && !running) {
                val warm = attempt == 0 && warmPossible
                attempt++
                val pidsBefore = roomPids()
                if (!warm) {
                    try {
                        diag("clean-restart attempt=$attempt")
                        BlackBoxCore.get().stopPackage(MUSE_PACKAGE, roomUserId)
                    } catch (t: Throwable) {
                        Log.w(TAG, "stopPackage before launch failed", t)
                        diag("stopPackage failed ${t.javaClass.simpleName}:${t.message}")
                    }
                    var waited = 0
                    while (waited < 2500 && roomPids().intersect(pidsBefore).isNotEmpty()) {
                        Thread.sleep(50); waited += 50
                    }
                    // No settle sleep when nothing was running: that was
                    // a flat 300ms tax on every cold launch.
                } else {
                    diag("warm-reuse attempt pids=$pidsBefore")
                }
                coveredByRoom = false
                launchInFlight = true
                val ok = try {
                    BlackBoxCore.get().launchApk(MUSE_PACKAGE, roomUserId)
                } catch (t: Throwable) {
                    Log.e(TAG, "launch failed", t)
                    diag("launchApk threw ${t.javaClass.simpleName}:${t.message}")
                    false
                }
                diag("launchApk attempt=$attempt warm=$warm ok=$ok")
                if (ok) {
                    // Warm: 3s to cover us. Cold start: 10s (Muse startup
                    // in container is heavy; do not kill it mid-start).
                    // Check first, then poll at 50ms so a fast cover is
                    // detected without a 100ms quantization delay.
                    val deadline = System.currentTimeMillis() + if (warm) 3000 else 10000
                    while (!running && System.currentTimeMillis() < deadline) {
                        running = coveredByRoom ||
                            (roomPids().subtract(pidsBefore).isNotEmpty() && roomAlive()) ||
                            (warm && roomAlive())
                        if (!running) Thread.sleep(50)
                    }
                }
                launchInFlight = false
                diag("attempt=$attempt warm=$warm running=$running covered=$coveredByRoom elapsedMs=${System.currentTimeMillis() - launchStarted}")
                if (!running && attempt <= maxAttempt) {
                    setState("Muse Resmi — $title\nRoom belum merespons, restart bersih…", null, null)
                }
            }
            prepareInFlight.set(false)
            if (running) touchWarmOrder()
            if (running) {
                runOnUiThread { if (!isFinishing) finish() }
            } else {
                val tail = try {
                    File(filesDir, "cloneroom-diag.txt").readText().takeLast(1200)
                } catch (_: Throwable) { "" }
                setState(
                    "Muse resmi tidak merespons di room #$roomUserId setelah restart bersih.\n" +
                        "Login tetap tersimpan. Coba buka lagi.\n\nDiag:\n$tail",
                    "Coba buka lagi"
                ) { prepareRoom() }
            }
        }.start()
    }

    private fun roomPids(): Set<Int> = try {
        val am = getSystemService(Context.ACTIVITY_SERVICE) as ActivityManager
        am.runningAppProcesses?.filter { it.processName.startsWith("$packageName:p") }
            ?.map { it.pid }?.toSet() ?: emptySet()
    } catch (_: Throwable) { emptySet() }

    private fun roomAlive(): Boolean {
        // Per-room signal only: any :pN process / ProxyActivity may be
        // another account's room and must not count as this room alive.
        if (thisRoomRunning()) return true
        return coveredByRoom
    }

    private fun pickApk() {
        val intent = Intent(Intent.ACTION_OPEN_DOCUMENT).apply {
            addCategory(Intent.CATEGORY_OPENABLE)
            type = "application/vnd.android.package-archive"
        }
        @Suppress("DEPRECATION")
        startActivityForResult(intent, REQ_PICK_APK)
    }

    @Deprecated("Deprecated in Java")
    override fun onActivityResult(requestCode: Int, resultCode: Int, data: Intent?) {
        super.onActivityResult(requestCode, resultCode, data)
        if (requestCode != REQ_PICK_APK) return
        val uri: Uri? = data?.data
        if (resultCode != RESULT_OK || uri == null) {
            setState("Import dibatalkan. Room belum punya Muse resmi.", "Import Muse.apk") { pickApk() }
            return
        }
        setState("Menyalin Muse.apk ke MultiDeck…", null, null)
        Thread {
            try {
                val dest = museApkFile()
                dest.parentFile?.mkdirs()
                contentResolver.openInputStream(uri)?.use { input ->
                    dest.outputStream().use { output -> input.copyTo(output) }
                } ?: throw IllegalStateException("cannot open selected file")
                val info = packageManager.getPackageArchiveInfo(dest.absolutePath, 0)
                Log.i(TAG, "imported apk pkg=${info?.packageName} version=${info?.versionName} size=${dest.length()}")
                if (info == null || info.packageName != MUSE_PACKAGE) {
                    dest.delete()
                    setState(
                        "File itu bukan APK Muse resmi (package ${info?.packageName ?: "?"}). " +
                            "Pilih Muse.apk yang benar.",
                        "Import Muse.apk"
                    ) { pickApk() }
                    return@Thread
                }
                prepareRoom()
            } catch (t: Throwable) {
                Log.e(TAG, "import failed", t)
                setState("Import Muse.apk gagal: ${t.message}", "Import Muse.apk") { pickApk() }
            }
        }.start()
    }

    private fun deleteRoom() {
        if (accountUuid.isEmpty()) return
        val room = prefs().getInt("room_$accountUuid", -1)
        if (room < 0) return
        Thread {
            try {
                BlackBoxCore.get().uninstallPackageAsUser(MUSE_PACKAGE, room)
                BlackBoxCore.get().deleteUser(room)
            } catch (t: Throwable) {
                Log.w(TAG, "deleteRoom failed", t)
            }
            prefs().edit().remove("room_$accountUuid").apply()
        }.start()
    }

    private fun describe(t: Throwable): String {
        val sb = StringBuilder()
        var cur: Throwable? = t
        var depth = 0
        while (cur != null && depth < 4) {
            if (depth > 0) sb.append("\ncaused by: ")
            sb.append(cur.javaClass.name).append(": ").append(cur.message)
            cur = cur.cause
            depth++
        }
        return sb.toString()
    }

    companion object {
        private const val TAG = "CloneRoom"
        private const val PREFS = "cloneroom_rooms"
        private const val MUSE_PACKAGE = "com.facebook.aura"
        private const val REQ_PICK_APK = 7101
        const val EXTRA_UUID = "cloneroom_uuid"
        const val EXTRA_LABEL = "cloneroom_label"
        const val EXTRA_ACTION = "cloneroom_action"
        const val ACTION_DELETE = "delete"
    }
}
