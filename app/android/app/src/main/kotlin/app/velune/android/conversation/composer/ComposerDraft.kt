package app.velune.android

import app.velune.bindings.application.ComposerInput
import app.velune.bindings.application.ComposerInputContent
import java.util.UUID

internal sealed interface DraftObservation {
    data object KeepLocal : DraftObservation
    data class Replace(val content: ComposerInputContent) : DraftObservation
}

internal data class SavedBinding(
    val unbound: Boolean,
    val revision: ULong? = null,
    val baseline: ULong? = null,
)

internal data class SavedDraft(
    val input: ComposerInput,
    val pending: Boolean,
    val baseline: ULong? = null,
    val binding: SavedBinding,
    val outstanding: DraftWrite? = null,
    val nextInputDuringSubmission: ComposerInputContent? = null,
) {
    val visibleContent: ComposerInputContent get() = nextInputDuringSubmission ?: input.content
}

// The input and its binding have independent revisions. An observed binding is
// not permission to overwrite it after restoring a pending local draft.
internal class ComposerDraft {
    var input: ComposerInput? = null
        private set
    var pending = false
        private set
    var baseline: ULong? = null
        private set
    var unbound = false
        private set
    var bindingRevision: ULong? = null
        private set
    var bindingBaseline: ULong? = null
        private set
    var outstanding: DraftWrite? = null
        private set
    private var restored = false
    private var openingBlank = true

    // From the tap until the host registers the submission, the editor belongs to the NEXT draft.
    // A directory read already in flight still describes the submitted input.
    var submitting: ComposerInputContent? = null
        private set

    fun stageForDelivery(content: ComposerInputContent): ComposerInputContent? {
        if (submitting != null) return null
        submitting = content
        return content
    }

    fun endDelivery() {
        submitting = null
    }

    // Cancellation while waiting for the composer lock is also a failed registration.
    // The original stays with SubmissionChecks until the host resolves its receipt.
    inline fun <T> registering(visible: () -> ComposerInputContent, register: () -> T): T =
        try {
            register()
        } catch (error: Throwable) {
            registrationFailed(visible())
            throw error
        }

    fun registrationFailed(visible: ComposerInputContent) {
        if (submitting == null) return
        endDelivery()
        if (visible.text.isNotEmpty() || visible.attachments.isNotEmpty()) edit(visible)
    }

    fun acceptReceipt(version: SharedDraftVersion): ComposerInputContent? {
        if (submitting != null || pending) return null
        val saved = version.input ?: return null
        adopt(saved, version.binding?.revision)
        return saved.content
    }

    fun snapshot(visible: ComposerInputContent): SavedDraft? {
        val current = input ?: return null
        return SavedDraft(
            input = current.copy(content = submitting ?: visible),
            pending = pending,
            baseline = baseline,
            binding = SavedBinding(unbound = unbound, revision = bindingRevision, baseline = bindingBaseline),
            outstanding = outstanding,
            nextInputDuringSubmission = submitting?.let { visible },
        )
    }

    fun restore(saved: SavedDraft, checkingSubmission: Boolean = false) {
        input = saved.input
        val following = saved.nextInputDuringSubmission
        val hasFollowingInput = following != null && (!checkingSubmission || following.text.isNotEmpty() || following.attachments.isNotEmpty())
        pending = (saved.pending && (!checkingSubmission || following == null)) || hasFollowingInput
        baseline = saved.baseline ?: saved.input.revision.takeIf { hasFollowingInput }
        unbound = saved.binding.unbound
        bindingRevision = saved.binding.revision
        bindingBaseline = saved.binding.baseline
        outstanding = saved.outstanding
        restored = true
        openingBlank = !pending && !unbound && input?.content == ComposerInputContent("", emptyList())
    }

    // A delayed enqueue must not clear a replacement draft, even if its text is identical.
    private var edits = 0L
    fun pendingClear(): () -> Boolean {
        val original = input?.id
        val generation = edits
        return { generation == edits && original == input?.id }
    }

    fun edit(content: ComposerInputContent) {
        edits++
        if (!pending) baseline = input?.revision
        pending = true
        if (input != null) return
        input = ComposerInput(UUID.randomUUID().toString(), 0u, content)
        unbound = true
        bindingBaseline = bindingRevision
    }

    // Another visible thread may already have received a fresher copy for this binding.
    fun reopen(saved: SavedDraft): ComposerInputContent? {
        if (saved.binding.unbound || saved.binding.revision != bindingRevision || saved.pending ||
            saved.outstanding != null || saved.nextInputDuringSubmission != null || input?.id != saved.input.id
        ) return null
        return adoptClean(saved.input, bindingRevision)
    }

    // 正文可能还在读取。仅接续同一个干净的输入，不能改变待写版本、未决回执或绑定意图。
    fun openClean(version: SharedDraftVersion): ComposerInputContent? {
        val shared = version.input ?: return null
        return adoptClean(shared, version.binding?.revision)
    }

    private fun adoptClean(shared: ComposerInput, binding: ULong?): ComposerInputContent? {
        if (submitting != null || pending || unbound || outstanding != null) return null
        input?.let { if (it.id != shared.id || it.revision >= shared.revision) return null }
        openingBlank = false
        adopt(shared, binding)
        return shared.content
    }

    fun observe(
        version: SharedDraftVersion,
        transfersText: Boolean,
        scopedDraft: Boolean,
        visible: ComposerInputContent,
    ): DraftObservation {
        if (submitting != null) return DraftObservation.KeepLocal
        val editedDuringOpen = openingBlank && pending
        openingBlank = false
        bindingRevision = version.binding?.revision
        val shared = version.input ?: return DraftObservation.KeepLocal
        if (unbound && shared.id == input?.id) bound()
        if (unbound && input?.revision == 0uL) {
            val empty = shared.content.text.isBlank() && shared.content.attachments.isEmpty()
            if (transfersText && !empty) {
                adopt(shared, bindingRevision, visible)
                baseline = null
                return DraftObservation.KeepLocal
            }
            val placeholder = scopedDraft && shared.revision == 1uL && shared.content == ComposerInputContent("", emptyList())
            if (!restored || placeholder) bindingBaseline = bindingRevision
        }
        // Keystrokes made before the initial read retain their original basis.
        // The core retains the intervening shared version when the edit arrives.
        if (editedDuringOpen && !transfersText && outstanding == null) {
            val expected = baseline.takeIf { input?.id == shared.id }
            adopt(shared, bindingRevision, visible)
            baseline = expected
            return DraftObservation.KeepLocal
        }
        if (pending || unbound) return DraftObservation.KeepLocal
        input = shared
        return DraftObservation.Replace(shared.content)
    }

    fun bound() {
        unbound = false
        bindingBaseline = null
    }

    fun adopt(shared: ComposerInput, revision: ULong?, chosen: ComposerInputContent = shared.content) {
        input = shared
        bindingRevision = revision
        bound()
        pending = chosen != shared.content
        baseline = shared.revision.takeIf { pending }
        outstanding = null
    }

    fun prepareWrite(content: ComposerInputContent): DraftWrite? {
        outstanding?.let { return it }
        val current = input ?: return null
        return DraftWrite(current.id, baseline?.takeUnless { it == 0uL }, content).also { outstanding = it }
    }

    fun discardWrite() { outstanding = null }

    fun committed(saved: ComposerInput, current: ComposerInputContent) {
        val attempt = checkNotNull(outstanding)
        input = saved
        pending = current != attempt.content
        baseline = if (!pending) null else if (saved.content == attempt.content) saved.revision else attempt.expectedRevision
        outstanding = null
    }
}
