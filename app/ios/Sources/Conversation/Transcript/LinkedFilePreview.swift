import QuickLook
import SwiftUI

struct LinkedFileRequest: Identifiable {
    let id = UUID()
    let href: String
    let message: DeliveredMessage
}

struct LinkedFilePreview: View {
    let request: LinkedFileRequest
    let model: ConversationModel
    @Environment(\.dismiss) private var dismiss
    @State private var url: URL?
    @State private var document: LinkedFileText?
    @State private var page: LinkedFilePage?
    @State private var failure: String?
    @State private var attempt = 0

    var body: some View {
        NavigationStack {
            Group {
                if let failure {
                    ContentUnavailableView {
                        Label(L10n.text("无法加载"), systemImage: "doc.badge.ellipsis")
                    } description: {
                        Text(failure)
                    } actions: {
                        Button(L10n.text("重试")) { attempt += 1 }.buttonStyle(.bordered)
                    }
                } else if let page, let document {
                    textView(page, in: document)
                } else if let url {
                    if QLPreviewController.canPreview(url as NSURL) {
                        FileQuickLook(url: url)
                    } else {
                        ContentUnavailableView(L10n.text("无法预览此文件"), systemImage: "doc")
                    }
                } else {
                    ProgressView(L10n.text("正在打开…"))
                }
            }
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button(L10n.text("关闭")) { dismiss() }
                }
                ToolbarItem(placement: .principal) {
                    VStack(spacing: 1) {
                        Text(url?.lastPathComponent ?? L10n.text("打开文件"))
                            .font(.headline).truncationMode(.middle).lineLimit(1)
                        if let line = page?.line {
                            Text(L10n.text("第 {value} 行", String(line))).font(.caption).foregroundStyle(.secondary)
                        }
                    }
                }
                if let url {
                    ToolbarItem(placement: .primaryAction) {
                        ShareLink(item: url) { Label(L10n.text("分享"), systemImage: "square.and.arrow.up") }
                    }
                }
            }
        }
        .task(id: attempt) {
            failure = nil
            do {
                let linked = try await model.openTranscriptFile(request.message, source: .link(href: request.href))
                guard !Task.isCancelled else { return }
                url = URL(fileURLWithPath: linked.path)
                document = linked.text
                page = linked.text?.page(index: nil)
            } catch {
                if !Task.isCancelled { failure = mobileError(error) }
            }
        }
    }

    @ViewBuilder private func textView(_ current: LinkedFilePage, in text: LinkedFileText) -> some View {
        if current.text.isEmpty {
            ContentUnavailableView(L10n.text("文件为空"), systemImage: "doc")
        } else {
            VStack(spacing: 0) {
                SelectableFileText(page: current).id(current.index)
                if current.count > 1 {
                    Divider()
                    HStack {
                        Button(L10n.text("上一页")) { page = text.page(index: current.index - 1) }
                            .disabled(current.index == 0)
                        Spacer()
                        Text(verbatim: "\(current.index + 1) / \(current.count)")
                            .font(.subheadline.monospacedDigit()).foregroundStyle(.secondary)
                        Spacer()
                        Button(L10n.text("下一页")) { page = text.page(index: current.index + 1) }
                            .disabled(current.index + 1 == current.count)
                    }.padding()
                }
            }
        }
    }
}

private struct FileQuickLook: UIViewControllerRepresentable {
    let url: URL
    func makeUIViewController(context: Context) -> AttachmentPreviewController { AttachmentPreviewController(url: url) }
    func updateUIViewController(_ controller: AttachmentPreviewController, context: Context) {}
}

private struct SelectableFileText: UIViewRepresentable {
    let page: LinkedFilePage

    func makeUIView(context: Context) -> UITextView {
        let view = UITextView()
        view.isEditable = false
        view.isSelectable = true
        view.alwaysBounceVertical = true
        view.textContainerInset = UIEdgeInsets(top: 16, left: 14, bottom: 16, right: 14)
        let font = UIFont.monospacedSystemFont(ofSize: UIFont.preferredFont(forTextStyle: .subheadline).pointSize, weight: .regular)
        let body = NSMutableAttributedString(string: page.text, attributes: [.font: font, .foregroundColor: UIColor.label])
        if page.highlightLength > 0 {
            let range = NSRange(location: Int(page.highlightStart), length: Int(page.highlightLength))
            body.addAttribute(.backgroundColor, value: UIColor.systemYellow.withAlphaComponent(0.32), range: range)
        }
        view.attributedText = body
        if page.line != nil {
            let offset = Int(page.highlightStart)
            DispatchQueue.main.async {
                view.layoutIfNeeded()
                guard let start = view.position(from: view.beginningOfDocument, offset: offset) else { return }
                let y = view.caretRect(for: start).minY - view.bounds.height / 3
                let bottom = max(0, view.contentSize.height - view.bounds.height)
                view.setContentOffset(CGPoint(x: 0, y: min(bottom, max(0, y))), animated: false)
            }
        }
        return view
    }

    func updateUIView(_ view: UITextView, context: Context) {}
}
