package app.velune.android

import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import app.velune.bindings.application.ExecutableCandidate
import app.velune.bindings.application.ExecutableFailure
import app.velune.bindings.application.ExecutableField
import app.velune.bindings.application.ExecutableRemedy
import app.velune.bindings.application.HarnessExecutableHealth
import app.velune.bindings.application.RuntimeInstance
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.launch

@Composable
internal fun DeviceExecutableSettings(
    workspace: DeviceWorkspace,
    runtimeId: String? = null,
    redetectOnOpen: Boolean = false,
    dismiss: () -> Unit,
) {
    val listing by workspace.listing.collectAsState()
    val scope = rememberCoroutineScope()
    var candidates by remember { mutableStateOf<Pair<String, List<ExecutableCandidate>>?>(null) }
    var busy by remember { mutableStateOf(false) }
    var error by remember { mutableStateOf<String?>(null) }
    fun run(action: suspend () -> Unit) {
        if (busy) return
        busy = true
        error = null
        scope.launch {
            try {
                action()
            } catch (cancelled: CancellationException) {
                throw cancelled
            } catch (problem: Exception) {
                error = problem.describe()
            } finally {
                busy = false
            }
        }
    }
    LaunchedEffect(workspace) {
        run {
            if (!listing.loaded) workspace.refresh()
            if (redetectOnOpen) {
                val current = workspace.listing.value
                val runtime = current.runtimes.firstOrNull { it.id == runtimeId }
                val field = runtime?.let { current.redetectField(it) }
                if (runtime != null && field != null) candidates = runtime.id to workspace.redetect(runtime, field)
            }
        }
    }
    AlertDialog(
        onDismissRequest = dismiss,
        title = { Text(L10n.text("代理")) },
        text = {
            Column(Modifier.heightIn(max = 380.dp).verticalScroll(rememberScrollState())) {
                error?.let { Text(it) }
                for (runtime in listing.runtimes.filter { runtimeId == null || it.id == runtimeId }) {
                    val issue = listing.executableIssue(runtime.id)
                    val field = listing.redetectField(runtime)
                    Text(runtime.name)
                    if (issue != null) Text(L10n.text(issue.message))
                    if (field != null) {
                        TextButton(enabled = !busy, onClick = { run { candidates = runtime.id to workspace.redetect(runtime, field) } }) {
                            Text(L10n.text("重新检测"))
                        }
                        candidates?.takeIf { it.first == runtime.id }?.second?.let { found ->
                            if (found.isEmpty()) Text(L10n.text("未找到候选程序"))
                            for (candidate in found) {
                                Text(candidate.path)
                                candidate.version?.let { Text(it) }
                                TextButton(enabled = candidate.supported && !busy, onClick = {
                                    run { workspace.applyExecutable(runtime, field, candidate); candidates = null }
                                }) { Text(L10n.text("应用此路径")) }
                            }
                        }
                    }
                    HorizontalDivider()
                }
            }
        },
        confirmButton = { TextButton(onClick = dismiss) { Text(L10n.text("关闭")) } },
        dismissButton = {
            TextButton(enabled = !busy, onClick = { run { workspace.refresh() } }) { Text(L10n.text("重试")) }
        },
    )
}

internal fun DeviceListing.executableIssue(runtimeId: String): HarnessExecutableHealth.Unavailable? =
    executableHealth[runtimeId] as? HarnessExecutableHealth.Unavailable
        ?: historyFailures.firstNotNullOfOrNull {
            if (it.runtimeId == runtimeId) it.health as? HarnessExecutableHealth.Unavailable else null
        }

internal fun DeviceListing.redetectField(runtime: RuntimeInstance): ExecutableField? {
    val issue = executableIssue(runtime.id) ?: return null
    val field = issue.reason.field() ?: return null
    val key = if (field == ExecutableField.BINARY) "binary" else "nodeBinary"
    val descriptor = runtimeTypes.firstOrNull { it.id == runtime.typeId }
    return field.takeIf {
        ExecutableRemedy.REDETECT in issue.actions && runtime.settings["cohubAgentOf"] == null &&
            descriptor?.fields?.any { it.key == key && it.executableDiscovery != null } == true
    }
}

private fun ExecutableFailure.field(): ExecutableField? = when (this) {
    is ExecutableFailure.PinnedPathMissing -> field
    is ExecutableFailure.NotExecutable -> field
    is ExecutableFailure.SearchNotFound -> field
    is ExecutableFailure.VersionOutOfRange -> field
    is ExecutableFailure.NodeMissing -> field
    is ExecutableFailure.NodeVersionUnsupported -> field
    is ExecutableFailure.ProbeTimeout -> field
    is ExecutableFailure.InstallationInvalid -> field
    is ExecutableFailure.VersionProbeFailed -> field
    is ExecutableFailure.AuthenticationRequired, is ExecutableFailure.Unknown -> null
}
