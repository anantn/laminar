package `in`.kix.laminar

import org.json.JSONArray
import java.io.File
import kotlin.system.exitProcess

/** Say.kt against the cases that every app has.  */
fun main(args: Array<String>) {
    var bad = 0
    fun same(got: String, want: String, why: String) {
        if (got != want) { bad++; println("$why: $got is not $want") }
    }
    val cases = JSONArray(File(args[0]).readText())
    for (i in 0 until cases.length()) {
        val case = cases.getJSONObject(i)
        Say.set(case.toString())
        val said = case.getJSONArray("said")
        for (j in 0 until said.length()) {
            val (n, want) = said.getJSONArray(j).let { it.getInt(0) to it.getString(1) }
            same(N(n, "1 file for {name}", "{n} files for {name}", "Sam"), want, case.getString("why"))
        }
    }
    val forms = cases.getJSONObject(0).getString("forms")
    Say.set("""{"forms": "$forms", "texts": {"Pair again": "Neu koppeln", "Pair with {}": "Mit {0} koppeln", "{} to {}": "{1} ab {0}", "{} ms": "ms"}}""")
    same(T("Pair again"), "Neu koppeln", "without parts")
    same(F("Pair with {name}", "Sam"), "Mit Sam koppeln", "with a part")
    same(F("{from} to {to}", 1, 2), "2 ab 1", "in another order")
    same(F("{delay} ms", 7), "7 ms", "broken, so in English")
    same(F("Not there {n}", 1), "Not there 1", "missing, so in English")
    val computers = { n: Int -> N(n, "{name} can use 1 computer", "{name} can use {n} computers", "Sam") }
    Say.set("""{"forms": "$forms", "texts": {"{} can use {} computers": {"one": "{0} kann einen Computer benutzen", "other": "{0} kann {1} Computer benutzen"}}}""")
    same(computers(1), "Sam kann einen Computer benutzen", "a number that isn't first")
    same(computers(2), "Sam kann 2 Computer benutzen", "a number that isn't first")
    Say.set("{}")
    same(computers(1), "Sam can use 1 computer", "English, one")
    same(computers(2), "Sam can use 2 computers", "English, two")
    same(F("Pair with {name}", "Sam"), "Pair with Sam", "English")
    println(if (bad == 0) "ok" else "$bad wrong")
    exitProcess(if (bad == 0) 0 else 1)
}
