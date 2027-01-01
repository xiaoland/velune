#if DEBUG
import MarkdownUI
import SwiftUI
import UIKit

enum MarkdownLabMode: String {
    case swiftui, uikit

    static var requested: Self? {
        let prefix = "--markdown-lab="
        guard let argument = ProcessInfo.processInfo.arguments.first(where: { $0.hasPrefix(prefix) }) else { return nil }
        return Self(rawValue: String(argument.dropFirst(prefix.count)))
    }

    var title: String { self == .swiftui ? "SwiftUI" : "UIKit" }
}

struct MarkdownLabHost: UIViewControllerRepresentable {
    let mode: MarkdownLabMode
    @Environment(\.scenePhase) private var phase

    func makeUIViewController(context: Context) -> MarkdownLabViewController { MarkdownLabViewController(mode: mode) }

    func updateUIViewController(_ controller: MarkdownLabViewController, context: Context) {
        controller.setSceneActive(phase == .active)
    }

    static func dismantleUIViewController(_ controller: MarkdownLabViewController, coordinator: ()) {
        controller.setSceneActive(false)
    }
}

@MainActor
final class MarkdownLabViewController: UIViewController, UICollectionViewDelegate {
    private let mode: MarkdownLabMode
    private var collection: UICollectionView!
    private var source: UICollectionViewDiffableDataSource<Int, Int>!
    private let playback = UIButton(type: .system)
    private var displayLink: CADisplayLink?
    private var previousTimestamp: CFTimeInterval?
    private var sceneActive = false
    private var onScreen = false
    private var playing = true
    private var direction: CGFloat = 1
    private let speed: CGFloat = 480

    init(mode: MarkdownLabMode) {
        self.mode = mode
        super.init(nibName: nil, bundle: nil)
    }

    required init?(coder: NSCoder) { fatalError() }

    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = .systemBackground

        // Match the transcript's estimated height, reading column and row spacing.
        let layout = UICollectionViewCompositionalLayout { _, environment in
            let size = NSCollectionLayoutSize(widthDimension: .fractionalWidth(1), heightDimension: .estimated(80))
            let group = NSCollectionLayoutGroup.vertical(layoutSize: size, subitems: [NSCollectionLayoutItem(layoutSize: size)])
            let section = NSCollectionLayoutSection(group: group)
            let inset = max(28, (environment.container.effectiveContentSize.width - 920) / 2)
            section.contentInsets = NSDirectionalEdgeInsets(top: 20, leading: inset, bottom: 20, trailing: inset)
            section.interGroupSpacing = 20
            return section
        }
        collection = UICollectionView(frame: .zero, collectionViewLayout: layout)
        collection.backgroundColor = .clear
        collection.alwaysBounceVertical = true
        collection.showsHorizontalScrollIndicator = false
        collection.allowsSelection = false
        collection.delegate = self
        collection.accessibilityIdentifier = "markdownLabTranscript"
        collection.translatesAutoresizingMaskIntoConstraints = false

        let registration = UICollectionView.CellRegistration<UICollectionViewCell, Int> { [mode] cell, _, index in
            let markdown = MarkdownLabSample.messages[index]
            cell.backgroundConfiguration = .clear()
            switch mode {
            case .swiftui:
                cell.contentConfiguration = UIHostingConfiguration {
                    Markdown(markdown)
                        .markdownImageProvider(MarkdownLabImageProvider(image: MarkdownLabSample.image))
                        .markdownTheme(.gitHub.text {
                            ForegroundColor(.primary)
                            BackgroundColor(nil)
                            FontSize(16)
                        })
                        .frame(maxWidth: .infinity, alignment: .leading)
                }
                .margins(.all, 0)
            case .uikit:
                cell.contentConfiguration = MarkdownLabNativeConfiguration(source: markdown)
            }
        }
        source = UICollectionViewDiffableDataSource(collectionView: collection) { view, path, index in
            view.dequeueConfiguredReusableCell(using: registration, for: path, item: index)
        }
        var snapshot = NSDiffableDataSourceSnapshot<Int, Int>()
        snapshot.appendSections([0])
        snapshot.appendItems(Array(MarkdownLabSample.messages.indices))
        source.apply(snapshot, animatingDifferences: false)

        let title = UILabel()
        title.text = L10n.text("Markdown 实验（{value}）", mode.title)
        title.font = .preferredFont(forTextStyle: .headline)
        title.adjustsFontForContentSizeCategory = true
        title.accessibilityTraits.insert(.header)
        title.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        let restart = UIButton(type: .system)
        restart.setTitle(L10n.text("回到开头"), for: .normal)
        restart.addAction(UIAction { [weak self] _ in self?.restart() }, for: .touchUpInside)
        playback.addAction(UIAction { [weak self] _ in
            guard let self else { return }
            setPlaying(!playing)
        }, for: .touchUpInside)
        playback.isPointerInteractionEnabled = true
        restart.isPointerInteractionEnabled = true
        setPlaying(true)
        let toolbar = UIStackView(arrangedSubviews: [title, restart, playback])
        toolbar.spacing = 16
        toolbar.alignment = .center
        toolbar.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(toolbar)
        view.addSubview(collection)
        let area = view.safeAreaLayoutGuide
        NSLayoutConstraint.activate([
            toolbar.topAnchor.constraint(equalTo: area.topAnchor),
            toolbar.leadingAnchor.constraint(equalTo: area.leadingAnchor, constant: 16),
            toolbar.trailingAnchor.constraint(equalTo: area.trailingAnchor, constant: -16),
            toolbar.heightAnchor.constraint(greaterThanOrEqualToConstant: 44),
            collection.topAnchor.constraint(equalTo: toolbar.bottomAnchor),
            collection.leadingAnchor.constraint(equalTo: area.leadingAnchor),
            collection.trailingAnchor.constraint(equalTo: area.trailingAnchor),
            collection.bottomAnchor.constraint(equalTo: area.bottomAnchor),
        ])
    }

    override func viewDidAppear(_ animated: Bool) {
        super.viewDidAppear(animated)
        onScreen = true
        updateDisplayLink()
    }

    override func viewWillDisappear(_ animated: Bool) {
        super.viewWillDisappear(animated)
        onScreen = false
        updateDisplayLink()
    }

    func setSceneActive(_ active: Bool) {
        sceneActive = active
        updateDisplayLink()
    }

    func scrollViewWillBeginDragging(_ scrollView: UIScrollView) { setPlaying(false) }

    private func restart() {
        direction = 1
        previousTimestamp = nil
        collection.setContentOffset(CGPoint(x: 0, y: -collection.adjustedContentInset.top), animated: false)
    }

    private func setPlaying(_ value: Bool) {
        playing = value
        playback.setTitle(value ? L10n.text("暂停") : L10n.text("继续"), for: .normal)
        updateDisplayLink()
    }

    private func updateDisplayLink() {
        if onScreen && sceneActive && playing {
            guard displayLink == nil else { return }
            let link = CADisplayLink(target: self, selector: #selector(advance(_:)))
            link.add(to: .main, forMode: .common)
            displayLink = link
        } else {
            displayLink?.invalidate()
            displayLink = nil
            previousTimestamp = nil
        }
    }

    @objc private func advance(_ link: CADisplayLink) {
        let previous = previousTimestamp ?? link.timestamp
        previousTimestamp = link.timestamp
        let distance = CGFloat(link.timestamp - previous) * speed
        let lower = -collection.adjustedContentInset.top
        let upper = collection.contentSize.height - collection.bounds.height + collection.adjustedContentInset.bottom
        guard upper > lower else { return }
        let next = collection.contentOffset.y + direction * distance
        if next >= upper { direction = -1 }
        else if next <= lower { direction = 1 }
        collection.setContentOffset(CGPoint(x: 0, y: min(upper, max(lower, next))), animated: false)
    }
}

@MainActor
enum MarkdownLabSample {
    static let imageURL = "https://markdown-lab.invalid/chart.png"
    static let image = UIGraphicsImageRenderer(size: CGSize(width: 256, height: 96)).image { context in
        UIColor.systemGray6.setFill()
        context.fill(CGRect(x: 0, y: 0, width: 256, height: 96))
        for (index, height) in [24, 46, 33, 60, 48, 67].enumerated() {
            UIColor.systemBlue.withAlphaComponent(0.45 + 0.08 * CGFloat(index)).setFill()
            context.fill(CGRect(x: 18 + index * 39, y: 80 - height, width: 24, height: height))
        }
    }
}

private struct MarkdownLabImageProvider: ImageProvider {
    let image: UIImage

    func makeImage(url: URL?) -> some View {
        Image(uiImage: image)
            .resizable()
            .aspectRatio(contentMode: .fit)
            .frame(maxWidth: 256)
            .accessibilityLabel(L10n.text("六根蓝色柱的采样图"))
    }
}
#endif
