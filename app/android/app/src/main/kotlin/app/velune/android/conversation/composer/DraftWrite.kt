package app.velune.android

import app.velune.bindings.application.ComposerInput
import app.velune.bindings.application.ComposerInputBinding
import app.velune.bindings.application.ComposerInputContent

internal data class DraftWrite(
    val inputId: String,
    val expectedRevision: ULong?,
    val content: ComposerInputContent,
) {
    fun matches(observed: ComposerInput): Boolean {
        val expected = expectedRevision ?: 0uL
        return observed.id == inputId && expected != ULong.MAX_VALUE &&
            observed.revision == expected + 1uL && observed.content == content
    }
}

data class SharedDraftVersion(val binding: ComposerInputBinding?, val input: ComposerInput?)
