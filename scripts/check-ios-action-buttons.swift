import SwiftUI
import UIKit

// Only the source-language accessibility labels are needed in this fixture.
enum L10n {
    static func text(_ source: String) -> String { source }
    static func text(_ source: String, _ value: String) -> String { source.replacingOccurrences(of: "{value}", with: value) }
}

// The real dock header and its buttons, without a connected workspace.
enum WorkspaceCommand {
    case sidebarActions
    var title: String { "会话操作" }
}
enum ToolWindowKind: String {
    case sessions, backgroundTasks, composer
    var title: String { "会话列表" }
}
@MainActor final class WorkspaceController {
    enum Place { case builtIn }
    struct Layout {
        var tools: Self { self }
        func toggle(_ kind: ToolWindowKind) {}
    }
    var windowStore: WorkspaceController { self }
    func mutate(_ update: (Layout) -> Void) {}
    func positionMenu(for kind: ToolWindowKind) -> UIMenu { UIMenu(children: []) }
    func moveTool(_ kind: ToolWindowKind, to place: Place) {}
}

/// Render the app's hosted UIKit controls. No session, pairing, app launch or simulator.
@main @MainActor
struct CheckActionButtons {
    private static var failures = [String]()
    private static func check(_ good: Bool, _ message: String) {
        if !good { failures.append(message) }
    }

    static func main() throws {
        let output = CommandLine.arguments.dropFirst().first.map { URL(fileURLWithPath: $0, isDirectory: true) }
        if let output { try FileManager.default.createDirectory(at: output, withIntermediateDirectories: true) }
        checkWorkspaceHover()
        try checkSidebar(output: output)
        checkSplitPreference()
        let menu = try render("normal", hover: true, output: output)
        let resting = try render("rest", hover: false, output: output)
        check(menu != nil && menu == resting, "The permanent menu moved when hovering")
        for failure in failures { print("FAIL", failure) }
        if !failures.isEmpty { exit(1) }
        print("PASS sidebar alignment, split preference, workspace pointer paths and message action geometry")
    }

    static func checkSplitPreference() {
        let suite = "app.velune.test.\(UUID())"
        let defaults = UserDefaults(suiteName: suite)!
        defer { defaults.removePersistentDomain(forName: suite) }
        let settings = WorkspaceToolbarSettings(defaults: defaults)
        check(!settings.showsSplit, "Split should be hidden on first launch")
        var visibility: [Bool] = []
        let observation = settings.$showsSplit.sink { visibility.append($0) }
        settings.showsSplit = true
        let reopened = WorkspaceToolbarSettings(defaults: defaults)
        check(reopened.showsSplit, "Split choice was lost when reopening a window")
        settings.showsSplit = false
        check(visibility == [false, true, false], "An existing workspace missed a change to Split")
        observation.cancel()
    }

    static func checkSidebar(output: URL?) throws {
        let controls = SidebarDockControls(searchChanged: { _ in }, performPrimary: {})
        let owner = WorkspaceController()
        let header = ToolHeaderView(kind: .sessions, controller: owner, primary: controls.primary,
                                    menuButton: controls.options, menuItems: { [] })
        let surface = UIWindow(frame: CGRect(x: 0, y: 0, width: 520, height: 50))
        surface.addSubview(header)
        defer { withExtendedLifetime((surface, owner)) {} }
        let format = UIGraphicsImageRendererFormat()
        format.scale = 2
        for (name, width, selecting, filter) in [
            ("normal", 360, false, nil), ("active", 520, false, "Android Phone"),
            ("batch", 260, true, nil), ("restored", 260, false, nil),
        ] {
            controls.update(canCreate: true, selecting: selecting, filterValue: filter)
            header.frame = CGRect(x: 0, y: 0, width: width, height: 50)
            header.setNeedsLayout()
            header.layoutIfNeeded()
            let image = UIGraphicsImageRenderer(bounds: header.bounds, format: format).image {
                header.layer.render(in: $0.cgContext)
            }
            if let output { try image.pngData()!.write(to: output.appendingPathComponent("sidebar-\(name)-\(width).png")) }
            let pixels = Ink(image)
            let targets = buttons(in: header).filter { !$0.isHidden }.map { $0.convert($0.bounds, to: header) }
                .sorted { $0.minX < $1.minX }
            let strokes = targets.compactMap { pixels.bounds(in: $0) }
            print(name, "targets", targets, "visible centers", strokes.map(\.midY))
            guard targets.count == 3, strokes.count == 3 else {
                failures.append("\(name) expected three visible sidebar actions")
                continue
            }
            for (index, target) in targets.enumerated() {
                check(target.size == CGSize(width: 44, height: 44) && target.midY == header.bounds.midY,
                      "\(name) changed sidebar hit area or center")
                if index > 0 {
                    check(target.minX == targets[index - 1].maxX, "\(name) gap between sidebar actions")
                }
                check(abs(strokes[index].midY - target.midY) <= 0.5, "\(name) sidebar glyph \(index) off center")
            }
            let vertical = strokes.map(\.midY)
            check(vertical.max()! - vertical.min()! <= 0.5, "\(name) sidebar symbols no longer line up")
        }
    }

    static func checkWorkspaceHover() {
        let surface = UIWindow(frame: CGRect(x: 0, y: 0, width: 80, height: 80))
        let button = UIButton(type: .system)
        surface.addSubview(button)
        defer { withExtendedLifetime(surface) {} }
        button.useWorkspaceIconHover()
        for (width, height) in [(38, 50), (30, 50), (28, 28), (44, 44)] {
            button.frame = CGRect(x: 0, y: 0, width: width, height: height)
            let bounds = button.bounds
            let proposed = UIPointerEffect.highlight(UITargetedPreview(view: button))
            let style = button.pointerStyleProvider?(button, proposed, .roundedRect(bounds))
            check(button.isPointerInteractionEnabled && style != nil, "No pointer interaction at \(bounds.size)")
            // Inspect the effect supplied to UIKit, before conversion to an opaque style.
            guard case .hover(let preview, _, let shadow, let scaled) = button.workspaceIconHover,
                  let path = preview.parameters.visiblePath else {
                failures.append("Missing hover path at \(bounds.size)")
                continue
            }
            let r = path.bounds
            check(!shadow && !scaled && bounds.contains(r) && r.midX == bounds.midX && r.midY == bounds.midY,
                  "Hover escaped its button at \(bounds.size)")
            check(r.width == min(34, bounds.width, bounds.height) && r.width == r.height &&
                  path.contains(CGPoint(x: r.maxX - 1, y: r.minY + 5)) &&
                  !path.contains(CGPoint(x: r.maxX - 1, y: r.minY + 1)),
                  "Expected a rounded square at \(bounds.size)")
        }
    }

    static func buttons(in view: UIView) -> [UIButton] {
        if let button = view as? UIButton { return [button] }
        return view.subviews.flatMap { buttons(in: $0) }
    }

    static func render(_ name: String, hover: Bool, output: URL?) throws -> CGRect? {
        let interaction = TranscriptPointerHover()
        interaction.inside = hover
        var actions = [String]()
        let clock = Calendar.current.date(bySettingHour: 10, minute: 24, second: 0, of: .now)!
        let time = Int64(clock.timeIntervalSince1970 * 1000)
        let rows = VStack(spacing: 12) {
            MessageActionRow(timestamp: time, copy: { actions.append("user copy") }, visible: false,
                             menu: { [UIAction(title: "编辑消息") { _ in }] })
                .frame(maxWidth: .infinity, alignment: .trailing)
            MessageActionRow(timestamp: time, copy: { actions.append("reply copy") },
                             fork: { actions.append("fork") }, details: { actions.append("details") }, visible: false)
                .frame(maxWidth: .infinity, alignment: .leading)
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 6)
        .environment(\.transcriptPointerHover, interaction)
        let host = UIHostingController(rootView: rows)
        let view = host.view!
        view.backgroundColor = .white
        let size = host.sizeThatFits(in: CGSize(width: 320, height: 400))
        view.frame = CGRect(x: 0, y: 0, width: 320, height: ceil(size.height))
        let surface = UIWindow(frame: host.view.frame)
        surface.addSubview(host.view)
        host.beginAppearanceTransition(true, animated: false)
        host.endAppearanceTransition()
        surface.setNeedsLayout()
        surface.layoutIfNeeded()
        host.view.setNeedsLayout()
        host.view.layoutIfNeeded()
        CATransaction.flush()
        defer { withExtendedLifetime(surface) {} }
        view.setNeedsLayout()
        view.layoutIfNeeded()
        let format = UIGraphicsImageRendererFormat()
        format.scale = 2
        format.opaque = true
        let image = UIGraphicsImageRenderer(bounds: view.bounds, format: format).image { context in
            view.layer.render(in: context.cgContext)
        }
        if let output { try image.pngData()!.write(to: output.appendingPathComponent(name + ".png")) }
        let pixels = Ink(image)
        let found = buttons(in: view).sorted { lhs, rhs in
            let a = lhs.convert(lhs.bounds, to: view)
            let b = rhs.convert(rhs.bounds, to: view)
            return abs(a.midY - b.midY) < 1 ? a.minX < b.minX : a.midY < b.midY
        }
        var menu: CGRect?
        var shapes = [CGRect]()
        let symbols = hover ? ["doc.on.doc", "ellipsis.circle", "doc.on.doc", "arrow.triangle.branch", "info.circle"] : ["ellipsis.circle"]
        for button in found {
            let label = button.accessibilityLabel ?? "unnamed"
            let box = button.convert(button.bounds, to: view)
            let ink = pixels.bounds(in: box)
            let point = CGPoint(x: box.midX, y: box.midY)
            let hit = view.hitTest(point, with: nil)?.isDescendant(of: button) == true
            let permanent = button.showsMenuAsPrimaryAction
            if permanent { menu = box }
            if !hover && !permanent {
                check(ink == nil && !hit, "An invisible action intercepts taps or leaves marks")
                continue
            }
            check(hit && box.width >= 29 && box.height >= 25, "\(name) \(label) lost its hit area")
            guard let ink else { failures.append("\(name) \(label) missing symbol"); continue }
            print(name, label, "target", box, "ink", ink)
            guard shapes.count < symbols.count, let reference = captionSize(symbols[shapes.count], format: format) else {
                failures.append("\(name) \(label) unexpected action or missing reference")
                continue
            }
            check(abs(ink.width - reference.width) <= 1 && abs(ink.height - reference.height) <= 1,
                  "\(name) \(label) expected caption-sized ink \(reference), found \(ink.size)")
            check(abs(ink.midY - box.midY) <= 1.5 && abs(ink.midX - box.midX) <= 1.5,
                  "\(name) \(label) off center")
            shapes.append(ink)
            if !permanent { button.sendActions(for: .touchUpInside) }
        }
        check(shapes.count == symbols.count, "\(name) incorrect number of visible actions")
        if hover {
            check(actions == ["user copy", "reply copy", "fork", "details"], "\(name) missing or wrong action")
            if shapes.count == 5 {
                check(abs(shapes[0].height - shapes[2].height) <= 1 && abs(shapes[0].width - shapes[2].width) <= 1,
                      "\(name) copy symbols differ")
                for i in [2, 3] {
                    check(abs(shapes[i+1].midX - shapes[i].midX - 30) <= 1, "Turn action spacing changed")
                }
                check(abs(shapes[1].midX - shapes[0].midX - 33) <= 1, "User action spacing changed")
            }
        }
        return menu
    }

    // A button can apply a larger symbol scale even with the right text style.
    // Compare the same SF Symbol outside the button, with the same rasterizer.
    static func captionSize(_ symbol: String, format: UIGraphicsImageRendererFormat) -> CGSize? {
        let config = UIImage.SymbolConfiguration(textStyle: .caption1)
        guard let glyph = UIImage(systemName: symbol, withConfiguration: config) else { return nil }
        let box = CGRect(origin: .zero, size: glyph.size)
        let image = UIGraphicsImageRenderer(bounds: box, format: format).image { context in
            UIColor.white.setFill()
            context.fill(box)
            glyph.withTintColor(.secondaryLabel).draw(at: .zero)
        }
        return Ink(image).bounds(in: box)?.size
    }

    /// Measure visible strokes on the white fixture, ignoring image padding.
    struct Ink {
        let width: Int
        let height: Int
        let scale: CGFloat
        let bytes: [UInt8]

        init(_ image: UIImage) {
            let cg = image.cgImage!
            width = cg.width
            height = cg.height
            scale = image.scale
            let context = CGContext(data: nil, width: cg.width, height: cg.height,
                                    bitsPerComponent: 8, bytesPerRow: cg.width,
                                    space: CGColorSpaceCreateDeviceGray(), bitmapInfo: CGImageAlphaInfo.none.rawValue)!
            context.draw(cg, in: CGRect(origin: .zero, size: CGSize(width: cg.width, height: cg.height)))
            let buffer = context.data!.assumingMemoryBound(to: UInt8.self)
            bytes = Array(UnsafeBufferPointer(start: buffer, count: cg.width * cg.height))
        }

        func bounds(in rect: CGRect) -> CGRect? {
            let region = rect.applying(CGAffineTransform(scaleX: scale, y: scale)).integral
                .intersection(CGRect(x: 0, y: 0, width: width, height: height))
            guard !region.isEmpty else { return nil }
            var ink = CGRect.null
            for y in Int(region.minY)..<Int(region.maxY) {
                for x in Int(region.minX)..<Int(region.maxX) where bytes[y * width + x] < 224 {
                    ink = ink.union(CGRect(x: x, y: y, width: 1, height: 1))
                }
            }
            return ink.isNull ? nil : ink.applying(CGAffineTransform(scaleX: 1 / scale, y: 1 / scale))
        }
    }
}
