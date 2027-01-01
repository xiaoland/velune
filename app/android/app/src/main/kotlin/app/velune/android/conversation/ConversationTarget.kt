package app.velune.android

sealed interface ConversationTarget {
    val runtimeId: String
    data class Existing(
        override val runtimeId: String,
        val conversationId: String,
        val title: String,
        val nativeId: String? = null,
        val project: String? = null,
        val listedUnread: Boolean = false,
        val selectedStopTarget: String? = null,
        val awaitingResponse: Boolean = false,
        val listedUpdate: Long? = null,
    ) : ConversationTarget {
        val liveTurnAtSelection get() = selectedStopTarget != null
        internal fun canReopen(state: ConversationState, openedFrom: Existing? = null): Boolean =
            !listedUnread && !awaitingResponse && selectedStopTarget == state.stopTarget &&
                (listedUpdate == null || openedFrom?.let {
                    it.conversationId == conversationId && it.runtimeId == runtimeId && it.listedUpdate == listedUpdate
                } == true || state.conversation?.updatedAtUnixMs?.let { it >= listedUpdate } == true) &&
                state.interactions.isEmpty() && !state.refreshing &&
                state.transcript.accessBlock == null && state.composer.accessBlock == null
    }
    data class New(
        override val runtimeId: String,
        val cwd: String?,
        val draftId: String? = null,
        val projectId: String? = null,
        val projectName: String? = null,
        val nativeProject: Boolean = false,
    ) : ConversationTarget
}
