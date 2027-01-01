package app.velune.android

import app.velune.bindings.application.DeliveredBlock
import app.velune.bindings.application.DeliveredMessage
import app.velune.bindings.application.MessagePayload
import app.velune.bindings.conversation.MessageRole
import app.velune.bindings.conversation.ToolState
import org.junit.Assert.assertEquals
import org.junit.Test

class TranscriptFindTest {
    private fun transcriptFindSources(entries: List<TranscriptEntry>): List<FindSource> =
        app.velune.android.transcriptFindSources(entries) { markdownFindParts(parseTranscriptMarkdown(it) { null }) }

    @Test fun countsOccurrencesInRenderedMarkdownAndLoadedPages() {
        val recent = reply("recent", "First **Needle**, then `needle`.\n\n[link](https://example.invalid/needle)")
        val older = reply("older", "An older NEEDLE.")
        val initial = transcriptHits(transcriptFindSources(listOf(recent)), " needle ", emptyMap())
        assertEquals(listOf(6..11, 19..24), initial.map { it.range })
        val paged = transcriptHits(transcriptFindSources(listOf(older, recent)), "needle", emptyMap())
        assertEquals(listOf("older", "recent", "recent"), paged.map { it.source.row })
    }

    @Test fun selectedHitSurvivesPagingAndStreamingInTheSameBlock() {
        val initial = reply("recent", "needle needle")
        val selected = transcriptHits(transcriptFindSources(listOf(initial)), "needle", emptyMap()).last()
        val updated = listOf(reply("older", "needle"), reply("recent", "needle needle and more"))
        val hits = transcriptHits(transcriptFindSources(updated), "needle", emptyMap())
        assertEquals(hits.last(), hits.currentHit(selected.position))
        assertEquals(hits.first(), hits.currentHit(null))
        assertEquals(null, emptyList<TranscriptHit>().currentHit(selected.position))
    }

    @Test fun splitWorkAndReplyUseDistinctOriginalBlockPositions() {
        val reply = reply("shared", "needle").copy(blockOffset = 1)
        val work = TranscriptEntry.Work("work", listOf(reply.message), null, false, null)
        val hits = transcriptHits(transcriptFindSources(listOf(work, reply)), "needle", emptyMap())
        assertEquals(listOf("shared/0", "shared/1"), hits.map { it.source.block })
        assertEquals(null, TranscriptFindMarks("needle", hits.last()).inBlock("shared/0").active)
    }

    @Test fun searchesLoadedWorkTitlesAndOnlyExpandedOutput() {
        val tool = DeliveredMessage(1uL, true, "tool", MessageRole.TOOL, null, listOf(
            DeliveredBlock.Tool(null, "Needle command", ToolState.COMPLETED, MessagePayload.Inline("needle output"), null),
        ))
        val work = TranscriptEntry.Work("work", listOf(tool), null, false, null)
        val sources = transcriptFindSources(listOf(work))
        assertEquals(listOf(0), transcriptHits(sources, "needle", emptyMap()).map { it.source.part })
        val open = transcriptHits(sources, "needle", mapOf("tool/0" to true))
        assertEquals(listOf(0, 1), open.map { it.source.part })
        assertEquals(listOf("work/step/tool", "work/step/tool"), open.map { it.source.row })
    }

    private fun reply(id: String, text: String) = TranscriptEntry.Message(
        id, DeliveredMessage(1uL, true, id, MessageRole.ASSISTANT, null, listOf(DeliveredBlock.Text(text))),
    )
}
