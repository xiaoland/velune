//! Linked files are downloaded once. Each native text view only lays out one
//! page at a time, even when the agent points at a line near the end of a log.
use crate::*;
use std::{
    ops::{Range, RangeInclusive},
    path::Path,
};

const PAGE_BYTES: usize = 96 * 1024;

#[derive(uniffi::Record)]
pub struct LinkedFile {
    pub path: String,
    pub text: Option<Arc<LinkedFileText>>,
}

#[derive(uniffi::Object)]
pub struct LinkedFileText {
    body: String,
    pages: Vec<Range<usize>>,
    target: Option<(u32, Range<usize>)>,
}

#[derive(uniffi::Record)]
pub struct LinkedFilePage {
    pub index: u32,
    pub count: u32,
    pub text: String,
    pub line: Option<u32>,
    /// Both NSRange and Android Spannable use UTF-16 offsets.
    pub highlight_start: u32,
    pub highlight_length: u32,
}

#[uniffi::export]
impl VeluneApplication {
    pub fn open_transcript_link(
        &self,
        runtime_id: String,
        conversation_id: String,
        message: HistoryPageMessageReference,
        href: String,
        cache_directory: String,
    ) -> Result<LinkedFile, BindingError> {
        let lines = transcript_link_target(&href).lines;
        let (path, content) = self.materialize_transcript_file(
            runtime_id,
            conversation_id,
            message,
            TranscriptFileSource::Link { href },
            Path::new(&cache_directory),
        )?;
        let text = content
            .and_then(|bytes| LinkedFileText::new(bytes, lines))
            .map(Arc::new);
        Ok(LinkedFile { path, text })
    }
}

impl LinkedFileText {
    fn new(bytes: Vec<u8>, lines: Option<RangeInclusive<u32>>) -> Option<Self> {
        let mut body = String::from_utf8(bytes).ok()?;
        if body.starts_with('\u{feff}') {
            body.remove(0);
        }
        if body.starts_with("%PDF-") || body.bytes().any(|b| matches!(b, 0..=8 | 14..=26 | 28..=31))
        {
            return None;
        }
        let target = lines.and_then(|lines| {
            let first = *lines.start();
            let mut rows = body.split_inclusive('\n');
            let start: usize = rows.by_ref().take((first - 1) as usize).map(str::len).sum();
            let row = rows.next()?;
            let end = start
                + row.len()
                + rows
                    .take((*lines.end() - first) as usize)
                    .map(str::len)
                    .sum::<usize>();
            Some((first, start..end))
        });
        let mut pages = Vec::new();
        let mut start = 0;
        while body.len() - start > PAGE_BYTES {
            let limit = body.floor_char_boundary(start + PAGE_BYTES);
            let end = body[start..limit]
                .rfind('\n')
                .map_or(limit, |i| start + i + 1);
            pages.push(start..end);
            start = end;
        }
        pages.push(start..body.len());
        Some(Self {
            body,
            pages,
            target,
        })
    }
}

#[uniffi::export]
impl LinkedFileText {
    /// A missing index means the linked line, or the beginning if it no
    /// longer exists. Explicit indices are zero-based.
    pub fn page(&self, index: Option<u32>) -> LinkedFilePage {
        let index = match (index, &self.target) {
            (Some(index), _) => (index as usize).min(self.pages.len() - 1),
            (None, Some((_, target))) => self.pages.partition_point(|p| p.end <= target.start),
            (None, None) => 0,
        };
        let page = &self.pages[index];
        let mut result = LinkedFilePage {
            index: index as u32,
            count: self.pages.len() as u32,
            text: self.body[page.clone()].into(),
            line: None,
            highlight_start: 0,
            highlight_length: 0,
        };
        if let Some((line, target)) = &self.target
            && page.start < target.end
            && target.start < page.end
        {
            let start = page.start.max(target.start);
            let end = page.end.min(target.end);
            result.line = Some(*line);
            result.highlight_start = self.body[page.start..start].encode_utf16().count() as u32;
            result.highlight_length = self.body[start..end].encode_utf16().count() as u32;
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_native_text_systems_highlight_the_linked_lines_after_unicode() {
        let text = LinkedFileText::new(
            "\u{feff}☀️🌳\r\n中\n文\nlast".as_bytes().to_vec(),
            Some(2..=3),
        )
        .unwrap();
        let page = text.page(None);
        assert_eq!(page.line, Some(2));
        assert_eq!(page.highlight_start, 6);
        assert_eq!(page.highlight_length, 4);
        assert_eq!(page.text, "☀️🌳\r\n中\n文\nlast");
    }

    #[test]
    fn late_target_opens_directly_and_paging_roundtrips_long_unicode_lines() {
        let body = format!("title\n{}\nlinked\nend", "段🌳".repeat(40_000));
        let text = LinkedFileText::new(body.as_bytes().to_vec(), Some(3..=3)).unwrap();
        let page = text.page(None);
        assert!(page.index >= 2);
        assert!(page.text.ends_with("linked\nend"));
        let joined: String = (0..page.count)
            .map(|n| {
                let page = text.page(Some(n));
                assert!(page.text.len() <= PAGE_BYTES);
                page.text
            })
            .collect();
        assert_eq!(joined, body);
        assert_eq!(text.page(Some(u32::MAX)).index, page.count - 1);
    }

    #[test]
    fn missing_lines_and_empty_files_still_open_binary_files_use_the_system_viewer() {
        for body in ["", "just one\n"] {
            let text = LinkedFileText::new(body.as_bytes().to_vec(), Some(3..=9)).unwrap();
            let page = text.page(None);
            assert_eq!((page.index, page.count, page.line), (0, 1, None));
            assert_eq!(page.text, body);
        }
        for data in [b"zip\0binary".as_slice(), b"\x89PNG", b"%PDF-1.7"] {
            assert!(LinkedFileText::new(data.to_vec(), None).is_none());
        }
    }
}
