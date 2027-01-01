pub fn summary(text: &str) -> Option<(&str, &str)> {
    let text = text.trim();
    let (line, rest) = text.split_once('\n').unwrap_or((text, ""));
    let line = line.trim();
    let title = line
        .trim_matches(|character: char| matches!(character, '*' | '_' | '#'))
        .trim();
    if title.is_empty() {
        return None;
    }
    let body = if title.len() == line.len() {
        text
    } else {
        rest.trim()
    };
    Some((title, body))
}
