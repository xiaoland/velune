package app.velune.android

import app.velune.bindings.remote.ContactConfirmation
import app.velune.bindings.remote.DeviceContact
import app.velune.bindings.remote.DeviceLocator
import app.velune.bindings.remote.DeviceMember
import app.velune.bindings.remote.LocatorSource
import app.velune.bindings.telemetry.TelemetryPreference
import app.velune.bindings.telemetry.TelemetryProfile
import app.velune.bindings.telemetry.TelemetrySettings
import org.junit.Assert.*
import org.junit.Test

class TelemetryManagementTest {
    private val local = TelemetrySettings(7uL, TelemetryPreference.OFF,
        TelemetryProfile("https://receiver.example", mapOf("authorization" to "test-credential"), 0.125), true)
    private val remote = TelemetrySettings(31uL, TelemetryPreference.ON,
        TelemetryProfile("https://other.example", mapOf("x-key" to "other-credential"), 0.123456789), false)

    @Test
    fun pushCopiesTheSavedSwitchAndCredentialsButUsesTheTargetsRevision() {
        val push = TelemetryChange.transfer(TelemetryAction.Push, local, remote)
        assertEquals(remote.revision, push.destination.revision)
        assertEquals(TelemetryPreference.OFF, push.preference)
        assertEquals(local.profile, push.profile)
        push.verifySource(local)
        assertThrows(IllegalStateException::class.java) { push.verifySource(local.copy(revision = 8uL)) }
    }

    @Test
    fun pullReplacesOnlyTheConnectionAndCannotOverwriteWithAnEmptySource() {
        val pull = TelemetryChange.transfer(TelemetryAction.Pull, local, remote)
        assertEquals(local.revision, pull.destination.revision)
        assertEquals(TelemetryPreference.OFF, pull.preference)
        assertEquals(remote.profile, pull.profile)
        pull.verifySource(remote)
        assertThrows(IllegalStateException::class.java) { pull.verifySource(remote.copy(revision = 32uL)) }
        val empty = local.copy(profile = null)
        assertThrows(IllegalStateException::class.java) { TelemetryChange.transfer(TelemetryAction.Pull, local, empty) }
        assertThrows(IllegalStateException::class.java) { TelemetryChange.transfer(TelemetryAction.Push, empty, remote) }
    }

    @Test
    fun switchOnlyEditPreservesTheRemoteCredentialsAndExactSamplingRatio() {
        val initial = TelemetryForm(remote)
        val draft = initial.copy(preference = TelemetryPreference.OFF)
        val change = TelemetryChange(TelemetryAction.Edit, remote, draft.preference, draft.profile())
        assertEquals(remote.profile, change.profile)
        assertEquals(31uL, change.destination.revision)
        assertNotEquals(local.profile, change.profile)
        assertNull(draft.copy(endpoint = "", headers = emptyList()).profile())
        assertThrows(IllegalArgumentException::class.java) { draft.copy(endpoint = "").profile() }
        assertThrows(IllegalArgumentException::class.java) { initial.copy(endpoint = "", headers = emptyList()).profile() }
        assertThrows(IllegalArgumentException::class.java) { draft.copy(headers = draft.headers + draft.headers).profile() }
    }

    @Test
    fun trustedMembersNeedNeitherAnAgentNorAContactToManageTelemetry() {
        val member = DeviceMember("aaaaaaaa-1", "Device", false)
        val members = listOf(member, DeviceMember("bbbbbbbb-2", "Device", null), DeviceMember("paused", "Paused", true),
            DeviceMember("worker", "Worker", true))
        val contact = DeviceContact(member.peerId, member.name, DeviceLocator(emptyList(), emptyList(), emptyList()),
            ContactConfirmation.Confirmed("pair"), false, LocatorSource.PAIRING_OFFER, false)
        val contacts = listOf(contact, contact.copy(peerId = "paused", paused = true),
            contact.copy(peerId = "worker", name = "Worker", hostsSessions = true),
            contact.copy(peerId = "outside", name = "Outside"))
        val targets = telemetryTargets(members, contacts)
        assertEquals(setOf("aaaaaaaa-1", "bbbbbbbb-2", "worker"), targets.keys)
        assertEquals("Device（aaaaaaaa）", targets[member.peerId])
        assertEquals("Device（bbbbbbbb）", targets["bbbbbbbb-2"])
        val rows = managedDevices(members, contacts) {
            DeviceSummary(it.peerId, it.name, DeviceStatus("test", Tone.Neutral), confirmed = true, enabled = !it.paused)
        }.associateBy { it.peerId }
        assertEquals(members.map { it.peerId }.toSet(), rows.keys)
        assertTrue(rows.values.all { it.trusted })
        assertTrue(rows.getValue(member.peerId).confirmed)
        assertFalse(rows.getValue("bbbbbbbb-2").confirmed)
        assertFalse(rows.getValue("paused").enabled)
        assertEquals(listOf("worker"), rows.values.filter { it.canOpenSessions }.map { it.peerId })
    }
}
