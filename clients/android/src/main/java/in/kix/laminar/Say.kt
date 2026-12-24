package `in`.kix.laminar

import org.json.JSONException
import org.json.JSONObject

/**
 * Texts in the person's language. The English text is the key, so the code says
 * what it shows. A text that is missing or broken shows in English.
 * core/live/src/texts.rs does the same for
 * what the core says, from the same files, which tools/texts.py writes.
 * texts/counting.json has the cases that every app is tried with.
 */
object Say {
    /** The language's texts by key, with {} for each part. Empty is English. */
    private var texts = emptyMap<String, Any>()
    /** Which form a number takes: a letter for each of 0 to 99, then for 100 to
     *  199, which stand for every larger number with the same last two digits. */
    private var forms = ""
    private val part = Regex("""\{(\w+)\}""")

    /** Once, before the first page. */
    fun set(json: String) {
        texts = emptyMap()
        try {
            val all = JSONObject(json)
            val own = all.getJSONObject("texts")
            forms = all.getString("forms")
            if (forms.length == 200) texts = own.keys().asSequence().associateWith(own::get)
        } catch (_: JSONException) {}
    }

    internal fun plain(text: String) = texts[text] as? String ?: text

    internal fun fill(english: String, values: List<Any>) = translated(english)?.let { by(it, values) } ?: inOrder(english, values)
    internal fun count(n: Int, one: String, many: String, more: List<Any>): String {
        val at = part.findAll(many).indexOfFirst { it.groupValues[1] == "n" }
        val all = more.take(at) + n + more.drop(at)
        return translated(many, n, at)?.let { by(it, all) } ?: if (n == 1) inOrder(one, more) else inOrder(many, all)
    }
    /** English has its parts by name, in order. */
    private fun inOrder(text: String, values: List<Any>): String {
        var next = 0
        return part.replace(text) { values.getOrNull(next++)?.toString() ?: "" }
    }
    /** A translation has them by their number. */
    private fun by(text: String, values: List<Any>) = part.replace(text) { values.getOrNull(it.groupValues[1].toInt())?.toString() ?: "" }
    private fun translated(english: String, count: Int? = null, number: Int = 0): String? {
        if (texts.isEmpty()) return null
        val size = part.findAll(english).count()
        // Whether it has all parts of the English. "One" may leave the number
        // out, but only where it is no other number, as 0 or 21.
        fun whole(words: Any?, one: Boolean): Boolean {
            val used = part.findAll(words as? String ?: return false).map { it.groupValues[1].toIntOrNull() ?: -1 }.toSet()
            return used.all { it in 0 until size } && (0 until size).all { it in used || one && it == number }
        }
        val found = texts[part.replace(english, "{}")]
        if (found !is JSONObject) return (found as? String)?.takeIf { whole(it, false) }
        val onlyOne = forms.indexOf('1') == 1 && forms.lastIndexOf('1') == 1
        if (!found.has("other") || !found.keys().asSequence().all { whole(found[it], onlyOne && it == "one") }) return null
        val form = when (count?.let { forms[if (it < 100) maxOf(it, 0) else 100 + it % 100] }) { '1' -> "one"; 'f' -> "few"; 'm' -> "many"; else -> "other" }
        return found.optString(form).ifEmpty { found.getString("other") }
    }
}

/** A text without parts: T("Pair again"). */
fun T(text: String): String = Say.plain(text)

/** One with parts, in their order in the English: F("Pair with {name}", name).
 *  A part is a name or a number, never a piece of a sentence. */
fun F(text: String, vararg parts: Any): String = Say.fill(text, parts.asList())

/** For a number of things, with a whole sentence for 1 and for every other number,
 *  which is the key: N(n, "1 file for {name}", "{n} files for {name}", name). The
 *  number is {n}, wherever it stands. */
fun N(n: Int, one: String, many: String, vararg parts: Any): String =
    Say.count(n, one, many, parts.asList())
