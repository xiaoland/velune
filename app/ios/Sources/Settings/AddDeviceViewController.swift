import UIKit
import VisionKit
import AVFoundation

final class AddDeviceViewController: DeviceSettingsListController, DataScannerViewControllerDelegate, UITextFieldDelegate {
    private let windowStore: WindowStore
    private let offer = UITextField()
    private var decoded: BindingPairingOfferInfo?
    private var attempt: PairingStatus?
    private var starting = false
    private var failure: String?
    private var pairing: PairingStatus? {
        guard let attempt else { return nil }
        return windowStore.directory.state?.outgoingPairings.first { $0.attemptId == attempt.attemptId } ?? attempt
    }
    private var encoded: String { (offer.text ?? "").trimmingCharacters(in: .whitespacesAndNewlines) }

    init(windowStore: WindowStore) {
        self.windowStore = windowStore
        super.init(nibName: nil, bundle: nil)
        title = L10n.text("添加设备")
    }
    required init?(coder: NSCoder) { fatalError() }
    override func viewDidLoad() {
        super.viewDidLoad()
        navigationItem.leftBarButtonItem = UIBarButtonItem.cancel(UIAction { [weak self] _ in self?.cancel() })
        offer.placeholder = L10n.text("粘贴设备邀请")
        offer.autocorrectionType = .no
        offer.autocapitalizationType = .none
        offer.clearButtonMode = .whileEditing
        offer.returnKeyType = .done
        offer.delegate = self
        offer.addTarget(self, action: #selector(inputChanged), for: .editingChanged)
        windowStore.objectWillChange.sink { [weak self] in self?.scheduleRefresh() }.store(in: &subscriptions)
        refreshRows()
    }
    func textFieldShouldReturn(_ textField: UITextField) -> Bool {
        textField.resignFirstResponder()
        if decoded == nil { select("decode") }
        return false
    }
    @objc private func inputChanged() {
        decoded = nil
        failure = nil
        refreshRows()
    }
    override func refreshRows() {
        if pairing?.phase == .granted {
            dismiss(animated: true)
            return
        }
        super.refreshRows()
    }
    override func sections() -> [(String, [Row])] {
        var sections: [(String, [Row])] = []
        if let failure { sections.append((L10n.text("无法配对"), [Row(id: "failure", title: failure)])) }
        if let pairing {
            var rows: [Row] = []
            if let code = pairing.verificationCode {
                let help = L10n.text("核对两端数字，并在发出邀请的设备上允许配对。")
                rows.append(Row(id: "code", title: "\(code.prefix(4)) \(code.suffix(4))", detail: help))
            }
            let status: String
            switch pairing.phase {
            case .awaitingReady: status = L10n.text("正在连接")
            case .awaitingApproval: status = L10n.text("等待来源设备允许")
            case .granted: status = L10n.text("已配对")
            case .rejected: status = L10n.text("对方已拒绝")
            case .expired: status = L10n.text("邀请已过期")
            case .disconnected: status = L10n.text("连接已断开")
            }
            rows.append(Row(id: "phase", title: status))
            if [.rejected, .expired, .disconnected].contains(pairing.phase) { rows.append(Row(id: "again", title: L10n.text("重新输入邀请"))) }
            sections.append((pairing.name, rows))
        } else if starting {
            sections.append((L10n.text("配对"), [Row(id: "starting", title: L10n.text("正在连接…"))]))
        } else {
            sections.append((L10n.text("设备邀请"), [Row(id: "input", title: ""), Row(id: "scan", title: L10n.text("扫描二维码"), symbol: "qrcode.viewfinder"), Row(id: "note", title: L10n.text("如果对方使用需要认证的中继，请先在本机连接设置添加对应访问令牌。邀请不包含中继令牌。"))]))
            if let decoded {
                sections.append((L10n.text("连接设备"), [Row(id: "name", title: decoded.name), Row(id: "begin", title: L10n.text("连接"))]))
            } else {
                sections.append((L10n.text("配对"), [Row(id: "decode", title: L10n.text("读取邀请"), enabled: !encoded.isEmpty)]))
            }
        }
        return sections
    }
    override func field(for id: String) -> UITextField? { id == "input" ? offer : nil }
    override func configureField(_ id: String, cell: UICollectionViewListCell, accessories: inout [UICellAccessory]) {
        guard id == "input" else { return }
        let paste = UIPasteControl(configuration: .init())
        paste.target = offer
        accessories.append(.customView(configuration: .init(customView: paste, placement: .trailing())))
    }
    override func select(_ id: String) {
        switch id {
        case "decode":
            guard !encoded.isEmpty else { return }
            do { decoded = try decodeRemoteOffer(encoded: encoded); failure = nil }
            catch { failure = mobileError(error) }
        case "scan":
            Task { await scan() }
        case "again":
            attempt = nil
            decoded = nil
            offer.text = ""
            navigationController?.isModalInPresentation = false
        case "begin":
            let invitation = encoded
            starting = true
            navigationController?.isModalInPresentation = true
            navigationItem.leftBarButtonItem?.isEnabled = false
            Task {
                do {
                    let status = try await windowStore.client.service { try $0.beginPairing(encoded: invitation) }
                    attempt = status
                    await windowStore.directory.refresh()
                } catch {
                    failure = mobileError(error)
                    navigationController?.isModalInPresentation = false
                }
                starting = false
                navigationItem.leftBarButtonItem?.isEnabled = true
                refreshRows()
            }
        default: return
        }
        refreshRows()
    }
    private func cancel() {
        if let pairingPeer = attempt?.peerId {
            windowStore.perform { client in _ = try await client.service { try $0.cancelPairing(peerId: pairingPeer) } }
        }
        dismiss(animated: true)
    }
    private func scan() async {
        guard await AVCaptureDevice.requestAccess(for: .video), DataScannerViewController.isSupported, DataScannerViewController.isAvailable else {
            failure = L10n.text("无法使用相机，请在系统设置允许相机访问，或粘贴邀请。")
            refreshRows()
            return
        }
        let scanner = DataScannerViewController(recognizedDataTypes: [.barcode(symbologies: [.qr])], isHighlightingEnabled: true)
        scanner.delegate = self
        scanner.title = L10n.text("扫描邀请")
        scanner.navigationItem.rightBarButtonItem = UIBarButtonItem.cancel(UIAction { [weak scanner] _ in
            scanner?.stopScanning()
            scanner?.dismiss(animated: true)
        })
        present(UINavigationController(rootViewController: scanner), animated: true) {
            do { try scanner.startScanning() }
            catch { self.scannerFailed(scanner, error: error) }
        }
    }
    func dataScanner(_ dataScanner: DataScannerViewController, didBecomeUnavailableWithError error: DataScannerViewController.ScanningUnavailable) {
        scannerFailed(dataScanner, error: error)
    }
    private func scannerFailed(_ scanner: DataScannerViewController, error: Error) {
        scanner.stopScanning()
        scanner.dismiss(animated: true)
        failure = mobileError(error)
        refreshRows()
    }
    func dataScanner(_ scanner: DataScannerViewController, didAdd addedItems: [RecognizedItem], allItems: [RecognizedItem]) {
        for case .barcode(let barcode) in addedItems {
            guard let text = barcode.payloadStringValue else { continue }
            scanner.stopScanning()
            scanner.dismiss(animated: true)
            offer.text = text
            inputChanged()
            return
        }
    }
}
