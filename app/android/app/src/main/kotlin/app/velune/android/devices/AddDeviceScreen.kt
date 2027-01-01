package app.velune.android

import android.Manifest
import android.content.ClipboardManager
import android.content.pm.PackageManager
import androidx.activity.compose.BackHandler
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.consumeWindowInsets
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.layout.sizeIn
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material3.Button
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.PrimaryTabRow
import androidx.compose.material3.Tab
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.Surface
import androidx.compose.material3.TopAppBar
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.core.content.ContextCompat
import app.velune.bindings.remote.ContactConfirmation
import app.velune.bindings.BindingPairingOfferInfo
import app.velune.bindings.remote.PairingPhase
import app.velune.bindings.remote.PairingStatus
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.launch

internal enum class PairingCompletion { OPEN, ACKNOWLEDGE_GRANT, CANCELLED }

internal fun PairingStatus.completion(confirmation: ContactConfirmation?, cancelRequested: Boolean): PairingCompletion? =
    when (phase) {
        PairingPhase.GRANTED -> when {
            (confirmation as? ContactConfirmation.Confirmed)?.attemptId != attemptId -> null
            cancelRequested -> PairingCompletion.ACKNOWLEDGE_GRANT
            else -> PairingCompletion.OPEN
        }
        PairingPhase.REJECTED, PairingPhase.EXPIRED, PairingPhase.DISCONNECTED ->
            PairingCompletion.CANCELLED.takeIf { cancelRequested }
        PairingPhase.AWAITING_READY, PairingPhase.AWAITING_APPROVAL -> null
    }

class AddDeviceDraft(initialInvitation: String? = null) {
    val encoded = mutableStateOf<String?>(null)
    val offer = mutableStateOf<BindingPairingOfferInfo?>(null)
    val attempt = mutableStateOf<PairingStatus?>(null)
    val cancelRequested = mutableStateOf(false)
    val failure = mutableStateOf<String?>(null)
    val busy = mutableStateOf(false)
    val manual = mutableStateOf(initialInvitation != null)
    val invitation = mutableStateOf("")
    private var incomingLink = initialInvitation

    fun takeIncomingLink(): String? = incomingLink.also { incomingLink = null }
}

@OptIn(ExperimentalMaterial3Api::class, ExperimentalLayoutApi::class)
@Composable
fun AddDeviceScreen(
    hub: DeviceHub,
    back: () -> Unit,
    paired: (String) -> Unit,
    credentials: () -> Unit,
    draft: AddDeviceDraft,
) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    val state by hub.state.collectAsState()
    var camera by remember { mutableStateOf(ContextCompat.checkSelfPermission(context, Manifest.permission.CAMERA) == PackageManager.PERMISSION_GRANTED) }
    var denied by remember { mutableStateOf(false) }
    var unavailable by remember { mutableStateOf(false) }
    WhileVisible(context, resume = {
        camera = ContextCompat.checkSelfPermission(context, Manifest.permission.CAMERA) == PackageManager.PERMISSION_GRANTED
    }, pause = {})
    val permission = rememberLauncherForActivityResult(ActivityResultContracts.RequestPermission()) {
        camera = it
        denied = !it
    }
    val form = draft
    var encoded by form.encoded
    var offer by form.offer
    var attempt by form.attempt
    var cancelRequested by form.cancelRequested
    var failure by form.failure
    var busy by form.busy
    var manual by form.manual
    var invitation by form.invitation

    fun read(text: String) {
        if (offer != null) return
        try {
            offer = hub.decode(text)
            encoded = text
            invitation = ""
            failure = null
        } catch (error: Exception) {
            failure = L10n.text("邀请链接无效：{value}", error.describe())
        }
    }

    LaunchedEffect(form) { form.takeIncomingLink()?.let(::read) }

    val pairing = attempt?.currentIn(state?.outgoingPairings.orEmpty())
    val awaitingApproval = when (pairing?.phase) {
        PairingPhase.AWAITING_READY, PairingPhase.AWAITING_APPROVAL, PairingPhase.GRANTED -> true
        else -> false
    }
    val completion = pairing?.let { current ->
        val confirmation = state?.contacts?.firstOrNull { it.peerId == current.peerId }?.confirmation
        current.completion(confirmation, cancelRequested)
    }
    LaunchedEffect(pairing?.attemptId, completion, busy) {
        if (busy || pairing == null) return@LaunchedEffect
        when (completion) {
            PairingCompletion.OPEN -> paired(pairing.peerId)
            PairingCompletion.CANCELLED -> back()
            PairingCompletion.ACKNOWLEDGE_GRANT, null -> Unit
        }
    }

    val editInvitation: () -> Unit = {
        if (manual) encoded?.let { invitation = it }
        offer = null
        encoded = null
        attempt = null
        cancelRequested = false
        failure = null
    }
    val canEditInvitation = !busy && offer != null && !awaitingApproval
    val goBack = if (canEditInvitation) editInvitation else back
    BackHandler(enabled = canEditInvitation || busy) { if (!busy) goBack() }

    Scaffold(topBar = {
        TopAppBar(
            title = { Text(L10n.text("添加设备")) },
            navigationIcon = { IconButton(onClick = goBack, enabled = !busy) { Icon(Icons.AutoMirrored.Filled.ArrowBack, contentDescription = L10n.text("返回")) } },
        )
    }) { padding ->
        Column(
            Modifier.fillMaxSize().padding(padding).consumeWindowInsets(padding).imePadding()
                .padding(horizontal = 24.dp).verticalScroll(rememberScrollState()).padding(bottom = 16.dp),
            verticalArrangement = Arrangement.spacedBy(16.dp),
        ) {
            val current = offer
            if (current == null) {
                PrimaryTabRow(selectedTabIndex = if (manual) 1 else 0) {
                    Tab(selected = !manual, onClick = { manual = false; failure = null }, text = { Text(L10n.text("扫码")) })
                    Tab(selected = manual, onClick = { manual = true; failure = null }, text = { Text(L10n.text("邀请链接")) })
                }
                if (manual) {
                    OutlinedTextField(
                        value = invitation,
                        onValueChange = { invitation = it; failure = null },
                        label = { Text(L10n.text("邀请链接")) },
                        placeholder = { Text(L10n.text("输入或粘贴邀请链接")) },
                        minLines = 3,
                        maxLines = 6,
                        keyboardOptions = KeyboardOptions(autoCorrectEnabled = false, keyboardType = KeyboardType.Password),
                        isError = failure != null,
                        modifier = Modifier.fillMaxWidth(),
                    )
                    FlowRow(horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                        Button(enabled = invitation.isNotBlank(), onClick = { read(invitation) }) { Text(L10n.text("继续")) }
                        OutlinedButton(onClick = {
                            val clip = context.getSystemService(ClipboardManager::class.java).primaryClip
                            val text = clip?.takeIf { it.itemCount > 0 }?.getItemAt(0)?.coerceToText(context)?.toString()
                            if (text.isNullOrBlank()) {
                                failure = L10n.text("剪贴板中没有邀请链接")
                            } else {
                                invitation = text
                                failure = null
                            }
                        }) { Text(L10n.text("粘贴")) }
                    }
                } else {
                    Steps(listOf(L10n.text("在另一台设备上打开“设备”"), L10n.text("创建配对邀请"), L10n.text("扫描另一台设备显示的二维码")))
                    when {
                        !camera -> {
                            if (denied) Text(L10n.text("可在系统设置中允许相机权限，也可以改用邀请链接。"))
                            OutlinedButton(onClick = { permission.launch(Manifest.permission.CAMERA) }) { Text(L10n.text("允许使用相机")) }
                        }
                        unavailable -> {
                            Text(L10n.text("相机暂时不可用，也可以改用邀请链接。"))
                            OutlinedButton(onClick = { unavailable = false }) { Text(L10n.text("重试扫码")) }
                        }
                        else -> QrScanner(
                            onCode = ::read,
                            modifier = Modifier.fillMaxWidth().aspectRatio(1f).clip(RoundedCornerShape(16.dp)),
                            onUnavailable = { unavailable = true },
                        )
                    }
                }
            } else {
                val deviceName = deviceLabel(current.issuer, current.name, state?.contacts.orEmpty()).text
                Text("“$deviceName”", style = MaterialTheme.typography.headlineSmall)
                if ((pairing == null && attempt == null) || awaitingApproval) {
                    Text(
                        pairingScope(),
                        style = MaterialTheme.typography.bodyMedium,
                    )
                }
                when {
                    pairing == null && attempt != null -> {
                        Text(L10n.text("配对请求已结束，请更换邀请后重新连接。"))
                        OutlinedButton(onClick = editInvitation, enabled = canEditInvitation) { Text(L10n.text("更换邀请")) }
                    }
                    pairing == null -> {
                        Text(L10n.text("连接后，两台设备会显示同一组核对码。"), style = MaterialTheme.typography.bodyMedium)
                        FlowRow(horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                            Button(enabled = !busy && encoded != null, onClick = {
                                busy = true
                                failure = null
                                scope.launch {
                                    try {
                                        attempt = hub.beginPairing(checkNotNull(encoded))
                                        encoded = null
                                    } catch (error: CancellationException) {
                                        throw error
                                    } catch (error: Exception) {
                                        failure = L10n.text("无法连接：{value}", error.describe())
                                    } finally {
                                        busy = false
                                    }
                                }
                            }) { Text(L10n.text("连接")) }
                            OutlinedButton(enabled = canEditInvitation, onClick = editInvitation) { Text(L10n.text("更换邀请")) }
                        }
                        if (busy) CircularProgressIndicator()
                    }
                    completion == PairingCompletion.CANCELLED -> Text(L10n.text("配对请求已结束。"))
                    completion == PairingCompletion.ACKNOWLEDGE_GRANT && !busy -> {
                        Text(L10n.text("未能取消，对方已允许请求，配对已完成。"), modifier = Modifier.semantics { liveRegion = LiveRegionMode.Polite })
                        Button(onClick = { paired(pairing.peerId) }) {
                            Text(L10n.text("继续"))
                        }
                    }
                    awaitingApproval -> {
                        val code = pairing.verificationCode
                        if (!code.isNullOrBlank() && pairing.phase != PairingPhase.GRANTED) {
                            Text(L10n.text("核对码"), style = MaterialTheme.typography.labelLarge)
                            VerificationCode(code)
                            Text(L10n.text("确认“{value}”上显示的核对码与此相同，然后在那台设备上选择“允许”。", deviceName), style = MaterialTheme.typography.bodyMedium)
                        }
                        Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                            CircularProgressIndicator(Modifier.padding(4.dp))
                            Text(when {
                                busy -> L10n.text("正在取消…")
                                pairing.phase == PairingPhase.GRANTED -> L10n.text("对方已允许，正在完成配对…")
                                code.isNullOrBlank() -> L10n.text("正在连接…")
                                else -> L10n.text("等待对方允许…")
                            })
                        }
                        if (pairing.phase != PairingPhase.GRANTED) OutlinedButton(enabled = !busy, onClick = {
                            cancelRequested = true
                            busy = true
                            failure = null
                            scope.launch {
                                try {
                                    hub.cancelPairing(pairing)
                                } catch (error: CancellationException) {
                                    throw error
                                } catch (error: Exception) {
                                    failure = L10n.text("无法取消配对：{value}", error.describe())
                                } finally {
                                    busy = false
                                }
                            }
                        }) { Text(L10n.text("取消")) }
                    }
                    else -> {
                        Text(
                            when (pairing.phase) {
                                PairingPhase.REJECTED -> L10n.text("对方拒绝了配对请求。")
                                PairingPhase.EXPIRED -> L10n.text("邀请已过期，请在那台设备上重新生成。")
                                else -> L10n.text("配对时连接中断，请重试。")
                            },
                        )
                        OutlinedButton(onClick = editInvitation) { Text(L10n.text("更换邀请")) }
                    }
                }
            }
            if (completion == null) failure?.let {
                Text(it, color = MaterialTheme.colorScheme.error, modifier = Modifier.semantics { liveRegion = LiveRegionMode.Polite })
            }
            if (attempt == null && !busy) {
                Column {
                    Text(L10n.text("邀请不包含中继令牌。如果中继需要认证，请先在本机添加凭据。"), style = MaterialTheme.typography.bodySmall)
                    TextButton(onClick = credentials) { Text(L10n.text("中继访问凭据")) }
                }
            }
        }
    }
}

@Composable
private fun Steps(steps: List<String>) {
    Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
        steps.forEachIndexed { index, step ->
            Row(verticalAlignment = Alignment.CenterVertically) {
                Surface(color = MaterialTheme.colorScheme.primaryContainer, contentColor = MaterialTheme.colorScheme.onPrimaryContainer, shape = CircleShape, modifier = Modifier.sizeIn(minWidth = 24.dp, minHeight = 24.dp)) {
                    Box(contentAlignment = Alignment.Center) { Text("${index + 1}", style = MaterialTheme.typography.labelMedium) }
                }
                Text(step, style = MaterialTheme.typography.bodyMedium, modifier = Modifier.padding(start = 12.dp))
            }
        }
    }
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
internal fun VerificationCode(code: String) {
    FlowRow(horizontalArrangement = Arrangement.spacedBy(12.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
        code.chunked(4).forEach { group ->
            Surface(color = MaterialTheme.colorScheme.surfaceContainerHigh, shape = RoundedCornerShape(12.dp)) {
                Text(group, fontFamily = FontFamily.Monospace, fontSize = 34.sp, letterSpacing = 4.sp, modifier = Modifier.padding(horizontal = 16.dp, vertical = 10.dp))
            }
        }
    }
}
