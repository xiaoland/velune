package app.velune.android

import app.velune.bindings.application.ResourceBindingResolution
import app.velune.bindings.application.TemplateApplyOutcome
import app.velune.bindings.application.TemplateApplyTarget
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.withLock

// Editing is local until saved: drafts live on the device they were opened from.

internal fun LibraryModel.edit(peer: String, selection: LibrarySelection, change: (TemplateDraft) -> TemplateDraft) =
    update(peer) { device ->
        val current = device.edits[selection] ?: return@update device
        device.copy(edits = device.edits + (selection to current.copy(draft = change(current.draft))))
    }

internal fun LibraryModel.setInvalidJson(peer: String, selection: LibrarySelection, text: String?) =
    update(peer) { device ->
        val current = device.edits[selection] ?: return@update device
        device.copy(edits = device.edits + (selection to current.copy(invalidJson = text)))
    }

internal fun LibraryModel.revert(peer: String, selection: LibrarySelection) =
    update(peer) { device ->
        val current = device.edits[selection] ?: return@update device
        device.copy(edits = device.edits + (selection to LibraryEdit(current.saved, current.saved)), notice = null)
    }

internal fun LibraryModel.forget(peer: String, selection: LibrarySelection) =
    update(peer) { it.copy(edits = it.edits - selection) }

/** Opens a draft: a blank one for a new resource, or the host's current content for a saved one. */
internal fun LibraryModel.open(peer: String, selection: LibrarySelection) {
    val device = device(peer) ?: return
    if (selection in device.edits) return
    when (selection) {
        is LibrarySelection.New -> {
            val blank = TemplateDraft.blank(selection.kind)
            update(peer) { it.copy(edits = it.edits + (selection to LibraryEdit(blank, blank))) }
        }
        is LibrarySelection.Existing -> perform(peer, L10n.text("读取资源")) {
            val draft = TemplateDraft.of(remote.template(peer, selection.id))
            update(peer) { current ->
                if (current.connection.onlineEpoch != it.connection.onlineEpoch || selection in current.edits) current
                else current.copy(edits = current.edits + (selection to LibraryEdit(draft, draft)))
            }
        }
    }
}

/**
 * Saves the draft. The host reports one result per agent already using the resource; any that could not be
 * synchronised is spelled out, because the template itself is saved either way.
 */
internal fun LibraryModel.save(peer: String, selection: LibrarySelection, then: (String) -> Unit = {}) {
    val before = device(peer)?.edits?.get(selection) ?: return
    if (before.invalidJson != null || before.draft.problem() != null) return
    val sent = before.draft
    perform(peer, L10n.text("保存")) {
        val result = remote.save(peer, sent.toTemplate())
        val id = result.summary.id
        val key = LibrarySelection.Existing(id)
        update(peer) { current ->
            val latest = current.edits[selection] ?: before
            current.copy(edits = current.edits - selection + (key to LibraryEdit(
                draft = latest.draft.copy(id = id), saved = sent.copy(id = id), invalidJson = latest.invalidJson,
            )))
        }
        val failed = result.reports.incompleteDetailsWith({ name -> device(peer)?.runtimeName(name) ?: name }, describe)
        if (failed.isNotEmpty()) {
            setNotice(peer, L10n.text("已保存，但以下代理未能同步：{value}", failed.joinToString(L10n.text("；"))))
        }
        then(id)
    }
}

internal fun LibraryModel.delete(peer: String, id: String, then: () -> Unit = {}) {
    perform(peer, L10n.text("删除")) {
        remote.delete(peer, id)
        forget(peer, LibrarySelection.Existing(id))
        then()
    }
}

/** Enables or re-syncs the resource on these agents; native files that would be replaced wait for a confirmation. */
internal fun LibraryModel.enable(peer: String, id: String, runtimeIds: List<String>, overwrite: Boolean = false) {
    if (runtimeIds.isEmpty()) return
    perform(peer, L10n.text("启用")) {
        val reports = remote.apply(peer, id, runtimeIds.map { TemplateApplyTarget(it, overwrite) })
        val name = { runtime: String -> device(peer)?.runtimeName(runtime) ?: runtime }
        val conflicts = reports.mapNotNull { report ->
            (report.outcome as? TemplateApplyOutcome.Conflict)?.let { report.runtimeId to (it.unmanaged + it.drifted) }
        }
        val others = reports.filter { it.outcome !is TemplateApplyOutcome.Conflict }.incompleteDetailsWith(name, describe)
        update(peer) { current ->
            current.copy(
                overwrite = conflicts.takeIf { it.isNotEmpty() }?.let { OverwriteRequest(id, it) },
                notice = others.takeIf { it.isNotEmpty() }?.joinToString("\n"),
            )
        }
    }
}

internal fun LibraryModel.confirmOverwrite(peer: String) {
    val request = device(peer)?.overwrite ?: return
    update(peer) { it.copy(overwrite = null) }
    enable(peer, request.templateId, request.conflicts.map { it.first }, overwrite = true)
}

internal fun LibraryModel.dismissOverwrite(peer: String) = update(peer) { it.copy(overwrite = null) }

/** Stops or changes how one agent follows the resource; taking the native content also refreshes an unedited draft. */
internal fun LibraryModel.resolve(peer: String, id: String, runtimeId: String, resolution: ResourceBindingResolution) {
    val label = when (resolution) {
        ResourceBindingResolution.OVERWRITE -> L10n.text("覆盖")
        ResourceBindingResolution.UNMANAGE -> L10n.text("不再同步，保留原生内容")
        ResourceBindingResolution.REMOVE -> L10n.text("删除原生内容")
        ResourceBindingResolution.TAKE_NATIVE -> L10n.text("更新资源库")
    }
    perform(peer, label) {
        val receipt = remote.resolve(peer, runtimeId, id, resolution)
        val details = (listOf(receipt.target) + receipt.synchronization).incompleteDetailsWith({ device(peer)?.runtimeName(it) ?: it }, describe)
        update(peer) { it.copy(notice = details.takeIf { list -> list.isNotEmpty() }?.joinToString("\n"), drift = null) }
        val selection = LibrarySelection.Existing(id)
        if (receipt.savedTemplate != null && device(peer)?.dirty(selection) != true) {
            val draft = TemplateDraft.of(remote.template(peer, id))
            update(peer) { it.copy(edits = it.edits + (selection to LibraryEdit(draft, draft))) }
        }
    }
}

/** Reads what the native content would be turned into; the user confirms before the library changes. */
internal fun LibraryModel.prepareTakeNative(peer: String, id: String, runtimeId: String) {
    if (device(peer)?.dirty(LibrarySelection.Existing(id)) != false) return
    perform(peer, L10n.text("读取资源")) {
        val imported = remote.nativeImport(peer, runtimeId, id)
        update(peer) { current ->
            if (current.connection.onlineEpoch != it.connection.onlineEpoch) current
            else current.copy(takeNative = TakeNativeRequest(id, runtimeId, imported.notes))
        }
    }
}

internal fun LibraryModel.confirmTakeNative(peer: String) {
    val request = device(peer)?.takeNative ?: return
    update(peer) { it.copy(takeNative = null) }
    resolve(peer, request.templateId, request.runtimeId, ResourceBindingResolution.TAKE_NATIVE)
}

internal fun LibraryModel.dismissTakeNative(peer: String) = update(peer) { it.copy(takeNative = null) }

internal fun LibraryModel.showDrift(peer: String, id: String, runtimeId: String) {
    val device = device(peer) ?: return
    val epoch = device.connection.onlineEpoch ?: return
    update(peer) { it.copy(drift = DriftReview(id, runtimeId)) }
    scope.launch {
        val outcome = try {
            Result.success(remote.drift(peer, runtimeId, id))
        } catch (cancelled: CancellationException) {
            throw cancelled
        } catch (error: Exception) {
            Result.failure(error)
        }
        update(peer) { current ->
            val review = current.drift
            if (current.connection.onlineEpoch != epoch || review == null || review.runtimeId != runtimeId || review.templateId != id) current
            else current.copy(drift = DriftReview(id, runtimeId, outcome.getOrNull(), outcome.exceptionOrNull()?.let {
                L10n.text("无法读取资源差异：{value}", it.describe())
            }))
        }
    }
}

internal fun LibraryModel.closeDrift(peer: String) = update(peer) { it.copy(drift = null) }

/** Lists the unmanaged native files of one agent with what importing each would produce. */
internal fun LibraryModel.loadImports(peer: String, runtimeId: String) {
    val device = device(peer) ?: return
    val epoch = device.connection.onlineEpoch ?: return
    val catalog = device.catalog ?: return
    val entries = catalog.entries(runtimeId)
    val previous = device.imports[runtimeId]
    if (previous != null && previous.entries == entries && previous.candidates == null && previous.failure == null) return
    update(peer) { it.copy(imports = it.imports + (runtimeId to ImportListing(result = previous?.result, entries = entries))) }
    scope.launch {
        val listing = try {
            gate(peer).withLock {
                val skipped = mutableListOf<String>()
                val candidates = entries.mapNotNull { entry ->
                    try {
                        val imported = remote.preview(peer, runtimeId, entry.kind, entry.path)
                        ImportCandidate(entry.kind, entry.path, imported.template.name, imported.notes,
                            clashes = catalog.summary(imported.template.name, entry.kind) != null)
                    } catch (cancelled: CancellationException) {
                        throw cancelled
                    } catch (error: Exception) {
                        skipped += L10n.text("{0}：{1}", entry.path, error.describe())
                        null
                    }
                }
                ImportListing(candidates, candidates.filter { it.selectable && it.notes.isEmpty() }.mapTo(mutableSetOf()) { it.id },
                    result = previous?.result, skipped = skipped, entries = entries)
            }
        } catch (cancelled: CancellationException) {
            throw cancelled
        } catch (error: Exception) {
            ImportListing(failure = L10n.text("无法读取代理内容：{value}", error.describe()), entries = entries)
        }
        update(peer) { current ->
            if (current.connection.onlineEpoch != epoch || current.imports[runtimeId]?.entries != entries) current
            else current.copy(imports = current.imports + (runtimeId to listing))
        }
    }
}

internal fun LibraryModel.retryImports(peer: String, runtimeId: String) {
    scope.launch {
        refresh(peer)
        loadImports(peer, runtimeId)
    }
}

internal fun LibraryModel.chooseImport(peer: String, runtimeId: String, chosen: Set<String>) = update(peer) { device ->
    val listing = device.imports[runtimeId] ?: return@update device
    device.copy(imports = device.imports + (runtimeId to listing.copy(chosen = chosen)))
}

/** Adopts the chosen files one by one; each failure is listed with its path and the others still go through. */
internal fun LibraryModel.adoptChosen(peer: String, runtimeId: String) {
    val device = device(peer) ?: return
    val listing = device.imports[runtimeId] ?: return
    if (listing.entries != device.catalog?.entries(runtimeId)) return
    val picked = listing.candidates.orEmpty().filter { it.id in listing.chosen }
    if (picked.isEmpty()) return
    perform(peer, L10n.text("导入")) {
        val added = mutableSetOf<String>()
        val failures = mutableListOf<String>()
        for (candidate in picked) {
            try {
                val result = remote.adopt(peer, runtimeId, candidate.kind, candidate.path)
                added += candidate.id
                result.reports.incompleteDetailsWith({ name -> device(peer)?.runtimeName(name) ?: name }, describe).firstOrNull()
                    ?.let { failures += L10n.text("{0}：{1}", candidate.path, it) }
            } catch (cancelled: CancellationException) {
                throw cancelled
            } catch (error: Exception) {
                failures += L10n.text("{0}：{1}", candidate.path, error.describe())
            }
        }
        val summary = (listOf(L10n.text("已导入 {value} 项。", added.size)) + failures).joinToString("\n")
        update(peer) { current ->
            val now = current.imports[runtimeId] ?: return@update current
            current.copy(imports = current.imports + (runtimeId to now.copy(
                candidates = now.candidates?.filterNot { it.id in added }, chosen = emptySet(), result = summary,
            )))
        }
    }
}
