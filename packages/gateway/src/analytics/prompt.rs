//! Bounded counters for the outbound prompt. No user strings (including
//! paths, tool names, IDs and arguments) can cross this storage boundary.
use super::payload::{bytes, is_tool_result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use velune_ai::Protocol;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Piece {
    System,
    Developer,
    Environment,
    Tool,
    Mcp,
    Skill,
    Instruction,
    Reminder,
    File,
    Image,
    Result,
    User,
    Assistant,
    Call,
    Reasoning,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Measure {
    pub tokens: u64,
    pub count: u64,
    pub largest: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PromptMeasure {
    pub window: Option<u32>,
    pub held: bool,
    pub side: bool,
    pub pieces: BTreeMap<Piece, Measure>,
}

// Magpie (yetone/magpie 3e5d6c0, internal/gateway/prompt.go) uses
// ceil(ASCII/4) + non-ASCII characters for text and ceil(bytes/4) for JSON.
fn tokens(text: &str) -> u64 {
    if text.is_ascii() {
        return (text.len() as u64).div_ceil(4);
    }
    let (mut ascii, mut other) = (0u64, 0u64);
    for ch in text.chars() {
        if ch.is_ascii() {
            ascii += 1;
        } else {
            other += 1;
        }
    }
    ascii.div_ceil(4) + other
}

fn field<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or_default()
}
fn list(value: &Value) -> &[Value] {
    match value {
        Value::Array(values) => values,
        Value::Null => &[],
        v => std::slice::from_ref(v),
    }
}

impl PromptMeasure {
    fn add(&mut self, kind: Piece, n: u64) {
        if n == 0 {
            return;
        }
        let m = self.pieces.entry(kind).or_default();
        m.tokens += n;
        m.count += 1;
        m.largest = m.largest.max(n);
    }

    fn text(&mut self, role: &str, text: &str) {
        use Piece::*;
        let s = text.trim_start();
        let mut kind = match role {
            "system" => System,
            "developer" => Developer,
            "assistant" | "model" => Assistant,
            _ => User,
        };
        if kind == Assistant {
            self.add(kind, tokens(text));
            return;
        }
        if s.starts_with("<system-reminder>") {
            kind = Reminder;
        }
        if [
            "<environment_context>",
            "<user_instructions>",
            "<turn_aborted>",
            "<user_shell_command>",
        ]
        .iter()
        .any(|prefix| s.starts_with(prefix))
        {
            kind = Environment;
        }
        if s.starts_with("# AGENTS.md instructions for ")
            || s.starts_with("# CLAUDE.md instructions for ")
        {
            kind = Instruction;
        }
        if kind == User {
            self.add(User, tokens(text));
            return;
        }
        if s.starts_with("You are a security monitor") || s.starts_with("Generate a short title") {
            self.side = true;
        }
        // Count contiguous sections, not individual lines (rounding each
        // line overcharges formatted lists). Never inspect a user's prose
        // for embedded instructions.
        let mut current = kind;
        let mut section = 0;
        let mut offset = 0;
        for line in text.split_inclusive('\n') {
            let l = line.trim();
            let next = if l.starts_with("<skills_instructions>")
                || l.starts_with("<available_skills>")
                || l.starts_with("The following skills are available for use with the Skill tool:")
                || l.starts_with("The following skills provide specialized instructions")
                || l == "## Skills"
                || l == "### Available skills"
                || l == "## Available Skills"
            {
                Skill
            } else if l.starts_with("Instructions from: ")
                || l.starts_with("Contents of ") && l.ends_with("):")
                || l.starts_with("## ") && (l.ends_with("/AGENTS.md") || l.ends_with("/CLAUDE.md"))
                || l.starts_with("# AGENTS.md instructions for ")
            {
                Instruction
            } else if l.starts_with("## ") && current == Skill {
                kind
            } else {
                current
            };
            if next != current {
                self.add(current, tokens(&text[section..offset]));
                current = next;
                section = offset;
            }
            offset += line.len();
            if current == Skill
                && (l.ends_with("</skills_instructions>") || l.ends_with("</available_skills>"))
            {
                self.add(current, tokens(&text[section..offset]));
                section = offset;
                current = kind;
            }
        }
        self.add(current, tokens(&text[section..]));
    }

    fn tools(&mut self, tools: &Value) {
        for tool in list(tools) {
            if let Some(children) = tool
                .get("functionDeclarations")
                .or_else(|| tool.get("tools"))
            {
                self.tools(children);
                continue;
            }
            let name = field(tool.get("function").unwrap_or(tool), "name");
            let kind = if name.starts_with("mcp__") || field(tool, "type") == "mcp" {
                Piece::Mcp
            } else {
                Piece::Tool
            };
            self.add(kind, bytes(tool).div_ceil(4));
        }
    }
}

fn is_read(name: &str) -> bool {
    matches!(
        name,
        "Read"
            | "read"
            | "read_file"
            | "ReadFile"
            | "view"
            | "View"
            | "NotebookRead"
            | "readFile"
            | "open_file"
            | "cat"
    )
}

// A plain shell read (common in Codex) belongs with files. Do not
// attribute a pipeline, a redirect or a compound command to one file.
fn reads_file(call: &Value) -> bool {
    if !matches!(
        field(call, "name"),
        "exec_command" | "shell" | "Bash" | "bash" | "shell_command"
    ) {
        return false;
    }
    let args = call
        .get("arguments")
        .or_else(|| call.get("input"))
        .unwrap_or(call);
    let parsed;
    let args = if let Some(text) = args.as_str() {
        let Ok(value) = serde_json::from_str::<Value>(text) else {
            return false;
        };
        parsed = value;
        &parsed
    } else {
        args
    };
    let Some(cmd) = args.get("cmd").or_else(|| args.get("command")) else {
        return false;
    };
    let mut cmd = cmd
        .as_str()
        .or_else(|| cmd.as_array()?.last()?.as_str())
        .unwrap_or_default()
        .trim();
    if cmd.starts_with("cd ")
        && let Some((_, tail)) = cmd.split_once("&&")
    {
        cmd = tail.trim_start();
    }
    if cmd.contains(['|', ';', '&', '>', '<', '\x60', '$', '\n']) {
        return false;
    }
    let mut words = cmd.split_whitespace();
    match words.next() {
        Some("cat" | "head" | "tail" | "nl" | "bat" | "more" | "less") => {
            words.any(|s| !s.starts_with('-') && s.parse::<usize>().is_err())
        }
        Some("sed") => words.next() == Some("-n") && words.count() >= 2,
        _ => false,
    }
}

#[derive(Default)]
struct Builder<'a> {
    prompt: PromptMeasure,
    reads: HashSet<&'a str>,
}

impl<'a> Builder<'a> {
    fn call(&mut self, v: &'a Value) {
        let function = v
            .get("function")
            .or_else(|| v.get("functionCall"))
            .unwrap_or(v);
        let id = v
            .get("call_id")
            .and_then(Value::as_str)
            .unwrap_or_else(|| field(v, "id"));
        if !id.is_empty() && (is_read(field(function, "name")) || reads_file(function)) {
            self.reads.insert(id);
        }
        self.prompt.add(Piece::Call, bytes(v).div_ceil(4));
    }

    fn block(&mut self, role: &str, v: &'a Value) {
        use Piece::*;
        let ty = field(v, "type");
        if is_tool_result(v) || matches!(role, "tool" | "function") {
            let id = ["call_id", "tool_use_id", "tool_call_id"]
                .iter()
                .find_map(|key| v.get(*key).and_then(Value::as_str));
            let name = field(v.get("functionResponse").unwrap_or(v), "name");
            let kind = if is_read(name) || id.is_some_and(|id| self.reads.contains(id)) {
                File
            } else {
                Result
            };
            let output = v
                .get("output")
                .or_else(|| v.get("content"))
                .or_else(|| v.get("functionResponse"))
                .unwrap_or(v);
            for result in list(output) {
                if matches!(field(result, "type"), "image" | "input_image") {
                    self.image(result);
                } else {
                    let n = result
                        .as_str()
                        .or_else(|| result.get("text").and_then(Value::as_str))
                        .map_or_else(|| bytes(result).div_ceil(4), tokens);
                    self.prompt.add(kind, n);
                }
            }
        } else if matches!(
            ty,
            "function_call"
                | "custom_tool_call"
                | "tool_use"
                | "server_tool_use"
                | "local_shell_call"
        ) || v.get("functionCall").is_some()
        {
            self.call(v);
        } else if matches!(ty, "input_image" | "image_url" | "image")
            || v.get("inlineData").is_some()
        {
            self.image(v);
        } else if matches!(ty, "input_file" | "document") || v.get("fileData").is_some() {
            self.prompt.add(File, bytes(v).div_ceil(4));
        } else if matches!(ty, "reasoning" | "thinking" | "redacted_thinking")
            || v.get("thought") == Some(&Value::Bool(true))
        {
            self.prompt.add(Reasoning, bytes(v).div_ceil(4));
        } else if ty == "additional_tools" {
            self.prompt.tools(&v["tools"]);
        } else if let Some(s) = v.as_str().or_else(|| v.get("text").and_then(Value::as_str)) {
            self.prompt.text(role, s);
        }
    }

    fn image(&mut self, v: &Value) {
        // Do not read, decode or retain the image. Base64 length is not a
        // useful proxy for the image tokens the model sees.
        let low = field(v, "detail") == "low" || field(&v["image_url"], "detail") == "low";
        self.prompt.add(Piece::Image, if low { 85 } else { 1024 });
    }
}

pub(super) fn measure(
    protocol: Protocol,
    body: &Value,
    window: Option<u32>,
) -> Option<PromptMeasure> {
    let mut b = Builder::default();
    b.prompt.window = window;
    b.prompt.held = !field(body, "previous_response_id").is_empty();
    for key in [
        "system",
        "instructions",
        "systemInstruction",
        "system_instruction",
    ] {
        let system = &body[key];
        for item in list(system.get("parts").unwrap_or(system)) {
            b.block("system", item);
        }
    }
    b.prompt.tools(&body["tools"]);
    b.prompt.tools(&body["functions"]);
    let input = &body[protocol.input_field()];
    for entry in list(input) {
        let role = field(entry, "role");
        for call in list(&entry["tool_calls"]) {
            b.call(call);
        }
        for call in list(&entry["function_call"]) {
            b.call(call);
        }
        if let Some(reason) = entry.get("reasoning_content").and_then(Value::as_str) {
            b.prompt.add(Piece::Reasoning, tokens(reason));
        }
        if is_tool_result(entry) || matches!(role, "tool" | "function") {
            b.block(role, entry);
        } else {
            for part in list(
                entry
                    .get("content")
                    .or_else(|| entry.get("parts"))
                    .unwrap_or(entry),
            ) {
                b.block(role, part);
            }
        }
    }
    (!b.prompt.pieces.is_empty()).then_some(b.prompt)
}

#[cfg(test)]
mod tests {
    use super::{Piece::*, *};
    use serde_json::json;

    #[test]
    fn responses_separates_instructions_mcp_and_reads_without_saving_user_strings() {
        let prompt = measure(
            Protocol::Responses,
            &json!({
                "instructions":"1234\n<skills_instructions>private</skills_instructions>",
                "tools":[{"name":"mcp__private__read"},{"name":"Read"}],
                "input":[
                    {"role":"user","content":"# AGENTS.md instructions for /private\ninstructions"},
                    {"role":"user","content":[{"type":"input_text","text":"hello中文"}]},
                    {"type":"function_call","call_id":"private","name":"Read","arguments":"{}"},
                    {"type":"function_call_output","call_id":"private","output":"12345678"},
                    {"type":"function_call_output","call_id":"other","output":"text"}
                ]
            }),
            Some(64000),
        )
        .unwrap();
        assert_eq!(prompt.window, Some(64000));
        assert_eq!(prompt.pieces[&User].tokens, 4);
        assert_eq!(prompt.pieces[&File].tokens, 2);
        assert_eq!(prompt.pieces[&Result].tokens, 1);
        for k in [System, Skill, Instruction, Tool, Mcp, Call] {
            assert_eq!(prompt.pieces[&k].count, 1);
        }
        let json = serde_json::to_string(&prompt).unwrap();
        assert!(!json.contains("private") && !json.contains("hello"));
    }

    #[test]
    fn splits_plain_shell_reads_from_pipeline_output() {
        let p=measure(Protocol::Responses,&json!({"input":[
            {"type":"function_call","call_id":"a","name":"exec_command","arguments":"{\"cmd\":\"cd /private && sed -n 1,8p secret\"}"},
            {"type":"function_call_output","call_id":"a","output":"abcdefgh"},
            {"type":"function_call","call_id":"b","name":"exec_command","arguments":"{\"cmd\":\"cat private | wc -l\"}"},
            {"type":"function_call_output","call_id":"b","output":"100"}
        ]}),None).unwrap();
        assert_eq!(p.pieces[&File].tokens, 2);
        assert_eq!(p.pieces[&Result].tokens, 1);
    }

    #[test]
    fn request_blocks_work_across_protocols() {
        for (protocol, body) in [
            (
                Protocol::ChatCompletions,
                json!({"messages":[{"role":"assistant","tool_calls":[{"id":"r","function":{"name":"read_file"}}]},{"role":"tool","tool_call_id":"r","content":"1234"}]}),
            ),
            (
                Protocol::Gemini,
                json!({"contents":[{"role":"model","parts":[{"functionCall":{"name":"read_file"}}]},{"role":"user","parts":[{"functionResponse":{"name":"read_file","response":{"result":"1234"}}}]}]}),
            ),
            (
                Protocol::Messages,
                json!({"messages":[{"role":"assistant","content":[{"type":"tool_use","name":"Read","id":"r"}]},{"role":"user","content":[{"type":"tool_result","tool_use_id":"r","content":[{"type":"text","text":"1234"}]}]}]}),
            ),
        ] {
            let p = measure(protocol, &body, None).unwrap();
            assert_eq!(p.pieces.len(), 2);
            assert_eq!(p.pieces[&Call].count, 1);
            assert_eq!(p.pieces[&File].count, 1);
        }
    }
}
