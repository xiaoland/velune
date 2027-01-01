package app.velune.android

internal data class SessionWriteFeedback(
    val action: SessionManagementAction,
    val value: String?,
    val failure: String? = null,
) {
    val running: Boolean get() = failure == null
}

internal fun Map<String, SessionWriteFeedback>.beginSessionWrite(
    key: String,
    action: SessionManagementAction,
    value: String?,
): Map<String, SessionWriteFeedback>? {
    if (this[key]?.running == true) return null
    return this + (key to SessionWriteFeedback(action, value))
}

internal fun Map<String, SessionWriteFeedback>.failSessionWrite(
    key: String,
    failure: String,
): Map<String, SessionWriteFeedback> {
    val current = this[key] ?: return this
    return this + (key to current.copy(failure = failure))
}

internal fun Map<String, SessionWriteFeedback>.finishSessionWrite(key: String): Map<String, SessionWriteFeedback> = this - key
