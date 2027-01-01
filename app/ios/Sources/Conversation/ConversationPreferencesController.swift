import UIKit
import Combine

enum ConversationPreferences {
    static let sendKey = "conversation.commandReturnSends"
    static let linkedKey = "conversation.openLinkedInNewTab"
    static let outlineKey = "conversation.inlineOutline"
    static let hideContextKey = "conversation.hideContextUsage"
    static var commandReturnSends: Bool { UserDefaults.standard.bool(forKey: sendKey) }
    static var openLinkedInNewTab: Bool { UserDefaults.standard.bool(forKey: linkedKey) }
    static var inlineOutline: Bool { UserDefaults.standard.bool(forKey: outlineKey) }
    static var showContextUsage: Bool { !UserDefaults.standard.bool(forKey: hideContextKey) }
}

final class ConversationPreferencesController: DeviceSettingsListController {
    private enum Choice: String {
        case send, linked, outline

        var key: String {
            switch self {
            case .send: ConversationPreferences.sendKey
            case .linked: ConversationPreferences.linkedKey
            case .outline: ConversationPreferences.outlineKey
            }
        }

        var values: [String] {
            switch self {
            case .send: [L10n.text("Return 发送，⇧Return 换行"), L10n.text("⌘Return 发送，Return 换行")]
            case .linked: [L10n.text("当前标签页"), L10n.text("新标签页")]
            case .outline: [L10n.text("单独列出"), L10n.text("就地折叠")]
            }
        }

        var selectedIndex: Int { UserDefaults.standard.bool(forKey: key) ? 1 : 0 }

        func row(_ title: String) -> Row {
            Row(id: rawValue, title: title, detail: values[selectedIndex], choice: true)
        }
    }

    init() {
        super.init(nibName: nil, bundle: nil)
        title = L10n.text("会话")
    }

    required init?(coder: NSCoder) { fatalError() }

    override func viewDidLoad() {
        super.viewDidLoad()
        NotificationCenter.default.publisher(for: UserDefaults.didChangeNotification)
            .receive(on: DispatchQueue.main)
            .sink { [weak self] _ in self?.scheduleRefresh() }
            .store(in: &subscriptions)
        refreshRows()
    }

    override func sections() -> [(String, [Row])] {
        [(L10n.text("输入与编辑"), [Choice.send.row(L10n.text("发送消息"))]),
         (L10n.text("会话打开方式"), [Choice.linked.row(L10n.text("关联代理"))]),
         (L10n.text("大纲"), [Choice.outline.row(L10n.text("大纲显示方式"))]),
         (L10n.text("状态栏"), [Row(id: "context", title: L10n.text("上下文用量"), toggle: ConversationPreferences.showContextUsage)])]
    }

    override func toggle(_ id: String, _ on: Bool) {
        UserDefaults.standard.set(!on, forKey: ConversationPreferences.hideContextKey)
    }

    override func actions(_ id: String) -> [UIMenuElement] {
        guard let choice = Choice(rawValue: id) else { return [] }
        return choice.values.enumerated().map { index, title in
            UIAction(title: title, state: choice.selectedIndex == index ? .on : .off) { _ in
                UserDefaults.standard.set(index == 1, forKey: choice.key)
            }
        }
    }
}
