package app.velune.android

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class SettingsNavigationTest {
    @Test
    fun everySettingsDestinationReturnsToSettingsAndThenToTheOriginatingList() {
        val navigation = ScreenStack()
        navigation.push(Screen.Archived)
        navigation.push(Screen.Settings)
        for (destination in SettingsDestination.entries) {
            navigation.push(destination.screen)
            assertEquals(destination.screen, navigation.current)
            assertTrue(navigation.back())
            assertEquals(Screen.Settings, navigation.current)
        }
        assertTrue(navigation.back())
        assertEquals(Screen.Archived, navigation.current)
        assertTrue(navigation.back())
        assertEquals(Screen.Sessions, navigation.current)
        assertFalse(navigation.back())
    }

    @Test
    fun returningToADraftNeverSelectsAnotherPeerWhenTheOriginalGoesOffline() {
        val form = Screen.PortForwards()
        form.suggestPeer(setOf("mac"))
        assertEquals("mac", form.selectedPeer)
        form.target = "3000"
        form.suggestPeer(setOf("ipad"))
        assertEquals("mac", form.selectedPeer)

        val undecided = Screen.PortForwards()
        undecided.suggestPeer(setOf("mac", "ipad"))
        undecided.listen = "8123"
        undecided.suggestPeer(setOf("ipad"))
        assertEquals(null, undecided.selectedPeer)
    }

    @Test
    fun notificationShowsActivePortsOnceAndBackRestoresTheFailedLink() {
        val navigation = ScreenStack()
        val link = Screen.PortForwards("mac", "http://localhost:3000/#private", "连接失败")
        navigation.push(link)
        link.target = "http://localhost:3000/board#private"
        link.listen = "8181"

        navigation.showPortManager()
        val manager = navigation.current as Screen.PortForwards
        assertFalse(manager.retryingLink)
        assertEquals("", manager.target)
        assertEquals("", manager.listen)
        navigation.showPortManager()
        assertTrue(navigation.back())
        assertEquals(link, navigation.current)
        assertTrue(link.retryingLink)
        assertEquals("连接失败", link.failure)
        assertEquals("mac", link.selectedPeer)
        assertEquals("http://localhost:3000/board#private", link.target)
        assertEquals("8181", link.listen)

        link.started()
        assertEquals(null, link.failure)
        navigation.showPortManager()
        assertEquals(link, navigation.current)
        assertEquals("", link.target)
        assertEquals("", link.listen)
        assertTrue(navigation.back())
        assertEquals(Screen.Sessions, navigation.current)
    }

    @Test
    fun diagnosticDeepLinksKeepTheirScopeAndReturnToTheirCaller() {
        val navigation = ScreenStack()
        val problems = Screen.Problems(ProblemLocation("mac", "conversation-1"))
        navigation.push(problems)
        assertEquals(problems, navigation.current)
        navigation.back()
        assertEquals(Screen.Sessions, navigation.current)

        navigation.push(SettingsDestination.Devices.screen)
        val telemetry = Screen.Telemetry("mac")
        navigation.push(telemetry)
        assertEquals(telemetry, navigation.current)
        navigation.back()
        assertEquals(Screen.Devices, navigation.current)
    }
}
