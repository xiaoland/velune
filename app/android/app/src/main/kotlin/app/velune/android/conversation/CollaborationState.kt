package app.velune.android

import app.velune.bindings.conversation.Collaborator
import app.velune.bindings.conversation.SubAgent

data class CollaborationState(
    val subAgents: List<SubAgent> = emptyList(),
    val collaborators: List<Collaborator> = emptyList(),
    val canStopSubAgents: Boolean = false,
    val stoppingSubAgents: Boolean = false,
    val failure: String? = null,
)
