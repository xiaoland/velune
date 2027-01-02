package app.velune.android

import app.velune.bindings.application.Failure
import app.velune.bindings.application.HistoryFailure
import app.velune.bindings.application.HistoryReadStage
import app.velune.bindings.application.ConversationListFailure

import app.velune.bindings.application.ConversationGroupSignals
import app.velune.bindings.application.FailureClass
import app.velune.bindings.application.DeliveredMessage
import app.velune.bindings.application.ConversationListIndicator
import app.velune.bindings.application.ConversationRunIndicator
import app.velune.bindings.application.ConversationActivityFact
import app.velune.bindings.application.ConversationActivity
import app.velune.bindings.application.ConversationMenuAction
import app.velune.bindings.application.FinishedTurn
import app.velune.bindings.application.ConversationBrowserGrouping
import app.velune.bindings.application.ConversationBrowserProject
import app.velune.bindings.application.ConversationGroup
import app.velune.bindings.application.ConversationProject
import app.velune.bindings.application.ConversationGroupKey
import app.velune.bindings.application.ConversationInitiatorFilter
import app.velune.bindings.application.ConversationOrganizationChange
import app.velune.bindings.application.ConversationReference
import app.velune.bindings.application.ConversationStatusGroup
import app.velune.bindings.application.ConversationActivityStatus
import app.velune.bindings.application.ListedConversation
import app.velune.bindings.conversation.ConversationSummary
import app.velune.bindings.conversation.ConversationTitle
import app.velune.bindings.conversation.NativeReadState
import app.velune.bindings.conversation.MessageRole
import app.velune.bindings.conversation.RunState
import app.velune.bindings.conversation.TurnOutcome
import kotlinx.coroutines.runBlocking
import app.velune.bindings.application.WorkingDirectoryProject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class SessionBrowserTest {
    private val first = DeviceSummary("first", "Mac", DeviceStatus("在线", Tone.Positive), true)
    private val second = DeviceSummary("second", "PC", DeviceStatus("在线", Tone.Positive), true)
    private val project = "/repo/velune"
    private val projectGroup = ConversationGroupKey.Project(project)


    private fun fact(
        runtime: String,
        id: String,
        runState: RunState = RunState.RUNNING,
        attentionCount: UInt = 0u,
        parent: String? = null,
        stopTarget: String? = null,
        blocksIdleSubmission: Boolean = false,
        running: Boolean = true,
        resumable: Boolean = false,
    ) = ConversationActivityFact(
        contextRuntimeId = runtime, conversationId = id, runState = runState, parentConversationId = parent,
        needsAttention = attentionCount > 0u, attentionCount = attentionCount, nativeOnlyAttentionCount = 0u,
        running = running, ownRunning = running, backgroundRunning = false,
        blocksIdleSubmission = blocksIdleSubmission, stopTarget = stopTarget,
        canStopBackground = false, resumable = resumable,
    )

    @Test
    fun clearingAnEmptySearchScopePreservesTheUsersListLayout() {
        val layout = SessionBrowserPreferences(
            grouping = ConversationBrowserGrouping.PROJECT,
            collapsed = setOf(SessionGroupId("first", projectGroup)), expandedRead = setOf("second"), forkFolded = setOf("fork"),
        )
        val filtered = layout.copy(
            device = "first", agent = DeviceBrowserChoice("first", "codex", "Codex"),
            initiator = ConversationInitiatorFilter.AGENT, project = DeviceBrowserChoice("first", project, "velune"),
        )
        assertFalse(layout.hasFilters)
        assertTrue(filtered.hasFilters)
        assertEquals(layout, filtered.clearFilters())
        assertTrue(layout.selectProject(unspecified = true).hasFilters)
        assertEquals(layout, layout.selectProject(unspecified = true).clearFilters())
    }

    @Test
    fun emptySearchVisualSeparatesProgressFromNoMatches() {
        assertEquals(SessionSearchEmptyVisual.PROGRESS,
            sessionSearchEmptyVisual(sectionsEmpty = true, searching = true, query = "发布", notices = false))
        assertEquals(SessionSearchEmptyVisual.NO_MATCHES,
            sessionSearchEmptyVisual(sectionsEmpty = true, searching = false, query = "没有结果", notices = false))
        assertNull(sessionSearchEmptyVisual(sectionsEmpty = true, searching = true, query = "发布", notices = true))
        assertNull(sessionSearchEmptyVisual(sectionsEmpty = false, searching = true, query = "发布", notices = false))
    }

    @Test
    fun cumulativePageDropsDeletedPinnedConversationWhileKeepingSurvivors() {
        val survivor = listed("surviving", ConversationGroupKey.All)
        val removed = listed("deleted", ConversationGroupKey.Pinned, pinned = true)
        val newRow = listed("next-page", ConversationGroupKey.All)
        val previous = DeviceListing(conversations = listOf(survivor, removed))
        val page = DeviceListing(conversations = listOf(survivor, newRow))

        assertEquals(listOf("surviving", "next-page"),
            page.replacingPage(previous).conversations.map { it.conversation.id })
    }

    @Test
    fun backgroundScanKeepsRowsOnlyForTheSameScopeUntilThereIsADefinitiveAnswer() {
        val all = SessionBrowserPreferences().core(first.peerId)
        val scanning = DeviceListing(loaded = true, browserPreferences = all)
        val page = scanning.copy(
            conversations = listOf(listed("notes", ConversationGroupKey.All)),
            groups = listOf(group(ConversationGroupKey.All, 1, 1)),
        )
        val visible = scanning.refreshingHistory(page)
        assertEquals(page.conversations, visible.conversations)
        assertEquals(page.groups, visible.groups)
        assertTrue(scanning.copy(browserPreferences = all.copy(runtimeId = "other")).refreshingHistory(page).conversations.isEmpty())
        assertTrue(scanning.copy(browserRuntimeIds = listOf("other")).refreshingHistory(page).conversations.isEmpty())
        assertTrue(scanning.replacingPage(visible).conversations.isEmpty())
    }

    @Test
    fun recentDirectoryDoesNotSatisfyAChangedAgentOrAnUnloadedPage() {
        val all = SessionBrowserPreferences().core(first.peerId)
        val cage = all.copy(runtimeId = "cage")
        val directory = DeviceListing(loaded = true, browserPreferences = all)
        assertFalse(directory.hasPageFor(cage))
        val page = directory.copy(browserPreferences = cage)
        assertTrue(page.hasPageFor(cage))
        assertFalse(page.copy(groups = listOf(group(projectGroup, 4, 0))).hasPageFor(cage))
        assertTrue(page.copy(groups = listOf(group(projectGroup, 4, 0, folded = true))).hasPageFor(cage))
        assertFalse(page.copy(directoryDisconnected = true).hasPageFor(cage))
        assertFalse(page.hasPageFor(cage.copy(project = ConversationBrowserProject.Unspecified)))
    }

    @Test
    fun projectSelectionSurvivesReloadAndTheRetiredScopeKeyIsIgnored() {
        val chosen = SessionBrowserPreferences().selectProject(DeviceBrowserChoice(first.peerId, project, "velune"))
        val reloaded = decodeSessionBrowserPreferences(encodeSessionBrowserPreferences(chosen))
        assertEquals(chosen.project, reloaded.project)
        assertEquals(ConversationBrowserProject.Path(project), reloaded.core(first.peerId).project)
        // An old install may still hold the retired "我的项目/全部项目" key; it must not change what is listed.
        val stale = decodeSessionBrowserPreferences(mapOf("showAllProjects" to "true"))
        assertEquals(SessionBrowserPreferences(), stale)
        assertFalse(encodeSessionBrowserPreferences(chosen).containsKey("showAllProjects"))
    }

    @Test
    fun reopeningDraftPreservesLinkedIdentityAcrossRuntimeChanges() {
        val original = ConversationTarget.Existing("local", "logical:same", "旧标题")
        val key = original.keyOn("phone")
        assertEquals(key, original.copy(title = "改名后", listedUnread = true).keyOn("phone"))
        assertFalse(key == original.keyOn("other"))
        assertEquals(key, original.copy(runtimeId = "tail").keyOn("phone"))
        assertFalse(key == original.copy(conversationId = "logical:other").keyOn("phone"))
        assertNull(ConversationTarget.New("local", null).keyOn("phone"))
    }

    @Test
    fun onlyOwnedHistoryFailuresAppearInTheListAndTheRequestedPage() {
        val index = HistoryFailure("a", HistoryReadStage.INDEX, null,
            Failure("版本不兼容", "version", "history_index", null, FailureClass.UNSUPPORTED), null)
        val archive = HistoryFailure("a", HistoryReadStage.ARCHIVE, null,
            Failure("无法读取归档", "archive", "history_archive", null, FailureClass.UNAVAILABLE), null)
        val summary = HistoryFailure("a", HistoryReadStage.SUMMARY, "a:missing",
            Failure("无法读取会话摘要", "summary", "history_summary", null, FailureClass.UNAVAILABLE), null)
        val other = ConversationGroupKey.Project("/other")
        val clean = DeviceListing(historyFailures = listOf(index, archive, summary))
        assertNull(clean.listIssue())
        assertNull(clean.pageIssue(projectGroup))
        val owned = clean.copy(listFailures = listOf(
            ConversationListFailure(null, index),
            ConversationListFailure(projectGroup, summary),
        ))
        assertEquals("无法读取「a」的会话历史", owned.listIssue()?.text)
        assertEquals("a\n版本不兼容", owned.listIssue()?.detail)
        assertEquals("无法读取会话摘要", owned.pageIssue(projectGroup))
        assertNull(owned.pageIssue(other))
        assertNull(clean.replacingPage(owned).pageIssue(projectGroup))
    }

    @Test
    fun emptyExecutionSpaceDoesNotAppearInMyProjectFilters() {
        val enrolled = ConversationProject(
            path = project, primaryFolder = project, nativeRuntimeId = null,
            name = "velune", folders = emptyList(), worktrees = emptyList(), latestActivityUnixMs = null,
        )
        val space = WorkingDirectoryProject("cohub:empty-space", "Empty Space", true, emptyList())
        val directories = mapOf("cohub" to listOf(space))
        val listing = DeviceListing(
            projects = browserProjectNames(listOf(enrolled), emptyList()),
            workingDirectoryProjects = directories,
        )

        val choices = projectFilterChoices(listOf(first to listing), SessionBrowserPreferences())
        assertEquals(listOf(project), choices.map { it.selection.id })
        assertEquals(space, listing.workingDirectoryProjects.getValue("cohub").single())
    }

    @Test
    fun sameNamedProjectsAreScopedByDeviceAndUseCoreFilters() {
        val listings = listOf(first, second).map { device -> device to DeviceListing(projects = mapOf(project to "velune")) }
        val choices = projectFilterChoices(listings, SessionBrowserPreferences())
        assertEquals(listOf("Mac", "PC"), choices.map { it.device })
        val selected = SessionBrowserPreferences().selectProject(choices.last().selection)
        assertFalse(selected.show(first.peerId))
        assertTrue(selected.show(second.peerId))
        assertEquals(ConversationBrowserProject.Path(project), selected.core(second.peerId).project)
        assertEquals(ConversationBrowserProject.Unspecified, selected.selectProject(unspecified = true).core(first.peerId).project)
        assertEquals(ConversationBrowserProject.All, selected.core(second.peerId, archived = true).project)
        assertEquals(ConversationBrowserProject.All, selected.selectDevice(first.peerId).core(first.peerId).project)
    }

    @Test
    fun recognizedWorktreesStayInTheRepositoryGroupAndLabelTheProjectFilter() {
        val qa = "/repo/.worktrees/velune/qa/mobile"
        val dev = "/repo/.worktrees/velune/dev/mobile"
        val anotherFolder = "/repo/docs"
        val metadata = ConversationProject(
            path = project, primaryFolder = project,
            nativeRuntimeId = null, name = "velune", folders = listOf(anotherFolder),
            worktrees = listOf(qa, dev), latestActivityUnixMs = null,
        )
        val rows = listOf("main" to project, "qa" to qa, "dev" to dev, "docs" to anotherFolder).map { (id, cwd) ->
            val row = listed(id, projectGroup)
            row.copy(conversation = row.conversation.copy(cwd = cwd), project = project)
        }
        val listing = DeviceListing(
            conversations = rows, groups = listOf(group(projectGroup, 9, 4)),
            conversationProjects = mapOf(project to metadata),
            projects = mapOf(project to "velune"),
        )
        val section = sessionSections(listOf(first to listing)).single()
        assertEquals("velune", section.title)
        assertEquals(SessionGroupId(first.peerId, projectGroup), section.pages.single().id)
        assertEquals(5L, section.remaining)
        assertEquals(setOf("main", "qa", "dev", "docs"), section.rows.map { it.listed.conversation.id }.toSet())
        val choice = projectFilterChoices(listOf(first to listing), SessionBrowserPreferences()).single()
        assertEquals(project, choice.selection.id)
        assertEquals(mapOf(qa to "qa/mobile", dev to "dev/mobile"), choice.projectLabel?.worktrees)
    }

    @Test
    fun sameNamedRepositoryGroupsAndFiltersExposeTheSameShortestPathQualifier() {
        val ids = listOf("/home/team/one/code/velune", "/home/team/two/code/velune", "/home/solo/velune")
        val groups = ids.map { group(ConversationGroupKey.Project(it), 4, 0).copy(name = "velune") }
        val listings = listOf(first to DeviceListing(groups = groups, projects = ids.associateWith { "velune" }))
        val expected = mapOf(ids[0] to "one/code/velune", ids[1] to "two/code/velune", ids[2] to "solo/velune")
        val sections = sessionSections(listings)
        assertEquals(expected, sections.associate {
            (it.pages.single().id.group as ConversationGroupKey.Project).path to it.projectQualifier
        })
        val choices = projectFilterChoices(listings, SessionBrowserPreferences())
        assertEquals(expected, choices.associate { it.selection.id to it.projectLabel?.qualifier })
        assertEquals(expected, choices.associate { it.selection.id to it.projectLabel?.title })
        val label = checkNotNull(choices.first().projectLabel)
        assertEquals("工作区（${label.pathQualifier}）", label.copy(name = "工作区").title)
        assertEquals("${label.pathQualifier}（Codex）", label.copy(identityQualifier = "Codex").title)
    }

    @Test
    fun agentChoicesIncludeAgentsWithOnlyUnloadedRows() {
        val preferences = SessionBrowserPreferences(project = DeviceBrowserChoice(first.peerId, project, "velune"))
        val listing = DeviceListing(
            conversations = listOf(listed("visible")),
            browserRuntimeIds = listOf("codex", "pi"),
            browserPreferences = preferences.core(first.peerId),
            harnesses = listOf(HarnessLabel("pi", "Pi", "pi", true)),
        )
        val choices = agentFilterChoices(listOf(first to listing), preferences)
        assertEquals(setOf("codex", "pi"), choices.map { it.selection.id }.toSet())
        val selected = preferences.copy(agent = choices.single { it.selection.id == "pi" }.selection)
        assertEquals("pi", selected.core(first.peerId).runtimeId)
        assertFalse(selected.show(second.peerId))
        assertNull(selected.core(first.peerId, archived = true).runtimeId)
    }

    @Test
    fun restoresDeviceScopeSortGroupingAndFoldsBeforeReconnecting() {
        val value = SessionBrowserPreferences(
            device = first.peerId,
            project = DeviceBrowserChoice(first.peerId, project, "velune"),
            agent = DeviceBrowserChoice(first.peerId, "codex", "Codex"),
            grouping = ConversationBrowserGrouping.PROJECT,
            collapsed = setOf(SessionGroupId(first.peerId, projectGroup),
                SessionGroupId(second.peerId, ConversationGroupKey.Project("/a|b"))),
        )
        val settings = encodeSessionBrowserPreferences(value) + ("collapsed" to value.collapsed.mapNotNull(::encodeFold).toSet())
        val restored = decodeSessionBrowserPreferences(settings)
        assertEquals(value, restored)
        assertEquals(value.core(first.peerId), restored.core(first.peerId))
        assertEquals(listOf(projectGroup), restored.core(first.peerId).collapsed)
        assertTrue(restored.core(first.peerId).attentionFirst)
        assertFalse(restored.core(first.peerId, archived = true).attentionFirst)
        assertTrue(restored.core(first.peerId).copy(attentionFirst = false).matches(restored.core(first.peerId)))
    }

    @Test
    fun combinesAttentionAndPinsBeforeFoldedAndUnloadedGroups() {
        val listing = DeviceListing(
            conversations = listOf(listed("waiting", group = attentionGroup), listed("pin", pinned = true, group = ConversationGroupKey.Pinned)),
            groups = listOf(
                group(projectGroup, 7, 0, folded = true),
                group(attentionGroup, 3, 1),
                group(ConversationGroupKey.Pinned, 1, 1),
                group(ConversationGroupKey.Project(null), 2, 0),
            ),
            browserRuntimeIds = listOf("codex"),
        )
        val sections = sessionSections(listOf(first to listing))
        assertEquals(listOf("待处理", "置顶", "velune", "无项目"), sections.map { it.title })
        assertEquals(listOf("waiting"), sections[0].rows.map { it.listed.conversation.id })
        assertEquals(2L, sections[0].remaining)
        assertTrue(sections[2].collapsed)
        assertEquals(7L, sections[2].total)
        assertTrue(sections[2].rows.isEmpty())
        assertEquals(2L, sections.last().remaining)
        assertEquals(SessionGroupId(first.peerId, ConversationGroupKey.Project(null)), sections.last().pages.single().id)
    }

    @Test
    fun initiatorChoiceIsSavedAndToleratesHostsThatDoNotEchoIt() {
        val agents = SessionBrowserPreferences(initiator = ConversationInitiatorFilter.AGENT)
        assertEquals(agents, decodeSessionBrowserPreferences(encodeSessionBrowserPreferences(agents)))
        assertEquals(ConversationInitiatorFilter.HUMAN, decodeSessionBrowserPreferences(emptyMap<String, String>()).initiator)
        assertEquals(ConversationInitiatorFilter.AGENT, agents.core(first.peerId).initiator)
        assertEquals(ConversationInitiatorFilter.ALL, agents.core(first.peerId, archived = true).initiator)
        val requested = SessionBrowserPreferences().core(first.peerId)
        assertTrue(requested.copy(initiator = null, attentionFirst = false).matches(requested))
        assertFalse(requested.copy(initiator = ConversationInitiatorFilter.ALL).matches(requested))
    }

    @Test
    fun localFoldsApplyBeforeTheDeviceAnswers() {
        val other = ConversationGroupKey.Project("/repo/other")
        val delivered = SessionBrowserPreferences(grouping = ConversationBrowserGrouping.PROJECT)
            .toggle(SessionGroupId(first.peerId, other))
        val listing = DeviceListing(
            browserPreferences = delivered.core(first.peerId),
            conversations = listOf(listed("open", group = projectGroup)),
            groups = listOf(group(projectGroup, 1, 1), group(other, 4, 0, folded = true)),
        )
        val requested = delivered.toggle(SessionGroupId(first.peerId, projectGroup)).toggle(SessionGroupId(first.peerId, other))
        val sections = sessionSections(listOf(first to listing), folds = requested::isFolded)
        val (folded, unfolding) = sections.partition { it.pages.single().id.group == projectGroup }.let { it.first.single() to it.second.single() }
        assertTrue(folded.collapsed)
        assertTrue(folded.rows.isEmpty())
        assertFalse(folded.expanding)
        assertFalse(unfolding.collapsed)
        assertTrue(unfolding.expanding)
        assertEquals(4L, unfolding.total)
        assertTrue(listing.browserPreferences!!.matchesIgnoringFolds(requested.core(first.peerId)))
        assertFalse(listing.browserPreferences!!.matches(requested.core(first.peerId)))
        val regrouped = requested.copy(grouping = ConversationBrowserGrouping.RUNTIME).core(first.peerId)
        assertFalse(listing.browserPreferences!!.matchesIgnoringFolds(regrouped))
    }

    @Test
    fun statusGroupingUsesCoreMembershipInFixedOrderWithoutTheAttentionArea() {
        val running = ConversationGroupKey.Status(ConversationStatusGroup.RUNNING)
        val review = ConversationGroupKey.Status(ConversationStatusGroup.REVIEW)
        val idle = ConversationGroupKey.Status(ConversationStatusGroup.IDLE)
        val read = SessionGroupId(first.peerId, idle)
        val status = SessionBrowserPreferences(grouping = ConversationBrowserGrouping.STATUS)
        assertTrue(status.isFolded(read))
        val unfolded = status.toggle(read)
        assertFalse(unfolded.isFolded(read))
        assertEquals(emptyList<ConversationGroupKey>(), unfolded.core(first.peerId).collapsed)
        assertTrue(unfolded.toggle(read).sameExceptFolds(status))
        val saved = encodeSessionBrowserPreferences(unfolded) + ("expandedRead" to unfolded.expandedRead) +
            ("collapsed" to setOf(encodeFold(read)))
        assertEquals(unfolded, decodeSessionBrowserPreferences(saved))
        val restored = decodeSessionBrowserPreferences(encodeSessionBrowserPreferences(status))
        assertEquals(status, restored)
        val requested = restored.core(first.peerId)
        assertFalse(requested.attentionFirst)
        assertEquals(listOf(idle), requested.collapsed)
        val listing = DeviceListing(
            browserPreferences = requested,
            groups = listOf(group(idle, 3, 0, folded = true), group(review, 4, 1), group(running, 1, 1), group(attentionGroup, 1, 1)),
            conversations = listOf(
                listed("running", group = running),
                listed("review", group = review, unread = true),
                listed("approval", group = attentionGroup),
            ),
            active = mapOf("running" to fact("codex", "running", attentionCount = 1u, blocksIdleSubmission = true)),
        )
        val sections = sessionSections(listOf(first to listing))
        assertEquals(listOf("需处理", "进行中", "待验收", "已读"), sections.map { it.title })
        assertEquals(listOf(listOf("approval"), listOf("running"), listOf("review"), emptyList()),
            sections.map { section -> section.rows.map { it.listed.conversation.id } })
        assertTrue(sections.all { it.foldable })
        assertTrue(sections.last().collapsed)
        assertEquals(3L, sections[2].remaining)
        assertEquals(SessionGroupId(first.peerId, review), sections[2].pages.single().id)
    }

    @Test
    fun theCoreStopTargetAloneDecidesWhetherARowCanStop() {
        val item = listed("target")
        val row = row(item.copy(conversation = item.conversation.copy(title = ConversationTitle.Untitled)))
        val activity = fact("codex", "target", stopTarget = "observed:stop:activity:1", blocksIdleSubmission = true)
        assertEquals(activity, row.copy(active = activity).stoppableActivity)
        assertTrue(row.copy(active = activity).target().liveTurnAtSelection)
        listOf(
            activity.copy(runState = RunState.STOPPING),
            activity.copy(runState = RunState.ELSEWHERE),
            activity.copy(blocksIdleSubmission = false),
        ).forEach { fact ->
            assertEquals(fact, row.copy(active = fact).stoppableActivity)
            assertTrue(row.copy(active = fact).target().liveTurnAtSelection)
        }
        listOf(row, row.copy(active = activity.copy(stopTarget = null))).forEach {
            assertNull(it.stoppableActivity)
            assertFalse(it.target().liveTurnAtSelection)
        }
    }

    @Test
    fun unreadSemanticsIdentifyReviewIndependentOfGrouping() {
        val row = row(listed("review", group = projectGroup, unread = true))
        assertEquals("待验收", row.unreadStateDescription)
        assertEquals("未读", row.copy(active = fact("codex", "review", attentionCount = 1u)).unreadStateDescription)
        assertEquals("未读", row.copy(active = fact("codex", "review")).unreadStateDescription)
        assertEquals("未读", row.copy(listed = row.listed.copy(failed = true)).unreadStateDescription)
        assertNull(row.copy(listed = row.listed.copy(unread = false, status = ConversationActivityStatus.READ)).unreadStateDescription)
    }

    @Test
    fun revisitingCannotOfferAnOldStopOrPresentAnUnreadTurnAsAlreadySeen() {
        val selected = ConversationTarget.Existing("codex", "same", "A", selectedStopTarget = "one")
        val cached = ConversationState(stopTarget = "one")
        assertTrue(selected.canReopen(cached))
        assertFalse(selected.copy(selectedStopTarget = "two").canReopen(cached))
        assertFalse(selected.copy(selectedStopTarget = null).canReopen(cached))
        assertFalse(selected.copy(listedUnread = true).canReopen(cached))
        assertFalse(selected.canReopen(ConversationState()))
        val updated = selected.copy(selectedStopTarget = null, listedUpdate = 11L)
        val previous = ConversationState(conversation = listed("same", updated = 10L).conversation)
        assertFalse(updated.canReopen(previous))
        // The same listing can stay one second ahead of an already loaded transcript.
        assertTrue(updated.canReopen(previous, updated))
        assertFalse(updated.canReopen(previous, updated.copy(listedUpdate = 10L)))
        assertFalse(updated.canReopen(previous, updated.copy(conversationId = "other")))
        assertFalse(updated.copy(listedUnread = true).canReopen(previous, updated))
        assertFalse(updated.copy(awaitingResponse = true).canReopen(previous, updated))
        assertFalse(updated.copy(selectedStopTarget = "new").canReopen(previous, updated))
        val upToDate = previous.copy(conversation = listed("same", updated = 11L).conversation)
        assertTrue(updated.canReopen(upToDate))
        assertFalse(updated.copy(awaitingResponse = true).canReopen(upToDate))
    }

    @Test
    fun activeRowStaysInPlaceWhenTheFullListResolvesAnUpdateTie() {
        val recent = ConversationGroupKey.All
        fun entry(id: String, updated: Long, created: Long = 2L) = listed(id, group = recent, created = created, updated = updated).let {
            it.copy(conversation = it.conversation.copy(title = ConversationTitle.Untitled))
        }
        fun ids(updated: Long): List<String> {
            val listing = DeviceListing(
                conversations = listOf(entry("background", 1000L, created = 1L), entry("target", updated, created = 2L)),
                groups = listOf(group(recent, 2, 2)),
                active = mapOf("target" to fact("codex", "target", blocksIdleSubmission = true)),
            )
            return sessionSections(listOf(first to listing)).single().rows.map { it.listed.conversation.id }
        }
        val targetFirst = listOf("target", "background")
        assertEquals(targetFirst, ids(1000L))
        assertEquals(targetFirst, ids(2000L))
        assertEquals(targetFirst, ids(500L))
    }

    @Test
    fun finishedResultsAndUnreadStateDoNotReorderRows() {
        fun directory(updated: Long) = DeviceListing(
            conversations = listOf(
                listed("Check notes", ConversationGroupKey.All, updated = 1000L),
                listed("Review build", ConversationGroupKey.All, unread = true, updated = updated),
            ).map { it.copy(conversation = it.conversation.copy(title = ConversationTitle.Untitled)) },
            groups = listOf(group(ConversationGroupKey.All, 2, 2)),
        )
        fun completed(id: String, sequence: ULong) = FinishedTurn(
            silent = false, sequence = sequence, contextRuntimeId = "codex",
            conversationId = id, outcome = TurnOutcome.COMPLETED,
        )
        val activity = ConversationActivity(
            sessions = emptyList(), finished = listOf(completed("Check notes", 1uL), completed("Review build", 2uL)),
            cursor = 2uL,
        )
        fun rows(listing: DeviceListing) =
            sessionSections(listOf(first to listing)).single().rows
        fun firstId(listing: DeviceListing) =
            rows(listing).first().listed.conversation.id
        assertEquals("Check notes", firstId(directory(1000L)))
        val beforeList = DeviceListing().withActivity(activity)
            .withActivity(activity.copy(finished = emptyList()))
        val preview = directory(1000L).replacingPage(beforeList, fromIndex = true)
        val full = directory(2000L).replacingPage(preview)
        for (page in listOf(preview, full)) {
            val row = rows(page).first()
            assertEquals("Check notes", row.listed.conversation.id)
            assertEquals("Review build", rows(page)[1].listed.conversation.id)
            assertTrue(rows(page)[1].listed.unread)
            assertTrue(!row.running && row.stoppableActivity == null)
        }
        assertEquals(1000L, rows(preview).first().listed.conversation.updatedAtUnixMs)
        assertEquals("Check notes", firstId(directory(500L).replacingPage(full)))
        val reset = preview.withActivity(activity.copy(finished = emptyList(), cursor = 0uL))
        assertEquals("Check notes", firstId(reset))
        val active = fact("codex", "Check notes", blocksIdleSubmission = true)
        assertEquals("Check notes", firstId(preview.copy(active = mapOf("Check notes" to active))))
    }

    @Test
    fun resumingListWaitsForRunningOrderEvenIfDirectoryWinsTheRace() {
        val cached = DeviceListing(
            conversations = listOf(listed("Notes", ConversationGroupKey.All), listed("Build", ConversationGroupKey.All)),
            groups = listOf(group(ConversationGroupKey.All, 2, 2)),
        )
        // 详情往返保留首屏。只有前台端点失效或更换后，才短暂等待活动排序。
        assertFalse(cached.needsOrderCheck(4L, 4L))
        assertTrue(cached.needsOrderCheck(4L, null))
        assertTrue(cached.needsOrderCheck(4L, 5L))
        assertFalse(DeviceListing().needsOrderCheck(null, 5L))
        val checking = cached.copy(checkingOrder = true)
        val active = fact("codex", "Build", blocksIdleSubmission = true)
        val update = ConversationActivity(sessions = listOf(active), finished = emptyList(), cursor = 1uL)
        for (page in listOf(checking, cached.replacingPage(checking, fromIndex = true), cached.replacingPage(checking))) {
            assertFalse(page.canShowRows(""))
            assertTrue(page.canShowRows("Notes"))
            val fresh = page.withActivity(update)
            assertTrue(fresh.canShowRows(""))
            assertEquals("Build", sessionSections(listOf(first to fresh)).single().rows.first().listed.conversation.id)
        }
        assertTrue(cached.replacingPage(checking.withActivity(update)).canShowRows(""))
    }

    @Test
    fun sortsMergedProjectedRowsByCreation() {
        val recent = ConversationGroupKey.All
        val newest = listed("newest", group = recent, created = 9L, updated = 1L)
        val older = listed("older", group = recent, created = 2L, updated = 11L)
        val listings = listOf(first to older, second to newest).map { (device, row) ->
            device to DeviceListing(conversations = listOf(row), groups = listOf(group(recent, 1, 1)))
        }
        val section = sessionSections(listings).single()
        assertEquals(listOf("newest", "older"), section.rows.map { it.listed.conversation.id })
    }

    @Test
    fun aCoreViewWithNoMatchesDoesNotShowAnOpenRowOutsideItsScope() {
        val listing = DeviceListing(
            conversations = listOf(listed("open-outside-filter")),
            browserPreferences = SessionBrowserPreferences().core(first.peerId),
        )
        assertTrue(sessionSections(listOf(first to listing)).isEmpty())
    }

    @Test
    fun rowSuppliesNativeCapabilitiesAndReadStateToTheMenuResolver() {
        val active = row(listed("pin", pinned = true, unread = true))
        val listed = active.listed.copy(conversation = active.listed.conversation.copy(canDelete = true))
        val removable = active.copy(listed = listed)
        val target = removable.menuTarget()
        assertTrue(target.canRename && target.activity == null && target.deletable && target.pinned && target.status == ConversationActivityStatus.UNREAD)
        assertTrue(removable.copy(listed = listed.copy(archived = true)).menuTarget().archived)
        assertFalse(removable.copy(manageable = false).menuTarget().manageable)
        assertNull(removable.copy(manageable = false, active = fact("codex", "pin")).menuTarget().activity)
        assertEquals("pin", removable.copyValue(SessionManagementAction.CopyId))
        assertNull(removable.copy(listed = listed.copy(nativeId = "")).copyValue(SessionManagementAction.CopyId))
        val child = active.listed.copy(conversation = active.listed.conversation.copy(parentConversationId = "parent"))
        assertTrue(row(child).menuTarget().nested)
        val running = fact("codex", "pin", blocksIdleSubmission = true)
        val runningRow = active.copy(active = running)
        assertEquals(running, runningRow.menuTarget().activity)
        assertFalse(runningRow.menuTarget().cohub)
        val cloud = runningRow.copy(runtime = HarnessLabel("cloud", "Cohub", "cohub", enabled = true))
        assertEquals(running, cloud.menuTarget().activity)
        assertTrue(cloud.menuTarget().cohub)
        assertEquals(ConversationOrganizationChange.Unarchive, SessionManagementAction.Archive.undo?.change)
    }

    @Test
    fun aResumableIdleRowSuppliesResumeAndARunningRowSuppliesStopToTheSharedMenuResolver() {
        val idleFact = fact("codex", "continue", runState = RunState.IDLE, running = false, resumable = true)
        val idle = row(listed("continue")).copy(active = idleFact)
        assertEquals(idleFact, idle.menuTarget().activity)
        assertEquals(ConversationMenuAction.RESUME, SessionManagementAction.Resume.command)
        val listedRow = DeviceListing(active = mapOf("continue" to idleFact)).sessionRow(first.peerId, first.name, listed("continue"))
        assertEquals(idleFact, listedRow.active)

        val running = fact("codex", "continue", stopTarget = "turn", blocksIdleSubmission = true)
        val runningRow = idle.copy(active = running)
        assertEquals("turn", runningRow.menuTarget().activity?.stopTarget)
        assertEquals(ConversationMenuAction.STOP, SessionManagementAction.Stop.command)
    }

    @Test
    fun marksOnlyAVisibleReceiptAndRetriesFailuresOnTheNextObservation() = runBlocking {
        val receipt = NativeReadState("read", "observed-version", true)
        val summary = listed("read").conversation.copy(nativeReadState = receipt)
        val reference = checkNotNull(displayedReadReference(summary, browsingHistory = true, listedUnread = false))
        assertEquals(receipt, reference.nativeReadState)
        assertNull(displayedReadReference(summary.copy(parentConversationId = "parent"), false, true))
        assertNull(displayedReadReference(summary.copy(nativeReadState = null), true, true))
        assertEquals(10L, displayedReadReference(summary.copy(nativeReadState = null), false, true)?.displayedActivityUnixMs)
        val read = DisplayedConversationRead()
        val attempts = mutableListOf<ConversationReference>()
        val writer: suspend (ConversationReference) -> Failure? = {
            attempts += it
            if (attempts.size == 1) error("lost connection")
            null
        }
        read.acknowledge(reference, visible = false, writer)
        assertTrue(attempts.isEmpty())
        read.acknowledge(reference, visible = true, writer)
        read.acknowledge(reference, visible = true, writer)
        read.acknowledge(reference, visible = true, writer)
        assertEquals(listOf(reference, reference), attempts)
    }

    @Test
    fun localReadRequiresTheResultEndInsideTheViewport() {
        val keys = setOf("latest")
        fun visible(offset: Int, size: Int, start: Int = 0, end: Int = 100, reverse: Boolean = false) = displayedEndVisible(
            listOf(DisplayedRowFrame("latest", offset, size)), keys, start, end, reverse,
        )
        assertTrue("a result ending exactly at the viewport bottom has been displayed", visible(0, 100))
        assertTrue("a long result counts once its end enters the viewport", visible(-40, 50))
        assertFalse("a partially displayed long result is not read yet", visible(0, 101))
        assertFalse("a result whose end is below the viewport is not read yet", visible(90, 30))
        assertFalse(
            "another row at the same position does not settle the latest result",
            displayedEndVisible(listOf(DisplayedRowFrame("other", 0, 100)), keys, 0, 100, reverseLayout = false),
        )
        assertFalse("an empty row cannot settle the latest result", visible(0, 0))
        assertTrue("content padding shifts the viewport origin without hiding visible rows", visible(0, 80, start = -10, end = 90))

        fun reverseVisible(offset: Int, size: Int, start: Int = 0, end: Int = 1000) =
            visible(offset, size, start, end, reverse = true)
        assertTrue("reverse layout counts a result ending exactly at the viewport bottom", reverseVisible(0, 500))
        assertTrue("reverse layout counts once the result end enters the viewport", reverseVisible(50, 500))
        assertFalse("reverse layout does not count a long result showing only its top", reverseVisible(-450, 500))
        assertFalse("reverse layout does not count a result end above the viewport", reverseVisible(1100, 500))
        assertTrue("reverse content padding keeps the resting end inside the viewport", reverseVisible(0, 500, start = -20, end = 980))
    }

    @Test
    fun localReadWaitsForLatestRowAndDoesNotRetryAConflictedVersion() = runBlocking {
        fun row(id: String) = TranscriptRow.Message(TranscriptEntry.Message(
            "row-$id", DeliveredMessage(1uL, true, id, MessageRole.USER, 10L, emptyList()),
        ))
        val older = row("older")
        val latest = row("latest")
        assertEquals(setOf(latest.key), displayedReadRows(listOf(older, latest), "latest", native = false))
        assertTrue(displayedReadRows(listOf(older), "latest", native = false).isEmpty())
        assertEquals(setOf(latest.key), displayedReadRows(listOf(older, latest), "latest", native = true))
        val work = TranscriptEntry.Work("work", listOf(latest.value.message), null, false, null)
        val folded = TranscriptRow.WorkHeader(work, open = false)
        val expanded = folded.copy(open = true)
        val step = TranscriptRow.WorkStep(work.key, latest.value.message, first = true)
        assertEquals(setOf(folded.key), displayedReadRows(listOf(older, folded), "latest", native = false))
        assertEquals(setOf(step.key), displayedReadRows(listOf(older, expanded, step), "latest", native = false))
        assertTrue(displayedReadRows(listOf(older, expanded), "latest", native = false).isEmpty())

        val reference = checkNotNull(displayedReadReference(listed("read").conversation, false, true))
        val next = reference.copy(displayedActivityUnixMs = 20L)
        val read = DisplayedConversationRead()
        val attempts = mutableListOf<ConversationReference>()
        val writer: suspend (ConversationReference) -> Failure? = {
            attempts += it
            if (it == reference) {
                Failure("outdated", "displayed_activity_conflict", "application", null, FailureClass.STALE)
            } else null
        }
        read.acknowledge(reference, visible = false, writer)
        read.acknowledge(reference, visible = true, writer)
        read.acknowledge(reference, visible = true, writer)
        read.acknowledge(next, visible = true, writer)
        assertEquals(listOf(reference, next), attempts)
    }

    @Test
    fun foldedGroupSignalsComeFromTheCoreCountsAcrossDevices() {
        val key = ConversationGroupKey.Project("/synthetic/project")
        val signals = { waiting: Int, running: Int, failed: Int, unread: Int ->
            ConversationGroupSignals(waiting.toUInt(), running.toUInt(), failed.toUInt(), unread.toUInt())
        }
        val section = SessionSection(
            "project", "project", rows = emptyList(),
            pages = listOf(
                SessionGroupPage(SessionGroupId("a", key), group(key, 3, 0, folded = true).copy(signals = signals(1, 0, 1, 0))),
                SessionGroupPage(SessionGroupId("b", key), group(key, 4, 0, folded = true).copy(signals = signals(0, 2, 0, 1))),
            ),
            collapsed = true,
        )
        assertEquals(signals(1, 2, 1, 1), section.signals)
        assertEquals("1 个会话等待你处理，2 个正在运行，1 个未读的失败会话，1 个未读", foldedGroupSignalLabel(section.signals!!))
        val background = signals(0, 0, 0, 1).copy(backgroundRunning = 2u)
        assertEquals("2 个会话后台仍在运行，1 个未读", foldedGroupSignalLabel(background))
        assertNull(foldedGroupSignalLabel(signals(0, 0, 0, 0)))
        assertNull(section.copy(pages = listOf(SessionGroupPage(SessionGroupId("a", key), group(key, 3, 0, folded = true)))).signals)
    }

    @Test fun backgroundAndWaitingUseUnreadBadgesWithoutSpinning() {
        val background = ConversationListIndicator(ConversationRunIndicator.BACKGROUND_TASKS, true).rowMarks()
        assertTrue("background and unread must share one slot as icon and badge", background.unreadBadge)
        assertFalse(background.spinning)
        assertFalse(background.waiting)
        assertEquals("后台任务正在运行", background.backgroundLabel)
        assertEquals("子代理正在运行", ConversationListIndicator(ConversationRunIndicator.SUBAGENTS, false).rowMarks().backgroundLabel)
        assertEquals("后台仍在运行", ConversationListIndicator(ConversationRunIndicator.BACKGROUND, false).rowMarks().backgroundLabel)
        assertEquals(SessionRowMarks(false, false, true, null),
            ConversationListIndicator(ConversationRunIndicator.RUNNING, false).rowMarks())
        assertEquals(SessionRowMarks(false, true, false, null),
            ConversationListIndicator(ConversationRunIndicator.WAITING, false).rowMarks())
        val waiting = ConversationListIndicator(ConversationRunIndicator.WAITING, true).rowMarks()
        assertTrue(waiting.waiting && waiting.unreadBadge)
        assertFalse(waiting.spinning)
        val unreadOnly = ConversationListIndicator(ConversationRunIndicator.NONE, true).rowMarks()
        assertTrue(unreadOnly.unread)
        assertFalse(unreadOnly.unreadBadge)
        val manageable = row(listed("a", unread = true)).copy(active = fact("codex", "a").copy(
            ownRunning = false, backgroundRunning = true, canStopBackground = true,
        ))
        assertEquals(ConversationActivityStatus.UNREAD, manageable.menuTarget().status)
        assertTrue(manageable.menuTarget().activity?.canStopBackground == true)
        assertNull(manageable.menuTarget().activity?.stopTarget)
        assertEquals(ConversationMenuAction.STOP_BACKGROUND, SessionManagementAction.StopBackground.command)
    }

    @Test
    fun theSameConversationInTwoGroupsHasDistinctRowKeys() {
        val attention = listed("shared", group = ConversationGroupKey.Status(ConversationStatusGroup.ATTENTION))
        val running = listed("shared", group = ConversationGroupKey.Status(ConversationStatusGroup.RUNNING))
        val first = row(attention)
        val second = row(running)
        assertEquals(first.listed.conversation.id, second.listed.conversation.id)
        assertNotEquals(first.key, second.key)
    }

    private fun row(listed: ListedConversation) = SessionRow(first.peerId, first.name, listed, null, null, "velune")

    private fun group(key: ConversationGroupKey, total: Int, loaded: Int, folded: Boolean = false) =
        ConversationGroup(key, null, total.toUInt(), loaded.toUInt(), 5L, folded)

    private fun listed(
        id: String,
        group: ConversationGroupKey? = null,
        pinned: Boolean = false,
        unread: Boolean = false,
        created: Long = 2L,
        updated: Long = 10L,
    ): ListedConversation = ListedConversation(
        conversation = ConversationSummary(id = id, title = ConversationTitle.Native(id), updatedAtUnixMs = updated,
            createdAtUnixMs = created, runtimeId = "codex", cwd = project, canRename = true, canDelete = false,
            parentConversationId = null, nativeReadState = null),
        nativeId = id,
        agentsUri = null,
        pinned = pinned,
        unread = unread,
        archived = false,
        status = if (unread) ConversationActivityStatus.UNREAD else ConversationActivityStatus.READ,
        project = project,
        moved = false,
        failed = false,
        group = group,
    )
}
