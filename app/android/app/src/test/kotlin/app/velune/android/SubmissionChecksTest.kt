package app.velune.android

import app.velune.bindings.application.ComposerContextKey
import app.velune.bindings.application.ComposerInputContent
import app.velune.bindings.application.ComposerInputUpdate
import app.velune.bindings.application.ComposerSubmissionReceipt
import app.velune.bindings.application.ComposerSubmissionRegistration
import app.velune.bindings.application.ComposerSubmissionStatus
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class SubmissionChecksTest {
    @Test
    fun missingReceiptCanBeCheckedAfterAnotherSendWithoutResubmittingOrLosingTheOriginal() = runBlocking {
        val first = ComposerSubmissionRegistration(
            "first", ComposerContextKey.Conversation("owner", "thread"), "input", 4uL,
            ComposerInputContent("first draft", emptyList()),
        )
        val next = first.copy(submissionId = "next", content = first.content.copy(text = "next draft"))
        val checks = mutableListOf<String>()
        val submissions = SubmissionChecks { id, original ->
            checks += id
            assertEquals(if (id == "first") first else next, original)
            if (checks.size == 1) error("response lost")
            ComposerInputUpdate(5uL, null, false, ComposerSubmissionReceipt(
                id, ComposerSubmissionStatus.ACCEPTED, "thread", null,
            ))
        }
        submissions.begin(first)
        submissions.refresh { submissions.query(it) }
        assertTrue(checks.isEmpty())
        submissions.finish(first.submissionId)
        submissions.refresh { submissions.query(it) }
        assertEquals(listOf(first), submissions.saved)
        submissions.begin(next)
        submissions.refresh { submissions.query(it) }
        assertEquals(listOf(next), submissions.saved)
        submissions.finish(next.submissionId)
        submissions.refresh { submissions.query(it) }
        assertTrue(submissions.saved.isEmpty())
        assertEquals(listOf("first", "first", "next"), checks)
    }
}
