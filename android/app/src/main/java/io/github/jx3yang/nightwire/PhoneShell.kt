package io.github.jx3yang.nightwire

import android.graphics.Typeface
import android.os.Build
import android.text.TextUtils
import android.view.Gravity
import android.view.MotionEvent
import android.view.View
import android.view.ViewGroup.LayoutParams.MATCH_PARENT
import android.view.ViewGroup.LayoutParams.WRAP_CONTENT
import android.view.WindowInsets
import android.view.inputmethod.InputMethodManager
import android.widget.FrameLayout
import android.widget.LinearLayout
import android.widget.TextView
import org.json.JSONObject
import kotlin.math.abs

/** One live conversation. The same library slides over it on a phone and
 * occupies a permanent column when a foldable or tablet has room. */
internal class PhoneShell(val k: Kit, private val actions: MainActivity) : FrameLayout(k.context) {
    val library = LibraryView(k, actions)
    val chat = ChatView(k, actions)
    private val dashboard = HomeView(k, showHeader = false)
    private val content = k.column()
    private val holder = FrameLayout(context)
    private val scrim = View(context)
    private val mainTitle = k.text("Home", 17, k.text)
    private val subtitle = k.text("", 12, k.muted)
    private val menu = k.action("menu", "Sessions") { showLibrary(true) }
    private val menuDot = View(context).apply { background = k.round(k.dot, 4) }
    private val menuSlot = FrameLayout(context)
    private val avatar = k.agent("codex")
    private val options = k.action("more", "Conversation actions") { actions.chatMenu() }
    private val settings = k.action("gear", "Settings") { actions.settings() }
    private val start = k.action("new", "New session") { actions.create("") }
    private val banner = k.button("") { if (offline != null) actions.refresh() else actions.checkUpdate() }
    var drawer = false
        private set
    var wide = false
        private set
    private var offline: String? = null
    private var update: String? = null
    private var startX = 0f
    private var startY = 0f
    private var tracking = false
    private var moving = false
    private var paneWidth = 0
    private var insetWidth = -1
    private var homeRecord: JSONObject? = null
    private var homeNotice: String? = null
    private var shownView: View? = null

    init {
        setBackgroundColor(k.bg)
        chat.onAgentChanged = { k.bindAgent(avatar, it) }
        if (Build.VERSION.SDK_INT >= 30) setOnApplyWindowInsetsListener { _, insets ->
            val safe = insets.getInsets(WindowInsets.Type.systemBars() or WindowInsets.Type.displayCutout() or WindowInsets.Type.ime())
            setPadding(safe.left, safe.top, safe.right, safe.bottom)
            insets
        }
        addView(content, LayoutParams(MATCH_PARENT, MATCH_PARENT))
        val toolbar = k.row().apply {
            minimumHeight = k.dp(58)
            setPadding(k.dp(4), k.dp(4), k.dp(4), k.dp(4))
            menuSlot.addView(menu, MATCH_PARENT, MATCH_PARENT)
            menuSlot.addView(menuDot, LayoutParams(k.dp(8), k.dp(8), Gravity.TOP or Gravity.END)
                .apply { setMargins(0, k.dp(6), k.dp(5), 0) })
            addView(menuSlot, k.dp(48), k.dp(48))
            addView(avatar, LinearLayout.LayoutParams(k.dp(32), k.dp(32)).apply {
                marginStart = k.dp(4); marginEnd = k.dp(4)
            })
            mainTitle.apply { typeface = Typeface.DEFAULT_BOLD; oneLine() }
            subtitle.oneLine()
            addView(k.column().apply {
                gravity = Gravity.CENTER_VERTICAL
                minimumHeight = k.dp(48)
                setPadding(k.dp(8), 0, k.dp(5), 0)
                background = k.touch(0, 12)
                isFocusable = true
                setOnClickListener { if (shownView === chat) actions.chatMenu() else actions.machines() }
                addView(mainTitle, MATCH_PARENT, WRAP_CONTENT)
                addView(subtitle, LinearLayout.LayoutParams(MATCH_PARENT, WRAP_CONTENT).apply { topMargin = k.dp(2) })
            }, chatWeight())
            addView(start)
            addView(settings)
            addView(options)
        }
        content.addView(toolbar, MATCH_PARENT, WRAP_CONTENT)
        content.addView(k.divider())
        banner.visibility = GONE
        banner.setSingleLine(false)
        banner.maxLines = 3
        content.addView(banner, LinearLayout.LayoutParams(MATCH_PARENT, WRAP_CONTENT).apply {
            setMargins(k.dp(12), k.dp(6), k.dp(12), k.dp(4))
        })
        content.addView(holder, LinearLayout.LayoutParams(MATCH_PARENT, 0, 1f))
        scrim.apply {
            setBackgroundColor(0xa6000000.toInt())
            visibility = GONE
            contentDescription = "Close sessions"
            setOnClickListener { showLibrary(false) }
        }
        addView(scrim, MATCH_PARENT, MATCH_PARENT)
        library.visibility = GONE
        library.closeDrawer.setOnClickListener { showLibrary(false) }
        library.elevation = k.dp(4).toFloat()
        addView(library, LayoutParams(k.dp(320), MATCH_PARENT))
        mount(dashboard)
    }

    private fun TextView.oneLine() { setSingleLine(); ellipsize = TextUtils.TruncateAt.END }

    override fun onMeasure(widthMeasureSpec: Int, heightMeasureSpec: Int) {
        val w = MeasureSpec.getSize(widthMeasureSpec) - paddingLeft - paddingRight
        if (w != insetWidth && w > 0) {
            insetWidth = w
            wide = w >= k.dp(760)
            paneWidth = if (wide) (w * .33f).toInt().coerceIn(k.dp(304), k.dp(384))
                else minOf(k.dp(390), maxOf(1, w - k.dp(38)))
            (library.layoutParams as LayoutParams).width = paneWidth
            (content.layoutParams as LayoutParams).marginStart = if (wide) paneWidth else 0
            menuSlot.visibility = if (wide) GONE else VISIBLE
            library.closeDrawer.visibility = menuSlot.visibility
            showLibrary(drawer && !wide, false)
        }
        // Keep the agent visible when the keyboard collapses the selector row.
        super.onMeasure(widthMeasureSpec, heightMeasureSpec)
        val icon = if (shownView === chat && !chat.showingAgentSelector) VISIBLE else GONE
        if (icon != avatar.visibility) {
            avatar.visibility = icon
            super.onMeasure(widthMeasureSpec, heightMeasureSpec)
        }
    }

    fun showLibrary(open: Boolean, animate: Boolean = true) {
        val wasOpen = drawer
        drawer = open && !wide
        val shown = wide || drawer
        val endX = if (shown) 0f else -paneWidth.toFloat()
        library.animate().cancel()
        scrim.animate().cancel()
        content.importantForAccessibility = if (drawer) IMPORTANT_FOR_ACCESSIBILITY_NO_HIDE_DESCENDANTS else IMPORTANT_FOR_ACCESSIBILITY_AUTO
        if (drawer && !wasOpen || wasOpen && !drawer) hideKeyboard()
        if (!animate || wide || !isLaidOut) {
            library.translationX = endX
            library.visibility = if (shown) VISIBLE else GONE
            scrim.alpha = if (drawer) 1f else 0f
            scrim.visibility = if (drawer) VISIBLE else GONE
        } else {
            library.visibility = VISIBLE
            scrim.visibility = VISIBLE
            library.animate().translationX(endX).setDuration(185).withEndAction {
                if (!drawer && !wide) library.visibility = GONE
            }.start()
            scrim.animate().alpha(if (drawer) 1f else 0f).setDuration(160).withEndAction {
                if (!drawer) scrim.visibility = GONE
            }.start()
        }
        if (wasOpen && !drawer) chat.retrySeen()
    }

    // Leave the system back edge and vertical list gestures alone.
    override fun onInterceptTouchEvent(e: MotionEvent): Boolean {
        if (wide) return false
        if (e.actionMasked == MotionEvent.ACTION_DOWN) {
            startX = e.x; startY = e.y
            tracking = drawer || startX < k.dp(42)
            moving = false
        } else if (e.actionMasked == MotionEvent.ACTION_MOVE && tracking) {
            val distance = if (drawer) startX - e.x else e.x - startX
            val vertical = abs(e.y - startY)
            if (vertical > k.dp(10) && vertical >= abs(distance)) tracking = false
            else if (distance > k.dp(12) && distance > vertical * 1.25f) {
                moving = true
                library.animate().cancel()
                scrim.animate().cancel()
                if (!drawer) { library.visibility = VISIBLE; scrim.visibility = VISIBLE }
                return true
            }
        }
        return false
    }

    override fun onTouchEvent(event: MotionEvent): Boolean {
        if (!moving || wide) return super.onTouchEvent(event)
        val x = ((if (drawer) 0f else -paneWidth.toFloat()) + event.x - startX).coerceIn(-paneWidth.toFloat(), 0f)
        when (event.actionMasked) {
            MotionEvent.ACTION_MOVE -> {
                library.translationX = x
                scrim.alpha = 1 + x / paneWidth
            }
            MotionEvent.ACTION_UP, MotionEvent.ACTION_CANCEL -> {
                moving = false
                val open = when {
                    event.actionMasked == MotionEvent.ACTION_CANCEL -> drawer
                    !drawer -> x > -paneWidth * .5f
                    else -> {
                        val elapsed = (event.eventTime - event.downTime).coerceAtLeast(1)
                        val flick = -x >= k.dp(20) && -x * 1000 >= k.dp(400) * elapsed
                        !flick && -x < k.dp(48)
                    }
                }
                showLibrary(open)
            }
        }
        return true
    }

    fun hideKeyboard() {
        context.getSystemService(InputMethodManager::class.java)?.hideSoftInputFromWindow(windowToken, 0)
        findFocus()?.clearFocus()
    }
    private fun mount(next: View) {
        if (shownView === next) return
        holder.removeAllViews()
        holder.addView(next, MATCH_PARENT, MATCH_PARENT)
        shownView = next
    }

    fun updateAvailable(version: String) { update = version; banner() }
    private fun banner() {
        banner.visibility = if (offline != null || update != null) VISIBLE else GONE
        banner.text = offline ?: update?.let { "Update Nightwire  ·  $it" }
        banner.setTextColor(if (offline != null) k.claude else k.accent)
    }

    fun render(host: LiveHost, busy: Boolean) {
        val list = host.list
        val selected = host.location
        val row = host.row
        val name = host.machine.name
        val isChat = selected != null
        val status = if (host.online) name else if (host.error == null) "Connecting to $name…" else "$name · Offline"
        offline = host.error ?: if (host.reconnecting) "Reconnecting…" else null
        banner()
        library.render(list, selected?.id, name, host.online)
        var unread = false
        list?.optJSONArray("sessions").eachObject { if (!it.isChild() && it.optBoolean("unread")) unread = true }
        menuDot.visibility = if (unread) VISIBLE else GONE
        menu.contentDescription = if (unread) "Sessions, unread messages" else "Sessions"
        options.visibility = if (isChat) VISIBLE else GONE
        settings.visibility = if (isChat) GONE else VISIBLE
        start.visibility = if (!isChat && host.online) VISIBLE else GONE
        subtitle.text = status
        if (selected == null) {
            mount(dashboard)
            mainTitle.text = "Home"
            if (homeRecord !== host.home || homeNotice != host.homeError || homeRecord == null) {
                homeRecord = host.home
                homeNotice = host.homeError
                dashboard.render(homeRecord, name, homeNotice)
            }
        } else {
            val session = row ?: JSONObject().put("id", selected.id).put("agent", selected.id.substringAfter(':'))
            val agent = session.chatString("agent")
            if (!selected.new) k.bindAgent(avatar, agent)
            mainTitle.text = if (selected.new) "New session" else if (row != null && list != null) list.titleFor(row) else "Conversation"
            if (host.online) {
                val detail = when {
                    selected.new -> selected.folder.ifBlank { "Default" }
                    selected.discord -> "Discord history"
                    session.isChild() -> "Subagent"
                    else -> k.agentName(agent)
                }
                val policy = host.page.optJSONObject("autoresume")
                val enabled = policy?.optBoolean("enabled") == true
                val due = if (enabled) policy?.optLong("due") ?: 0L else 0L
                val failed = host.page.chatString("state").ifBlank { session.chatString("state") } == "Failed"
                val reset = if (due > 0) due else session.optLong("limit_reset")
                val hint = when {
                    failed && reset in 1L..253402300799L -> {
                        val time = java.time.format.DateTimeFormatter.ofPattern("HH:mm")
                            .withZone(java.time.ZoneId.systemDefault()).format(java.time.Instant.ofEpochSecond(reset))
                        if (due > 0) "5h limit · Auto-resume $time" else "5h limit · Reset $time"
                    }
                    failed && session.chatString("failure_reason").isNotBlank() -> session.chatString("failure_reason")
                    failed && session.chatString("agent") == "koji" -> "No detail from Koji. Check credits and connection"
                    enabled -> "Auto-resume on"
                    else -> ""
                }
                subtitle.text = when {
                    host.preview != null -> "Saved messages · Refreshing…"
                    hint.isEmpty() -> "$detail  ·  $name"
                    else -> "$hint  ·  $detail  ·  $name"
                }
            }
            mount(chat)
            chat.render(list ?: JSONObject(), session, host.preview ?: host.page, busy || !host.ready || row == null,
                name, host.machine.id + selected.key, selected.key)
        }
    }
}
