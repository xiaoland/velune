package app.velune.android

import app.velune.bindings.application.ComposerTargetChoices
import app.velune.bindings.application.NextTurn
import app.velune.bindings.application.ProviderSummary
import app.velune.bindings.application.RuntimeModel
import app.velune.bindings.application.RuntimeModelCatalog
import app.velune.bindings.application.TurnChoice
import app.velune.bindings.conversation.ModelSelection

// An explicit effort belongs to the model whose levels were presented.
// After a switch the host resolves the new model's own default.
internal fun TurnChoice.selectingModel(selection: ModelSelection?): TurnChoice =
    if (model == selection) this else copy(model = selection, effort = null)

data class TurnExecutionState(
    val selectedRuntimeId: String = "",
    val canSwitch: Boolean = false,
    val switchingRuntime: Boolean = false,
    val explicitTurnChoice: TurnChoice? = null,
    val nextTurn: NextTurn? = null,
    val modelObservation: RuntimeModelCatalog? = null,
    val catalogModels: List<RuntimeModel> = emptyList(),
    val providers: List<ProviderSummary> = emptyList(),
    val loadingModelCatalog: Boolean = false,
    val modelCatalogFailure: String? = null,
    /** The list shown is the last one read; the latest refresh failed. */
    val modelCatalogNote: String? = null,
    // Pin the target promoted after a potentially slow flush to the turn the user saw.
    val firstTurnChoices: ComposerTargetChoices? = null,
) {
    val selection: ModelSelection? get() = explicitTurnChoice?.model
}

internal enum class ExecutionSettingsAccess { EDITABLE, OWNER_SETTINGS, READ_ONLY, BUSY, UPLOADING }

internal data class ExecutionSettingsState(
    val turn: TurnExecutionState,
    val access: ExecutionSettingsAccess,
    val failure: String? = null,
) {
    val canEdit: Boolean get() = access == ExecutionSettingsAccess.EDITABLE && !turn.switchingRuntime

    companion object {
        fun forMessage(
            runtime: String,
            choice: TurnChoice,
            next: NextTurn?,
            locked: Boolean,
            loading: Boolean,
            catalogFailure: String?,
            providers: List<ProviderSummary> = emptyList(),
            observation: RuntimeModelCatalog? = null,
        ) = ExecutionSettingsState(
            turn = TurnExecutionState(
                selectedRuntimeId = runtime,
                canSwitch = true,
                explicitTurnChoice = choice,
                nextTurn = next,
                modelObservation = observation,
                loadingModelCatalog = observation?.attempt != null || loading,
                modelCatalogFailure = catalogFailure ?: observation?.failure?.cause?.message,
                modelCatalogNote = observation.catalogCaption(),
                providers = providers,
            ),
            access = if (locked) ExecutionSettingsAccess.BUSY else ExecutionSettingsAccess.EDITABLE,
        )
    }
}

internal fun ConversationState.executionSettings() = ExecutionSettingsState(
    turn = execution,
    access = when {
        controls.externalController?.usesOwnerSettings == true -> ExecutionSettingsAccess.OWNER_SETTINGS
        !canEditDraft -> ExecutionSettingsAccess.READ_ONLY
        submittingTurn -> ExecutionSettingsAccess.BUSY
        composer.uploadingAttachment -> ExecutionSettingsAccess.UPLOADING
        else -> ExecutionSettingsAccess.EDITABLE
    },
    failure = composer.failure,
)

internal fun ConversationState.withRuntime(runtime: String) = if (runtime == execution.selectedRuntimeId) this else
    copy(
        execution = execution.copy(
            selectedRuntimeId = runtime,
            nextTurn = null,
            explicitTurnChoice = null,
            firstTurnChoices = null,
            catalogModels = emptyList(),
            modelObservation = null,
            modelCatalogNote = null,
            providers = emptyList(),
            loadingModelCatalog = false,
            modelCatalogFailure = null,
        ),
        composer = composer.copy(ready = false),
    )
