#if VELUNE_DEV_CHECKS
import AppKit

@MainActor private func titleDrawingRect(_ button: NSButton) -> NSRect {
    guard let cell = button.cell as? NSButtonCell else { preconditionFailure("文字按钮缺少原生 cell") }
    let size = NSSize(width: max(120, button.intrinsicContentSize.width), height: 32)
    let image = NSImage(size: size)
    image.lockFocus()
    defer { image.unlockFocus() }
    return cell.drawTitle(button.attributedTitle, withFrame: NSRect(origin: .zero, size: size), in: button)
}

@MainActor func actionFeedbackButtonChecks() {
    let feedback = ReloadFeedback()
    var invocations = 0
    let button = SettingsControls.button(L10n.text("刷新")) {
        invocations += 1
        feedback.begin()
    }
    let width = button.intrinsicContentSize.width
    button.observeFeedback(feedback)
    precondition(button.image == nil && button.intrinsicContentSize.width == width, "平时不能为转圈预留空位")
    precondition(!titleDrawingRect(button).isEmpty, "空闲时应绘制文字")
    button.performClick(nil)
    precondition(invocations == 1 && !button.isEnabled && button.intrinsicContentSize.width == width,
                 "按下文字按钮后应原宽度显示进行中，并立即禁用")
    precondition(button.subviews.contains { $0 is NSProgressIndicator } && titleDrawingRect(button).isEmpty && button.title == L10n.text("刷新"),
                 "转圈时隐去文字，但仍向辅助功能提供名称")
    button.performClick(nil)
    precondition(invocations == 1, "等待回执时不能再触发同一个操作")
    button.showFeedback(.done)
    precondition(button.isEnabled && button.intrinsicContentSize.width == width,
                 "完成提示应保持原宽度并恢复可用")
    precondition(button.subviews.contains { $0 is NSImageView } && titleDrawingRect(button).isEmpty, "完成反馈期间不能绘制标题")
    button.isEnabled = false
    precondition(titleDrawingRect(button).isEmpty, "反馈期间外部禁用按钮不能重新绘制标题")
    button.title = L10n.text("重新检查")
    precondition(titleDrawingRect(button).isEmpty && button.title == L10n.text("重新检查"), "反馈期间改标题仍应隐藏文字")
    button.isEnabled = true
    button.performClick(nil)
    precondition(invocations == 2, "完成后应能再次触发")
    button.isEnabled = false
    feedback.reset()
    precondition(!titleDrawingRect(button).isEmpty && button.title == L10n.text("重新检查"), "收尾后应恢复最新标题")
    precondition(!button.isEnabled, "收尾不能解除外部条件造成的禁用")

    // The Cloudflare form recreates this disabled button while feedback is still active.
    let rebuilt = environmentButton(L10n.text("重新检查"), enabled: false) {}
    rebuilt.controlSize = .small
    feedback.begin()
    rebuilt.observeFeedback(feedback)
    precondition(rebuilt.subviews.contains { $0 is NSProgressIndicator } && titleDrawingRect(rebuilt).isEmpty,
                 "重建的禁用按钮应立即显示进行中反馈")
    rebuilt.showFeedback(.done)
    precondition(rebuilt.subviews.contains { $0 is NSImageView } && titleDrawingRect(rebuilt).isEmpty && !rebuilt.isEnabled,
                 "重建的禁用按钮仅显示完成反馈")
    feedback.reset()
    precondition(!titleDrawingRect(rebuilt).isEmpty && !rebuilt.isEnabled, "反馈结束应恢复禁用标题")

    let tool = ToolButton(L10n.text("刷新")) {}
    tool.showFeedback(.reading)
    precondition(titleDrawingRect(tool).isEmpty, "普通工具按钮也应隐藏反馈期间的标题")
    tool.showFeedback(.idle)
    precondition(!titleDrawingRect(tool).isEmpty, "普通工具按钮应恢复标题")
}
#endif
