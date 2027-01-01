package app.velune.android.preview

import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import app.velune.android.DeviceListing
import app.velune.android.ScheduledDevice
import app.velune.android.ScheduledDeviceConnection
import app.velune.android.ScheduledRule
import app.velune.android.ScheduledTasksActions
import app.velune.android.ScheduledTasksContent
import app.velune.android.rule
import app.velune.android.scheduledGroups
import app.velune.android.scheduledTaskMetadata
import app.velune.bindings.application.SchedulePattern
import app.velune.bindings.application.ScheduledRun
import app.velune.bindings.application.ScheduledRunPhase
import app.velune.bindings.application.ScheduledTarget
import app.velune.bindings.application.ScheduledTask
import app.velune.bindings.application.ScheduledTaskAvailability
import app.velune.bindings.application.ScheduledTasksState
import app.velune.bindings.application.ScheduledTaskStatus
import app.velune.bindings.conversation.ModelSelection
import java.time.Instant

internal enum class PreviewScheduleDevices { MULTIPLE, SINGLE, EMPTY, OFFLINE }

@Composable
internal fun PreviewScheduledTasks(gallery: PreviewGallery, variant: PreviewScheduleDevices) {
    var devices by remember {
        val release = previewTask("release", "发布检查", "FREQ=DAILY;BYHOUR=9", ScheduledTaskStatus.ACTIVE)
        val archive = previewTask("archive", "归档日报", "FREQ=WEEKLY;BYDAY=MO;BYHOUR=10;BYMINUTE=30", ScheduledTaskStatus.PAUSED)
        val index = previewTask("index", "更新本地索引", "FREQ=HOURLY;INTERVAL=4", ScheduledTaskStatus.ACTIVE)
        val mac = previewScheduleDevice(PreviewFixtures.macPeer, "MacBook Pro", listOf(release, archive), listOf(
            ScheduledRun("release-ok", release.id, 1uL, previewScheduleNow, ScheduledRunPhase.COMPLETED, null, null, "codex", "release", null),
            ScheduledRun("release-earlier", release.id, 1uL, previewScheduleNow - 86_400_000, ScheduledRunPhase.COMPLETED, null, null, "codex", "release", null),
            ScheduledRun("archive-failed", archive.id, 1uL, previewScheduleNow - 86_400_000, ScheduledRunPhase.FAILED, null, null, "codex", "archive", "代理执行失败"),
        ), mapOf(release.rule to SchedulePattern.Daily(9u, 0u), archive.rule to SchedulePattern.Weekly(byteArrayOf(1), 10u, 30u)))
        val windows = previewScheduleDevice(PreviewFixtures.windowsPeer, "工作站", listOf(index), listOf(
            ScheduledRun("index-current", index.id, 1uL, previewScheduleNow, ScheduledRunPhase.RUNNING, null, null, "codex", "index", null),
        ), mapOf(index.rule to SchedulePattern.Hourly(4u)), listOf(
            ScheduledTaskAvailability(index.id, null, "已有待执行或正在运行的触发"),
        ))
        mutableStateOf(when (variant) {
            PreviewScheduleDevices.MULTIPLE -> listOf(mac, windows)
            PreviewScheduleDevices.SINGLE -> listOf(mac)
            PreviewScheduleDevices.EMPTY -> listOf(previewScheduleDevice(PreviewFixtures.macPeer, "MacBook Pro", emptyList(), emptyList(), emptyMap()))
            PreviewScheduleDevices.OFFLINE -> listOf(mac.copy(connection = mac.connection.copy(onlineEpoch = null)), windows)
        })
    }
    ScheduledTasksContent(
        scheduledGroups(devices),
        ScheduledTasksActions(
            back = gallery::back,
            toggle = { key, enabled ->
                devices = devices.map { group ->
                    if (group.connection.peer != key.peer) group else group.copy(
                        snapshot = group.snapshot?.let { snapshot ->
                            snapshot.copy(tasks = snapshot.tasks.map { task ->
                                if (task.id != key.id) task else task.copy(
                                    status = if (enabled) ScheduledTaskStatus.ACTIVE else ScheduledTaskStatus.PAUSED,
                                    nextRunAtUnixMs = previewScheduleNow.plus(86_400_000).takeIf { enabled },
                                )
                            })
                        },
                    )
                }
            },
            openResult = gallery::openSession,
            refresh = {},
            metadata = { group, task ->
                scheduledTaskMetadata(task, PreviewFixtures.listings.firstOrNull { it.first.peerId == group.connection.peer }?.second
                    ?: DeviceListing())
            },
        ),
    )
}

private val previewScheduleNow = Instant.parse("2026-12-08T01:00:00Z").toEpochMilli()

private fun previewTask(id: String, title: String, rule: String, status: ScheduledTaskStatus) = ScheduledTask(
    id, 1uL, title, "检查示例工作目录", rule, "Asia/Hong_Kong", status,
    ScheduledTarget.NewConversation("codex", listOf("/sample/工作笔记"), false),
    ModelSelection.Native(null, "gpt-5.4"), null, null, false,
    (previewScheduleNow + 86_400_000).takeIf { status == ScheduledTaskStatus.ACTIVE }, null, null,
)

private fun previewScheduleDevice(
    peer: String, name: String, tasks: List<ScheduledTask>, runs: List<ScheduledRun>, patterns: Map<ScheduledRule, SchedulePattern>,
    availability: List<ScheduledTaskAvailability> = emptyList(),
) = ScheduledDevice(
    ScheduledDeviceConnection(peer, name, 1uL),
    ScheduledTasksState(tasks, runs, emptyList(), emptyList(), null, availability),
    confirmedEpoch = 1uL,
    patterns = patterns,
)
