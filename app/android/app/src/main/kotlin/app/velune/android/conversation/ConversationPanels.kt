package app.velune.android

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.ime
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.KeyboardArrowRight
import androidx.compose.material.icons.filled.ExpandMore
import androidx.compose.material.icons.outlined.ErrorOutline
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.ListItem
import androidx.compose.material3.ListItemDefaults
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.rememberModalBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.rememberTextMeasurer
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import app.velune.bindings.application.Failure
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.flow.emptyFlow

@Composable
internal fun ConversationBarTitle(
    header: ConversationHeader,
    retry: () -> Unit,
    showInfo: (() -> Unit)?,
) {
    val info = if (showInfo == null) Modifier else
        Modifier.clickable(onClickLabel = L10n.text("会话信息"), role = Role.Button, onClick = showInfo)
    Column(
        Modifier.fillMaxWidth().heightIn(min = 48.dp).then(info),
        verticalArrangement = Arrangement.Center,
    ) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            Text(header.title, Modifier.weight(1f, fill = false), style = MaterialTheme.typography.titleMedium,
                maxLines = 1, overflow = TextOverflow.Ellipsis)
            if (showInfo != null) Icon(Icons.Filled.ExpandMore, contentDescription = null, modifier = Modifier.size(16.dp))
        }
        LocationMetadata(
            header.project, header.device, header.harness?.customEnvironmentName, MaterialTheme.typography.bodySmall,
            deviceFirst = true,
            deviceIndicator = header.connection.indicator,
            retryDevice = retry,
            deviceMiddleEllipsis = header.deviceNameAmbiguous,
        )
    }
}

@Composable
internal fun ConversationInfoPage(command: SessionPageCommands?, title: String?, back: (() -> Unit)? = null) {
    val changes = remember(command?.row?.key) { command?.let { it.infoChanges(it.row) } ?: emptyFlow() }
    SessionInfoPage(title ?: command?.row?.title, command != null, changes, { command?.readInfo?.invoke(command.row) }, back) {
        command?.previousInfo?.invoke(command.row)
    }
}

@Composable
internal fun LinkedConversations(
    state: ConversationState,
    header: ConversationHeader,
    listing: DeviceListing,
    actions: CollaborationActions,
    onDismiss: () -> Unit,
) {
    var opening by remember { mutableStateOf<String?>(null) }
    var openFailure by remember { mutableStateOf<String?>(null) }
    val running = remember(listing.active) {
        listing.active.values.filter { it.running }.mapTo(mutableSetOf()) { it.conversationId }
    }
    val waiting = remember(listing.active) {
        listing.active.values.filter { it.needsAttention }.mapTo(mutableSetOf()) { it.conversationId }
    }
    val sessions = remember(listing.conversations) { listing.conversations.map { it.conversation } }
    val open = { target: ConversationTarget.Existing ->
        onDismiss()
        actions.openConversation(target)
    }
    LaunchedEffect(opening) {
        val id = opening ?: return@LaunchedEffect
        try {
            open(actions.findLinkedConversation(id))
        } catch (error: CancellationException) {
            throw error
        } catch (error: Exception) {
            openFailure = L10n.text("无法打开关联会话：{value}", error.describe())
        } finally {
            opening = null
        }
    }
    CollaborationSheet(
        state = state,
        header = header,
        runtimeId = state.contextRuntimeId,
        harnessLabels = listing.harnessLabels,
        sessions = sessions,
        runningIds = running,
        waitingIds = waiting,
        openFailure = openFailure ?: state.collaboration.failure,
        openingConversationId = opening,
        onDismiss = onDismiss,
        onStop = actions.stopSubAgents,
        onOpen = open,
        onOpenUnlisted = { id ->
            openFailure = null
            opening = id
        },
    )
}

@Composable
internal fun Failure(messages: List<String>, open: (String) -> Unit) {
    val first = messages.first()
    val style = MaterialTheme.typography.bodySmall
    BoxWithConstraints(Modifier.fillMaxWidth().padding(horizontal = 12.dp, vertical = 4.dp)) {
        val measurer = rememberTextMeasurer()
        if (messages.size == 1 && !measurer.measure(first, style, maxLines = 1, constraints = constraints).hasVisualOverflow) {
            Text(first, style = style, color = MaterialTheme.colorScheme.error,
                modifier = Modifier.semantics { liveRegion = LiveRegionMode.Polite })
        } else {
            val summary = if (messages.size == 1) first else L10n.text("（共 {0} 条错误）{1}", messages.size, first)
            FailureSummary(summary) { open(messages.joinToString("\n\n")) }
        }
    }
}

@Composable
private fun FailureSummary(text: String, open: () -> Unit) {
    val ime = WindowInsets.ime
    val density = LocalDensity.current
    val keyboardVisible by remember(ime, density) { derivedStateOf { ime.getBottom(density) > 0 } }
    Surface(
        color = MaterialTheme.colorScheme.errorContainer, contentColor = MaterialTheme.colorScheme.onErrorContainer,
        shape = RoundedCornerShape(12.dp), modifier = Modifier.fillMaxWidth(),
    ) {
        Row(
            Modifier.fillMaxWidth().heightIn(min = 48.dp)
                .clickable(role = Role.Button, onClickLabel = L10n.text("查看错误详情"), onClick = open)
                .semantics { liveRegion = LiveRegionMode.Polite }
                .padding(horizontal = 12.dp, vertical = 6.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            Icon(Icons.Outlined.ErrorOutline, contentDescription = null, modifier = Modifier.size(18.dp))
            Text(text, style = MaterialTheme.typography.bodySmall, modifier = Modifier.weight(1f),
                maxLines = if (keyboardVisible) 1 else 2, overflow = TextOverflow.Ellipsis)
            Icon(Icons.AutoMirrored.Filled.KeyboardArrowRight, contentDescription = null, modifier = Modifier.size(18.dp))
        }
    }
}
