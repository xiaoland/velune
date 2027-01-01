#if VELUNE_DEV_CHECKS
import AppKit
import VeluneBindings

extension Wave4SettingsCheck {
    /// Use the real distribution receipt. The two nodes deliberately have
    /// identical rule IDs and names but refer to different template IDs.
    static func checkRelatedRules(in network: NetworkResources, resource: LibraryResourceKey, navigator: ResourceLibraryNavigator,
                                  nativeFile: URL, window: NSWindow, output: URL) {
        guard let item = network.resources.first(where: { $0.key == resource }),
              let (peer, copy) = network.linkedNodes(for: resource).first,
              let local = item.owner.store.transport, let remote = peer.store.transport,
              let replacement = peer.catalog.summary(named: "远端约定", kind: .userInstructions),
              let native = try? Data(contentsOf: nativeFile)
        else { fail("关联规则检查需要两个有分发关系的资源和一份原生配置") }
        let id = "same-rule"
        func rule(_ template: String) -> AssemblyRule {
            AssemblyRule(id: id, name: "提交前检查",
                         condition: AssemblyCondition(project: nil, agentKind: nil, provider: nil, model: nil, device: nil),
                         effect: .enable, templateIds: [template])
        }
        let localKey = RelatedEditorID(kind: .rule, peer: item.owner.peer, id: id)
        let peerKey = RelatedEditorID(kind: .rule, peer: peer.peer, id: id)
        try! local.saveAssemblyRule(rule(item.item.id))
        try! remote.saveAssemblyRule(rule(copy.id))
        network.refresh()
        waitForRelatedChange(window, "来源与副本上的规则未更新") {
            item.owner.catalog.rules.contains(rule(item.item.id)) && peer.catalog.rules.contains(rule(copy.id)) &&
                !item.owner.library.isRefreshing && !peer.library.isRefreshing
        }
        func deletion() -> RemovalReviewPanel {
            guard let sheet = network.confirmDeletion(item, in: window, navigator: navigator) else { fail("未打开资源删除提示") }
            settle(sheet)
            return sheet
        }
        let review = deletion()
        let rows = relatedTable(review)
        let deleted = rows.rows.filter { $0.detail == "将删除规则" }
        require(Set(deleted.map(\.id)) == [localKey.rowID, peerKey.rowID] && Set(deleted.map(\.title)).count == 2 &&
                rows.rows.contains { $0.detail == "剩 1 项资源" && $0.title.contains("通用检查") },
                "同名规则需要显示各自节点，多资源规则应保留其他成员：\(rows.rows.map(\.title))")
        capture(review, to: output, as: "resource-removal-rules")
        let first = relatedEditor(localKey, in: review)
        let second = relatedEditor(peerKey, in: review)
        require(first !== second && first.title != second.title, "节点不同的同名规则不能共享窗口")
        let toggles = nativeCheckViews(second.contentView!).compactMap { $0 as? ToolToggle }
        guard let old = toggles.first(where: { $0.title.hasPrefix(copy.name) }),
              let other = toggles.first(where: { $0.title.hasPrefix(replacement.name) }),
              let save = nativeCheckButton(second.contentView!, "保存") else { fail("规则窗应提供所属节点的资源") }
        require(old.state == .on && other.state == .off && second.initialFirstResponder === old && !old.visibleRect.isEmpty,
                "应定位到目标节点规则中的受影响副本")
        old.performClick(nil)
        require(!save.isEnabled, "不能保存空规则")
        other.performClick(nil)
        nativeCheckClick(save)
        waitForRelatedChange(review, "修改远端规则后，原提示没有移除已解除的引用") {
            !rows.rows.contains { $0.id == peerKey.rowID } && rows.rows.contains { $0.id == localKey.rowID }
                && !peer.library.isRefreshing
        }
        require(!confirmRemoval(review).isEnabled, "本机规则仍在编辑，不能提交删除")
        review.cancelOperation(nil)
        require(RelatedEditorWindows.shared.window(for: localKey) === first && item.owner.catalog.summaries.contains(item.item) &&
                peer.catalog.rules.contains(rule(replacement.id)), "取消删除应保留打开的草稿和已保存的关联规则")
        let retry = deletion()
        require(relatedEditor(localKey, in: retry) === first, "再次查看同一条规则应复用窗口")
        first.performClose(nil)
        waitForRelatedChange(retry, "关闭关联编辑窗后不能继续") { confirmRemoval(retry).isEnabled }
        nativeCheckClick(confirmRemoval(retry))
        waitForRelatedChange(window, "资源删除后没有清理来源和副本") {
            !item.owner.catalog.summaries.contains { $0.id == item.item.id } && !peer.catalog.summaries.contains { $0.id == copy.id }
        }
        let kept = try! local.assemblyRules()
        let onPeer = try! remote.assemblyRules()
        require(!kept.contains { $0.id == id } && kept.first { $0.name == "通用检查" }?.templateIds.count == 1 &&
                onPeer.contains(rule(replacement.id)) && (try? Data(contentsOf: nativeFile)) == native,
                "核心应只清理空规则，保留修改过的副本规则、其他资源和原生文件")
        print("PASS 关联规则：同名同 ID 跨节点分窗、重新分配资源、取消后重开、实际级联与原生文件保留")
    }
}
#endif
