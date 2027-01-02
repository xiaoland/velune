package app.velune.android

import android.content.Context
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import app.velune.bindings.conversation.LocalizedText
import app.velune.bindings.conversation.TranscriptSummaryPart
import org.json.JSONObject

internal object L10n {
    private val slot = Regex("""\{(value|[0-9]+)\}""")
    private const val DIAGNOSTIC = "@diagnostic:"

    private class Catalog(val name: String, val entries: Map<String, String>) {
        val patterns = entries.keys.filter { it.startsWith(DIAGNOSTIC) }.sortedByDescending { it.length }
            .map { key ->
                val permissionLabels = key == "@diagnostic:代理「{0}」不支持所选权限「{1}」。可用权限为「{2}」（代理地址：{3}，请求：{4}，允许：{5}）"
                Triple(slot.split(key.removePrefix(DIAGNOSTIC)), entries.getValue(key), permissionLabels)
            }
    }

    // Locale changes update labels in place, including open editors with unsaved input.
    private var catalog by mutableStateOf(Catalog("zh-Hans", emptyMap()))

    val language: String get() = catalog.name

    // Android resolves the language against the app's configuration, including per-app overrides.
    fun configure(context: Context) {
        val name = context.getString(R.string.velune_catalog)
        if (name == catalog.name) return
        val entries = if (name == "zh-Hans") emptyMap() else {
            val json = context.assets.open("Velune-$name.json").bufferedReader().use { JSONObject(it.readText()) }
            json.keys().asSequence().associateWith { json.getString(it) }
        }
        catalog = Catalog(name, entries)
    }

    fun text(source: String): String = catalog.entries[source] ?: source

    fun text(source: String, vararg values: Any?): String = format(text(source), values.asList())

    // Core-written copy: translate the source template, then fill its slots.
    fun text(value: LocalizedText): String = format(text(value.template), value.args)

    fun transcriptSummary(parts: List<TranscriptSummaryPart>): String =
        parts.map { format(text(it.template), it.args) }
            .fold("") { summary, next -> if (summary.isEmpty()) next else text("{0}，{1}", summary, next) }

    private fun format(template: String, values: List<Any?>): String = slot.replace(template) {
        val index = it.groupValues[1].toIntOrNull() ?: 0
        if (index in values.indices) values[index].toString() else it.value
    }

    // Match only complete diagnostics. Names and IDs are left as provided by the core.
    fun diagnostic(message: String): String {
        val current = catalog
        current.entries[message]?.let { return it }
        patterns@ for ((parts, template, permissionLabels) in current.patterns) {
            if (!message.startsWith(parts.first()) || !message.endsWith(parts.last())) continue
            var start = parts.first().length
            val end = message.length - parts.last().length
            val values = mutableListOf<String>()
            for (i in 1 until parts.lastIndex) {
                val next = message.indexOf(parts[i], start)
                if (next < 0) continue@patterns
                values.add(message.substring(start, next))
                start = next + parts[i].length
            }
            if (start > end) continue
            values.add(message.substring(start, end))
            if (permissionLabels) {
                values[1] = current.entries[values[1]] ?: values[1]
                values[2] = values[2].split('、').joinToString(if (current.name == "en") ", " else "、") { current.entries[it] ?: it }
            }
            return format(template, values)
        }
        return message
    }
}
