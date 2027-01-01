package app.velune.android

import app.velune.bindings.application.ScheduledTaskAvailability
import app.velune.bindings.application.ScheduledRun
import app.velune.bindings.application.ScheduledRunPhase
import app.velune.bindings.application.ScheduledTarget
import app.velune.bindings.application.ScheduledTask
import app.velune.bindings.application.ScheduledTaskStatus
import app.velune.bindings.application.ScheduledTasksOperation
import app.velune.bindings.application.ScheduledTasksState
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class ScheduledTasksTest {
    private fun task(id: String, name: String) = ScheduledTask(
        id, 1uL, name, "样例", "FREQ=DAILY", "UTC", ScheduledTaskStatus.ACTIVE,
        ScheduledTarget.NewConversation("codex", emptyList(), false), null, null, null,
        false, null, null, null,
    )
    private fun state(tasks: List<ScheduledTask>, runs: List<ScheduledRun> = emptyList()) =
        ScheduledTasksState(tasks, runs, emptyList(), emptyList(), null, emptyList())
    private fun run(id: String, task: String, due: Long) =
        ScheduledRun(id, task, 1uL, due, ScheduledRunPhase.COMPLETED, null, null, "codex", "conversation", null)

    @Test
    fun groupsKeepDeviceIdentityAndSortTasksAndRuns() {
        val sameId = task("a", "Alpha")
        val mac = ScheduledDevice(ScheduledDeviceConnection("mac", "A", 1uL),
            state(listOf(task("b", "Beta"), sameId), listOf(run("old", "a", 10), run("other", "b", 30), run("new", "a", 20))), 1uL)
        val pc = ScheduledDevice(ScheduledDeviceConnection("pc", "Z", null), state(listOf(sameId)))
        val groups = scheduledGroups(listOf(pc, mac))
        assertEquals(listOf("mac", "pc"), groups.map { it.connection.peer })
        assertEquals(listOf("a", "b"), groups.first().tasks.map { it.id })
        assertEquals(listOf("new", "old"), groups.first().runs("a").map { it.id })
        assertTrue(mac.canToggle(sameId))
        assertFalse(pc.canToggle(sameId))
        assertEquals("设备离线", pc.runIssue(sameId))
    }

    @Test
    fun invalidTargetBlocksEnablingButStillAllowsPausing() {
        val active = task("a", "检查")
        val paused = active.copy(status = ScheduledTaskStatus.PAUSED)
        val snapshot = state(listOf(active)).copy(availability = listOf(ScheduledTaskAvailability("a", "请配置目标", "请配置目标")))
        val device = ScheduledDevice(ScheduledDeviceConnection("mac", "Mac", 1uL), snapshot, 1uL)
        assertTrue(device.canToggle(active))
        assertFalse(device.canToggle(paused))
        assertEquals("请配置目标", device.enableIssue(paused))
        assertEquals("请配置目标", device.runIssue(active))
    }

    @Test
    fun reconnectNeedsNewReadEvenIfEpochIsReused() = runBlocking {
        val device = ScheduledDeviceConnection("mac", "Mac", 1uL)
        val offline = device.copy(onlineEpoch = null)
        val task = task("daily", "例行检查")
        var reads = 0
        val model = ScheduledTasksModel(this) { _, _ ->
            if (++reads == 1) throw IllegalStateException("读取失败")
            state(listOf(task))
        }
        model.updateConnections(listOf(offline))
        assertTrue(scheduledGroups(model.devices.value.values).single().tasks.isEmpty())
        model.updateConnections(listOf(device))
        withTimeout(1_000) { model.devices.first { it["mac"]?.failure != null } }
        model.updateConnections(listOf(offline))
        assertTrue(scheduledGroups(model.devices.value.values).single().tasks.isEmpty())
        model.updateConnections(listOf(device))
        withTimeout(1_000) { model.devices.first { it["mac"]?.listedNow == true } }
        model.updateConnections(listOf(offline))
        val cached = scheduledGroups(model.devices.value.values).single()
        assertEquals(listOf(task), cached.tasks)
        assertFalse(cached.canToggle(task))
        model.updateConnections(listOf(device))
        assertFalse(model.devices.value.getValue("mac").canToggle(task))
        withTimeout(1_000) { model.devices.first { it["mac"]?.listedNow == true } }
        assertTrue(model.devices.value.getValue("mac").canToggle(task))
        assertEquals(3, reads)
    }

    @Test
    fun toggleRollsBackAndReportsTheFailureOnce() = runBlocking {
        val task = task("daily", "例行检查")
        val sent = CompletableDeferred<ScheduledTasksOperation>()
        val fail = CompletableDeferred<Unit>()
        val model = ScheduledTasksModel(this) { _, operation ->
            if (operation == ScheduledTasksOperation.List) state(listOf(task)) else {
                sent.complete(operation)
                fail.await()
                error("设备拒绝修改")
            }
        }
        model.updateConnections(listOf(ScheduledDeviceConnection("mac", "Mac", 1uL)))
        withTimeout(1_000) { model.devices.first { it["mac"]?.listedNow == true } }
        model.setEnabled(ScheduledTaskKey("mac", task.id), enabled = false)
        assertFalse(model.devices.value.getValue("mac").checked(task))
        assertFalse(model.devices.value.getValue("mac").canToggle(task))
        assertEquals(ScheduledTasksOperation.SetEnabled(task.id, task.revision, false), withTimeout(1_000) { sent.await() })
        fail.complete(Unit)
        assertEquals("无法暂停「例行检查」：设备拒绝修改", withTimeout(1_000) { model.notices.first() })
        assertTrue(model.devices.value.getValue("mac").checked(task))
        assertTrue(model.devices.value.getValue("mac").canToggle(task))
        model.updateConnections(listOf(ScheduledDeviceConnection("mac", "Mac", null)))
        assertFalse(model.devices.value.getValue("mac").canToggle(task))
        assertFalse(model.devices.value.getValue("mac").listedNow)
    }
}
