#if VELUNE_DEV_CHECKS
import AppKit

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
    func titleIsHidden() -> Bool {
        button.attributedTitle.attribute(.foregroundColor, at: 0, effectiveRange: nil) as? NSColor == .clear
    }
    button.performClick(nil)
    precondition(invocations == 1 && !button.isEnabled && button.intrinsicContentSize.width == width,
                 "按下文字按钮后应原宽度显示进行中，并立即禁用")
    precondition(titleIsHidden() && button.title == L10n.text("刷新"), "转圈时隐去文字，但仍向辅助功能提供名称")
    button.performClick(nil)
    precondition(invocations == 1, "等待回执时不能再触发同一个操作")
    button.showFeedback(.done)
    precondition(button.isEnabled && button.intrinsicContentSize.width == width,
                 "完成提示应保持原宽度并恢复可用")
    button.performClick(nil)
    precondition(invocations == 2, "完成后应能再次触发")
    button.isEnabled = false
    feedback.reset()
    precondition(!titleIsHidden(), "收尾后应恢复文字")
    precondition(!button.isEnabled, "收尾不能解除外部条件造成的禁用")
}
#endif
