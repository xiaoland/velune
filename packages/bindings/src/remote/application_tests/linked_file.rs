use super::*;
use std::fs;

const CONTENT: &str = "首行 🌏\n查看这里\n";
const LINK: &str = "src/notes.txt#L2";

pub(super) fn reply(
    message: HistoryPageMessageReference,
    href: &str,
    range: AttachmentRange,
) -> TranscriptFile {
    assert_eq!(message.id, "message");
    assert_eq!(message.stamp, 42);
    if href == "host-path" {
        return TranscriptFile::Path {
            path: HOST_RECORD.into(),
        };
    }
    // End the first chunk in the middle of a Unicode character. A partial
    // file must not appear in the viewer, even if the second reply is bad.
    let start = range.offset as usize;
    let end = (start + 9).min(CONTENT.len());
    let mut name = "../notes.txt";
    if href == "changed" && start > 0 {
        name = "new-name.txt";
    }
    TranscriptFile::Content {
        name: name.into(),
        content: AttachmentContent {
            media_type: None,
            bytes: CONTENT.as_bytes()[start..end].to_vec(),
            total_bytes: Some(CONTENT.len() as u64),
        },
    }
}

#[test]
fn linked_file_reassembles_utf8_from_the_paired_host_without_opening_host_paths() {
    let fixture = Fixture::new();
    let proxy = fixture.connect();
    let cache = fixture._state.join("opened");
    let read = |href: &str| {
        proxy.open_transcript_link(
            "runtime".into(),
            "session".into(),
            HistoryPageMessageReference {
                id: "message".into(),
                stamp: 42,
            },
            href.into(),
            cache.to_string_lossy().into_owned(),
        )
    };
    for invalid in ["host-path", "changed"] {
        assert!(
            matches!(read(invalid), Err(BindingError::Diagnostic {code,..}) if code == "contract_failed")
        );
        assert!(!cache.exists() || fs::read_dir(&cache).unwrap().next().is_none());
    }
    let file = read(LINK).unwrap();
    let path = fs::canonicalize(file.path).unwrap();
    assert!(path.starts_with(&cache));
    assert_eq!(fs::read_to_string(path).unwrap(), CONTENT);
    let page = file.text.unwrap().page(None);
    assert_eq!(page.text, CONTENT);
    assert_eq!(page.line, Some(2));
    assert_eq!(page.highlight_start, 6);
    assert_eq!(page.highlight_length, 5);
}
