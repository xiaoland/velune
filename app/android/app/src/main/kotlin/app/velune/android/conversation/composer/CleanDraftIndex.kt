package app.velune.android

import app.velune.bindings.application.ComposerContextKey
import app.velune.bindings.application.ComposerInputState

// 目录属于执行端，编辑中的输入属于当前会话。另一会话读到的目录只能刷新
// 已确认的副本。这里只索引版本，正文和附件仍由 ComposerPreferences 保存。
internal class CleanDraftIndex {
    private data class Version(val id: String, val revision: ULong, val binding: ULong)
    private val copies = mutableMapOf<String, Version>()

    fun record(key: String, saved: SavedComposerInput?) {
        val draft = saved?.draft
        val binding = draft?.binding?.revision
        if (saved == null || draft == null || binding == null || draft.pending || draft.binding.unbound ||
            draft.outstanding != null || draft.nextInputDuringSubmission != null || saved.creation != null) {
            copies.remove(key)
        } else {
            copies[key] = Version(draft.input.id, draft.input.revision, binding)
        }
    }

    fun updates(
        peer: String,
        currentKey: String,
        directory: ComposerInputState,
        read: (String) -> SavedComposerInput?,
    ): Map<String, SavedComposerInput> {
        if (copies.isEmpty()) return emptyMap()
        val inputs by lazy(LazyThreadSafetyMode.NONE) { directory.inputs.associateBy { it.id } }
        return buildMap {
            for (binding in directory.bindings) {
                val context = binding.context as? ComposerContextKey.Conversation ?: continue
                if (context.ownerId != directory.ownerId) continue
                val key = peer + "/" + context.conversationId
                if (key == currentKey) continue
                val cached = copies[key] ?: continue
                if (cached.id != binding.inputId || cached.binding != binding.revision) continue
                val newer = inputs[cached.id] ?: continue
                if (newer.revision <= cached.revision) continue
                val saved = read(key) ?: continue
                // 执行设置、创建回执及目录游标仍需回到该会话时单独核对。
                put(key, saved.copy(draft = saved.draft.copy(input = newer)))
            }
        }
    }
}
