#if DEBUG
import SwiftUI

struct ComposerQuotaPreview: UIViewControllerRepresentable {
    func makeUIViewController(context: Context) -> UINavigationController {
        if let issue = Self.measurementIssue() {
            // A collection view throws an Objective-C exception for an invalid fitting height.
            // Report the bad measurement before giving the cell to the collection view.
            let controller = UIViewController()
            controller.title = issue
            Acceptance.log(issue)
            return UINavigationController(rootViewController: controller)
        }
        if Acceptance.enabled { Acceptance.log("PASS quota rows at full and compact widths") }
        let details = ComposerDetails(page: .quota, model: PreviewData.model())
        let now = Int64(Date.now.timeIntervalSince1970 * 1000)
        func window(_ usage: Double, _ duration: Int64, _ expiry: Int64?) -> QuotaWindowObservation {
            .init(id: "window:\(duration / 1000)", modelIds: nil, usedPercent: usage, resetAtMs: expiry,
                  windowMs: duration, observedAtMs: now - 60_000, expiresAtMs: expiry, pace: nil)
        }
        details.quotaPreview = [
            .init(id: "fictional", name: "Team subscription", origin: .provider,
                  observation: .init(freshness: .fresh, windows: [
                    window(92, 18_000_000, now + 3_600_000), window(26, 604_800_000, now + 86_400_000)
                  ], balances: [], available: true, refreshing: false, problem: nil), limits: [], credits: nil),
            .init(id: "fictional-other", name: "Backup subscription", origin: .runtimeLogin,
                  observation: .init(freshness: .stale, windows: [window(100, 18_000_000, nil)],
                                     balances: [], available: nil, refreshing: false, problem: nil), limits: [], credits: nil)
        ]
        return UINavigationController(rootViewController: details)
    }

    func updateUIViewController(_ controller: UINavigationController, context: Context) {}

    static func measurementIssue() -> String? {
        let line = UIFont.preferredFont(forTextStyle: .body).lineHeight
        for width: CGFloat in [1180, 310] {
            for models in [nil, "Model A, Model B, Model C, Model D"] {
                for percent in [0, 92, 100] {
                    let row = WorkspacePanelList.Row(
                        id: "sample", title: "5h", detail: "Reset in 3h", enabled: false,
                        quota: .init(fill: Double(percent) / 100, reading: "\(percent)%",
                                     widestReading: "100%", models: models, time: "2.5 of 5 h left", marker: 0.5)
                    )
                    let view = row.contentConfiguration.makeContentView()
                    view.frame = CGRect(x: 0, y: 0, width: width, height: 44)
                    func height(_ proposal: CGFloat) -> CGFloat {
                        view.systemLayoutSizeFitting(
                            CGSize(width: width, height: proposal),
                            withHorizontalFittingPriority: .required, verticalFittingPriority: .fittingSizeLevel
                        ).height
                    }
                    let full = height(.greatestFiniteMagnitude)
                    let compressed = height(UIView.layoutFittingCompressedSize.height)
                    if !(line ... 20 * line).contains(full) || !(abs(full - compressed) <= 1) {
                        return "FAIL quota \(percent)% at \(width) pt, measured \(full) and \(compressed) pt"
                    }
                }
            }
        }
        return nil
    }
}
#endif
