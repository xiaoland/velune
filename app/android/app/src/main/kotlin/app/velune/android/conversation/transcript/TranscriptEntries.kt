package app.velune.android

import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.mutableStateOf
import app.velune.bindings.application.DeliveredBlock
import app.velune.bindings.application.DeliveredMessage
import app.velune.bindings.conversation.MessageRole
import app.velune.bindings.conversation.RunState
import app.velune.bindings.conversation.TranscriptBlockRange
import app.velune.bindings.conversation.TranscriptItem
import app.velune.bindings.conversation.TranscriptSummaryPart
import app.velune.bindings.conversation.TranscriptLive
import app.velune.bindings.conversation.TranscriptToolGroup
import app.velune.bindings.conversation.TranscriptWorkStep
import app.velune.bindings.conversation.TranscriptTurn
import app.velune.bindings.conversation.TranscriptSegment
import app.velune.bindings.conversation.TurnOutcome
import app.velune.bindings.conversation.TurnSettings
import app.velune.bindings.conversation.TurnUsage

// The work group describes the turn so far. Its expansion does not determine
// whether the execution is still live, including a turn owned by another client.
internal fun ConversationState.workStatus(notice: ConversationRunNotice?): String? {
    if (runState != RunState.RUNNING && runState != RunState.ELSEWHERE ||
        notice is ConversationRunNotice.Recovering || controls.guestConnectionLost || transcript.disconnected
    ) return null
    val message = when (val last = transcript.entries.lastOrNull()) {
        is TranscriptEntry.Message -> last.message
        is TranscriptEntry.Work -> last.members.lastOrNull()
        null -> null
    }
    // The latest timeline entry carries "in progress" itself; this row only stands in before any
    // entry exists, or for work that has no entry (compaction).
    val block = message?.blocks?.lastOrNull()
    if (message != null && block is DeliveredBlock.ContextCompaction && !message.completed) return L10n.text("正在压缩上下文")
    val turn = transcript.entries.filterIsInstance<TranscriptEntry.Work>().lastOrNull()
    // The host can confirm the new turn before its user message replaces the local echo.
    // The assistant reply still on screen then belongs to the preceding turn.
    val placeholder = TranscriptLive.Awaiting.takeUnless {
        message?.role == MessageRole.ASSISTANT && outgoing?.acknowledged != true
    }
    return when (if (transcript.hasRunningSegment) transcript.live else if (turn?.running == true) turn.live else placeholder) {
        TranscriptLive.Awaiting -> L10n.text("正在处理")
        TranscriptLive.ToolCalls -> L10n.text("等待工具调用结束")
        is TranscriptLive.Step, TranscriptLive.Approval, null -> null
    }
}

// Lives as long as the open conversation, without retaining the LazyColumn or its Activity.
internal class ConversationReadingState {
    val followLatest = mutableStateOf(true)
    val expandedWork = mutableStateMapOf<String, Boolean>()
    val expandedBlocks = mutableStateMapOf<String, Boolean>()
    var anchor: TranscriptAnchor? = null
    fun preserveAnsweredWork(previous: List<TranscriptEntry>, next: List<TranscriptEntry>) {
        val answered = next.filterIsInstance<TranscriptEntry.Work>()
            .filter { it.replyMessageId != null }.mapTo(HashSet()) { it.key }
        for (work in previous.filterIsInstance<TranscriptEntry.Work>()) {
            if (work.running && work.replyMessageId == null && work.members.isNotEmpty() && work.key in answered) {
                expandedWork.putIfAbsent(work.key, true)
            }
        }
    }
}

internal data class TranscriptAnchor(val key: String, val index: Int, val offset: Int) {
    fun resolve(rows: List<TranscriptRow>, leadingOffset: Int): Pair<Int, Int> {
        val row = rows.indexOfFirst { it.key == key }
        return if (row >= 0) row + leadingOffset to offset
        else index.coerceAtMost((rows.size + leadingOffset - 1).coerceAtLeast(0)) to 0
    }
}

sealed interface TranscriptEntry {
    val key: String

    data class Message(
        override val key: String,
        val message: DeliveredMessage,
        val forkUserMessageId: String? = null,
        val blockOffset: Int = 0,
    ) : TranscriptEntry {
        val isUser: Boolean get() = message.role == MessageRole.USER || message.role == MessageRole.CLIENT
        val isAssistantReply: Boolean get() = message.role == MessageRole.ASSISTANT
    }

    data class Work(
        override val key: String,
        val members: List<DeliveredMessage>,
        val durationMs: ULong?,
        val running: Boolean,
        val outcome: TurnOutcome?,
        val settings: TurnSettings? = null,
        val usage: TurnUsage? = null,
        val replyMessageId: String? = null,
        val steps: List<TranscriptWorkStep> = emptyList(),
        val status: List<TranscriptSummaryPart> = emptyList(),
        val live: TranscriptLive? = null,
        val showsDetails: Boolean = true,
    ) : TranscriptEntry {
        /** The step the Rust projection marks as in progress, if the turn has one. */
        internal val liveStepId: String? get() = (live as? TranscriptLive.Step)?.id
        val hasDetails: Boolean
            get() = showsDetails && hasTurnDetails(durationMs, settings, usage, running, outcome != null || replyMessageId != null || members.isNotEmpty())
        internal val membersById = members.associateBy { it.id }
        internal val groups = steps.filterIsInstance<TranscriptWorkStep.ToolGroup>().map { it.group }
        val defaultExpanded: Boolean get() = running || outcome == TurnOutcome.FAILED || outcome == TurnOutcome.CANCELLED
    }
}

internal sealed interface TranscriptRow {
    val key: String

    data class Message(
        val value: TranscriptEntry.Message,
        val detailsKey: String? = null,
        val execution: String? = null,
    ) : TranscriptRow {
        override val key get() = value.key
    }

    data class WorkHeader(val value: TranscriptEntry.Work, val open: Boolean) : TranscriptRow {
        override val key get() = value.key
    }

    data class ToolGroup(val workKey: String, val group: TranscriptToolGroup, val open: Boolean, val live: Boolean = false) : TranscriptRow {
        override val key get() = group.id
    }

    data class WorkStep(
        val workKey: String,
        val message: DeliveredMessage,
        val first: Boolean,
        val range: TranscriptBlockRange? = null,
        val live: Boolean = false,
    ) : TranscriptRow {
        override val key get() = "$workKey/step/${range?.id ?: message.id}"
        val blockOffset get() = range?.start?.toInt() ?: 0
        val blocks get() = range?.let { message.blocks.drop(blockOffset).take((it.end - it.start).toInt()) } ?: message.blocks
    }
}

internal fun transcriptRows(entries: List<TranscriptEntry>, expanded: Map<String, Boolean>): List<TranscriptRow> = buildList {
    var previousExecution: Pair<String?, String?>? = null
    var turn: TranscriptEntry.Work? = null
    var plainExecution: String? = null
    for (entry in entries) {
        when (entry) {
            is TranscriptEntry.Message -> {
                if (entry.message.role == MessageRole.USER) {
                    if (turn == null) previousExecution = null
                    turn = null
                    plainExecution = null
                }
                val details = turn?.takeIf { it.hasDetails && !it.running && it.replyMessageId == entry.message.id && entry.isAssistantReply }
                add(TranscriptRow.Message(entry, details?.key, plainExecution.takeIf { details != null }))
            }
            is TranscriptEntry.Work -> {
                val model = entry.settings?.model?.takeIf(String::isNotBlank)
                val effort = entry.settings?.effort?.takeIf(String::isNotBlank)
                val execution = (model to effort).takeIf { model != null || effort != null }
                plainExecution = if (entry.members.isEmpty() && execution != null && execution != previousExecution) {
                    listOfNotNull(model?.let(::compactModelName), effort).joinToString(" ")
                } else null
                previousExecution = execution
                turn = entry
                if (entry.members.isEmpty()) continue
                val open = expanded[entry.key] ?: (entry.defaultExpanded || entry.groups.any { expanded[it.id] == true })
                add(TranscriptRow.WorkHeader(entry, open))
                if (open) {
                    if (entry.steps.isEmpty()) {
                        for ((index, member) in entry.members.withIndex()) {
                            add(TranscriptRow.WorkStep(entry.key, member, first = index == 0))
                        }
                    }
                    fun addRange(range: TranscriptBlockRange, first: Boolean) {
                        entry.membersById[range.messageId]?.let { add(TranscriptRow.WorkStep(entry.key, it, first, range, live = range.id == entry.liveStepId)) }
                    }
                    entry.steps.forEachIndexed { index, step ->
                        when (step) {
                            is TranscriptWorkStep.Blocks -> addRange(step.range, index == 0)
                            is TranscriptWorkStep.ToolGroup -> {
                                val groupOpen = expanded[step.group.id] == true
                                add(TranscriptRow.ToolGroup(entry.key, step.group, groupOpen, step.group.activeCallIds.isNotEmpty()))
                                if (groupOpen) step.group.calls.forEach { addRange(it, false) }
                            }
                        }
                    }
                }
            }
        }
    }
}.asReversed()

data class OutlineTurn(val key: String, val preview: String, val timestampUnixMs: Long?, val detailsKey: String? = null)

fun DeliveredMessage.copyableText(): String =
    blocks.mapNotNull { block ->
        when (block) {
            is DeliveredBlock.Text -> block.text.takeIf { it.isNotBlank() }
            is DeliveredBlock.Notice -> block.text.takeIf { it.isNotBlank() }
            else -> null
        }
    }.joinToString("\n\n")

fun DeliveredMessage.editableText(): String =
    blocks.mapNotNull { (it as? DeliveredBlock.Text)?.text?.takeIf(String::isNotBlank) }.joinToString("\n\n")

fun outlineTurns(entries: List<TranscriptEntry>): List<OutlineTurn> = buildList {
    for (entry in entries) {
        when (entry) {
            is TranscriptEntry.Message -> if (entry.isUser) {
                val preview = entry.message.copyableText().lineSequence().map { it.trim() }
                    .filter { it.isNotEmpty() }.take(2).joinToString("\n").ifEmpty { L10n.text("（附件）") }
                add(OutlineTurn(entry.key, preview, entry.message.timestampUnixMs))
            }
            is TranscriptEntry.Work -> if (entry.hasDetails && isNotEmpty()) {
                this[lastIndex] = last().copy(detailsKey = entry.key)
            }
        }
    }
}

fun transcriptEntries(
    items: List<TranscriptItem>,
    turns: List<TranscriptTurn>,
    message: (String) -> DeliveredMessage?,
): List<TranscriptEntry> {
    val byTurn = turns.associateBy { it.id }
    val replies = turns.flatMap { it.segments }.mapNotNull { it.reply }.associateBy { it.id }
    val forkUserByReply = turns.filter { it.canFork }.mapNotNull { turn ->
        turn.segments.mapNotNull { it.reply }.lastOrNull()?.let { it.id to turn.userMessageId }
    }.toMap()
    val explicitWork = items.filterIsInstance<TranscriptItem.Work>().mapTo(HashSet()) { it.turnId }
    val detailsByUser = turns.filter {
        it.id !in explicitWork && hasTurnDetails(it.durationMs, it.settings, it.usage, it.isRunning, it.outcome != null || it.segments.any { segment -> segment.reply != null })
    }.associateBy { it.userMessageId }
    return buildList {
        for (item in items) {
            when (item) {
                is TranscriptItem.Message -> {
                    val found = message(item.messageId) ?: continue
                    val start = replies[item.id]?.start?.toInt() ?: 0
                    val end = replies[item.id]?.end?.toLong()?.coerceAtMost(found.blocks.size.toLong())?.toInt() ?: found.blocks.size
                    val shown = if (start == 0 && end == found.blocks.size) found else found.copy(blocks = found.blocks.subList(start.coerceAtMost(end), end))
                    add(TranscriptEntry.Message(item.id, shown, forkUserMessageId = forkUserByReply[item.id], blockOffset = start))
                    detailsByUser[item.messageId]?.let { turn -> turn.segments.lastOrNull()?.let { add(turn.workEntry(it, emptyList())) } }
                }
                is TranscriptItem.Work -> {
                    val turn = byTurn[item.turnId] ?: continue
                    val segment = turn.segments.firstOrNull { it.id == item.segmentId } ?: continue
                    val members = segment.workMessageIds.mapNotNull { id ->
                        val found = message(id) ?: return@mapNotNull null
                        val start = segment.reply?.takeIf { it.messageId == id }?.start?.toInt()
                        if (start != null) found.copy(blocks = found.blocks.take(start)) else found
                    }.filter { it.blocks.isNotEmpty() }
                    val work = turn.workEntry(segment, members)
                    if (members.isNotEmpty() || work.hasDetails) add(work)
                }
            }
        }
    }
}

private fun TranscriptTurn.workEntry(segment: TranscriptSegment, members: List<DeliveredMessage>) =
    TranscriptEntry.Work("work:${segment.id}", members,
        durationMs.takeIf { segment.showsTurnDetails }, segment.isRunning,
        outcome.takeIf { segment.showsTurnDetails }, settings.takeIf { segment.showsTurnDetails },
        usage.takeIf { segment.showsTurnDetails }, segment.reply?.messageId,
        segment.workSteps, segment.workStatus, segment.live, segment.showsTurnDetails)

private fun TurnSettings?.hasDisplayFields(): Boolean =
    this != null && listOf(runtimeId, model, effort, permissionMode).any { !it.isNullOrBlank() }

private fun hasTurnDetails(
    durationMs: ULong?,
    settings: TurnSettings?,
    usage: TurnUsage?,
    running: Boolean,
    hasExecutionEvidence: Boolean,
): Boolean = durationMs != null || settings.hasDisplayFields() || usage != null || (!running && hasExecutionEvidence)
