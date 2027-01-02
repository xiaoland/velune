#if VELUNE_DEV_CHECKS
import AppKit
import VeluneBindings

/// Only the wire is simulated. The Mac uses its regular credential fields, controller and isolated saved settings.
@MainActor func checkRemoteTelemetry(_ state: RemoteServiceSnapshot, home: URL, capture: (RemoteTelemetryController, String) -> Void) {
    let transport = Transport(stateDirectory: home, resourcesDirectory: Bundle.main.resourceURL!)
    let store = DeviceStore(transport: transport)
    defer { withExtendedLifetime(store) {} }
    let hub = DeviceHub(local: transport)
    hub.localStore = store
    let remote = TelemetryEndpointFixture(noHandle: .init())
    hub.installForCheck(state, remoteEndpoint: remote)
    let owner = try! transport.telemetryCoordinator()
    let localProfile = TelemetryProfile(endpoint: "https://local.invalid:4317", headers: ["authorization": "fixture-local"], sampleRatio: 0.25)
    let local = try! owner.saveSettings(revision: owner.binding.savedSettings().revision, preference: .off, profile: localProfile)
    let sheet = RemoteTelemetryController(hub: hub)
    let view = sheet.view
    func button(_ name: String) -> NSButton? { nativeCheckButton(view, L10n.text(name)) }
    func field<T: NSControl>(_ label: String, as type: T.Type) -> T? {
        nativeCheckViews(view).compactMap { $0 as? T }.first { $0.accessibilityLabel() == L10n.text(label) }
    }
    func wait(_ ready: () -> Bool, line: UInt = #line) {
        let deadline = Date().addingTimeInterval(5)
        while !ready(), Date() < deadline { RunLoop.main.run(until: Date().addingTimeInterval(0.01)) }
        precondition(ready(), "设备遥测没有达到预期状态", line: line)
    }
    let picker = field("目标设备", as: NSPopUpButton.self)!
    precondition(picker.itemTitles == [L10n.text("选择设备"), "Test iPad", "Remote"])
    nativeCheckChoose(picker, title: "Remote")
    wait { remote.readStarted }
    nativeCheckChoose(picker, title: "Test iPad")
    wait { button("推送本机配置…")?.isEnabled == true }
    remote.release.signal()
    wait { remote.readFinished }
    RunLoop.main.run(until: Date().addingTimeInterval(0.03))
    precondition(picker.titleOfSelectedItem == "Test iPad" && button("复制到本机…")?.isEnabled == false)
    let preference = field("遥测", as: NSPopUpButton.self)!
    nativeCheckChoose(preference, title: L10n.text("开"))
    precondition(button("连接与认证")?.isAccessibilityExpanded() == true && button("保存到设备…")?.isEnabled == false)
    nativeCheckChoose(preference, title: L10n.text("未设置"))
    nativeCheckClick(button("连接与认证"))
    var confirmation: (() -> Void)?
    var notice = ""
    sheet.confirm = { _, title, detail, _, perform in
        notice = title + detail
        precondition(!notice.contains("fixture-"))
        confirmation = perform
    }
    func accept(_ action: String, line: UInt = #line) {
        confirmation = nil
        nativeCheckClick(button(action), line: line)
        wait({ confirmation != nil }, line: line)
        precondition(notice.contains("Test iPad"), line: line)
        confirmation!()
        wait({ button("推送本机配置…")?.isEnabled == true }, line: line)
    }
    accept("推送本机配置…")
    precondition(notice.contains(localProfile.endpoint) && notice.contains("25%") && notice.contains(L10n.text("已配置认证")))
    precondition(remote.current.profile == localProfile && remote.current.preference == .off)
    precondition(nativeCheckText(in: view).contains(L10n.text("已保存，尚未生效。请重新读取以确认状态。")))
    precondition(button("保存到设备…") == nil && button("完成") != nil)
    capture(sheet, "light")
    nativeCheckClick(button("连接与认证"))
    let address = field("OTLP/gRPC 地址", as: NSTextField.self)!
    let authentication = field("Metadata 值", as: NSSecureTextField.self)!
    let rate = field("新链路采样率", as: NSSlider.self)!
    precondition(address.stringValue == localProfile.endpoint && authentication.stringValue == "fixture-local")
    let edited = TelemetryProfile(endpoint: "https://remote.invalid:4317", headers: ["authorization": "fixture-remote"], sampleRatio: 0.75)
    nativeCheckChoose(preference, title: L10n.text("开"))
    nativeCheckEdit(address, value: edited.endpoint)
    nativeCheckEdit(authentication, value: "fixture-remote")
    rate.doubleValue = edited.sampleRatio
    nativeCheckClick(rate)
    capture(sheet, "editing")
    confirmation = nil
    nativeCheckClick(button("取消"))
    precondition(confirmation != nil && notice.contains(L10n.text("放弃未保存的修改？")))
    precondition(address.stringValue == edited.endpoint && remote.current.profile == localProfile)
    accept("保存到设备…")
    precondition(remote.current.profile == edited && remote.current.preference == .on)
    precondition(try! owner.binding.savedSettings() == local)
    accept("复制到本机…")
    let copied = try! owner.binding.savedSettings()
    precondition(copied.preference == .off && copied.profile == edited)

    // The peer saved another change while this form was still open.
    let newer = try! remote.updateTelemetrySettings(peerId: "synthetic-ipad", expectedRevision: remote.current.revision,
                                                    preference: .off, profile: localProfile)
    nativeCheckEdit(address, value: "https://unsaved.invalid:4317")
    accept("保存到设备…")
    precondition(remote.current == newer && address.stringValue == "https://unsaved.invalid:4317")
    confirmation = nil
    nativeCheckClick(button("重新读取"))
    precondition(confirmation != nil && address.stringValue == "https://unsaved.invalid:4317")
    confirmation!()
    wait { address.isEnabled && address.stringValue == localProfile.endpoint }
    precondition(preference.titleOfSelectedItem == L10n.text("关"))

    // A queued confirmation must lose its authority when the selected peer leaves the trust group.
    confirmation = nil
    nativeCheckEdit(address, value: edited.endpoint)
    nativeCheckClick(button("保存到设备…"))
    precondition(confirmation != nil)
    var revoked = state
    revoked.members.removeAll { $0.peerId == "synthetic-ipad" }
    hub.installForCheck(revoked)
    confirmation!()
    precondition(picker.indexOfSelectedItem == 0 && address.stringValue.isEmpty && button("保存到设备…") == nil)
    precondition(remote.current == newer)
}

private final class TelemetryEndpointFixture: VeluneRemoteEndpoint, @unchecked Sendable {
    private let lock = NSLock()
    private var selected = TelemetrySettings(revision: 8, preference: .unset, profile: nil, applied: true)
    private var phase = 0
    let release = DispatchSemaphore(value: 0)
    var readStarted: Bool { lock.withLock { phase == 1 } }
    var readFinished: Bool { lock.withLock { phase == 2 } }
    var current: TelemetrySettings { lock.withLock { selected } }

    override func readTelemetrySettings(peerId: String) throws -> TelemetrySettings {
        if peerId == "member-only" {
            lock.withLock { phase = 1 }
            precondition(release.wait(timeout: .now() + .seconds(5)) == .success)
            lock.withLock { phase = 2 }
            return TelemetrySettings(revision: 12, preference: .off, profile: TelemetryProfile(
                endpoint: "https://other.invalid:4317", headers: [:], sampleRatio: 1), applied: true)
        }
        precondition(peerId == "synthetic-ipad")
        return current
    }

    override func updateTelemetrySettings(peerId: String, expectedRevision: UInt64, preference: TelemetryPreference,
                                          profile: TelemetryProfile?) throws -> TelemetrySettings {
        precondition(peerId == "synthetic-ipad")
        return try lock.withLock {
            guard selected.revision == expectedRevision else { throw TelemetryClientError("fixture-revision-conflict") }
            selected = TelemetrySettings(revision: expectedRevision + 1, preference: preference, profile: profile, applied: false)
            return selected
        }
    }
}
#endif
