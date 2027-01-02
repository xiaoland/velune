package app.velune.android.preview

import app.velune.android.ConversationState
import app.velune.android.TakeoverRequest
import app.velune.android.takeoverRequest
import app.velune.android.TurnControls
import app.velune.bindings.conversation.ControlHandoff
import app.velune.bindings.conversation.ExternalController
import app.velune.bindings.conversation.InputAccess
import app.velune.bindings.conversation.LocalizedText
import app.velune.bindings.conversation.RunState
import app.velune.bindings.conversation.TakeoverAvailability
import app.velune.bindings.conversation.TakeoverConfirmation
import app.velune.bindings.conversation.TakeoverMethod

// Static host snapshots for the debug gallery. Production eligibility comes from the core.
internal fun takeoverPreview(method: TakeoverMethod?): ConversationState {
    val confirmation = if (method == TakeoverMethod.PROCESS_CONFIRMED) TakeoverConfirmation(
        LocalizedText("结束 Codex 进程并接管？", emptyList()),
        listOf(
            LocalizedText("此操作还会释放另外 1 个会话。", emptyList()),
            LocalizedText("未发现正在运行的会话。如果还有后台终端或其他后台任务，结束进程可能中断这些工作。", emptyList()),
        ),
        LocalizedText("结束进程并接管", emptyList()),
    ) else null
    val owner = ExternalController("Codex", true, TakeoverAvailability(
        "preview-owner", method, if (method == null) "持有方仍有会话正在运行，请等执行结束后接管。" else null, confirmation,
    ))
    val current = PreviewFixtures.completedConversation()
    return current.copy(
        runState = if (method == null) RunState.ELSEWHERE else RunState.IDLE,
        controls = TurnControls(canSend = false, canQueue = true, inputAccess = InputAccess.EXTERNAL_QUEUE, externalController = owner),
        composer = current.composer.copy(draft = "接管后继续检查。", attachments = emptyList()),
        queue = current.queue.copy(messages = if (method == null) listOf(PreviewFixtures.queuedMessage()) else emptyList()),
    )
}

internal fun ConversationState.previewTakeover(request: TakeoverRequest): ConversationState =
    if (takeoverRequest != request) this else copy(
        runState = RunState.IDLE,
        controls = TurnControls(controlHandoff = ControlHandoff.CAN_RELEASE),
    )

internal fun ConversationState.previewHandoff(release: Boolean): ConversationState =
    if (controls.controlHandoff == null) this else copy(controls = controls.copy(
        canSend = !release,
        controlHandoff = if (release) ControlHandoff.RELEASED else ControlHandoff.CAN_RELEASE,
        inputAccess = if (release) InputAccess.READ_ONLY else InputAccess.EDITABLE,
    ))
