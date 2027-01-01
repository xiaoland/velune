use std::collections::BTreeSet;
use std::ops::Range;

use comrak::nodes::{LineColumn, Node, NodeValue};
use comrak::{Arena, Options, parse_document};

pub struct Preparation {
    pub source: String,
    pub marker: char,
}

/// Project only delimiter decisions that differ from the native CommonMark parse.
/// The authored Markdown remains the source for storage and whole-message copying.
pub fn prepare(source: &str) -> Option<Preparation> {
    let bytes = source.as_bytes();
    if source.is_ascii() || !bytes.iter().any(|b| matches!(b, b'*' | b'~')) {
        return None;
    }

    let mut options = Options::default();
    options.extension.table = true;
    options.extension.strikethrough = true;
    let native_arena = Arena::new();
    let native = parse_document(&native_arena, source, &options);
    let lines = LineOffsets::new(source);
    let expected_arena = Arena::new();
    options.extension.cjk_friendly_emphasis = true;
    let expected = parse_document(&expected_arena, source, &options);
    options.extension.cjk_friendly_emphasis = false;
    let native_ranges: BTreeSet<_> = spans(native, &lines, bytes)
        .map(|span| (span.range.start, span.range.end, span.delimiter))
        .collect();
    let mut guards = BTreeSet::new();
    for span in spans(expected, &lines, bytes) {
        let Range { start, end } = span.range;
        if !native_ranges.contains(&(start, end, span.delimiter)) {
            // A nested emphasis can share a run, e.g. ***code***. Place the
            // ordinary-text guard beyond the whole run, never between markers.
            let mut left = start + span.width;
            let mut right = end - span.width;
            while left < right && bytes[left] == span.delimiter {
                left += 1;
            }
            while right > left && bytes[right - 1] == span.delimiter {
                right -= 1;
            }
            guards.extend([left, right]);
        }
    }
    if guards.is_empty() {
        return None;
    }

    let marker = (0xe000..=0xf8ff)
        .filter_map(char::from_u32)
        .find(|&candidate| !source.contains(candidate))?;
    let mut projected = String::with_capacity(source.len() + guards.len() * marker.len_utf8());
    let mut last = 0;
    for offset in guards {
        projected.push_str(source.get(last..offset)?);
        projected.push(marker);
        last = offset;
    }
    projected.push_str(&source[last..]);

    // Guard only ordinary text. If a native parse would reinterpret anything
    // else (code, link targets, tables, HTML, etc.), keep the authored input.
    let check_arena = Arena::new();
    let check = parse_document(&check_arena, &projected, &options);
    remove_guards(check, marker);
    for node in [expected, check] {
        merge_text(node);
    }
    if !expected
        .traverse()
        .zip(check.traverse())
        .all(|(left, right)| {
            use comrak::arena_tree::NodeEdge::{End, Start};
            match (left, right) {
                (Start(left), Start(right)) => left.data().value == right.data().value,
                (End(_), End(_)) => true,
                _ => false,
            }
        })
        || expected.traverse().count() != check.traverse().count()
    {
        return None;
    }
    Some(Preparation {
        source: projected,
        marker,
    })
}

struct LineOffsets(Vec<usize>);

impl LineOffsets {
    fn new(source: &str) -> Self {
        let bytes = source.as_bytes();
        let mut lines = vec![0];
        lines.extend(bytes.iter().enumerate().filter_map(|(index, &byte)| {
            (byte == b'\n' || (byte == b'\r' && bytes.get(index + 1) != Some(&b'\n')))
                .then_some(index + 1)
        }));
        Self(lines)
    }

    fn offset(&self, position: LineColumn) -> Option<usize> {
        let start = self.0.get(position.line.checked_sub(1)?)?;
        Some(start + position.column.checked_sub(1)?)
    }
}

struct Span {
    range: Range<usize>,
    delimiter: u8,
    width: usize,
}

fn spans<'a, 's>(
    document: Node<'a>,
    lines: &'s LineOffsets,
    source: &'s [u8],
) -> impl Iterator<Item = Span> + 's
where
    'a: 's,
{
    document.descendants().filter_map(move |node| {
        let data = node.data();
        let width = match data.value {
            NodeValue::Emph => 1,
            NodeValue::Strong => 2,
            NodeValue::Strikethrough => 2,
            _ => return None,
        };
        let start = lines.offset(data.sourcepos.start)?;
        let end = lines.offset(data.sourcepos.end)? + 1;
        let delimiter = *source.get(start)?;
        if !matches!(delimiter, b'*' | b'~') || end.checked_sub(start)? <= width * 2 {
            return None;
        }
        if !source
            .get(start..start + width)?
            .iter()
            .all(|&b| b == delimiter)
            || !source
                .get(end - width..end)?
                .iter()
                .all(|&b| b == delimiter)
        {
            return None;
        }
        Some(Span {
            range: start..end,
            delimiter,
            width,
        })
    })
}

fn remove_guards(root: Node<'_>, marker: char) {
    for node in root.descendants() {
        if let NodeValue::Text(text) = &mut node.data_mut().value {
            if text.contains(marker) {
                *text = text.replace(marker, "").into();
            }
        }
    }
}

fn merge_text(root: Node<'_>) {
    for parent in root.descendants().collect::<Vec<_>>() {
        let mut previous = None::<Node<'_>>;
        for child in parent.children().collect::<Vec<_>>() {
            if let NodeValue::Text(text) = &child.data().value {
                if text.is_empty() {
                    child.detach();
                } else if let Some(last) = previous {
                    if let NodeValue::Text(before) = &mut last.data_mut().value {
                        before.to_mut().push_str(text);
                    }
                    child.detach();
                } else {
                    previous = Some(child);
                }
            } else {
                previous = None;
            }
        }
    }
}

#[cfg(test)]
mod tests;
