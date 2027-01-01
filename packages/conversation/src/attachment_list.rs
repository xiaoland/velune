use std::borrow::Cow;

const HEADER: &str = "附件：";
const ITEM: &str = "- ";
const FRAMED: &str = "\n\n[Velune 正文结束。以下为文件附件路径（JSON）]\n";

pub fn compose<'a>(text: &str, paths: impl IntoIterator<Item = &'a str>) -> String {
    let paths: Vec<_> = paths.into_iter().collect();
    let legacy = if paths.is_empty() {
        text.into()
    } else {
        let list = paths
            .iter()
            .map(|path| format!("{ITEM}{path}"))
            .collect::<Vec<_>>()
            .join("\n");
        if text.is_empty() {
            format!("{HEADER}\n{list}")
        } else {
            format!("{text}\n\n{HEADER}\n{list}")
        }
    };
    let (body, files) = split_legacy(&legacy);
    if body == text
        && files == paths
        && split_framed(&legacy).is_none()
        && (paths.is_empty() || super::agent_message::split(&legacy).is_none())
    {
        legacy
    } else {
        let list = serde_json::to_string(&paths).expect("strings serialize to JSON");
        format!("{text}{FRAMED}{list}")
    }
}

pub fn split_framed(text: &str) -> Option<(&str, Vec<String>)> {
    let (body, list) = text.rsplit_once(FRAMED)?;
    let paths = serde_json::from_str(list).ok()?;
    Some((body, paths))
}

pub fn split(text: &str) -> (&str, Vec<Cow<'_, str>>) {
    if let Some((body, paths)) = split_framed(text) {
        return (body, paths.into_iter().map(Cow::Owned).collect());
    }
    let (body, paths) = split_legacy(text);
    (body, paths.into_iter().map(Cow::Borrowed).collect())
}

fn split_legacy(text: &str) -> (&str, Vec<&str>) {
    let (body, list) = match text.rsplit_once(&format!("\n\n{HEADER}\n")) {
        Some(parts) => parts,
        None => match text.strip_prefix(&format!("{HEADER}\n")) {
            Some(list) => ("", list),
            None => return (text, Vec::new()),
        },
    };
    let paths = list
        .lines()
        .map(|line| line.strip_prefix(ITEM).filter(|path| path.starts_with('/')))
        .collect::<Option<Vec<_>>>();
    match paths {
        Some(paths) if !paths.is_empty() => (body, paths),
        _ => (text, Vec::new()),
    }
}

pub fn strip(text: &str) -> &str {
    if let Some((body, _)) = split_framed(text) {
        return body;
    }
    let (body, paths) = split_legacy(text);
    if !paths.is_empty() {
        return body;
    }
    text.match_indices(HEADER)
        .find(|(at, _)| {
            let rest = text[at + HEADER.len()..].trim_start();
            rest.is_empty() || rest.starts_with(&format!("{ITEM}/"))
        })
        .map_or(text, |(at, _)| text[..at].trim_end())
}

#[test]
fn attachment_text_round_trips_without_stealing_typed_lists() {
    let plain = "请核对\n\n附件：\n- /tmp/report.txt";
    let attached = compose("请核对", ["/tmp/report.txt"]);
    assert_eq!(attached, plain, "keep the usual Harness attachment prompt");
    let typed = compose(plain, []);
    assert_ne!(typed, attached);
    for (body, paths) in [
        (plain, Vec::new()),
        (typed.as_str(), Vec::new()),
        ("请核对", vec!["/tmp/report.txt"]),
        (plain, vec!["/tmp/report.txt"]),
        ("\r\n  ", vec!["/tmp/a\n- /tmp/b", "/tmp/ends-with-cr\r"]),
        ("", vec![r"C:\some folder\report.txt"]),
    ] {
        let encoded = compose(body, paths.iter().copied());
        let (decoded_body, decoded_paths) = split(&encoded);
        assert_eq!(decoded_body, body);
        assert_eq!(decoded_paths, paths);
    }
}
