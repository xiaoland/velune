package app.velune.android

import app.velune.bindings.application.AttachmentContent
import app.velune.bindings.application.AttachmentRange
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Job
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withContext
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Test

class AttachmentPartsTest {
    private val whole = ByteArray(2_500_000) { (it % 251).toByte() }

    private fun ranged(total: Int = whole.size, requests: MutableList<AttachmentRange> = mutableListOf()) =
        { range: AttachmentRange ->
            requests += range
            val start = range.offset.toInt()
            val end = minOf(whole.size, start + range.length.toInt())
            AttachmentContent(null, whole.copyOfRange(start, end), total.toULong())
        }

    @Test
    fun aRangedHostIsReadPartByPartWithProgress() = runBlocking {
        val requests = mutableListOf<AttachmentRange>()
        val progress = mutableListOf<Float>()
        val read = ranged(requests = requests)
        val bytes = readAttachmentParts({ read(it) }) { progress += it }
        assertArrayEquals(whole, bytes)
        assertEquals(listOf(0uL, 1_048_576uL, 2_097_152uL), requests.map { it.offset })
        assertEquals(1f, progress.last())
        assertTrue(progress.zipWithNext().all { (a, b) -> a < b })
    }

    @Test
    fun aHostBeforeWire19ReturnsTheWholeAttachmentAtOnce() = runBlocking {
        var calls = 0
        val bytes = readAttachmentParts({ calls++; AttachmentContent("image/png", whole, null) }) {}
        assertArrayEquals(whole, bytes)
        assertEquals(1, calls)
    }

    @Test
    fun aChangedTotalStopsTheRead() = runBlocking {
        val first = ranged()
        val later = ranged(total = whole.size + 1)
        try {
            readAttachmentParts({ if (it.offset == 0uL) first(it) else later(it) }) {}
            fail("a changed attachment must not be assembled")
        } catch (error: IllegalStateException) {
            assertEquals("附件在读取期间发生变化", error.message)
        }
    }

    @Test
    fun stoppingTakesEffectBetweenParts() = runBlocking {
        val job = Job()
        val requests = mutableListOf<AttachmentRange>()
        val read = ranged(requests = requests)
        try {
            withContext(job) {
                readAttachmentParts({ read(it).also { job.cancel() } }) {}
            }
            fail("a stopped read must not complete")
        } catch (_: CancellationException) {
        }
        assertEquals(1, requests.size)
    }
}
