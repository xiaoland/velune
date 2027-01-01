package app.velune.android

import app.velune.bindings.TranscriptMarkdownPreparation
import java.io.File
import org.commonmark.ext.gfm.strikethrough.Strikethrough
import org.commonmark.node.Code
import org.commonmark.node.Emphasis
import org.commonmark.node.Link
import org.commonmark.node.Node
import org.commonmark.node.StrongEmphasis
import org.commonmark.node.Text
import org.json.JSONArray
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Test

class TranscriptMarkdownTest {
    @Test fun sharedTranscriptFixtures() {
        val fixturePath = "packages/test-support/fixtures/transcript-markdown.json"
        val workingDirectory = File(requireNotNull(System.getProperty("user.dir")))
        val root = generateSequence(workingDirectory) { it.parentFile }
            .first { it.resolve(fixturePath).isFile }
        val fixture = root.resolve(fixturePath)
        val samples = JSONArray(fixture.readText())
        // Host JVM tests cannot load the Android NDK library. Exercise the same
        // core function in one host process, then feed its results to the app parser.
        val process = ProcessBuilder("cargo", "run", "--quiet", "--locked", "-p", "velune-markdown",
            "--example", "prepare_fixtures", "--", fixture.absolutePath)
            .directory(root).redirectError(ProcessBuilder.Redirect.INHERIT).start()
        val output = process.inputStream.bufferedReader().use { it.readText() }
        assertEquals("Rust fixture preparation", 0, process.waitFor())
        val prepared = JSONObject(output)
        val failures = mutableListOf<String>()
        for (index in 0 until samples.length()) {
            val sample = samples.getJSONObject(index)
            val id = sample.getString("id")
            val source = sample.getString("source")
            fun expect(key: String, actual: List<String>) {
                val expected = sample.optJSONArray(key)?.let { array ->
                    List(array.length(), array::getString)
                }.orEmpty()
                if (expected != actual) failures += "$id $key: expected $expected, got $actual"
            }
            val document = parseTranscriptMarkdown(source) {
                prepared.optJSONObject(it)?.let { result ->
                    TranscriptMarkdownPreparation(result.getString("source"), result.getString("marker"))
                }
            }
            val text = markdownFindParts(document).joinToString("\n")
            if (text != sample.getString("text")) failures += "$id copy/find text: $text"
            val nodes = document.descendants().toList()
            expect("strong", nodes.filterIsInstance<StrongEmphasis>().map(Node::visibleText))
            expect("emphasis", nodes.filterIsInstance<Emphasis>().map(Node::visibleText))
            expect("strike", nodes.filterIsInstance<Strikethrough>().map(Node::visibleText))
            expect("code", nodes.filterIsInstance<Code>().map { it.literal })
            expect("links", nodes.filterIsInstance<Link>().map { it.destination })
        }
        assertEquals(failures.joinToString("\n"), emptyList<String>(), failures)
    }
}

private fun Node.descendants(): Sequence<Node> = sequence {
    for (child in generateSequence(firstChild) { it.next }) {
        yield(child)
        yieldAll(child.descendants())
    }
}

private fun Node.visibleText(): String = descendants().mapNotNull {
    when (it) {
        is Text -> it.literal
        is Code -> it.literal
        else -> null
    }
}.joinToString("")
