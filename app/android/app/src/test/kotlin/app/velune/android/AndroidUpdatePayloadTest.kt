package app.velune.android

import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertThrows
import org.junit.Test
import java.io.ByteArrayOutputStream

class AndroidUpdatePayloadTest {
    private val release = AndroidRelease(
        version = "0.1.0-beta.1",
        build = 15,
        url = "https://example.invalid/velune.apk",
        bytes = 3,
        sha256 = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
    )

    @Test
    fun copiesBytesMatchingThePublishedDigest() {
        val expected = "abc".encodeToByteArray()
        val output = ByteArrayOutputStream()
        copyVerifiedUpdate(expected.inputStream(), output, release)
        assertArrayEquals(expected, output.toByteArray())
    }

    @Test
    fun rejectsCorruptPayloadEvenWhenTheSizeMatches() {
        assertThrows(IllegalStateException::class.java) {
            copyVerifiedUpdate("abd".byteInputStream(), ByteArrayOutputStream(), release)
        }
    }
}
