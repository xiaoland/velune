import SwiftUI

struct FailureView: View {
    let text: String
    var body: some View { Label(text, systemImage: "exclamationmark.triangle").font(.callout).foregroundStyle(.red).textSelection(.enabled) }
}
