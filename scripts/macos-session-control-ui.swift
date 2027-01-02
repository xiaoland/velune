import AppKit
import ApplicationServices
import Vision

func attr(_ e: AXUIElement, _ name: String) -> CFTypeRef? {
    var result: CFTypeRef?
    return AXUIElementCopyAttributeValue(e, name as CFString, &result) == .success ? result : nil
}
func string(_ e: AXUIElement, _ name: String) -> String {
    attr(e, name).map { String(describing: $0) } ?? ""
}
func point(_ e: AXUIElement) -> CGPoint? {
    guard let p = attr(e, "AXPosition"), let s = attr(e, "AXSize"),
          CFGetTypeID(p) == AXValueGetTypeID(), CFGetTypeID(s) == AXValueGetTypeID() else { return nil }
    var pos = CGPoint.zero
    var size = CGSize.zero
    AXValueGetValue(p as! AXValue, .cgPoint, &pos)
    AXValueGetValue(s as! AXValue, .cgSize, &size)
    return CGPoint(x: pos.x + size.width / 2, y: pos.y + size.height / 2)
}
func walk(_ e: AXUIElement, _ depth: Int = 0) -> [AXUIElement] {
    if depth > 24 { return [] }
    var nodes = [e]
    for c in attr(e, "AXChildren") as? [AXUIElement] ?? [] { nodes += walk(c, depth + 1) }
    return nodes
}
func click(_ p: CGPoint, right: Bool) {
    let button: CGMouseButton = right ? .right : .left
    for type: CGEventType in [right ? .rightMouseDown : .leftMouseDown, right ? .rightMouseUp : .leftMouseUp] {
        let event = CGEvent(mouseEventSource: nil, mouseType: type, mouseCursorPosition: p, mouseButton: button)
        event?.setIntegerValueField(.mouseEventClickState, value: 1)
        event?.post(tap: .cghidEventTap)
        usleep(100000)
    }
}
let args = CommandLine.arguments
if args[2] == "allow-network-screenshot" || args[2] == "screen-text" {
    let request = VNRecognizeTextRequest()
    request.recognitionLevel = .accurate
    try VNImageRequestHandler(url: URL(fileURLWithPath: args[3]), options: [:]).perform([request])
    let recognized = (request.results ?? []).compactMap { observation in
        observation.topCandidates(1).first.map { ($0.string, observation.boundingBox) }
    }
    let text = recognized.map { $0.0 }.joined(separator: " ")
    print(text)
    let network = args[2] == "allow-network-screenshot"
    let title = network ? "Allow" : args[4]
    guard !network || text.localizedCaseInsensitiveContains("devices on local networks") else { exit(2) }
    let matches = recognized.filter { $0.0.trimmingCharacters(in: .whitespacesAndNewlines).caseInsensitiveCompare(title) == .orderedSame }
    guard matches.count == 1, let button = matches.first else { exit(2) }
    let screen = CGDisplayBounds(CGMainDisplayID())
    let point = CGPoint(x: screen.minX + button.1.midX * screen.width,
                        y: screen.minY + (1 - button.1.midY) * screen.height)
    print("visible \(title) at \(point)")
    if !network && args.count > 5 && args[5] == "hover" {
        CGEvent(mouseEventSource: nil, mouseType: .mouseMoved, mouseCursorPosition: point, mouseButton: .left)?.post(tap: .cghidEventTap)
    } else {
        click(point, right: false)
    }
    exit(0)
}
let pid = args[1] == "front" ? NSWorkspace.shared.frontmostApplication!.processIdentifier : Int32(args[1])!
let app = AXUIElementCreateApplication(pid)
let running = NSRunningApplication(processIdentifier: pid)
print("AX trusted=\(AXIsProcessTrusted()) front=\(NSWorkspace.shared.frontmostApplication?.processIdentifier ?? -1)")
if args[2] == "activate" {
    print("activate=\(running?.activate(options: [.activateIgnoringOtherApps]) ?? false)")
    exit(0)
}
if args[2] == "coordinate" {
    click(CGPoint(x: Double(args[3])!, y: Double(args[4])!), right: args[5] == "right")
    exit(0)
}
if ["escape", "paste", "open-selected"].contains(args[2]) {
    if args[2] == "paste" {
        NSPasteboard.general.clearContents()
        NSPasteboard.general.setString(args[3], forType: .string)
    }
    let key: CGKeyCode = args[2] == "paste" ? 9 : (args[2] == "open-selected" ? 125 : 53)
    for down in [true, false] {
        let event = CGEvent(keyboardEventSource: nil, virtualKey: key, keyDown: down)
        if args[2] != "escape" { event?.flags = .maskCommand }
        event?.post(tap: .cghidEventTap)
        usleep(100000)
    }
    exit(0)
}
let nodes = walk(app)
if args[2] == "allow-local-network" {
    let descriptions = nodes.map { string($0,"AXTitle") + " " + string($0,"AXValue") + " " + string($0,"AXDescription") }
    print(descriptions.joined(separator: "\n"))
    guard descriptions.joined(separator: " ").contains("local networks"),
          let button = nodes.first(where: { string($0,"AXRole") == "AXButton" && string($0,"AXTitle") == "Allow" }),
          let p = point(button) else { exit(2) }
    click(p, right: false)
    exit(0)
}
for e in nodes {
    print([string(e,"AXRole"), string(e,"AXTitle"), string(e,"AXDescription"), string(e,"AXIdentifier"), string(e,"AXValue"), point(e).map { "\($0.x),\($0.y)" } ?? "", string(e,"AXEnabled"), string(e,"AXEditable")].joined(separator: "\t"))
}
if args[2] == "dump" { exit(0) }
let candidates = nodes.filter { e in
    guard let p = point(e), p.x > 0, p.y > 0, p.y < CGFloat(CGDisplayPixelsHigh(CGMainDisplayID())) else { return false }
    if args[2] == "menu" { return string(e,"AXRole") == "AXMenuBarItem" && string(e,"AXTitle") == args[3] }
    if args[2] == "item" || args[2] == "hover" { return string(e,"AXRole") == "AXMenuItem" && string(e,"AXTitle") == args[3] }
    if args[2] == "input" { return string(e,"AXRole") == "AXTextArea" && string(e,"AXDescription") == args[3] }
    if args[2] == "row" {
        return string(e,"AXIdentifier") == "session-list-row" && string(e,"AXDescription").contains(args[3])
    }
    return ["AXTitle","AXDescription","AXIdentifier","AXValue"].contains { string(e,$0).contains(args[3]) }
}
guard let target = candidates.last, let p = point(target) else { exit(2) }
print("click \(p)")
if args[2] == "hover" {
    CGEvent(mouseEventSource: nil, mouseType: .mouseMoved, mouseCursorPosition: p, mouseButton: .left)?.post(tap: .cghidEventTap)
} else {
    click(p, right: args[2] == "right")
}
