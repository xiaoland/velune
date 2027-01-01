package app.velune.android

import androidx.compose.runtime.saveable.listSaver
import app.velune.bindings.conversation.RuntimeResourceKind

/** Where the user is inside the library: device, category, resource, or an agent's import list. */
internal data class LibraryRoute(
    val peer: String? = null,
    val kind: RuntimeResourceKind? = null,
    val selection: LibrarySelection? = null,
    val importFor: String? = null,
    /** The assembly rules page, and the rule being edited there (empty for a new one). */
    val rules: Boolean = false,
    val rule: String? = null,
) {
    /** The page one step up, or null when the next step leaves the library. */
    fun parent(): LibraryRoute? = when {
        importFor != null -> copy(importFor = null)
        rule != null -> copy(rule = null)
        rules -> copy(rules = false)
        selection != null -> copy(selection = null)
        kind != null -> copy(kind = null)
        peer != null -> copy(peer = null)
        else -> null
    }

    companion object {
        val Saver = listSaver<LibraryRoute, String?>(
            save = {
                listOf(
                    it.peer, it.kind?.name, when (val selection = it.selection) {
                        is LibrarySelection.Existing -> "e:" + selection.id
                        is LibrarySelection.New -> "n:" + selection.kind.name
                        null -> null
                    }, it.importFor, it.rules.toString(), it.rule,
                )
            },
            restore = { saved ->
                LibraryRoute(
                    saved[0], saved[1]?.let(RuntimeResourceKind::valueOf),
                    saved[2]?.let { text ->
                        if (text.startsWith("e:")) LibrarySelection.Existing(text.drop(2))
                        else LibrarySelection.New(RuntimeResourceKind.valueOf(text.drop(2)))
                    },
                    saved[3], saved[4].toBoolean(), saved[5],
                )
            },
        )
    }
}
