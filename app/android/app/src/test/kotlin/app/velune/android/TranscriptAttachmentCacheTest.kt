package app.velune.android

import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder

class TranscriptAttachmentCacheTest {
    @get:Rule val directory = TemporaryFolder()

    @Test fun evictsLeastRecentlyUsedAcrossCacheInstances() {
        val root = directory.newFolder("cache")
        val initial = TranscriptAttachmentCache(root, limit = 9)
        val first = initial.store("first", "preview.png", byteArrayOf(1, 2, 3, 4))
        val second = initial.store("second", "document.pdf", byteArrayOf(5, 6, 7, 8))
        val restarted = TranscriptAttachmentCache(root, limit = 9)
        assertNotNull(restarted.get("first", "preview.png"))
        val third = restarted.store("third", "export.txt", byteArrayOf(9, 10, 11, 12))
        assertTrue(first.isFile)
        assertFalse(second.exists())
        assertArrayEquals(byteArrayOf(9, 10, 11, 12), third.readBytes())
        assertNull(restarted.get("second", "document.pdf"))
        assertTrue(root.walkTopDown().filter { it.isFile }.sumOf { it.length() } <= 9)
    }

    @Test fun oversizedWriteKeepsExistingFile() {
        val root = directory.newFolder("cache")
        val cache = TranscriptAttachmentCache(root, limit = 4)
        val retained = cache.store("current", "../preview.png", byteArrayOf(1, 2, 3, 4))
        val rejected = runCatching { cache.store("new", "export.pdf", ByteArray(5)) }
        assertTrue(rejected.isFailure)
        assertTrue(retained.canonicalFile.toPath().startsWith(root.canonicalFile.toPath()))
        assertArrayEquals(byteArrayOf(1, 2, 3, 4), retained.readBytes())
    }
}
