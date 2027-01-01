package app.velune.android

import androidx.compose.ui.geometry.Offset
import app.velune.bindings.application.ConversationMenuAction as Action
import app.velune.bindings.application.ConversationMenuGroup as Group
import app.velune.bindings.application.ConversationMenuSection
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class ConversationNavigationTest {
    @Test fun firstLaunchShowsOutlineButAnExplicitlyEmptyBarStaysEmpty() {
        assertEquals(listOf(ConversationShortcut.Outline), decodeShortcuts(null))
        assertEquals(emptyList<ConversationShortcut>(), decodeShortcuts(""))
    }

    @Test fun restoringAnOlderChoiceIgnoresRetiredAndDuplicateToolsBeforeApplyingTheLimit() {
        val items = decodeShortcuts("Refresh,Retired,Outline,Refresh,BackgroundTasks,Collaboration")
        assertEquals(listOf(ConversationShortcut.Refresh, ConversationShortcut.Outline, ConversationShortcut.BackgroundTasks), items)
        assertEquals(
            listOf(ConversationShortcut.Outline, ConversationShortcut.Refresh, ConversationShortcut.BackgroundTasks),
            items.moveShortcut(0, 1),
        )
        assertEquals(items, items.moveShortcut(2, -1).moveShortcut(1, 1))
        assertEquals(items, items.moveShortcut(0, -1))
    }

    @Test fun delayedInputUsesEventTimeAndKeepsScrollAndDragSeparate() {
        fun finger() = HeldSession(Offset(10f, 110f), slop = 10f, timeout = 400L)
        val near = Offset(14f, 119f)
        val moved = Offset(10f, 121f)
        assertEquals(HeldSession.Phase.Waiting, finger().track(near, 150))
        assertEquals(HeldSession.Phase.Holding, finger().track(near, 510))
        val scroll = finger()
        assertEquals(HeldSession.Phase.Scrolling, scroll.track(moved, 200))
        assertEquals(HeldSession.Phase.Scrolling, scroll.track(near, 600))
        val drag = finger()
        assertEquals(HeldSession.Phase.Dragging, drag.track(moved, 401))
        assertEquals(HeldSession.Phase.Dragging, drag.track(near, 700))
    }

    @Test fun draggingUsesMeasuredRowsAndOnlyMovesPastCrossedMidpoints() {
        val heights = listOf(56, 80, 56)
        assertEquals(0, draggedSlot(0, 39f, heights))
        assertEquals(1, draggedSlot(0, 41f, heights))
        assertEquals(2, draggedSlot(0, 109f, heights))
        assertEquals(0, draggedSlot(2, -140f, heights))
        assertEquals(1, draggedSlot(1, -3f, heights))
    }

    @Test fun everyAvailableActionIsReachableOnceInTheSheetEvenWhenPinnedAndUnread() {
        fun section(group: Group, vararg actions: Action) = ConversationMenuSection(group, null, false, actions.toList())
        val sections = listOf(
            section(Group.ORGANIZATION, Action.UNPIN, Action.MARK_READ, Action.RENAME, Action.MOVE_TO_PROJECT),
            section(Group.DETAILS, Action.OUTLINE, Action.COLLABORATION, Action.BACKGROUND_TASKS),
            section(Group.SHARING, Action.COPY_XURL),
            section(Group.TOOLS, Action.FIND, Action.INFO),
            section(Group.ARCHIVE, Action.ARCHIVE),
            section(Group.DESTRUCTIVE, Action.DELETE),
        )
        val groups = ConversationActionGroups(sections)
        assertEquals(listOf(Action.RENAME, Action.UNPIN, Action.MARK_READ), groups.quick)
        assertEquals(listOf(Action.OUTLINE, Action.COLLABORATION, Action.BACKGROUND_TASKS), groups.destinations)
        assertEquals(listOf(Action.FIND, Action.INFO), groups.tools)
        assertEquals(listOf(Action.COPY_XURL), groups.copies)
        assertEquals(listOf(Action.MOVE_TO_PROJECT, Action.ARCHIVE, Action.DELETE), groups.management)
        val rendered = groups.quick + groups.destinations + groups.tools + groups.copies + groups.management
        assertEquals(sections.flatMap { it.actions }.sorted(), rendered.sorted())
    }

    @Test fun theThirdPageReturnsToToolsBeforeTheRoot() {
        for (page in listOf(ConversationMenuPage.Sharing, ConversationMenuPage.Customize, ConversationMenuPage.Info)) {
            assertEquals(ConversationMenuPage.Tools, page.parent)
            assertEquals(ConversationMenuPage.More, page.parent?.parent)
            assertNull(page.parent?.parent?.parent)
        }
    }
}
