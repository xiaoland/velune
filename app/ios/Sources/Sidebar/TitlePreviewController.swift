import UIKit

/// The card a long press lifts: the whole title, not the list's one line.
final class TitlePreviewController: UIViewController {
    init(title: String, detail: [String]) {
        super.init(nibName: nil, bundle: nil)
        let titleLabel = UILabel()
        titleLabel.text = title
        titleLabel.font = .preferredFont(forTextStyle: .headline)
        titleLabel.numberOfLines = 0
        let detailLabel = UILabel()
        detailLabel.text = detail.joined(separator: L10n.text("，"))
        detailLabel.font = .preferredFont(forTextStyle: .subheadline)
        detailLabel.textColor = .secondaryLabel
        detailLabel.numberOfLines = 0
        detailLabel.isHidden = detail.isEmpty
        let stack = UIStackView(arrangedSubviews: [titleLabel, detailLabel])
        stack.axis = .vertical
        stack.spacing = 4
        stack.translatesAutoresizingMaskIntoConstraints = false
        view.backgroundColor = .secondarySystemBackground
        view.addSubview(stack)
        let width = view.widthAnchor.constraint(equalToConstant: 360)
        width.priority = .required
        NSLayoutConstraint.activate([
            width,
            stack.topAnchor.constraint(equalTo: view.topAnchor, constant: 12),
            stack.bottomAnchor.constraint(equalTo: view.bottomAnchor, constant: -12),
            stack.leadingAnchor.constraint(equalTo: view.leadingAnchor, constant: 16),
            stack.trailingAnchor.constraint(equalTo: view.trailingAnchor, constant: -16),
        ])
        view.layoutIfNeeded()
        preferredContentSize = view.systemLayoutSizeFitting(CGSize(width: 360, height: UIView.layoutFittingCompressedSize.height),
                                                            withHorizontalFittingPriority: .required, verticalFittingPriority: .fittingSizeLevel)
    }
    required init?(coder: NSCoder) { fatalError() }
}
