use super::{DeliveredBlock, Error, MessagePayload, NativeAgentFiles, PathBuf, ProbeBudget};
use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd, TextMergeStream};
use velune_application_api::{DeliveredMessage, transcript_link_target};
use velune_conversation::MessageRole;

/// Use the destination from the stored message, never a path supplied by a
/// controller just because it occurs somewhere inside a longer string.
pub(super) fn message_link(
    message: &DeliveredMessage,
    href: &str,
    remote: bool,
) -> Result<String, Error> {
    // A controller can submit its own text. Posting a Markdown link must
    // never grant that controller access to the file it named.
    if remote && !matches!(message.role, MessageRole::Assistant | MessageRole::Tool) {
        return Err(Error::invalid("只能远程打开代理回复或工具输出中的文件链接"));
    }
    let decoded = decode_link_path(href);
    if !href.is_empty() && !decoded.chars().any(char::is_control) {
        for block in &message.blocks {
            let text = match block {
                DeliveredBlock::Text { text }
                | DeliveredBlock::ContextCompaction { text }
                | DeliveredBlock::Reasoning {
                    text: MessagePayload::Inline { text },
                    ..
                }
                | DeliveredBlock::Tool {
                    output: Some(MessagePayload::Inline { text }),
                    ..
                } => text,
                _ => continue,
            };
            if let Some(link) = destination(text, href, &decoded) {
                return Ok(link);
            }
        }
    }
    Err(Error::invalid("链接不属于该会话消息"))
}

fn destination(text: &str, href: &str, decoded: &str) -> Option<String> {
    let mut nested = 0_u32;
    let mut equivalent = None;
    let options =
        Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    // With strikethrough enabled a literal '~' can arrive in a separate
    // event. Match the text as displayed so '~/a:1' never grants '/a:1'.
    for event in TextMergeStream::new(Parser::new_ext(text, options)) {
        match event {
            Event::Start(Tag::Link { dest_url, .. } | Tag::Image { dest_url, .. }) => {
                if dest_url.as_ref() == href {
                    return Some(dest_url.into_string());
                }
                // Apple URL handlers may escape Unicode and spaces. Resolve the
                // original spelling so an escaped '#' in a filename stays data.
                if equivalent.is_none() && decode_link_path(&dest_url) == decoded {
                    equivalent = Some(dest_url.into_string());
                }
                nested += 1;
            }
            Event::Start(Tag::CodeBlock(_)) => nested += 1,
            Event::End(TagEnd::Link | TagEnd::Image | TagEnd::CodeBlock) => nested -= 1,
            Event::Text(body) | Event::Code(body) if nested == 0 => {
                // AppKit also detects absolute path:line[:column] in prose
                // and inline code. Do not treat link labels or fences as links.
                if bare_location(&body, href) {
                    return Some(href.to_owned());
                }
            }
            _ => {}
        }
    }
    equivalent
}

fn bare_location(body: &str, href: &str) -> bool {
    if !(href.starts_with('/') || href.starts_with("~/"))
        || href.contains(['#', '<', '>', '[', ']', '"', '`'])
        || href.contains(char::is_whitespace)
        || transcript_link_target(href).lines.is_none()
    {
        return false;
    }
    body.match_indices(href).any(|(offset, _)| {
        let before = body[..offset].chars().next_back();
        let after = body[offset + href.len()..].chars().next();
        before.is_none_or(|c| !c.is_alphanumeric() && !"_:/~".contains(c))
            && after.is_none_or(|c| c.is_whitespace() || "),.;".contains(c))
    })
}

pub(super) fn resolve_file_link(
    files: &NativeAgentFiles,
    cwd: Option<&str>,
    href: &str,
    budget: &ProbeBudget,
) -> Result<PathBuf, Error> {
    let file_url = href.starts_with("file://");
    let raw = if let Some(rest) = href.strip_prefix("file://") {
        rest.strip_prefix("localhost")
            .filter(|path| path.starts_with('/'))
            .or_else(|| rest.starts_with('/').then_some(rest))
            .ok_or_else(|| Error::invalid("文件链接的主机无效"))?
    } else {
        if href.contains("://") {
            return Err(Error::invalid("此链接不是代理文件路径"));
        }
        href
    };
    let raw =
        if cfg!(windows) && files.is_host() && file_url && raw.as_bytes().get(2) == Some(&b':') {
            raw.strip_prefix('/').unwrap_or(raw)
        } else {
            raw
        };
    let target = transcript_link_target(raw);
    if target.path.is_empty() {
        return Err(Error::invalid("此链接不是代理文件路径"));
    }
    let path = decode_link_path(target.path);
    files.path_with_budget(&path, cwd, budget)
}

fn decode_link_path(path: &str) -> String {
    let mut decoded = Vec::with_capacity(path.len());
    let mut bytes = path.as_bytes();
    while let Some((&byte, rest)) = bytes.split_first() {
        if byte == b'%'
            && let Some(digits) = rest.first_chunk::<2>()
            && let Ok(digits) = std::str::from_utf8(digits)
            && let Ok(value) = u8::from_str_radix(digits, 16)
        {
            decoded.push(value);
            bytes = &rest[2..];
        } else {
            decoded.push(byte);
            bytes = rest;
        }
    }
    String::from_utf8(decoded).unwrap_or_else(|_| path.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(role: MessageRole, text: &str) -> DeliveredMessage {
        DeliveredMessage {
            id: "example".into(),
            stamp: 1,
            completed: true,
            role,
            timestamp_unix_ms: None,
            blocks: vec![DeliveredBlock::Text { text: text.into() }],
            delivery: None,
        }
    }

    fn link(text: &str, href: &str) -> Option<String> {
        message_link(&message(MessageRole::Assistant, text), href, true).ok()
    }

    #[test]
    fn posting_a_path_is_not_permission_to_download_it() {
        let text = "[note](private.txt)";
        for role in [MessageRole::User, MessageRole::Client, MessageRole::System] {
            let authored = message(role, text);
            assert!(message_link(&authored, "private.txt", true).is_err());
            assert_eq!(
                message_link(&authored, "private.txt", false).unwrap(),
                "private.txt"
            );
        }
        for role in [MessageRole::Assistant, MessageRole::Tool] {
            let reply = message(role, text);
            assert_eq!(
                message_link(&reply, "private.txt", true).unwrap(),
                "private.txt"
            );
        }
    }

    #[test]
    fn transcript_access_uses_whole_link_targets_not_text_or_path_prefixes() {
        let text = "查看 [`/tmp/different:31`](src/Panel.kt#L42) 和 [说明][notes]。\n\n[notes]: <./文 件.md>\n\n~~~\n[x](hidden.txt)\n~~~";
        assert_eq!(
            link(text, "src/Panel.kt#L42").as_deref(),
            Some("src/Panel.kt#L42")
        );
        assert_eq!(
            link(text, "./%E6%96%87%20%E4%BB%B6.md").as_deref(),
            Some("./文 件.md")
        );
        for bad in [
            "src/Panel",
            "src/Panel.kt",
            "Panel.kt#L42",
            "查看",
            "hidden.txt",
            "/tmp/different:31",
            "",
        ] {
            assert_eq!(link(text, bad), None, "{bad}");
        }
        assert_eq!(
            link("![图](../img.png)", "../img.png").as_deref(),
            Some("../img.png")
        );
        assert_eq!(
            link("[file](dir/a%23b)", "dir/a#b").as_deref(),
            Some("dir/a%23b")
        );
    }

    #[test]
    fn appkit_detected_locations_require_both_token_boundaries() {
        let text = "看 `/tmp/dir/src/a.rs:22:4`，见 (~/b.kt:9).";
        for own in ["/tmp/dir/src/a.rs:22:4", "~/b.kt:9"] {
            assert_eq!(link(text, own).as_deref(), Some(own));
        }
        for bad in [
            "/src/a.rs:22:4",
            "/tmp/dir/src/a.rs:22",
            "~/b.kt",
            "/b.kt:9",
        ] {
            assert!(link(text, bad).is_none());
        }
    }
}
