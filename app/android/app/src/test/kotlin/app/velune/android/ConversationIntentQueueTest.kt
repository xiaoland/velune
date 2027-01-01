package app.velune.android

import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Test

class ConversationIntentQueueTest {
    @Test
    fun refreshAndOlderPageWaitForSendReceipt() = runBlocking {
        val operations = ConversationIntentQueue(this)
        val release = CompletableDeferred<Unit>()
        val observed = mutableListOf<String>()
        val send = operations.submit {
            observed += "send started"
            release.await()
            observed += "send delivered"
        }
        val refresh = operations.submit { observed += "refresh delivered" }
        val older = operations.submit { observed += "older page delivered" }

        assertEquals(listOf("send started"), observed)
        release.complete(Unit)
        send.join()
        refresh.join()
        older.join()
        assertEquals(
            listOf("send started", "send delivered", "refresh delivered", "older page delivered"),
            observed,
        )
    }
}
