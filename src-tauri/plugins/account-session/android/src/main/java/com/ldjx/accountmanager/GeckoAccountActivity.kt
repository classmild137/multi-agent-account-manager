package com.ldjx.accountmanager

import android.app.Activity
import android.graphics.Color
import android.os.Bundle
import android.view.Gravity
import android.view.ViewGroup
import android.widget.Button
import android.widget.LinearLayout
import android.widget.TextView
import android.widget.Toast
import org.mozilla.geckoview.AllowOrDeny
import org.mozilla.geckoview.GeckoResult
import org.mozilla.geckoview.GeckoRuntime
import org.mozilla.geckoview.GeckoSession
import org.mozilla.geckoview.GeckoSessionSettings
import org.mozilla.geckoview.GeckoView

/**
 * Experimental per-account GeckoView (Firefox engine) profile.
 * Isolation: GeckoSession contextId = account uuid, so cookies/storage are
 * separated per account. Login is fresh in this profile (no cookie transfer
 * from the WebView profile). Existing WebView path stays as fallback.
 */
class GeckoAccountActivity : Activity() {
    private var session: GeckoSession? = null
    private lateinit var titleView: TextView

    companion object {
        @Volatile private var runtime: GeckoRuntime? = null
        fun runtime(activity: Activity): GeckoRuntime =
            runtime ?: synchronized(this) {
                runtime ?: GeckoRuntime.create(activity.applicationContext).also { runtime = it }
            }
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        val uuid = intent.getStringExtra("gecko_uuid") ?: "default"
        val label = intent.getStringExtra("gecko_label") ?: uuid

        val root = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setBackgroundColor(Color.parseColor("#111827"))
        }
        val bar = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            setPadding(16, 12, 16, 12)
        }
        bar.addView(Button(this).apply {
            text = "← Accounts"
            setOnClickListener { finish() }
        })
        titleView = TextView(this).apply {
            text = "🦎 Gecko · $label"
            setTextColor(Color.WHITE)
            textSize = 15f
            setPadding(24, 0, 24, 0)
            layoutParams = LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f)
        }
        bar.addView(titleView)
        bar.addView(Button(this).apply {
            text = "Reload"
            setOnClickListener { session?.reload() }
        })
        root.addView(bar)

        val geckoView = GeckoView(this).apply {
            layoutParams = LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, 0, 1f
            )
        }
        root.addView(geckoView)
        setContentView(root)

        try {
            val settings = GeckoSessionSettings.Builder()
                .contextId("multideck-$uuid")
                .usePrivateMode(false)
                .useTrackingProtection(false)
                .userAgentMode(GeckoSessionSettings.USER_AGENT_MODE_DESKTOP)
                .viewportMode(GeckoSessionSettings.VIEWPORT_MODE_DESKTOP)
                .userAgentOverride(
                    "Mozilla/5.0 (Windows NT 10.0; Win64; x64; rv:150.0) Gecko/20100101 Firefox/150.0"
                )
                .build()
            val s = GeckoSession(settings)
            s.navigationDelegate = object : GeckoSession.NavigationDelegate {
                override fun onLocationChange(
                    session: GeckoSession, url: String?,
                    perms: MutableList<GeckoSession.PermissionDelegate.ContentPermission>,
                    hasUserGesture: Boolean,
                ) {
                    titleView.text = "🦎 Gecko · $label"
                }
                override fun onLoadRequest(
                    session: GeckoSession, request: GeckoSession.NavigationDelegate.LoadRequest
                ): GeckoResult<AllowOrDeny>? = GeckoResult.allow()
            }
            s.progressDelegate = object : GeckoSession.ProgressDelegate {
                override fun onPageStart(session: GeckoSession, url: String) {
                    titleView.text = "🦎 Loading… $label"
                }
                override fun onPageStop(session: GeckoSession, success: Boolean) {
                    titleView.text = "🦎 Gecko · $label"
                }
            }
            session = s
            s.open(runtime(this))
            geckoView.setSession(s)
            s.loadUri("https://muse.ai/")
        } catch (t: Throwable) {
            Toast.makeText(this, "Gecko gagal start: ${t.message}", Toast.LENGTH_LONG).show()
            titleView.text = "🦎 Gecko gagal: ${t.message}"
        }
    }

    override fun onDestroy() {
        session?.close()
        session = null
        super.onDestroy()
    }

    @Deprecated("Deprecated in Java")
    override fun onBackPressed() {
        val s = session
        if (s != null) {
            s.goBack()
        } else {
            @Suppress("DEPRECATION") super.onBackPressed()
        }
    }
}
