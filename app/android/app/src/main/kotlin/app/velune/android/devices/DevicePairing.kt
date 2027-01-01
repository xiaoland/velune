package app.velune.android

import android.graphics.Bitmap
import android.graphics.Color
import androidx.compose.foundation.Image
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import app.velune.bindings.BindingRemoteInvitation
import app.velune.bindings.remote.PairingPhase
import app.velune.bindings.remote.RemoteServiceSnapshot
import com.google.zxing.BarcodeFormat
import com.google.zxing.WriterException
import com.google.zxing.qrcode.QRCodeWriter
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

internal fun pairingScope() = L10n.text("配对后，信任组内的设备完全互通：任意一台都可以查看和操作其他设备，也可以为彼此中转连接。")

@Composable
internal fun DevicePairing(hub: DeviceHub, state: RemoteServiceSnapshot) {
    val scope = rememberCoroutineScope()
    var invitation by remember { mutableStateOf<BindingRemoteInvitation?>(null) }
    var enabling by remember { mutableStateOf(false) }
    var busyAction by remember { mutableStateOf<String?>(null) }
    var failure by remember { mutableStateOf<String?>(null) }
    val busy = busyAction != null
    val request = state.incomingPairings.firstOrNull { it.phase == PairingPhase.AWAITING_APPROVAL }

    fun perform(action: String, operation: suspend () -> Unit) {
        if (busyAction != null) return
        busyAction = action
        failure = null
        scope.launch {
            try {
                operation()
            } catch (error: CancellationException) {
                throw error
            } catch (error: Exception) {
                failure = error.describe()
            } finally {
                busyAction = null
            }
        }
    }

    fun receive(enabled: Boolean) = perform("ingress") { hub.perform { it.setControlIngress(enabled) } }

    ListItem(
        colors = ListItemDefaults.colors(containerColor = MaterialTheme.colorScheme.surfaceContainerLow),
        headlineContent = { Text(L10n.text("允许其他设备控制本机")) },
        trailingContent = {
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                if (busyAction == "ingress") CircularProgressIndicator(Modifier.size(18.dp), strokeWidth = 2.dp)
                Switch(
                    checked = state.controlIngress, enabled = !busy,
                    modifier = Modifier.semantics { contentDescription = L10n.text("允许其他设备控制本机") },
                    onCheckedChange = { enabled -> if (enabled) enabling = true else receive(false) },
                )
            }
        },
        supportingContent = {
            if (!state.controlIngress) Text(L10n.text("关闭后，其他设备无法控制本机，也无法与本机配对。"))
        },
    )
    if (state.controlIngress) {
        SettingsDivider(16)
        SettingsLink(L10n.text("创建配对邀请"), enabled = !busy && request == null, busy = busyAction == "invite") {
            perform("invite") { invitation = hub.perform { it.createInvitation(300uL) } }
        }
    }
    if (enabling) AlertDialog(
        onDismissRequest = { enabling = false },
        title = { Text(L10n.text("开启远程控制")) },
        text = { Text(pairingScope()) },
        confirmButton = { TextButton(onClick = { enabling = false; receive(true) }) { Text(L10n.text("开启远程控制")) } },
        dismissButton = { TextButton(onClick = { enabling = false }) { Text(L10n.text("取消")) } },
    )
    if (request == null) {
        failure?.let { Text(it, color = MaterialTheme.colorScheme.error, modifier = Modifier.padding(horizontal = 16.dp)) }
        if (state.controlIngress) invitation?.let { offer -> PairingInvitation(offer) { invitation = null } }
    } else {
        LaunchedEffect(request.attemptId) { invitation = null }
        val name = deviceLabel(request.peerId, request.name, state.contacts, state.members.associate { it.peerId to it.name }).text
        val code = request.verificationCode
        AlertDialog(
            onDismissRequest = {},
            title = { Text(L10n.text("“{value}”请求加入可信设备网", name)) },
            text = {
                Column(Modifier.verticalScroll(rememberScrollState()), verticalArrangement = Arrangement.spacedBy(12.dp)) {
                    if (code.isNullOrBlank()) Text(L10n.text("等待核对码…")) else VerificationCode(code)
                    Text(pairingScope())
                    failure?.let { Text(it, color = MaterialTheme.colorScheme.error) }
                }
            },
            confirmButton = {
                TextButton(onClick = { perform("approve") { hub.perform { it.approvePairing(request.attemptId, request.peerId) } } },
                    enabled = !busy && !code.isNullOrBlank()) {
                    if (busyAction == "approve") CircularProgressIndicator(Modifier.size(16.dp), strokeWidth = 2.dp)
                    else Text(L10n.text("核对一致，允许"))
                }
            },
            dismissButton = {
                TextButton(onClick = { perform("reject") { hub.perform { it.rejectPairing(request.attemptId, request.peerId) } } },
                    enabled = !busy) {
                    if (busyAction == "reject") CircularProgressIndicator(Modifier.size(16.dp), strokeWidth = 2.dp)
                    else Text(L10n.text("拒绝"))
                }
            },
        )
    }
}

@Composable
private fun PairingInvitation(invitation: BindingRemoteInvitation, close: () -> Unit) {
    val context = LocalContext.current
    var bitmap by remember(invitation) { mutableStateOf<Bitmap?>(null) }
    LaunchedEffect(invitation) {
        bitmap = withContext(Dispatchers.Default) {
            try {
                val matrix = QRCodeWriter().encode(invitation.encoded, BarcodeFormat.QR_CODE, 768, 768)
                val pixels = IntArray(matrix.width * matrix.height) { i ->
                    if (matrix[i % matrix.width, i / matrix.width]) Color.BLACK else Color.WHITE
                }
                Bitmap.createBitmap(pixels, matrix.width, matrix.height, Bitmap.Config.ARGB_8888)
            } catch (_: WriterException) {
                null // Long invitations can still be copied.
            }
        }
        delay((invitation.expiresAtUnixSeconds.toLong() * 1000 - System.currentTimeMillis()).coerceAtLeast(0))
        close()
    }
    AlertDialog(
        onDismissRequest = close,
        title = { Text(L10n.text("已生成邀请，5 分钟内有效。")) },
        text = {
            Column(Modifier.verticalScroll(rememberScrollState()), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                bitmap?.let { image ->
                    Image(image.asImageBitmap(), L10n.text("配对二维码"), Modifier.fillMaxWidth().aspectRatio(1f))
                    Text(L10n.text("在另一台设备上扫描二维码，或复制邀请粘贴到那台设备。"))
                }
            }
        },
        confirmButton = {
            TextButton(onClick = { copyDiagnosticText(context, L10n.text("邀请链接"), invitation.encoded) }) {
                Text(L10n.text("复制邀请"))
            }
        },
        dismissButton = { TextButton(onClick = close) { Text(L10n.text("关闭")) } },
    )
}
