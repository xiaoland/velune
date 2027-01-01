package app.velune.android

import app.velune.bindings.application.ComposerRuntimeChoice
import app.velune.bindings.application.ComposerTarget
import app.velune.bindings.application.ComposerTargetBasis
import app.velune.bindings.application.ComposerTargetChoices
import app.velune.bindings.application.TurnChoice
import app.velune.bindings.application.normalizeComposerTargetChoices

internal data class SavedTargetSelection(
    val choices: ComposerTargetChoices?,
    val revision: ULong?,
    val pending: Boolean,
    val baseline: ULong?,
    val pickedModels: Set<Pair<String, String>> = emptySet(),
)

internal fun ComposerTargetChoices.turnChoice(runtime: String, owner: String?): TurnChoice? =
    choices.firstOrNull { it.runtimeId == runtime && (owner == null || it.ownerId == owner) }?.choice

internal class ComposerTargetSelection(
    private val normalize: (ComposerTargetChoices) -> ComposerTargetChoices = ::normalizeComposerTargetChoices,
) {
    private val pickedModels = mutableSetOf<Pair<String, String>>()
    var choices = defaultChoices()
        private set
    var revision: ULong? = null
        private set
    var pending = false
        private set
    var baseline: ULong? = null
        private set
    var basis: ComposerTargetBasis? = null
        private set
    var writeFailed = false
        private set

    fun snapshot() = SavedTargetSelection(
        choices = choices,
        revision = revision,
        pending = pending,
        baseline = baseline,
        pickedModels = pickedModels.toSet(),
    )

    fun restore(saved: SavedTargetSelection) {
        choices = normalize(saved.choices ?: choices)
        revision = saved.revision
        pending = saved.pending
        baseline = saved.baseline
        pickedModels.clear()
        pickedModels.addAll(saved.pickedModels)
    }

    fun executionChoices(newConversation: Boolean): ComposerTargetChoices =
        if (newConversation) choices.copy(runtimeId = null, runtimeOwnerId = null) else choices

    fun turnChoice(runtime: String, owner: String?) = choices.turnChoice(runtime, owner)

    fun chooseRuntime(owner: String, runtime: String) {
        baseline = revision
        choices = choices.copy(runtimeId = runtime, runtimeOwnerId = owner, choiceEdited = true)
        pending = true
        clearBasis()
    }

    fun chooseTurn(owner: String, runtime: String, choice: TurnChoice, pickedModel: Boolean = false) {
        if (pickedModel) {
            if (choice.model == null) pickedModels.remove(owner to runtime) else pickedModels.add(owner to runtime)
        }
        baseline = revision
        val kept = choices.choices.filter { it.runtimeId != runtime || it.ownerId != owner }
        choices = choices.copy(choices = kept + ComposerRuntimeChoice(owner, runtime, choice), choiceEdited = true)
        pending = true
    }

    fun mayReusePreference(owner: String, runtime: String) =
        !pending && (owner to runtime) !in pickedModels

    fun acceptBasis(prepared: ComposerTargetBasis) { basis = prepared }
    fun clearBasis() { basis = null }

    fun acceptEdited(actual: ComposerTarget) {
        pending = false
        baseline = null
        writeFailed = false
        clearBasis()
        observe(actual)
    }

    fun stageEdited(choices: ComposerTargetChoices, expectedRevision: ULong?) {
        this.choices = choices
        baseline = expectedRevision
        pending = true
        writeFailed = false
        clearBasis()
    }

    fun observe(observed: ComposerTarget): Boolean {
        if (revision?.let { observed.revision < it } == true) return false
        revision = observed.revision
        val received = normalize(observed.choices)
        if (pending && normalize(choices) == received) {
            pending = false
            baseline = null
            writeFailed = false
        }
        if (pending) return false
        pickedModels.removeAll { (owner, runtime) ->
            received.turnChoice(runtime, owner)?.model != choices.turnChoice(runtime, owner)?.model
        }
        choices = received
        return true
    }

    fun observeMissing() {
        revision = null
        if (!pending) {
            choices = defaultChoices()
            pickedModels.clear()
        }
    }

    fun observePromotion(actual: ComposerTarget, submitted: ComposerTargetChoices): Boolean {
        revision = actual.revision
        if (!pending) return true
        baseline = actual.revision.takeIf {
            normalize(actual.choices) == normalize(submitted)
        }
        return false
    }

    suspend fun save(write: suspend (ULong?, ComposerTargetChoices) -> ComposerTarget) {
        while (pending) {
            val submitted = choices
            val saved = try {
                write(baseline, submitted)
            } catch (error: Exception) {
                writeFailed = true
                throw error
            }
            writeFailed = false
            revision = saved.revision
            baseline = saved.revision
            if (choices == submitted) {
                pending = false
                baseline = null
            }
        }
    }

    private fun defaultChoices() = ComposerTargetChoices(null, null, emptyList(), false)
}
