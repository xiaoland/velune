import SwiftUI
import UIKit

/// A list with stable identities and value-based updates, shared by workspace panels.
@MainActor
final class WorkspacePanelList: UICollectionView {
    struct Row: Equatable {
        let id: String
        let title: String
        var detail: String? = nil
        var symbol: String? = nil
        var tint: UIColor? = nil
        var enabled = true
        var disclosure = false
        var busy = false
        var quota: Quota? = nil

        struct Quota: Equatable {
            let fill: Double
            let reading: String
            let widestReading: String
            let models: String?
            var time: String? = nil
            var marker: Double? = nil
            var hiddenDetails: String? = nil
        }

        @MainActor
        var contentConfiguration: UIContentConfiguration {
            if let quota {
                return UIHostingConfiguration {
                    QuotaWindowRow(title: title, detail: detail, tint: tint ?? .systemBlue, quota: quota)
                }
            }
            var content = UIListContentConfiguration.subtitleCell()
            content.text = title
            content.textProperties.numberOfLines = 3
            content.secondaryText = detail
            content.image = symbol.flatMap { UIImage(systemName: $0) }
            content.imageProperties.tintColor = tint ?? .secondaryLabel
            content.textProperties.color = enabled ? .label : .secondaryLabel
            return content
        }
    }

    struct Section: Equatable {
        let id: String
        var title: String? = nil
        var accessibilityHint: String? = nil
        let rows: [Row]
    }

    var onContentSizeChange: (() -> Void)?
    override var contentSize: CGSize {
        didSet {
            if contentSize.height != oldValue.height { onContentSizeChange?() }
        }
    }

    private var source: UICollectionViewDiffableDataSource<String, String>!
    private var sections: [Section] = []
    private var rows: [String: Row] = [:]
    init() {
        super.init(frame: .zero, collectionViewLayout: UICollectionViewLayout())
        collectionViewLayout = UICollectionViewCompositionalLayout { [weak self] index, environment in
            guard let self, sections.indices.contains(index) else { return nil }
            var configuration = UICollectionLayoutListConfiguration(appearance: .plain)
            configuration.headerMode = sections[index].title == nil ? .none : .supplementary
            configuration.backgroundColor = .clear
            return NSCollectionLayoutSection.list(using: configuration, layoutEnvironment: environment)
        }
        backgroundColor = .clear
        let registration = UICollectionView.CellRegistration<WorkspacePointerCell, String> { [weak self] cell, _, id in
            guard let row = self?.rows[id] else { return }
            cell.contentConfiguration = row.contentConfiguration
            var accessories: [UICellAccessory] = row.disclosure ? [.disclosureIndicator()] : []
            if row.busy {
                let spinner = UIActivityIndicatorView(style: .medium)
                spinner.startAnimating()
                accessories.append(.customView(configuration: .init(customView: spinner, placement: .trailing())))
            }
            cell.accessories = accessories
            if row.enabled { cell.accessibilityTraits.remove(.notEnabled) }
            else { cell.accessibilityTraits.insert(.notEnabled) }
        }
        let header = UICollectionView.SupplementaryRegistration<UICollectionViewListCell>(
            elementKind: UICollectionView.elementKindSectionHeader
        ) { [weak self] cell, _, path in
            var content = UIListContentConfiguration.header()
            if let self, self.sections.indices.contains(path.section) {
                content.text = self.sections[path.section].title
                cell.accessibilityHint = self.sections[path.section].accessibilityHint
            }
            cell.contentConfiguration = content
        }
        source = UICollectionViewDiffableDataSource(collectionView: self) { view, path, id in
            view.dequeueConfiguredReusableCell(using: registration, for: path, item: id)
        }
        source.supplementaryViewProvider = { view, _, path in
            view.dequeueConfiguredReusableSupplementary(using: header, for: path)
        }
    }

    required init?(coder: NSCoder) { fatalError() }

    func item(at indexPath: IndexPath) -> String? { source.itemIdentifier(for: indexPath) }

    func preview(for id: String) -> UIViewController? {
        guard let row = rows[id] else { return nil }
        let controller = UIViewController()
        controller.preferredContentSize = CGSize(width: 270, height: 150)
        var configuration = UIContentUnavailableConfiguration.empty()
        configuration.text = row.title
        configuration.secondaryText = row.detail
        configuration.image = row.symbol.flatMap { UIImage(systemName: $0) }
        controller.view = UIContentUnavailableView(configuration: configuration)
        return controller
    }

    func scrollToEnd(_ id: String) {
        guard let path = source.indexPath(for: id) else { return }
        scrollToItem(at: path, at: .bottom, animated: false)
    }

    func apply(_ next: [Section], completion: (() -> Void)? = nil) {
        guard next != sections else { completion?(); return }
        let nextRows = Dictionary(uniqueKeysWithValues: next.flatMap(\.rows).map { ($0.id, $0) })
        var snapshot = NSDiffableDataSourceSnapshot<String, String>()
        for section in next {
            snapshot.appendSections([section.id])
            snapshot.appendItems(section.rows.map(\.id), toSection: section.id)
        }
        snapshot.reconfigureItems(nextRows.compactMap { id, value in
            guard let old = rows[id], old != value else { return nil }
            return id
        })
        rows = nextRows
        sections = next
        source.apply(snapshot, animatingDifferences: false, completion: completion)
    }
}

/// Every window in the account uses the same period width and reading sample. A shorter
/// reading or a longer model description cannot change the track or the wrapping threshold.
private struct QuotaWindowRow: View {
    let title: String
    let detail: String?
    let tint: UIColor
    let quota: WorkspacePanelList.Row.Quota
    @ScaledMetric(relativeTo: .body) private var em: CGFloat = 17
    @Environment(\.dynamicTypeSize) private var typeSize: DynamicTypeSize
    @Environment(\.layoutDirection) private var layoutDirection: LayoutDirection

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            if typeSize.isAccessibilitySize {
                period
                Text(quota.reading).monospacedDigit()
                track
            } else {
                ViewThatFits(in: .horizontal) {
                    HStack(spacing: 0.75 * em) {
                        period.frame(width: 10 * em, alignment: .leading)
                        track.frame(minWidth: 8 * em, idealWidth: 8 * em, maxWidth: .infinity)
                        reading
                    }
                    VStack(alignment: .leading, spacing: 6) {
                        HStack(alignment: .firstTextBaseline) {
                            period
                            Spacer(minLength: 0.75 * em)
                            reading
                        }
                        track
                    }
                }
            }
            if let time = quota.time {
                Text(time).font(.footnote).foregroundStyle(.secondary)
            }
            if let detail {
                Text(detail).font(.footnote).foregroundStyle(.secondary)
            }
        }
        .font(.body)
        .frame(maxWidth: .infinity, alignment: .leading)
        .fixedSize(horizontal: false, vertical: true)
        .accessibilityElement(children: .combine)
        .accessibilityHint(quota.hiddenDetails ?? "")
    }

    private var period: some View {
        VStack(alignment: .leading, spacing: 1) {
            Text(title)
            if let models = quota.models {
                Text(models).font(.footnote).foregroundStyle(.secondary)
            }
        }
    }

    private var reading: some View {
        ZStack(alignment: .trailing) {
            Text(quota.widestReading).hidden()
            Text(quota.reading)
        }
        .monospacedDigit()
        .fixedSize()
    }

    private var track: some View {
        ProgressView(value: quota.fill)
            .tint(Color(uiColor: tint))
            .accessibilityHidden(true)
            .overlay {
                GeometryReader { geometry in
                    if let marker = quota.marker {
                        let fraction = layoutDirection == .rightToLeft ? 1 - marker : marker
                        ZStack {
                            Capsule().fill(Color(uiColor: .systemBackground)).frame(width: 4, height: 10)
                            Capsule().fill(Color(uiColor: .label)).frame(width: 2, height: 10)
                        }
                        .position(x: geometry.size.width * fraction, y: geometry.size.height / 2)
                    }
                }
            }
    }
}

#if DEBUG
extension WorkspacePanelList {
    var acceptanceRows: [[String: String]] {
        source.snapshot().itemIdentifiers.compactMap { id in
            rows[id].map { ["id": id, "title": $0.title, "detail": $0.detail ?? ""] }
        }
    }
}
#endif
