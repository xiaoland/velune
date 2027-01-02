package app.velune.android.preview

import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import app.velune.android.DeviceListing
import app.velune.android.SessionManagementAction
import app.velune.android.SessionPageCommands
import app.velune.android.SessionRow
import app.velune.bindings.conversation.LocalizedText
import app.velune.bindings.application.SessionInfo
import app.velune.bindings.application.SessionInfoRow
import app.velune.bindings.application.SessionInfoSection
import app.velune.bindings.application.SessionInfoValue
import app.velune.android.sessionRow
import app.velune.bindings.conversation.ConversationSummary

@Composable
internal fun previewSessionPage(
    peer: String,
    device: String,
    listing: DeviceListing,
    summary: ConversationSummary?,
    back: () -> Unit,
    update: (ConversationSummary) -> Unit,
): SessionPageCommands? {
    if (summary == null) return null
    val original = remember(peer, summary.runtimeId, summary.id) {
        val listed = listing.conversations.firstOrNull { it.conversation.id == summary.id } ?: PreviewFixtures.listed(summary)
        listed.copy(agentsUri = "agents://" + summary.runtimeId + "/" + listed.nativeId)
    }
    var item by remember(original) { mutableStateOf(original) }
    val row = listing.sessionRow(peer, device, item.copy(conversation = summary))
    return SessionPageCommands(row, readInfo = { previewInfo(it) }) { current, action, value ->
        if (action == SessionManagementAction.Delete) {
            back()
        } else {
            item = current.listed.applying(action, value, original.project)
            update(item.conversation)
        }
    }
}

internal fun previewInfo(row: SessionRow): SessionInfo {
    val id = row.listed.conversation.id
    fun text(label: String) = LocalizedText(label, emptyList())
    return SessionInfo(id, listOf(
        SessionInfoSection("identity", text("标识与记录"), listOf(
            SessionInfoRow("identity.id", text("会话 ID"), SessionInfoValue.Text(id), id),
            SessionInfoRow("identity.device", text("设备"), SessionInfoValue.Text(row.device), null),
        )),
    ))
}
