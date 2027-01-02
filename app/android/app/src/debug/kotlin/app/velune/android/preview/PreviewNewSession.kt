package app.velune.android.preview

import app.velune.android.ConversationTarget
import app.velune.android.canStartConversation

internal fun newPreviewSession(preferredPeer: String?): PreviewConversation {
    val available = PreviewFixtures.listings.filter { it.canStartConversation() }
    val (device, listing) = available.firstOrNull { it.first.peerId == preferredPeer } ?: available.first()
    val harness = listing.enabledHarnesses.first().id
    return PreviewConversation(
        device.peerId,
        PreviewFixtures.newConversation(),
        ConversationTarget.New(harness, listing.workingDirectoryProjects[harness]?.firstOrNull()?.directories?.firstOrNull()),
    )
}
