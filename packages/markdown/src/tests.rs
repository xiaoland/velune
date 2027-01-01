use super::*;
use serde_json::Value;

fn leaf_text(node: Node<'_>) -> Option<String> {
    match &node.data().value {
        NodeValue::Text(text) => Some(text.to_string()),
        NodeValue::Code(code) => Some(code.literal.clone()),
        NodeValue::CodeBlock(code) => Some(
            code.literal
                .strip_suffix('\n')
                .unwrap_or(&code.literal)
                .into(),
        ),
        NodeValue::SoftBreak => Some(" ".into()),
        NodeValue::LineBreak => Some("\n".into()),
        _ => None,
    }
}

#[test]
fn shared_fixtures_survive_projection_to_standard_delimiters() {
    let fixture = include_str!("../../test-support/fixtures/transcript-markdown.json");
    let samples: Vec<Value> = serde_json::from_str(fixture).unwrap();
    let mut options = Options::default();
    options.extension.table = true;
    options.extension.strikethrough = true;
    let mut failures = Vec::new();
    for sample in samples {
        let id = sample["id"].as_str().unwrap();
        let source = sample["source"].as_str().unwrap();
        let prepared = prepare(source);
        let arena = Arena::new();
        let document = parse_document(
            &arena,
            prepared.as_ref().map_or(source, |p| &p.source),
            &options,
        );
        if let Some(prepared) = prepared {
            remove_guards(document, prepared.marker);
        }
        let expected_text = sample["text"].as_str().unwrap();
        let text: String = document.descendants().filter_map(leaf_text).collect();
        if text != expected_text {
            failures.push(format!("{id}: text {text:?}, expected {expected_text:?}"));
        }
        for (key, variant) in [
            ("strong", NodeValue::Strong),
            ("emphasis", NodeValue::Emph),
            ("strike", NodeValue::Strikethrough),
        ] {
            let actual: Vec<String> = document
                .descendants()
                .filter(|node| node.data().value == variant)
                .map(|node| node.descendants().filter_map(leaf_text).collect())
                .collect();
            let expected = sample[key].as_array().map_or_else(Vec::new, |array| {
                array.iter().filter_map(Value::as_str).collect()
            });
            if actual != expected {
                failures.push(format!("{id}: {key} {actual:?}, expected {expected:?}"));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn does_not_rewrite_commonmark_or_protected_locations() {
    for source in [
        "a**b**c",
        "2*3*4",
        "text \u{200b} and *important*",
        "中文\\*\\*(例)\\*\\*中文",
        "    中文**(例)**中文",
        "> ```\n> 中文**(例)**中文\n> ```",
        "`开始\n中文**(例)**中文`",
        "[正文](https://example.invalid/中文：**a**)",
        "*.swift 和 *.kt",
        "__注意：__后文",
    ] {
        assert!(prepare(source).is_none(), "{source:?}");
    }
}

#[test]
fn table_and_quote_content_keeps_literal_and_target() {
    let source = "> - | A | B |\n>   | - | - |\n>   | 中文**(例)**中文 | [`a`](https://example.invalid/：**a**) |";
    let prepared = prepare(source).expect("a CJK delimiter pair in a nested table cell");
    assert!(prepared.source.contains("https://example.invalid/：**a**"));
    assert!(prepared.source.contains("[`a`]"));
}
