package app.velune.android

import java.io.File
import java.security.MessageDigest

internal class TranscriptAttachmentCache(
    private val root: File,
    private val limit: Long = 200L * 1024 * 1024,
) {
    @Synchronized
    fun get(key: String, name: String): File? {
        val file = entry(key, name)
        return file.takeIf(File::isFile)?.also(::touch)
    }

    @Synchronized
    fun store(key: String, name: String, bytes: ByteArray): File {
        require(bytes.size.toLong() <= limit) { L10n.text("附件超过缓存容量") }
        val file = entry(key, name)
        if (file.isFile) return file.also(::touch)
        val items = files()
        var available = limit - items.sumOf(File::length)
        for (old in items.sortedBy(File::lastModified)) {
            if (available >= bytes.size) break
            val size = old.length()
            if (old.delete()) {
                available += size
                old.parentFile?.delete()
            }
        }
        check(available >= bytes.size) { L10n.text("附件缓存空间不足") }
        val directory = checkNotNull(file.parentFile)
        directory.mkdirs()
        val partial = File.createTempFile("part-", ".tmp", directory)
        try {
            partial.writeBytes(bytes)
            check(partial.renameTo(file)) { L10n.text("无法写入附件缓存") }
            touch(file)
            return file
        } finally {
            partial.delete()
        }
    }

    private fun entry(key: String, name: String): File {
        val digest = MessageDigest.getInstance("SHA-256").digest(key.toByteArray()).joinToString("") { "%02x".format(it) }
        val safeName = name.replace(Regex("""[\\/\p{Cc}]"""), "_").takeLast(100).takeUnless { it in setOf("", ".", "..") } ?: "attachment"
        return File(File(root, digest), safeName)
    }

    private fun touch(file: File) {
        file.setLastModified(maxOf(System.currentTimeMillis(), lastAccess + 1).also { lastAccess = it })
    }

    private fun files() = root.listFiles().orEmpty().flatMap { directory ->
        directory.listFiles().orEmpty().toList()
    }.filter(File::isFile)

    private var lastAccess = files().maxOfOrNull(File::lastModified) ?: 0L
}
