import Foundation

/// Match the original Markdown destination before decoding its file path.
/// relativePath drops #L42 and decodes escaped filename characters too early.
func transcriptOpenFileHref(_ url: URL) -> String {
    url.relativeString
}
