package app.velune.android

import app.velune.bindings.conversation.Collaborator
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class CollaborationSheetTest {
    @Test
    fun contactDetailKeepsTheAvailableNameAndDirection() {
        val agent = Collaborator("id", "协作会话", "Codex", contacted = true, contactedBy = true)
        assertEquals("Codex（互相联系）", agent.contactDetail("旧名称"))
        val unknown = agent.copy(runtimeName = null, contacted = false)
        assertEquals("它联系了本会话", unknown.contactDetail(null))
        val uncontacted = unknown.copy(contactedBy = false)
        assertEquals("代理 A", uncontacted.contactDetail("代理 A"))
        assertNull(uncontacted.contactDetail(null))
    }
}
