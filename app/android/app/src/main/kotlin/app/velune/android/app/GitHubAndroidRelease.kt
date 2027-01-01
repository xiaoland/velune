package app.velune.android

import org.json.JSONArray
import org.json.JSONObject
import java.net.URL
import java.time.Instant
import javax.net.ssl.HttpsURLConnection

internal const val VELUNE_RELEASES = "https://github.com/xiaoland/velune/releases"
private const val RELEASE_FEED = "https://api.github.com/repos/xiaoland/velune/releases?per_page=30"

internal data class AndroidRelease(
    val version: String,
    val build: Long,
    val url: String,
    val bytes: Long,
    val sha256: String,
)

internal class GitHubAndroidReleases(
    private val read: (String) -> String = ::readReleaseJson,
) {
    fun find(installedBuild: Long, certificate: String): AndroidRelease? {
        val releases = JSONArray(read(RELEASE_FEED))
        val candidate = (0 until releases.length())
            .mapNotNull { index -> candidate(releases.getJSONObject(index)) }
            .maxByOrNull { it.published } ?: return null
        val info = JSONObject(read(candidate.url + ".build.json"))
        val version = candidate.tag.removePrefix("v")
        check(info.getString("tag") == candidate.tag && info.getString("version") == version &&
            info.getString("binary_version") == version &&
            info.getString("platform") == "android" && info.getString("architecture") == "arm64" &&
            info.getString("artifact") == candidate.name && info.getString("sha256") == candidate.sha256 &&
            info.getString("certificate_sha256") == certificate)
        val build = info.getLong("build_number")
        check(build in 1..Int.MAX_VALUE.toLong())
        if (build <= installedBuild) return null
        return AndroidRelease(version, build, candidate.url, candidate.bytes, candidate.sha256)
    }

    private fun candidate(release: JSONObject): Candidate? {
        if (release.getBoolean("draft") || release.isNull("published_at")) return null
        val tag = release.getString("tag_name")
        if (!tag.matches(Regex("""v\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?(?:\+[0-9A-Za-z.-]+)?"""))) return null
        val name = "Velune-$tag-android-arm64.apk"
        val assets = release.getJSONArray("assets")
        val uploaded = (0 until assets.length()).map { assets.getJSONObject(it) }
            .filter { it.getString("state") == "uploaded" }
            .associateBy { it.getString("name") }
        val apk = uploaded[name] ?: return null
        if (!uploaded.containsKey("$name.build.json")) return null
        val digest = apk.getString("digest")
        check(digest.matches(Regex("sha256:[0-9a-f]{64}")))
        val size = apk.getLong("size")
        check(size > 0)
        return Candidate(tag, Instant.parse(release.getString("published_at")), name, size, digest.removePrefix("sha256:"))
    }

    private data class Candidate(val tag: String, val published: Instant, val name: String, val bytes: Long, val sha256: String) {
        val url get() = "$VELUNE_RELEASES/download/$tag/$name"
    }
}

private fun readReleaseJson(address: String): String {
    val connection = URL(address).openConnection() as HttpsURLConnection
    try {
        connection.connectTimeout = 10_000
        connection.readTimeout = 15_000
        connection.setRequestProperty("User-Agent", "Velune-Android")
        connection.setRequestProperty("Accept", "application/json")
        check(connection.responseCode == HttpsURLConnection.HTTP_OK)
        return connection.inputStream.bufferedReader().use { reader ->
            val result = StringBuilder()
            val buffer = CharArray(8192)
            while (true) {
                val count = reader.read(buffer)
                if (count < 0) break
                check(result.length + count <= 2 * 1024 * 1024)
                result.append(buffer, 0, count)
            }
            result.toString()
        }
    } finally {
        connection.disconnect()
    }
}
