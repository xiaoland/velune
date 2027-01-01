import AppKit

@MainActor final class ShortcutHelpController: NSViewController {
    private let shortcuts = KeyboardShortcutSettings.shared
    private let table = ToolTable(label: L10n.text("快捷键"))
    private let dismiss: () -> Void
    private var observation: ToolObservation?

    init(dismiss: @escaping () -> Void) {
        self.dismiss = dismiss
        super.init(nibName: nil, bundle: nil)
        preferredContentSize = NSSize(width: 560, height: 620)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    override func loadView() {
        view = NSView()
        let settings = ToolButton(L10n.text("更改快捷键…")) { AuxiliaryWindows.shared.showSettings(tab: .shortcuts) }
        let done = ToolButton(L10n.text("完成"), key: "\u{1b}", perform: dismiss)
        let footer = ToolUI.row(settings, NSView(), done)
        let scroll = table.scrollHost()
        let stack = ToolUI.column([scroll, footer])
        ToolUI.pin(stack, in: view, inset: 14)
        ToolUI.width(scroll, in: stack)
        ToolUI.width(footer, in: stack)
        table.rowHeight = 27
        let changes = ToolObservation { [weak self] in self?.refresh() }
        changes.watch(shortcuts)
        observation = changes
        refresh()
    }

    private func refresh() {
        let menus = ShortcutCommand.Menu.allCases.compactMap { menu -> (String, [(String, String)])? in
            let commands = ShortcutCommand.allCases.filter { $0.menu == menu }.compactMap { command in
                shortcuts.shortcut(command).map { ($0.title, command.title) }
            }
            return commands.isEmpty ? nil : (menu.sectionTitle, commands)
        }
        let rows = (menus + placeKeys).enumerated().flatMap { index, section in
            [ToolTable.Row(id: "section-\(index)", title: section.0, group: true)]
                + section.1.enumerated().map { offset, entry in
                    ToolTable.Row(id: "\(index)-\(offset)", title: entry.1, trailing: entry.0)
                }
        }
        table.apply(rows)
    }

    private var placeKeys: [(String, [(String, String)])] {
        let mode = shortcuts.sendMode
        return [
            (L10n.text("输入区"), [
                (mode.sendKey, L10n.text("发送；运行中排队")),
                (mode.steerKey, L10n.text("运行中插入本轮（代理不支持时排队）")),
                (mode == .returnSends ? L10n.text("⇧Return、⌥Return") : "Return", L10n.text("换行")),
                ("⌥↑", L10n.text("取回最后一条排队消息；输入框有内容时编辑它")),
                ("/", L10n.text("Velune 命令")),
                ("@", L10n.text("插入工作目录中的文件路径")),
            ]),
            (L10n.text("命令面板与打开会话"), [("↑ ↓", L10n.text("选择")), ("Return", L10n.text("执行或打开")), ("⌘Return", L10n.text("在新标签页打开会话")), ("⎋", L10n.text("关闭"))]),
            (L10n.text("审批与提问卡片"), [("1–9", L10n.text("选择对应的选项")), ("⌘⌫", L10n.text("取消请求")), ("Return", L10n.text("回答完毕后提交提问")), ("Tab", L10n.text("在提问的字段之间移动"))]),
            (L10n.text("消息列表"), [
                ("↑ ↓", L10n.text("上一条、下一条")), ("⌥↑ ⌥↓", L10n.text("上一条、下一条用户消息")), ("⌘↑ ⌘↓", L10n.text("第一条、最后一条")),
                (L10n.text("Return、Space"), L10n.text("展开或收起工作过程")), ("⌘C", L10n.text("拷贝所选消息")), ("⌥⌘C", L10n.text("拷贝其中最后一个代码块")), ("E", L10n.text("编辑所选的用户消息")),
            ]),
            (L10n.text("会话列表"), [
                ("↑ ↓ ↖ ↘ ⇞ ⇟", L10n.text("移动选中")),
                (L10n.text("空格"), L10n.text("打开或关闭会话弹窗")),
                ("⌘↓", L10n.text("在当前标签页中打开")),
                ("⌥⌘↓", L10n.text("在新标签页中打开")),
                ("Return", L10n.text("重命名")), ("⌘⌫", L10n.text("删除")),
                (L10n.text("输入文字"), L10n.text("转到搜索")),
            ]),
            ("Esc", [("⎋", L10n.text("依次：结束输入法组词、关闭弹出列表、关闭查找栏、关闭表单，最后停止生成"))]),
        ]
    }

}
