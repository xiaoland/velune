package app.velune.android

import app.velune.bindings.application.AssemblyCondition
import app.velune.bindings.application.AssemblyRule
import app.velune.bindings.application.AssemblySource
import app.velune.bindings.application.LoadedResource
import app.velune.bindings.application.RuntimeModel
import app.velune.bindings.conversation.ModelSelection
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.launch

/** What the host answered about assembly: the rules, what the running session should load, and what the agent reported. */
internal data class AssemblyView(
    val rules: List<AssemblyRule> = emptyList(),
    val loaded: List<LoadedResource> = emptyList(),
    val failure: String? = null,
)

/** The value a rule's model condition is compared with: the id the agent itself uses for the model. */
internal fun RuntimeModel.conditionId(): String? =
    providerModelId ?: (selection as? ModelSelection.Native)?.modelId

internal fun AssemblyCondition.describe(kindName: (String) -> String): String {
    val parts = listOfNotNull(
        (runtimeId ?: agentKind?.let(kindName))?.let { L10n.text("代理：{value}", it) },
        model?.let { L10n.text("模型：{value}", it) },
        provider?.let { L10n.text("提供商：{value}", it) },
        project?.let { L10n.text("项目：{value}", it) },
        device?.let { L10n.text("设备：{value}", it) },
    )
    return if (parts.isEmpty()) L10n.text("所有会话") else parts.joinToString(L10n.text("；"))
}

internal fun LibraryModel.loadAssembly(peer: String) {
    val device = device(peer) ?: return
    if (!device.listedNow) return
    scope.launch {
        try {
            val rules = remote.rules(peer)
            val loaded = remote.loaded(peer)
            update(peer) { it.copy(assembly = (it.assembly ?: AssemblyView()).copy(rules = rules, loaded = loaded, failure = null)) }
        } catch (error: CancellationException) {
            throw error
        } catch (error: Exception) {
            update(peer) {
                it.copy(assembly = (it.assembly ?: AssemblyView()).copy(failure = L10n.text("无法读取装配规则：{value}", error.describe())))
            }
        }
    }
}

internal fun AssemblyCondition.selectKind(kind: String?) =
    if (agentKind == kind) this else copy(agentKind = kind, model = null)

internal data class RuleModelOption(val id: String, val title: String) {
    fun matches(query: String) = id.contains(query, ignoreCase = true) || title.contains(query, ignoreCase = true)
}

// Multiple catalog entries can resolve to the same ID in the agent's rule condition.
internal fun ruleModelOptions(models: List<RuntimeModel>): List<RuleModelOption> =
    models.mapNotNull { model -> model.conditionId()?.let { RuleModelOption(it, model.name) } }.distinctBy { it.id }

internal suspend fun LibraryModel.ruleModels(peer: String, runtimeId: String, mode: app.velune.bindings.application.RuntimeModelReadMode) =
    remote.models(peer, runtimeId, mode)

internal fun LibraryModel.ruleModelChanges(peer: String) = remote.modelChanges(peer)

internal fun LibraryModel.saveRule(peer: String, rule: AssemblyRule, then: () -> Unit) =
    perform(peer, L10n.text("保存装配规则")) {
        remote.saveRule(peer, rule)
        then()
        loadAssembly(peer)
    }

/** Tapping a resource switches it for this session; tapping a manual setting again drops it and the rules decide again. */
internal fun LibraryModel.toggleOverride(peer: String, item: LoadedResource) =
    perform(peer, L10n.text("修改装配规则")) {
        val manual = item.source == AssemblySource.Manual
        remote.setOverride(peer, item.templateId, if (manual) null else !item.intended)
        loadAssembly(peer)
    }

internal fun LibraryModel.deleteRule(peer: String, ruleId: String, then: () -> Unit) =
    perform(peer, L10n.text("删除装配规则")) {
        remote.deleteRule(peer, ruleId)
        then()
        loadAssembly(peer)
    }
