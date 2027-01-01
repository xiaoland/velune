package app.velune.android

import app.velune.bindings.application.SessionInfo
import app.velune.bindings.application.SessionInfoValue
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.flow.onStart

/** One row of the session info panel, ready to draw. Copy is offered only for rows that carry a value. */
internal data class SessionInfoRowModel(
    val id: String,
    val label: String,
    val value: String,
    val copyText: String?,
)

internal data class SessionInfoSectionModel(val id: String, val title: String, val rows: List<SessionInfoRowModel>)

/** Sections and rows keep the order the core projected them in. Nothing is formatted or decided here. */
internal fun SessionInfo.render(): List<SessionInfoSectionModel> = sections.map { section ->
    SessionInfoSectionModel(section.id, L10n.text(section.title), section.rows.map { row ->
        val value = when (val shown = row.value) {
            is SessionInfoValue.Text -> shown.text
            is SessionInfoValue.Localized -> L10n.text(shown.text)
        }
        SessionInfoRowModel(
            row.id, L10n.text(row.label), value,
            copyText = row.copyText?.takeIf { it.isNotEmpty() },
        )
    })
}

internal data class SessionInfoPanel(
    val sections: List<SessionInfoSectionModel> = emptyList(),
    val failed: Boolean = false,
)

/** Listen during the first read so an intervening host change still gets a second read. */
internal suspend fun observeSessionInfo(
    changes: Flow<Unit>,
    retries: Flow<Int>,
    read: suspend () -> SessionInfo?,
    initial: SessionInfoPanel = SessionInfoPanel(),
    publish: (SessionInfoPanel) -> Unit,
) {
    var panel = initial
    combine(retries, changes.onStart { emit(Unit) }) { _, _ -> Unit }.collect {
        if (panel.failed) publish(panel.copy(failed = false))
        val info = try {
            read()
        } catch (error: CancellationException) {
            throw error
        } catch (_: Exception) {
            null
        }
        // Keep the last host projection and its exact copy values through a reconnect.
        panel = if (info == null) panel.copy(failed = true) else SessionInfoPanel(info.render())
        publish(panel)
    }
}
