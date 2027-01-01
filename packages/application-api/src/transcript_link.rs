use std::ops::RangeInclusive;

/// File destinations used in agent Markdown. Split before percent-decoding:
/// '%23' and '%3A' belong to the filename, not the source location.
pub struct TranscriptLinkTarget<'a> {
    pub path: &'a str,
    pub lines: Option<RangeInclusive<u32>>,
}

pub fn transcript_link_target(href: &str) -> TranscriptLinkTarget<'_> {
    let (mut path, fragment) = match href.split_once('#') {
        Some((path, anchor)) => (path, Some(anchor)),
        None => (href, None),
    };
    // A trailing column is not a line number. Mark the entire indicated line.
    let mut suffix = None;
    for _ in 0..2 {
        let Some((prefix, digits)) = path.rsplit_once(':') else {
            break;
        };
        if digits.is_empty() || !digits.bytes().all(|c| c.is_ascii_digit()) {
            break;
        }
        path = prefix;
        suffix = digits.parse::<u32>().ok().filter(|&n| n > 0);
    }
    TranscriptLinkTarget {
        path,
        lines: fragment
            .and_then(line_range)
            .or_else(|| suffix.map(|n| n..=n)),
    }
}

fn line_range(anchor: &str) -> Option<RangeInclusive<u32>> {
    fn line(label: &str) -> Option<u32> {
        let label = label.strip_prefix('L').unwrap_or(label);
        let label = match label.split_once('C') {
            Some((n, col)) if col.parse::<u32>().is_ok() => n,
            _ => label,
        };
        label.parse().ok().filter(|&n| n > 0)
    }
    let (first, last) = anchor.split_once('-').unwrap_or((anchor, anchor));
    let start = line(first)?;
    let end = line(last)?;
    (start <= end).then_some(start..=end)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn message_file_paths_and_anchors_agree_for_reading_and_display() {
        for (destination, path, lines) in [
            ("src/main.rs:17", "src/main.rs", Some(17..=17)),
            ("src/main.rs:42:5", "src/main.rs", Some(42..=42)),
            (
                "file:///A%20B.swift#L12-L18",
                "file:///A%20B.swift",
                Some(12..=18),
            ),
            ("笔记.md#L8C3", "笔记.md", Some(8..=8)),
            ("./README.md#intro", "./README.md", None),
            ("d%23a%3A42", "d%23a%3A42", None),
            ("broken.kt#L15-L4", "broken.kt", None),
            ("test.rs#L0", "test.rs", None),
        ] {
            let target = transcript_link_target(destination);
            assert_eq!((target.path, target.lines), (path, lines), "{destination}");
        }
    }
}
