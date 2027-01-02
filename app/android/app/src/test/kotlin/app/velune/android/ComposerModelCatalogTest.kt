package app.velune.android

import app.velune.bindings.application.RuntimeModel
import app.velune.bindings.application.RuntimeModelCatalog
import app.velune.bindings.application.RuntimeModelKnown
import app.velune.bindings.application.RuntimeModelReadFailure
import app.velune.bindings.application.RuntimeModelReadMode
import app.velune.bindings.application.Failure
import app.velune.bindings.application.FailureClass
import app.velune.bindings.application.TurnChoice
import app.velune.bindings.conversation.ModelSelection
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.yield
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

private fun observed(models: List<RuntimeModel>, refreshing: Boolean = false) =
    RuntimeModelCatalog(attempt = if (refreshing) 1UL else null, lastGood = RuntimeModelKnown(models, 1700000000000L, !refreshing))

private fun failedRefresh(models: List<RuntimeModel>?) =
    RuntimeModelCatalog(lastGood = models?.let { RuntimeModelKnown(it, 1700000000000L, false) },
        failure = RuntimeModelReadFailure(Failure("没有访问权限", "unavailable", "application", null, FailureClass.UNAVAILABLE), 1700000100000L))

class ComposerModelCatalogTest {
    private val native = RuntimeModel(ModelSelection.Native("test-provider", "fast-v2"), "Quick", emptyList())
    private val managed = RuntimeModel(ModelSelection.Managed("route-key"), "Research", emptyList(), "deep-v3")
    private val first = ComposerCatalogTarget("agent", null, "slow-project")
    private val second = first.copy(projectId = "current-project")

    @Test
    fun returningToDefaultCannotSendThePreviousModelsUnsupportedEffort() {
        val picked = TurnChoice(model = managed.selection, effort = "high", permissionMode = "read_only")
        for (target in listOf(null, native.selection)) {
            val request = composeTurnRequest("draft", emptyList(), picked.selectingModel(target))
            assertNull(request.effort)
            assertEquals("read_only", request.permissionMode)
        }
        assertEquals("high", picked.selectingModel(managed.selection).effort)
    }

    @Test
    fun searchFindsTheProviderModelOrRecordEvenWhenOnlyAnAliasIsDisplayed() {
        val options = modelOptions(listOf(native, managed), emptyList())
        assertEquals(native.selection, options.single { it.matches("QUICK provider") }.selection)
        assertEquals(native.selection, options.single { it.matches("fast-v2") }.selection)
        assertEquals(managed.selection, options.single { it.matches("deep") }.selection)
        assertEquals(managed.selection, options.single { it.matches("ROUTE-key") }.selection)
        assertTrue(options.none { it.matches("Quick Research") })
    }

    @Test
    fun aStalledPreviousProjectDoesNotDelayOrOverwriteTheNewCatalog() = runBlocking {
        val slow = CompletableDeferred<List<RuntimeModel>>()
        val catalog = ComposerModelCatalog(this) { target, _ -> observed(if (target == first) slow.await() else listOf(managed)) }
        var current = first
        var visible: List<RuntimeModel>? = null
        fun load() = catalog.load(current, { current }) { visible = catalog.models(current) }
        load()
        yield()
        current = second
        load()
        yield()
        try {
            assertEquals(listOf(managed), visible)
            assertFalse(catalog.loading(current))
        } finally {
            slow.complete(listOf(native))
        }
        yield()
        assertEquals(listOf(managed), catalog.models(current))
        assertEquals(listOf(managed), visible)
    }

    @Test
    fun aListThatIsStillBeingRefreshedIsReplacedInPlaceWithoutLoadingAgain() = runBlocking {
        var reads = 0
        val catalog = ComposerModelCatalog(this) { _, _ ->
            if (++reads == 1) observed(listOf(native), refreshing = true) else observed(listOf(native, managed))
        }
        var shown = 0
        catalog.load(first, { first }) { shown++ }
        yield()
        assertEquals(listOf(native), catalog.models(first))
        assertTrue(catalog.loading(first))
        catalog.refresh({ first }) { shown++ }
        yield()
        assertEquals(listOf(native, managed), catalog.models(first))
        assertFalse(catalog.loading(first))
        assertEquals(2, reads)
    }

    /** Fails when one failed refresh replaces a usable list with an error, or hides that the list may be old. */
    @Test
    fun aFailedRefreshKeepsTheLastListAndSaysItIsOld() = runBlocking {
        var reads = 0
        val catalog = ComposerModelCatalog(this) { _, _ ->
            if (++reads == 1) observed(listOf(native), refreshing = true) else failedRefresh(listOf(native))
        }
        catalog.load(first, { first }) {}
        yield()
        assertTrue(catalog.staleNote(first)!!.contains("读取"))
        catalog.refresh({ first }) {}
        yield()
        assertEquals(listOf(native), catalog.models(first))
        assertEquals("没有访问权限", catalog.failure(first))
        assertFalse(catalog.loading(first))
        assertTrue(catalog.staleNote(first)!!.contains("刷新失败"))
    }

    @Test
    fun aFailedCatalogCanBeRetriedWithoutReopeningTheComposer() = runBlocking {
        var attempts = 0
        val catalog = ComposerModelCatalog(this) { _, _ ->
            if (++attempts == 1) error("offline")
            observed(listOf(native))
        }
        fun load() = catalog.load(first, { first }) {}
        load()
        load()
        yield()
        assertEquals(1, attempts)
        assertEquals("offline", catalog.failure(first))
        catalog.load(first, { first }, RuntimeModelReadMode.REFRESH) {}
        yield()
        assertEquals(listOf(native), catalog.models(first))
    }

    @Test
    fun emptyAndFailedWithoutHistoryAreDifferent() {
        assertEquals("代理未提供可选模型。", observed(emptyList()).catalogCaption())
        assertEquals("没有访问权限", failedRefresh(null).catalogCaption())
        assertEquals("尚未读取模型目录", (null as RuntimeModelCatalog?).catalogCaption())
    }
}
