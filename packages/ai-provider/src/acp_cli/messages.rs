use super::mcp;
use crate::claude_code::stream::Segment;
use serde_json::{Value, json};
use velune_ai::{
    NativeCompletion, NativeErrorKind as Error, NativeFailure, NativeOutput, NativeSink,
    NativeSuccess, Payload,
    http::{Header, ResponseBody, ResponseMeta},
};

pub(super) struct ToolContinuation {
    pub result: Value,
    pub steering: Vec<Value>,
}

pub(super) struct Request {
    history: Vec<Value>,
    pub tools: mcp::Tools,
    pub system: String,
    pub model: String,
    pub effort: Option<String>,
}

impl Request {
    pub fn parse(body: Value, model: &str) -> Result<Self, Error> {
        if body["model"] != model {
            return Err(Error::InvalidInput);
        }
        let system = match &body["system"] {
            Value::Null => String::new(),
            Value::String(text) => text.clone(),
            Value::Array(blocks) => {
                let blocks: Result<Vec<_>, _> = blocks.iter().map(text).collect();
                blocks?.join("\n")
            }
            _ => return Err(Error::InvalidInput),
        };
        let mut history = Vec::new();
        for message in body["messages"].as_array().ok_or(Error::InvalidInput)? {
            let role = message["role"]
                .as_str()
                .filter(|role| matches!(*role, "user" | "assistant"))
                .ok_or(Error::InvalidInput)?;
            history.push(json!({"role": role, "content": blocks(&message["content"])?}));
        }
        if history
            .last()
            .is_none_or(|message| message["role"] != "user")
        {
            return Err(Error::InvalidInput);
        }
        let mut tools = mcp::Tools::new();
        for entry in crate::cli_tools::caller_tools(&body)? {
            let name = entry["name"].as_str().ok_or(Error::InvalidInput)?;
            let tool = json!({
                "name": name,
                "description": entry["description"].as_str().unwrap_or(""),
                "inputSchema": entry["input_schema"]
            });
            tools.insert(name.to_owned(), tool);
        }
        Ok(Self {
            history,
            tools,
            system,
            model: model.to_owned(),
            effort: match &body["output_config"]["effort"] {
                Value::Null => None,
                Value::String(level) if !level.is_empty() => Some(level.clone()),
                _ => return Err(Error::InvalidInput),
            },
        })
    }

    pub fn is_tool_result(&self) -> bool {
        self.user_blocks()
            .any(|block| block["type"] == "tool_result")
    }

    fn user_blocks(&self) -> impl Iterator<Item = &Value> {
        // Pi can append a user correction while the tool runs. Messages
        // transports may coalesce adjacent user messages into one block list.
        let start = self
            .history
            .iter()
            .rposition(|m| m["role"] != "user")
            .map_or(0, |i| i + 1);
        self.history[start..]
            .iter()
            .flat_map(|m| m["content"].as_array().unwrap())
    }

    pub fn tool_result(&self, id: &str) -> Result<ToolContinuation, Error> {
        let mut blocks_in_turn = self.user_blocks();
        let block = blocks_in_turn.next().ok_or(Error::InvalidInput)?;
        if block["type"] != "tool_result" || block["tool_use_id"] != id {
            return Err(Error::InvalidInput);
        }
        let content = match &block["content"] {
            Value::Null => Vec::new(),
            value => blocks(value)?
                .iter()
                .map(media)
                .collect::<Result<Vec<_>, _>>()?,
        };
        let steering = blocks_in_turn
            .map(|part| {
                if part["type"] != "text" {
                    return Err(Error::InvalidInput);
                }
                media(part)
            })
            .collect::<Result<_, _>>()?;
        Ok(ToolContinuation {
            result: json!({"content": content,"isError": block["is_error"].as_bool().unwrap_or(false)}),
            steering,
        })
    }

    pub fn prompt(&self) -> Result<Vec<Value>, Error> {
        let (latest, history) = self.history.split_last().unwrap();
        let mut prompt = Vec::new();
        if !history.is_empty() {
            prompt.push(json!({
                "type": "text",
                "text": "Earlier caller conversation, in order. The final user message follows this history."
            }));
            for message in history {
                prompt.push(json!({
                    "type":"text",
                    "text": format!("\n{} message:", message["role"].as_str().unwrap())
                }));
                for block in message["content"].as_array().unwrap() {
                    match block["type"].as_str() {
                        Some("tool_use" | "tool_result") => {
                            prompt.push(json!({"type":"text","text":block.to_string()}));
                        }
                        Some("thinking" | "redacted_thinking") => {}
                        _ => prompt.push(media(block)?),
                    }
                }
            }
            prompt.push(json!({"type":"text","text":"\nLatest user message:"}));
        }
        for block in latest["content"].as_array().unwrap() {
            prompt.push(media(block)?);
        }
        if prompt.is_empty() {
            return Err(Error::InvalidInput);
        }
        Ok(prompt)
    }
}

fn blocks(value: &Value) -> Result<Vec<Value>, Error> {
    match value {
        Value::String(text) => Ok(vec![json!({"type": "text", "text": text})]),
        Value::Array(content) => Ok(content.clone()),
        _ => Err(Error::InvalidInput),
    }
}

fn text(block: &Value) -> Result<&str, Error> {
    if block["type"] != "text" {
        return Err(Error::Unsupported);
    }
    block["text"].as_str().ok_or(Error::InvalidInput)
}

fn media(block: &Value) -> Result<Value, Error> {
    match block["type"].as_str() {
        Some("text") => Ok(json!({"type": "text", "text": text(block)?})),
        Some("image") if block["source"]["type"] == "base64" => {
            let mime = block["source"]["media_type"]
                .as_str()
                .ok_or(Error::InvalidInput)?;
            let data = block["source"]["data"]
                .as_str()
                .ok_or(Error::InvalidInput)?;
            Ok(json!({"type":"image","mimeType":mime,"data":data}))
        }
        _ => Err(Error::Unsupported),
    }
}

pub(super) struct Reply {
    segment: Segment,
    content: Vec<Value>,
    stream: bool,
    model: String,
}

impl Reply {
    pub fn new(stream: bool, model: String) -> Self {
        Self {
            segment: Segment::new(stream, json!(model)),
            content: Vec::new(),
            stream,
            model,
        }
    }

    pub async fn chunk(&mut self, update: &Value, sink: &mut NativeSink) -> Result<(), Error> {
        if update["sessionUpdate"] == "agent_thought_chunk" {
            return Ok(());
        }
        let block = &update["content"];
        if block["type"] == "image" {
            let mime = block["mimeType"].as_str().ok_or(Error::ProviderFailure)?;
            let data = block["data"].as_str().ok_or(Error::ProviderFailure)?;
            let image =
                json!({"type":"image","source":{"type":"base64","media_type":mime,"data":data}});
            self.segment
                .block(sink, self.content.len(), &image)
                .await
                .map_err(|_| Error::Cancelled)?;
            self.content.push(image);
            return Ok(());
        }
        let text = text(block).map_err(|_| Error::Unsupported)?;
        if text.is_empty() {
            return Ok(());
        }
        if self
            .content
            .last()
            .is_none_or(|block| block["type"] != "text")
        {
            let block = json!({"type": "text", "text": ""});
            self.segment
                .block(sink, self.content.len(), &block)
                .await
                .map_err(|_| Error::Cancelled)?;
            self.content.push(block);
        }
        let index = self.content.len() - 1;
        let mut previous = std::mem::take(&mut self.content[index]["text"]);
        let Value::String(ref mut full_text) = previous else {
            unreachable!()
        };
        full_text.push_str(text);
        self.content[index]["text"] = previous;
        self.segment
            .delta(sink, index, &json!({"type":"text_delta","text":text}))
            .await
            .map_err(|_| Error::Cancelled)
    }

    pub async fn tool(&mut self, call: &mcp::Call, sink: &mut NativeSink) -> Result<(), Error> {
        let index = self.content.len();
        let mut block = json!({"type":"tool_use","id":call.id,"name":call.name,"input":{}});
        self.segment
            .block(sink, index, &block)
            .await
            .map_err(|_| Error::Cancelled)?;
        self.segment
            .delta(
                sink,
                index,
                &json!({"type":"input_json_delta","partial_json":call.arguments.to_string()}),
            )
            .await
            .map_err(|_| Error::Cancelled)?;
        block["input"] = call.arguments.clone();
        self.content.push(block);
        Ok(())
    }

    pub async fn finish(mut self, stop: &str, sink: &mut NativeSink) -> NativeCompletion {
        let message = json!({
            "id": self.segment.id, "type": "message", "role": "assistant", "model": self.model,
            "content": self.content, "stop_reason": stop, "stop_sequence": null, "usage": {}
        });
        let content_type = if self.stream {
            "text/event-stream"
        } else {
            "application/json"
        };
        let meta = ResponseMeta {
            status: 200,
            headers: vec![Header {
                name: "content-type".into(),
                value: content_type.into(),
            }],
        };
        let output = if self.stream {
            self.segment
                .finish(sink, &message)
                .await
                .map_err(|_| NativeFailure::sent(Error::Cancelled, None))?;
            NativeOutput::Stream(meta)
        } else {
            NativeOutput::Json(ResponseBody {
                meta,
                body: Payload::new(serde_json::to_vec(&message).unwrap()),
            })
        };
        Ok(NativeSuccess {
            output,
            completed: stop == "end_turn" && !self.content.is_empty(),
        })
    }
}
