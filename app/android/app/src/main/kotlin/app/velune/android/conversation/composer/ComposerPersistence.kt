package app.velune.android

import app.velune.bindings.application.ComposerAttachment
import app.velune.bindings.application.ComposerInput
import app.velune.bindings.application.ComposerInputContent
import app.velune.bindings.application.ComposerTargetChoices
import app.velune.bindings.application.ComposerRuntimeChoice
import app.velune.bindings.application.TurnChoice
import app.velune.bindings.conversation.ModelSelection
import org.json.JSONArray
import org.json.JSONObject

internal fun ConversationState.withSavedComposer(
    saved: SavedComposerInput,
    runtime: String,
    choice: TurnChoice?,
): ConversationState {
    val visible = saved.draft.visibleContent
    return copy(
        composer = composer.copy(
            draft = visible.text,
            attachments = visible.attachments,
            retainedInputs = saved.recoveredInputs(),
        ),
        execution = execution.copy(selectedRuntimeId = runtime, explicitTurnChoice = choice),
    )
}

internal data class PendingComposerCreation(
    val inputId: String,
    val ownerId: String,
    val runtimeId: String,
    val conversationId: String,
    val choices: ComposerTargetChoices? = null,
    val draftId: String? = null,
)

internal data class SavedComposerInput(
    val draft: SavedDraft,
    val target: SavedTargetSelection,
    val directoryRevision: ULong?,
    val creation: PendingComposerCreation?,
    val retainedInputs: List<RetainedComposerInput>,
) {
    // A delayed creation receipt can arrive after the same local key has been reused.
    fun belongsToInput(inputId: String): Boolean =
        draft.input.id == inputId && (creation == null || creation.inputId == inputId)

    // After a restart the newer input stays visible. Delivery of the submitted one is unknown.
    fun recoveredInputs(): List<RetainedComposerInput> =
        if (draft.nextInputDuringSubmission == null) retainedInputs
        else retainedInputs + RetainedComposerInput(draft.input.content, outcomeUnknown = true, inputId = java.util.UUID.nameUUIDFromBytes("${draft.input.id}:${draft.input.revision}:submission".toByteArray()).toString())

    fun encode(): String = JSONObject()
        .put("version", 2)
        .putDraft(draft)
        .putSelection(target)
        .put("directoryRevision", directoryRevision?.toString())
        .put("creation", creation?.let { it.encode() })
        .put("retainedInputs", retainedInputs.takeIf { it.isNotEmpty() }?.let { inputs ->
            JSONArray(inputs.map { JSONObject().putContent(it.content).put("outcomeUnknown", it.outcomeUnknown).put("inputId", it.inputId).put("uploaded", it.uploaded) })
        }).toString()

    companion object {
        fun decode(value: String): SavedComposerInput = decode(JSONObject(value))

        fun migrateLegacy(value: JSONObject): SavedComposerInput {
            check(value.getInt("version") == 1)
            val target = JSONObject().put("runtime", value.optional("runtime"))
                .put("owner", value.optional("runtimeOwner"))
                .put("choices", value.getJSONArray("choices"))
                .put("edited", value.getBoolean("edited"))
            value.optJSONObject("creation")?.put("choices", target)
            value.put("version", 2).put("target", target).put("targetPending", value.getBoolean("pending"))
            return decode(value)
        }

        private fun decode(json: JSONObject): SavedComposerInput {
            require(json.getInt("version") == 2) { L10n.text("此版本无法读取本机草稿格式，原数据已保留") }
            return SavedComposerInput(
                draft = json.draft(),
                target = json.selection(),
                directoryRevision = json.optional("directoryRevision")?.toULong(),
                creation = json.optJSONObject("creation")?.creation(),
                retainedInputs = json.optJSONArray("retainedInputs")?.let { values ->
                    List(values.length()) { index ->
                        val input = values.getJSONObject(index)
                        RetainedComposerInput(input.content(), input.optBoolean("outcomeUnknown"), input.optional("inputId") ?: java.util.UUID.nameUUIDFromBytes("${json.getString("id")}:retained:$index".toByteArray()).toString(), input.optBoolean("uploaded"))
                    }
                }.orEmpty(),
            )
        }
    }
}

// The version 2 file keeps these fields at the top level.
private fun JSONObject.putDraft(draft: SavedDraft): JSONObject =
    put("id", draft.input.id)
        .put("revision", draft.input.revision.toString())
        .putContent(draft.input.content)
        .put("pending", draft.pending)
        .put("baseline", draft.baseline?.toString())
        .put("unbound", draft.binding.unbound)
        .put("bindingRevision", draft.binding.revision?.toString())
        .put("bindingBaseline", draft.binding.baseline?.toString())
        .put("nextInputDuringSubmission", draft.nextInputDuringSubmission?.let { JSONObject().putContent(it) })
        .put("draftWrite", draft.outstanding?.let {
            JSONObject().put("inputId", it.inputId)
                .put("expectedRevision", it.expectedRevision?.toString())
                .putContent(it.content)
        })

private fun JSONObject.draft() = SavedDraft(
    input = ComposerInput(getString("id"), getString("revision").toULong(), content()),
    pending = getBoolean("pending"),
    baseline = optional("baseline")?.toULong(),
    binding = SavedBinding(
        unbound = getBoolean("unbound"),
        revision = optional("bindingRevision")?.toULong(),
        baseline = optional("bindingBaseline")?.toULong(),
    ),
    outstanding = optJSONObject("draftWrite")?.let {
        DraftWrite(it.getString("inputId"), it.optional("expectedRevision")?.toULong(), it.content())
    },
    nextInputDuringSubmission = optJSONObject("nextInputDuringSubmission")?.content(),
)

private fun JSONObject.putSelection(target: SavedTargetSelection): JSONObject =
    put("target", target.choices?.let { encodeTarget(it, target.pickedModels) })
        .put("targetRevision", target.revision?.toString())
        .put("targetPending", target.pending)
        .put("targetBaseline", target.baseline?.toString())

private fun JSONObject.selection() = SavedTargetSelection(
    choices = optJSONObject("target")?.let(::decodeTarget),
    revision = optional("targetRevision")?.toULong(),
    pending = optBoolean("targetPending"),
    baseline = optional("targetBaseline")?.toULong(),
    pickedModels = buildSet {
        val rows = optJSONObject("target")?.optJSONArray("choices") ?: return@buildSet
        repeat(rows.length()) { index ->
            val row = rows.getJSONObject(index)
            if (row.optBoolean("picked")) add(row.getString("owner") to row.getString("runtime"))
        }
    },
)

private fun PendingComposerCreation.encode() = JSONObject()
    .put("input", inputId)
    .put("owner", ownerId)
    .put("runtime", runtimeId)
    .put("conversation", conversationId)
    .put("choices", choices?.let { encodeTarget(it) })
    .put("draftId", draftId)

private fun JSONObject.creation() = PendingComposerCreation(
    inputId = getString("input"),
    ownerId = getString("owner"),
    runtimeId = getString("runtime"),
    conversationId = getString("conversation"),
    choices = optJSONObject("choices")?.let(::decodeTarget),
    draftId = optional("draftId"),
)

private fun JSONObject.putContent(value: ComposerInputContent): JSONObject = put("text", value.text)
    .put("attachments", JSONArray(value.attachments.map {
        JSONObject().put("id", it.id).put("name", it.name).put("bytes", it.bytes.toString()).put("deliveryIssue", it.deliveryIssue)
    }))

private fun JSONObject.content(): ComposerInputContent {
    val files = getJSONArray("attachments")
    return ComposerInputContent(getString("text"), List(files.length()) { index ->
        files.getJSONObject(index).let { ComposerAttachment(it.getString("id"), it.getString("name"), it.getString("bytes").toULong(), it.optional("deliveryIssue")) }
    })
}

private fun JSONObject.optional(key: String): String? = if (isNull(key) || !has(key)) null else getString(key)
private fun encodeModel(value: ModelSelection?): JSONObject? = when (value) {
    null -> null
    is ModelSelection.Managed -> JSONObject().put("managed", value.modelRecordKey)
    is ModelSelection.Native -> JSONObject().put("native", value.modelId).put("provider", value.providerId)
}
private fun decodeModel(value: JSONObject): ModelSelection = value.optional("managed")?.let(ModelSelection::Managed)
    ?: ModelSelection.Native(providerId = value.optional("provider"), modelId = value.getString("native"))
private fun encodeTarget(value: ComposerTargetChoices, picked: Set<Pair<String, String>> = emptySet()): JSONObject = JSONObject()
    .put("runtime", value.runtimeId).put("owner", value.runtimeOwnerId).put("edited", value.choiceEdited)
    .put("choices", JSONArray(value.choices.map { JSONObject().put("owner", it.ownerId).put("runtime", it.runtimeId)
        .put("picked", (it.ownerId to it.runtimeId) in picked)
        .put("model", encodeModel(it.choice.model)).put("effort", it.choice.effort).put("permission", it.choice.permissionMode) }))
private fun decodeTarget(value: JSONObject): ComposerTargetChoices {
    val choices = value.getJSONArray("choices")
    return ComposerTargetChoices(value.optional("runtime"), value.optional("owner"), List(choices.length()) { index ->
        choices.getJSONObject(index).let { ComposerRuntimeChoice(it.getString("owner"), it.getString("runtime"), TurnChoice(it.optJSONObject("model")?.let(::decodeModel), it.optional("effort"), it.optional("permission"))) }
    }, value.getBoolean("edited"))
}
