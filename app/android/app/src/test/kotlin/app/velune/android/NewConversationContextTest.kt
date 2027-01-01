package app.velune.android

import app.velune.bindings.application.ConversationProject
import app.velune.bindings.application.WorkingDirectoryProject
import app.velune.bindings.remote.ContactConfirmation
import app.velune.bindings.remote.DeviceContact
import app.velune.bindings.remote.DeviceLocator
import app.velune.bindings.remote.LocatorSource
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class NewConversationContextTest {
    private val device = DeviceSummary("peer", "执行设备", DeviceStatus("已连接", Tone.Positive), confirmed = true)
    private val owner = HarnessLabel("owner", "Codex", "codex", enabled = true)
    private val other = HarnessLabel("other", "Claude", "claude-code", enabled = true)

    private fun contact(peer: String, name: String) = DeviceContact(
        peer, name, DeviceLocator(emptyList(), emptyList(), emptyList()), ContactConfirmation.Confirmed("pair"),
        false, LocatorSource.PAIRING_OFFER, true,
    )

    @Test
    fun deviceLabelOnlyQualifiesOtherPeersWithTheSameTrimmedName() {
        val mac = contact("12345678abcdef", "  Mac  ")
        val pc = contact("87654321fedcba", "PC")
        val contacts = listOf(mac, mac, pc)
        assertEquals("Mac", deviceLabel(mac.peerId, mac.name, contacts).text)
        assertEquals("Mac", deviceLabel(mac.peerId, mac.name, contacts, mapOf(mac.peerId to "Mac")).text)
        assertEquals("Mac（12345678）", deviceLabel(mac.peerId, mac.name, contacts, mapOf("another" to "Mac")).text)
        assertEquals("未命名设备", deviceLabel(mac.peerId, " ", contacts).text)
    }

    @Test
    fun sameNameSitesKeepTheFullPeerForSwitchingAndFiltering() {
        val contacts = listOf(contact("12345678abcdef", " Mac "), contact("87654321fedcba", "Mac"))
        val devices = contacts.map {
            val label = deviceLabel(it.peerId, it.name, contacts)
            device.copy(peerId = it.peerId, name = label.text, searchName = label.name) to
                DeviceListing(harnesses = listOf(owner), projects = mapOf("project" to "项目"), loaded = true)
        }
        val sites = context(emptyMap()).copy(devices = devices).noProjectSites()
        assertEquals(listOf("Mac（12345678）", "Mac（87654321）"), sites.map { it.device.name })
        assertEquals(contacts.map { it.peerId }, sites.map { it.destination().peer })
        val choices = projectFilterChoices(devices, SessionBrowserPreferences())
        assertEquals(sites.map { it.device.name }, choices.map { it.device })
        assertTrue(choices.all { it.source.searchName == "Mac" })
        val filter = SessionBrowserPreferences().selectDevice(sites.last().destination().peer)
        assertFalse(filter.show(contacts.first().peerId))
        assertTrue(filter.show(contacts.last().peerId))
    }

    @Test
    fun distinctNativeProjectsUseTheSelectedAgentsWorkspace() {
        val first = WorkingDirectoryProject("native-1", "项目", true, listOf("/project"))
        val second = first.copy(project = "native-2")
        val context = context(mapOf(
            owner.id to listOf(first, second),
            other.id to listOf(first.copy(canSelectProject = false), second.copy(canSelectProject = false)),
        ))
        val projects = context.projects()
        assertEquals(setOf("native-1", "native-2"), projects.map { it.project.project }.toSet())
        for (project in projects) {
            val sites = context.activeSites(project).map { it.destination() }.associateBy { it.runtimeId }
            val native = sites.getValue(owner.id)
            val folder = sites.getValue(other.id)
            assertEquals(project.project.project, native.projectId)
            assertTrue(native.nativeProject)
            assertNull(native.cwd)
            assertEquals(native.projectId, folder.projectId)
            assertFalse(folder.nativeProject)
            assertEquals("/project", folder.cwd)
        }
    }

    @Test
    fun aLoneDirectoryNeverInfersAProjectOwnerFromItsPath() {
        val project = WorkingDirectoryProject("project-id", "项目", false, listOf("/primary"))
        val context = context(mapOf(owner.id to listOf(project)))
        val oneTime = context.copy(target = context.target.copy(cwd = "/primary", projectId = null, projectName = null))
        assertNull(oneTime.destination.projectId)
        assertNull(oneTime.destination.projectName)
    }

    @Test
    fun ordinaryProjectUsesThePrimaryDirectoryForTheSelectedAgent() {
        val first = WorkingDirectoryProject("project", "项目", false, listOf("/primary", "/other"))
        val second = first.copy(directories = listOf("/different"))
        val context = context(mapOf(owner.id to listOf(first), other.id to listOf(second)))
        val sites = context.activeSites(context.projects().single())
        assertEquals(listOf("/primary", "/different"), sites.map { it.destination().cwd })
        assertTrue(sites.none { it.destination().nativeProject })
        assertFalse(context.requiresProjectRepair())
    }

    @Test
    fun chooserShowsWorktreesUnderOneProjectWithoutChangingPerAgentDestinations() {
        val main = "/dev/velune"
        val worktree = "/dev/.worktrees/velune/release"
        val project = WorkingDirectoryProject(main, "velune", false, listOf(main))
        val metadata = ConversationProject(
            path = main, primaryFolder = main, nativeRuntimeId = null, name = "velune",
            folders = emptyList(), worktrees = listOf(worktree), latestActivityUnixMs = null,
        )
        val context = context(mapOf(owner.id to listOf(project), other.id to listOf(project)))
        val listing = context.devices.single().second.copy(conversationProjects = mapOf(main to metadata))
        val option = context.copy(devices = listOf(device to listing)).projects().single()
        assertEquals("velune", option.project.name)
        assertEquals("velune", option.label.mainDirectory)
        assertEquals(mapOf(worktree to "release"), option.label.worktrees)
        assertEquals(setOf(owner.id, other.id), option.sites.map { it.destination().runtimeId }.toSet())
        assertEquals(listOf(main, main), option.sites.map { it.destination().cwd })
    }

    @Test
    fun chooserUsesPathsBeforeAgentsAndKeepsSeparatelyOwnedProjectsSelectable() {
        val checkout = WorkingDirectoryProject("checkout", "velune", false, listOf("/users/team/velune"))
        val otherCheckout = checkout.copy(project = "other-checkout", directories = listOf("/work/team/velune"))
        val otherAgentProject = checkout.copy(project = "agent-checkout")
        val options = context(mapOf(owner.id to listOf(checkout, otherCheckout), other.id to listOf(otherAgentProject))).projects()
            .associateBy { it.project.project }
        assertEquals("users/team/velune，Codex", options.getValue("checkout").label.qualifier)
        assertEquals("users/team/velune，Claude", options.getValue("agent-checkout").label.qualifier)
        assertEquals("work/team/velune", options.getValue("other-checkout").label.qualifier)
        assertEquals(other.id, options.getValue("agent-checkout").sites.single().destination().runtimeId)
    }

    @Test
    fun identicalPathsAcrossDevicesAndRootlessCohubSpacesKeepTheirIdentities() {
        val checkout = WorkingDirectoryProject("/code/velune", "velune", false, listOf("/code/velune"))
        val cloud = HarnessLabel("cloud", "Cohub", "cohub", enabled = true)
        val firstSpace = WorkingDirectoryProject("cohub-space:first", "Space", true, emptyList())
        val secondSpace = firstSpace.copy(project = "cohub-space:second")
        val context = context(mapOf(owner.id to listOf(checkout), cloud.id to listOf(firstSpace, secondSpace)))
        val laptop = context.devices.single().second.copy(harnesses = listOf(owner, cloud))
        val phone = device.copy(peerId = "another-peer", name = "另一台设备")
        val options = context.copy(devices = listOf(device to laptop, phone to laptop.copy(
            workingDirectoryProjects = mapOf(owner.id to listOf(checkout)),
        ))).projects()
        val folders = options.filter { it.project == checkout }
        assertEquals(setOf(device.peerId, phone.peerId), folders.map { it.sites.single().destination().peer }.toSet())
        assertTrue(folders.all { it.label.showDevice })
        assertEquals(2, folders.map { it.detail }.distinct().size)

        val spaces = options.filter { it.project.canSelectProject }
        assertEquals(setOf(firstSpace.project, secondSpace.project), spaces.map { it.sites.single().destination().projectId }.toSet())
        assertEquals(2, spaces.map { it.detail }.distinct().size)
        assertTrue(spaces.all { it.label.pathQualifier == null && it.sites.single().destination().cwd == null })
    }

    private fun context(projects: Map<String, List<WorkingDirectoryProject>>) = NewSessionContext(
        device.peerId,
        ConversationTarget.New(owner.id, null),
        listOf(device to DeviceListing(harnesses = listOf(owner, other), workingDirectoryProjects = projects, loaded = true)),
        selectDestination = { true },
    )
}
