import CoreGraphics
import Foundation
import UIKit

var failures = 0
func expect(_ condition: Bool, _ behavior: String) {
    if !condition {
        failures += 1
        FileHandle.standardError.write(Data("FAIL \(behavior)\n".utf8))
    }
}

struct StateFixture {
    let file: String
    let title: String
    let input: ComposerControlInput
    let queueMode: Bool
    let expectedVisible: [String]
    let sendEnabled: Bool
    var compact = false
}

let states: [StateFixture] = [
    StateFixture(file: "01-opening", title: "正在打开会话", input: .init(canAttach: true), queueMode: false,
                 expectedVisible: ["attachments", "project", "execution", "send"], sendEnabled: false),
    StateFixture(file: "02-no-runtime", title: "无运行环境",
                 input: .init(canAttach: true), queueMode: false,
                 expectedVisible: ["attachments", "project", "execution", "send"], sendEnabled: false),
    StateFixture(file: "03-directory-loading", title: "代理目录读取中",
                 input: .init(canAttach: true), queueMode: false,
                 expectedVisible: ["attachments", "project", "execution", "send"], sendEnabled: false),
    StateFixture(file: "04-read-only", title: "他端控制或只读",
                 input: .init(canAttach: true), queueMode: false,
                 expectedVisible: ["attachments", "project", "execution", "send"], sendEnabled: false),
    StateFixture(file: "05-disconnected", title: "断线",
                 input: .init(canAttach: true, canStop: true, canSteer: true, connected: false, canSubmit: true), queueMode: false,
                 expectedVisible: ["project", "execution", "send"], sendEnabled: false),
    StateFixture(file: "06-open-failed", title: "打开失败", input: .init(), queueMode: false,
                 expectedVisible: ["project", "execution", "send"], sendEnabled: false),
    StateFixture(file: "07-running", title: "运行中",
                 input: .init(canAttach: true, showsSessionUsage: true, canStop: true, canSteer: true, canSubmit: true), queueMode: false,
                 expectedVisible: ["attachments", "project", "execution", "sessionStatus", "stop", "send"], sendEnabled: true),
    StateFixture(file: "08-queued", title: "有排队",
                 input: .init(canAttach: true, canUseMore: true, hasComposerContent: true, showsSessionUsage: true, canStop: true, canSteer: true, canSubmit: true), queueMode: true,
                 expectedVisible: ["attachments", "project", "execution", "more", "sessionStatus", "stop", "send"], sendEnabled: true),
    StateFixture(file: "09-running-compact", title: "窄窗格运行中",
                 input: .init(canAttach: true, showsSessionUsage: true, canStop: true, canSteer: true, canSubmit: true), queueMode: false,
                 expectedVisible: ["attachments", "project", "execution", "sessionStatus", "stop", "send"], sendEnabled: true, compact: true),
    StateFixture(file: "10-queued-compact", title: "窄窗格有排队",
                 input: .init(canAttach: true, canUseMore: true, hasComposerContent: true, showsSessionUsage: true, canStop: true, canSteer: true, canSubmit: true), queueMode: true,
                 expectedVisible: ["attachments", "project", "execution", "more", "sessionStatus", "stop", "send"], sendEnabled: true, compact: true),
    StateFixture(file: "11-queue-only", title: "运行中不可插入",
                 input: .init(canAttach: true, hasComposerContent: true, canStop: true, canSubmit: true), queueMode: true,
                 expectedVisible: ["attachments", "project", "execution", "stop", "send"], sendEnabled: true),
]

func button(_ name: String, title: String?, symbol: String, prominent: Bool = false) -> UIButton {
    let button = UIButton(type: .system)
    button.accessibilityIdentifier = name
    ComposerControlStyle.apply(to: button, prominent: prominent)
    button.configuration?.image = UIImage(systemName: symbol)
    button.configuration?.title = title
    button.accessibilityLabel = title ?? name
    return button
}

func controlRow(_ fixture: StateFixture) -> (UIView, [String: UIButton]) {
    let visibility = ComposerControlPresentation.resolve(fixture.input)
    let buttons: [String: UIButton] = [
        "attachments": button("attachments", title: nil, symbol: "paperclip"),
        "project": button("project", title: fixture.compact ? nil : "Velune", symbol: "folder"),
        "execution": button("execution", title: fixture.compact ? nil : "GPT-5", symbol: "slider.horizontal.3"),
        "more": button("more", title: nil, symbol: "ellipsis"),
        "sessionStatus": button("sessionStatus", title: fixture.compact ? nil : "38%", symbol: "info.circle"),
        "stop": button("stop", title: fixture.compact ? nil : "停止", symbol: "stop.fill"),
        "send": button("send", title: fixture.queueMode ? "排队" : "发送",
                       symbol: fixture.queueMode ? "text.badge.plus" : "arrow.up", prominent: visibility.sendEnabled),
    ]
    buttons["sessionStatus"]?.configuration?.image = ComposerContextRing.image(fraction: 0.38, color: .secondaryLabel)
    buttons["attachments"]?.isHidden = !visibility.attachments
    buttons["project"]?.isHidden = !visibility.project
    buttons["execution"]?.isHidden = !visibility.execution
    buttons["more"]?.isHidden = !visibility.more
    buttons["sessionStatus"]?.isHidden = !visibility.sessionStatus
    buttons["stop"]?.isHidden = !visibility.stop
    buttons["send"]?.isHidden = !visibility.send
    buttons["send"]?.isEnabled = visibility.sendEnabled
    expect(visibility.sendMenu == (fixture.input.connected && fixture.input.canSubmit && fixture.input.canSteer),
           "\(fixture.title) 的长按菜单仅在两种方式都可用时出现")
    expect(visibility.sendEnabled == fixture.sendEnabled,
           "\(fixture.title) 的发送可用性应是 \(fixture.sendEnabled)，实际是 \(visibility.sendEnabled)")

    let leadingSpacer = UIView()
    leadingSpacer.setContentHuggingPriority(.defaultLow, for: .horizontal)
    let trailingSpacer = UIView()
    trailingSpacer.setContentHuggingPriority(.defaultLow, for: .horizontal)
    let row = UIStackView(arrangedSubviews: [
        buttons["attachments"]!, buttons["project"]!, buttons["execution"]!, buttons["more"]!, leadingSpacer,
        trailingSpacer, buttons["sessionStatus"]!, buttons["stop"]!, buttons["send"]!,
    ])
    row.axis = .horizontal
    row.alignment = .center
    row.spacing = 6
    row.translatesAutoresizingMaskIntoConstraints = false

    let container = UIView(frame: CGRect(x: 0, y: 0, width: fixture.compact ? 460 : 860, height: 64))
    container.backgroundColor = .systemBackground
    let capsule = UIView()
    capsule.backgroundColor = .secondarySystemBackground
    capsule.layer.cornerRadius = 22
    capsule.translatesAutoresizingMaskIntoConstraints = false
    container.addSubview(capsule)
    capsule.addSubview(row)
    NSLayoutConstraint.activate([
        capsule.leadingAnchor.constraint(equalTo: container.leadingAnchor, constant: 8),
        capsule.trailingAnchor.constraint(equalTo: container.trailingAnchor, constant: -8),
        capsule.topAnchor.constraint(equalTo: container.topAnchor, constant: 4),
        capsule.bottomAnchor.constraint(equalTo: container.bottomAnchor, constant: -4),
        row.leadingAnchor.constraint(equalTo: capsule.leadingAnchor, constant: 10),
        row.trailingAnchor.constraint(equalTo: capsule.trailingAnchor, constant: -10),
        row.centerYAnchor.constraint(equalTo: capsule.centerYAnchor),
        row.heightAnchor.constraint(equalToConstant: 44),
    ])
    let actual = buttons.filter { !$0.value.isHidden }.map(\.key).sorted()
    expect(actual == fixture.expectedVisible.sorted(), "\(fixture.title) 的可见按钮应是 \(fixture.expectedVisible.sorted())，实际是 \(actual)")
    return (container, buttons)
}

func measure(_ fixture: StateFixture, _ buttons: [String: UIButton]) {
    let visible = buttons.values.filter { !$0.isHidden }
    guard let first = visible.first else {
        expect(false, "\(fixture.title) 不应没有控件")
        return
    }
    for control in visible {
        let name = control.accessibilityIdentifier ?? control.accessibilityLabel ?? "控件"
        expect(control.frame.height >= ComposerControlStyle.touchTarget, "\(fixture.title) 的 \(name) 高度应至少 44pt，实际 \(control.frame.height)")
        expect(control.frame.width >= ComposerControlStyle.touchTarget, "\(fixture.title) 的 \(name) 宽度应至少 44pt，实际 \(control.frame.width)")
        expect(abs(control.frame.height - first.frame.height) < 0.5,
               "\(fixture.title) 的 \(name) 与同行控件高度应一致：\(control.frame.height) vs \(first.frame.height)")
        print("MEASURE \(fixture.file) \(name) \(control.frame.width)x\(control.frame.height)")
    }
    if fixture.compact, let status = buttons["sessionStatus"], let send = buttons["send"], !status.isHidden, !send.isHidden {
        expect(send.configuration?.title == (fixture.queueMode ? "排队" : "发送"),
               "\(fixture.title) 的发送按钮应保留文字")
        if let statusImage = status.imageView?.frame.height, let sendImage = send.imageView?.frame.height {
            expect(abs(statusImage - sendImage) < 0.5,
                   "\(fixture.title) 的圆环与发送图形高度应一致：\(statusImage) vs \(sendImage)")
        } else {
            expect(false, "\(fixture.title) 的会话状态与发送按钮都应保留图形")
        }
    }
}

func checkNoticeAlignment() {
    let container = UIView(frame: CGRect(x: 0, y: 0, width: 520, height: 150))
    let message = UILabel()
    message.text = "另一个客户端正在控制此会话。草稿可继续编辑，暂不能发送。"
    message.font = .preferredFont(forTextStyle: .footnote)
    message.numberOfLines = 0
    let recovery = UIButton(type: .system)
    ComposerControlStyle.apply(to: recovery)
    recovery.configuration?.title = "重试"
    let notice = UIStackView(arrangedSubviews: [message, recovery])
    notice.alignment = .center
    notice.spacing = 6
    ComposerTextView.alignNoticeWithText(notice)

    let textView = ComposerTextView()
    textView.font = .preferredFont(forTextStyle: .body)
    textView.applyComposerTextInsets()
    textView.placeholder.text = "输入消息"
    textView.updatePlaceholder()

    let column = UIStackView(arrangedSubviews: [notice, textView])
    column.axis = .vertical
    column.spacing = 4
    column.translatesAutoresizingMaskIntoConstraints = false
    container.addSubview(column)
    NSLayoutConstraint.activate([
        column.leadingAnchor.constraint(equalTo: container.leadingAnchor),
        column.trailingAnchor.constraint(equalTo: container.trailingAnchor),
        column.topAnchor.constraint(equalTo: container.topAnchor),
    ])
    container.layoutIfNeeded()
    let noticeTextLeading = message.convert(message.bounds, to: container).minX
    let editorTextLeading = textView.convert(textView.bounds, to: container).minX + ComposerTextView.textLeadingInset
    let placeholderLeading = textView.placeholder.convert(textView.placeholder.bounds, to: container).minX
    print("MEASURE notice-alignment notice=\(noticeTextLeading) editor=\(editorTextLeading) placeholder=\(placeholderLeading)")
    expect(abs(noticeTextLeading - editorTextLeading) < 0.5,
           "控制权提示与输入文字左边应对齐：\(noticeTextLeading) vs \(editorTextLeading)")
    expect(abs(placeholderLeading - editorTextLeading) < 0.5,
           "占位文字与实际输入文字左边应一致：\(placeholderLeading) vs \(editorTextLeading)")
}

func render(_ view: UIView, style: UIUserInterfaceStyle, to url: URL) throws {
    // Dynamic UIColors only resolve through a real trait environment. A
    // command-line Catalyst process has no scene, so host the already laid-out
    // tree in a short-lived offscreen window before rendering its layer.
    let window = UIWindow(frame: CGRect(origin: CGPoint(x: -20_000, y: -20_000), size: view.bounds.size))
    window.overrideUserInterfaceStyle = style
    window.addSubview(view)
    window.isHidden = false
    view.overrideUserInterfaceStyle = style
    view.layoutIfNeeded()
    CATransaction.flush()
    let format = UIGraphicsImageRendererFormat()
    format.scale = 2
    format.opaque = true
    let image = UIGraphicsImageRenderer(size: view.bounds.size, format: format).image { context in
        view.layer.render(in: context.cgContext)
    }
    view.removeFromSuperview()
    guard let data = image.pngData() else { throw NSError(domain: "ComposerControlCheck", code: 1) }
    try data.write(to: url)
}

@main
struct CheckIOSComposerControls {
    static func main() {
        do {
            let output = URL(fileURLWithPath: CommandLine.arguments.dropFirst().first ?? ".work/composer-controls", isDirectory: true)
            try FileManager.default.createDirectory(at: output, withIntermediateDirectories: true)
            let source = try String(contentsOfFile: "app/ios/Sources/Conversation/Composer/ComposerBarView.swift", encoding: .utf8)
            expect(source.contains("ComposerControlPresentation.resolve"), "ComposerBarView 应使用统一控件显隐决策")
            expect(source.contains("ComposerTextView.alignNoticeWithText(notice)"), "ComposerBarView 应用同一个输入文字左边距排布控制权提示")
            let conversationSource = try String(contentsOfFile: "app/ios/Sources/Conversation/ConversationViewController.swift", encoding: .utf8)
            expect(conversationSource.contains("readingArea.bottomAnchor.constraint(equalTo: strip.topAnchor)"),
                   "正文可视区域应在底部 accessory 顶边结束，不能只靠滚动 inset 遮挡")
            expect(!conversationSource.contains("transcript.additionalSafeAreaInsets.bottom"),
                   "正文底部不应再用 additionalSafeAreaInsets 预留遮挡区")
            checkNoticeAlignment()

            var sendWidths: [String: CGFloat] = [:]
            for style in [UIUserInterfaceStyle.light, .dark] {
                let appearance = style == .light ? "light" : "dark"
                let sheet = UIView(frame: CGRect(x: 0, y: 0, width: 860, height: CGFloat(states.count * 64 + 28)))
                sheet.backgroundColor = .systemBackground
                sheet.overrideUserInterfaceStyle = style
                for (index, fixture) in states.enumerated() {
                    let (captureRow, buttons) = controlRow(fixture)
                    captureRow.overrideUserInterfaceStyle = style
                    captureRow.layoutIfNeeded()
                    measure(fixture, buttons)
                    sendWidths[fixture.file] = buttons["send"]?.frame.width
                    let stateURL = output.appendingPathComponent("\(fixture.file)-\(appearance).png")
                    try render(captureRow, style: style, to: stateURL)

                    let (sheetRow, _) = controlRow(fixture)
                    sheetRow.overrideUserInterfaceStyle = style
                    sheetRow.frame.origin = CGPoint(x: 0, y: 28 + index * 64)
                    sheet.addSubview(sheetRow)
                }
                let caption = UILabel(frame: CGRect(x: 18, y: 4, width: 800, height: 20))
                caption.text = style == .light ? "Composer 边界状态（浅色）" : "Composer 边界状态（深色）"
                caption.font = .preferredFont(forTextStyle: .caption1)
                caption.textColor = .secondaryLabel
                sheet.addSubview(caption)
                try render(sheet, style: style, to: output.appendingPathComponent("composer-boundary-states-\(appearance).png"))
            }
            if let running = sendWidths["07-running"], let queued = sendWidths["08-queued"] {
                expect(abs(running - queued) < 8, "发送占位在发送与排队模式间应基本稳定：\(running) vs \(queued)")
            }
            if failures != 0 { exit(1) }
            print("PASS iOS composer controls: \(output.path)")
        } catch {
            FileHandle.standardError.write(Data("FAIL \(error)\n".utf8))
            exit(1)
        }
    }
}
