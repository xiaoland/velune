#if VELUNE_DEV_CHECKS
import AppKit

@MainActor
enum EnvironmentCheckUI {
    static func host(_ controller: NSViewController, width: CGFloat? = nil, height: CGFloat? = nil) -> (NSView, NSWindow) {
        if let sheet = controller as? EnvironmentSheetController, sheet.onDismiss == nil { sheet.onDismiss = {} }
        let size = controller.preferredContentSize
        let frame = NSRect(x: 0, y: 0, width: width ?? size.width, height: height ?? size.height)
        let window = NSWindow(contentRect: frame, styleMask: [.borderless], backing: .buffered, defer: false)
        window.contentViewController = controller
        window.setContentSize(frame.size)
        controller.view.layoutSubtreeIfNeeded()
        return (controller.view, window)
    }

    static func captureContent(_ view: NSView, to url: URL) throws {
        view.wantsLayer = true
        view.layoutSubtreeIfNeeded()
        let bitmap = view.bitmapImageRepForCachingDisplay(in: view.bounds)!
        view.effectiveAppearance.performAsCurrentDrawingAppearance {
            view.layer?.backgroundColor = NSColor.windowBackgroundColor.cgColor
            view.cacheDisplay(in: view.bounds, to: bitmap)
        }
        try bitmap.representation(using: .png, properties: [:])!.write(to: url)
    }

    static func find<T: NSView>(_ type: T.Type, in root: NSView, _ matches: (T) -> Bool) -> T? {
        nativeCheckViews(root).compactMap { $0 as? T }.first { !$0.isHiddenOrHasHiddenAncestor && matches($0) }
    }

    static func button(_ titleOrID: String, in root: NSView) -> NSButton? {
        find(NSButton.self, in: root) { $0.title == titleOrID || $0.accessibilityIdentifier() == titleOrID }
    }

    static func click(_ titleOrID: String, in root: NSView) {
        guard let button = button(titleOrID, in: root), button.isEnabled else {
            preconditionFailure("按钮不可用：\(titleOrID)")
        }
        button.performClick(nil)
    }

    static func popup(_ titleOrID: String, in root: NSView) -> NSPopUpButton? {
        find(NSPopUpButton.self, in: root) {
            $0.accessibilityIdentifier() == titleOrID || $0.accessibilityLabel() == titleOrID
        }
    }

    static func select(_ titleOrID: String, _ option: String, in root: NSView) {
        guard let menu = popup(titleOrID, in: root), menu.isEnabled,
              let item = menu.itemTitles.firstIndex(where: { $0 == option || $0.hasPrefix(option + "（") }) else {
            let actual = popup(titleOrID, in: root)
            preconditionFailure("选项不可用：\(titleOrID) / \(option)，可用 \(actual?.isEnabled == true)，选项 \(actual?.itemTitles ?? [])")
        }
        menu.selectItem(at: item)
        nativeCheckClick(menu)
    }

    static func field(_ titleOrID: String, in root: NSView) -> NSTextField? {
        find(NSTextField.self, in: root) {
            $0.isEditable && ($0.accessibilityIdentifier() == titleOrID || $0.accessibilityLabel() == titleOrID)
        }
    }

    static func enter(_ titleOrID: String, _ value: String, in root: NSView) {
        nativeCheckEdit(field(titleOrID, in: root), value: value)
    }

    static func enterMultiline(_ id: String, _ value: String, in root: NSView) {
        let text = find(NSTextView.self, in: root) { $0.accessibilityIdentifier() == id }!
        precondition(text.isEditable)
        text.string = value
        text.delegate?.textDidChange?(Notification(name: NSText.didChangeNotification, object: text))
    }
}
#endif
