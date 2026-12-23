package `in`.kix.laminar

import android.content.Context
import org.json.JSONArray
import org.json.JSONObject

/**
 * A shortcut of the person's own on the quick menu: one icon, a name, and the keys it
 * presses together on the computer, as USB usages with the modifiers first
 * (Command Space is 227, 44). The same fields as OwnBar.swift and
 * core/live/src/shortcut.rs; each viewer remembers its own.
 */
data class Shortcut(val id: String, val name: String, val keys: List<Int>, val icon: String = "command") {
    /** Its name, or its keys when it has none. */
    fun title(pc: Boolean) = name.ifBlank { spell(keys, pc) }

    companion object {
        /** icons.json "shortcuts" "icons": each drawn as the shared icon sc.NAME. */
        val ICONS = listOf("command", "search", "sparkle", "voice", "terminal", "play", "camera", "lock", "grid", "window", "moon", "bolt", "star", "undo", "copy", "key")
        val MODIFIERS = listOf(Triple(224, "⌃", T("Ctrl")), Triple(226, "⌥", T("Alt")), Triple(225, "⇧", T("Shift")), Triple(227, "⌘", T("Win")))
        fun isModifier(u: Int) = u in 224..231
        fun keyName(u: Int): String = when (u) {
            44 -> T("Space"); 40 -> T("Return"); 41 -> T("Esc"); 43 -> T("Tab"); 42 -> T("Delete")
            in 4..29 -> ('A' + (u - 4)).toString()
            in 30..38 -> ('1' + (u - 30)).toString()
            39 -> "0"
            in 58..69 -> "F${u - 57}"
            80 -> "←"; 79 -> "→"; 82 -> "↑"; 81 -> "↓"
            else -> "?"
        }
        fun capName(u: Int) = when (u) { 44 -> "␣"; 40 -> "↩"; 41 -> "esc"; 43 -> "⇥"; 42 -> "⌫"; else -> keyName(u) }
        /** "⇧⌘ 4" for a Mac, "Shift+Win+4" for a PC. */
        fun spell(keys: List<Int>, pc: Boolean): String {
            val mods = MODIFIERS.filter { it.first in keys }
            val rest = keys.filter { !isModifier(it) }.map(::keyName)
            if (pc) return (mods.map { it.third } + rest).joinToString("+")
            val m = mods.joinToString("") { it.second }
            return listOf(m, rest.joinToString(" ")).filter { it.isNotEmpty() }.joinToString(" ")
        }
    }
}

/** The quick menu as the person arranged it on this phone for one computer (icons.json
 *  "ring"): its spots in order, and their shortcuts. `has` are the spots of this app that the
 *  computer has keys for. OwnBar in clients/apple/OwnBar.swift. */
class Menu(val shown: List<String>, val shortcuts: List<Shortcut>, private val has: List<String> = BUILT_IN) {
    fun shortcut(id: String) = shortcuts.firstOrNull { it.id == id }
    fun title(id: String, mac: Boolean) = shortcut(id)?.title(!mac) ?: RingSpot.entries.firstOrNull { it.id == id }?.let { T(if (mac) it.mac ?: it.title else it.title) } ?: ""
    val full get() = shown.size >= RingSpot.MOST
    /** What isn't on it, ready to add. */
    val tray get() = (has + shortcuts.map { it.id }).filter { it !in shown }

    private fun copy(shown: List<String> = this.shown, shortcuts: List<Shortcut> = this.shortcuts) = Menu(shown, shortcuts, has)
    /** Puts a spot on it at `at`, or before Laminar. */
    fun place(id: String, at: Int?): Menu {
        if (full || id in shown) return this
        val i = at ?: shown.indexOf(STAYS)
        return copy(last(shown.take(i) + id + shown.drop(i)))
    }
    fun move(id: String, to: Int): Menu = (shown - id).let { copy(last(it.take(to) + id + it.drop(to))) }
    fun off(id: String) = if (id == STAYS) this else copy(shown - id)
    /** With this shortcut, changed or new. */
    fun with(s: Shortcut) = if (shortcut(s.id) != null) copy(shortcuts = shortcuts.map { if (it.id == s.id) s else it }) else copy(shortcuts = shortcuts + s).place(s.id, null)
    fun without(id: String) = copy(shown - id, shortcuts.filter { it.id != id })

    fun json(): String = JSONObject()
        .put("shown", JSONArray(shown))
        .put("shortcuts", JSONArray(shortcuts.map { JSONObject().put("id", it.id).put("name", it.name).put("keys", JSONArray(it.keys)).put("icon", it.icon) }))
        .toString()

    companion object {
        /** The spot that opens More: always there, and the last, at the bottom of the ring. */
        const val STAYS = "laminar"
        val BUILT_IN = RingSpot.entries.filter { "android" in it.on }.map { it.id }
        private fun last(all: List<String>) = all - STAYS + STAYS
        fun icon(id: String) = RingSpot.entries.firstOrNull { it.id == id }?.icon ?: "sc.command"
        /** Nobody searches the desktop or switches windows in Steam (launch.rs). */
        private val DESKTOP = listOf("windows", "search")
        /** Of a computer that lacks `without`; `of` is the computer, and " steam" when it started in that. */
        fun first(of: String, without: List<String>) =
            Menu(RingSpot.touch - without.toSet() - (if (of.endsWith(" steam")) DESKTOP.toSet() else emptySet()), emptyList(), BUILT_IN - without.toSet())
        private const val KEY = "ring.spots"
        private fun parse(text: String?): Menu? {
            val o = text?.let { runCatching { JSONObject(it) }.getOrNull() } ?: return null
            val list = o.optJSONArray("shortcuts") ?: JSONArray()
            val shortcuts = List(list.length()) { i ->
                val s = list.getJSONObject(i)
                val keys = s.getJSONArray("keys")
                Shortcut(s.getString("id"), s.optString("name"), List(keys.length()) { keys.getInt(it) }, s.optString("icon", "command"))
            }
            return Menu(o.optJSONArray("shown")?.let { a -> List(a.length()) { a.getString(it) } } ?: emptyList(), shortcuts)
        }
        fun load(context: Context, of: String, mac: Boolean, without: List<String>): Menu {
            val first = first(of, without)
            // One menu for all, before each computer had its own: it was made for a Mac.
            val old = mac && !of.endsWith(" steam")
            val saved = parse(context.settings.getString("$KEY.$of", null) ?: if (old) context.settings.getString(KEY, null) else null)
            if (saved != null) {
                val known = (first.has + saved.shortcuts.map { it.id }).toSet()
                val shown = saved.shown.filter { it in known }.distinct()
                return Menu((shown - STAYS).take(RingSpot.MOST - 1) + STAYS, saved.shortcuts, first.has)
            }
            // The shortcuts that stood on the bar before there was a ring.
            val bar = (if (old) parse(context.settings.getString("bar.shortcuts", null)) else null) ?: return first
            return bar.shown.filter { bar.shortcut(it) != null }.fold(first.copy(shortcuts = bar.shortcuts)) { m, id -> m.place(id, null) }
        }
        fun save(context: Context, of: String, menu: Menu) = context.settings.edit().putString("$KEY.$of", menu.json()).apply()
    }
}
