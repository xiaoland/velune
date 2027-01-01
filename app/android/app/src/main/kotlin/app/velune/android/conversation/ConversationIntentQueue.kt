package app.velune.android

import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.Job
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock

internal class ConversationIntentQueue(private val scope: CoroutineScope) {
    private val execution = Mutex()

    fun submit(operation: suspend () -> Unit): Job = scope.launch(start = CoroutineStart.UNDISPATCHED) {
        execution.withLock { operation() }
    }
}
