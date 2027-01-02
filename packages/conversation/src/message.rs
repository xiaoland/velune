use super::*;
use sha2::{Digest, Sha256};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Message {
    pub completed: bool,
    pub id: String,
    pub role: MessageRole,
    pub timestamp_unix_ms: Option<i64>,
    /// Host observation time is provisional until a native timestamp arrives.
    /// This provenance is used only while projecting on the host.
    #[serde(skip)]
    pub timestamp_is_observed: bool,
    pub blocks: Vec<MessageBlock>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_settings: Option<TurnSettings>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_usage: Option<TurnUsage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch_point: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_source: Option<AgentMessageSource>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phase: Option<ReplyPhase>,
    #[serde(default, skip_serializing_if = "MessageDelivery::is_confirmed")]
    pub delivery: MessageDelivery,
}

/// Native agent addresses are not necessarily navigable conversation IDs.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AgentMessageSource {
    pub author: String,
    pub recipient: String,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum ReplyPhase {
    Commentary,
    FinalAnswer,
    /// A native response whose end reason has not arrived yet.
    Pending,
    #[serde(other)]
    Other,
}

impl Message {
    /// Only the first live observation of a new message can supply a missing time.
    pub fn observe_time(&mut self, now_unix_ms: i64) {
        if self.timestamp_unix_ms.is_none()
            && matches!(self.role, MessageRole::User | MessageRole::Assistant)
        {
            self.timestamp_unix_ms = Some(now_unix_ms);
            self.timestamp_is_observed = true;
        }
    }

    pub fn set_native_time(&mut self, timestamp: Option<i64>) {
        if let Some(timestamp) = timestamp
            && (self.timestamp_unix_ms.is_none() || self.timestamp_is_observed)
        {
            self.timestamp_unix_ms = Some(timestamp);
            self.timestamp_is_observed = false;
        }
    }

    /// Native timestamps outrank observation times; two observations retain the first.
    /// When two native times exist, the preferred message retains its known time.
    fn preferred_time(&self, alternative: &Self) -> (Option<i64>, bool) {
        if self.timestamp_unix_ms.is_none()
            || (self.timestamp_is_observed
                && alternative.timestamp_unix_ms.is_some()
                && (!alternative.timestamp_is_observed
                    || alternative.timestamp_unix_ms < self.timestamp_unix_ms))
        {
            (
                alternative.timestamp_unix_ms,
                alternative.timestamp_is_observed,
            )
        } else {
            (self.timestamp_unix_ms, self.timestamp_is_observed)
        }
    }

    /// Preserve facts when replacing the presentation of an identified message.
    pub fn inherit_metadata(&mut self, previous: &Self) {
        (self.timestamp_unix_ms, self.timestamp_is_observed) = self.preferred_time(previous);
        if self.turn_usage.is_none() {
            self.turn_usage.clone_from(&previous.turn_usage);
        }
        if self.turn_settings.is_none() {
            self.turn_settings.clone_from(&previous.turn_settings);
        }
        if self.branch_point.is_none() {
            self.branch_point.clone_from(&previous.branch_point);
        }
        if self.agent_source.is_none() {
            self.agent_source.clone_from(&previous.agent_source);
        }
        if self.phase.is_none() {
            self.phase = previous.phase;
        }
    }

    /// Insert new rows in arrival order, or replace an existing row in place.
    /// Replayed and loaded rows have no observation time.
    pub fn publish(messages: &mut Vec<Self>, mut message: Self, observed_at: Option<i64>) {
        if let Some(previous) = messages
            .iter_mut()
            .find(|previous| previous.id == message.id)
        {
            let time = previous.preferred_time(&message);
            message.inherit_metadata(previous);
            (message.timestamp_unix_ms, message.timestamp_is_observed) = time;
            *previous = message;
        } else {
            if let Some(now) = observed_at {
                message.observe_time(now);
            }
            messages.push(message);
        }
    }

    /// Compare the ordered input as sent, independently of its storage in a
    /// live projection or a native history. Never reopen a mutable file.
    pub fn same_input_content(&self, other: &Self) -> bool {
        self.input_content_evidence()
            .matches(&other.input_content_evidence(), self.id == other.id)
    }

    pub fn input_content_evidence(&self) -> InputContentEvidence {
        let text: Vec<_> = self
            .blocks
            .iter()
            .filter_map(|block| match block {
                MessageBlock::Text { text } => Some(input_body(text)),
                _ => None,
            })
            .filter(|text| !text.is_empty())
            .collect();
        let body = text.concat();
        InputContentEvidence {
            ordered: self.blocks.iter().map(InputBlockEvidence::from).collect(),
            body: (!body.trim().is_empty()).then(|| {
                [
                    Sha256::digest(body.trim().as_bytes()).into(),
                    Sha256::digest(text.join("\n").trim().as_bytes()).into(),
                ]
            }),
        }
    }

    /// Older runtimes do not label reply phases.
    pub fn can_be_reply(&self) -> bool {
        self.role == MessageRole::Assistant
            && matches!(self.phase, Some(ReplyPhase::FinalAnswer) | None)
    }
}

/// Compact evidence of the ordered input, independent of how image bytes are stored.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InputContentEvidence {
    ordered: Vec<InputBlockEvidence>,
    body: Option<[[u8; 32]; 2]>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
enum InputBlockEvidence {
    Block([u8; 32]),
    Image([u8; 32]),
    UnverifiedImage([u8; 32]),
}

fn content_evidence_digest(value: &impl Serialize) -> [u8; 32] {
    Sha256::digest(serde_json::to_vec(value).expect("serializable message content")).into()
}

impl From<&MessageBlock> for InputBlockEvidence {
    fn from(block: &MessageBlock) -> Self {
        match block {
            MessageBlock::Image { source, .. } => source.content_digest().map_or_else(
                || Self::UnverifiedImage(content_evidence_digest(block)),
                Self::Image,
            ),
            _ => Self::Block(content_evidence_digest(block)),
        }
    }
}

// Velune's path appendix and Cohub's file-reference text are display evidence
// about file locations. The strict ordered blocks still retain their exact text.
fn input_body(text: &str) -> &str {
    let (body, _) = attachment_list::split(text);
    let cohub_files = |list: &str| {
        let mut lines = list.lines();
        lines
            .next()
            .is_some_and(|line| line.starts_with("- `/") && line.ends_with('`'))
            && lines.all(|line| line.starts_with("- `/") && line.ends_with('`'))
    };
    if let Some((text, files)) = body.rsplit_once("\nFiles:\n")
        && cohub_files(files)
    {
        return text;
    }
    if let Some(files) = body.strip_prefix("Files:\n")
        && cohub_files(files)
    {
        return "";
    }
    body
}

impl InputContentEvidence {
    /// Content-only pairing requires the same ordered blocks. Once an identity
    /// is established, compare only mutually available evidence of the text
    /// and image bytes. Attachment paths, MIME labels, ordering and missing
    /// observations cannot establish a change to that input.
    pub fn matches(&self, other: &Self, same_identity: bool) -> bool {
        if !same_identity {
            return self.ordered == other.ordered;
        }
        if self
            .body
            .zip(other.body)
            .is_some_and(|(left, right)| !left.iter().any(|digest| right.contains(digest)))
        {
            return false;
        }
        // Missing image blocks or missing digests leave the correspondence
        // uncertain. Complete sets of digests can be compared regardless of
        // the order in which the runtime exposes the attachments.
        let images = |evidence: &Self| {
            let mut digests = evidence
                .ordered
                .iter()
                .filter_map(|block| match block {
                    InputBlockEvidence::Image(digest) => Some(Some(*digest)),
                    InputBlockEvidence::UnverifiedImage(_) => Some(None),
                    _ => None,
                })
                .collect::<Option<Vec<_>>>()?;
            digests.sort_unstable();
            Some(digests)
        };
        !images(self)
            .zip(images(other))
            .is_some_and(|(left, right)| left.len() == right.len() && left != right)
    }
}

/// Whether Claude has acknowledged an input that was written to it. Only the Rust side decides
/// this; clients show it.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq, uniffi::Enum)]
#[serde(rename_all = "lowercase")]
pub enum MessageDelivery {
    #[default]
    Confirmed,
    /// Written to the runtime, not yet acknowledged.
    Written,
    /// The runtime went away before acknowledging it; it may not have been received.
    Unconfirmed,
}

impl MessageDelivery {
    pub fn is_confirmed(&self) -> bool {
        *self == Self::Confirmed
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, uniffi::Enum)]
#[serde(rename_all = "lowercase")]
pub enum MessageRole {
    User,
    Client,
    Assistant,
    Tool,
    System,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, uniffi::Enum)]
#[serde(rename_all = "camelCase")]
pub enum TurnOutcome {
    Completed,
    Failed,
    Cancelled,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, uniffi::Enum)]
#[serde(rename_all = "camelCase")]
pub enum RuntimeFailureKind {
    ServerOverloaded,
    RateLimited,
    /// 登录失效或凭据无效。
    Unauthorized,
    /// 套餐额度用尽；重试无效。
    QuotaExceeded,
    /// 所选模型不存在或账号无权使用。
    ModelUnavailable,
    /// 输入超出模型上下文上限。
    InputTooLarge,
    Other,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, uniffi::Enum)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum RuntimeRetry {
    Native,
    Waiting {
        attempt: u32,
        maximum: u32,
        at_unix_ms: i64,
    },
    Attempted {
        attempt: u32,
        maximum: u32,
    },
    Exhausted {
        attempts: u32,
    },
    Cancelled,
    Recovered,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, uniffi::Enum)]
#[serde(rename_all = "lowercase")]
pub enum ToolState {
    Pending,
    Running,
    Completed,
    Failed,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum ToolAction {
    Read,
    Search,
    List,
    Command,
    Edit,
    SubAgent,
    Other,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ToolActivity {
    pub action: ToolAction,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub collaboration: Option<Box<AgentCall>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub paths: Vec<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub declined: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub has_diff: bool,
}

impl ToolActivity {
    pub fn new(action: ToolAction) -> Self {
        Self {
            action,
            collaboration: None,
            paths: Vec::new(),
            declined: false,
            has_diff: false,
        }
    }

    pub fn command_title<'a>(tool: &'a str, input: &'a serde_json::Value) -> &'a str {
        match tool {
            "Bash" | "bash" | "PowerShell" => input["command"]
                .as_str()
                .filter(|s| !s.is_empty())
                .unwrap_or(tool),
            _ => tool,
        }
    }

    pub fn named(tool: &str, input: &serde_json::Value) -> Self {
        let action = match tool {
            "Read" | "read" | "read_file" => ToolAction::Read,
            "Grep" | "grep" | "Glob" | "find" | "WebSearch" | "web_search" => ToolAction::Search,
            "ls" | "ListDirectory" => ToolAction::List,
            "Bash" | "bash" | "PowerShell" => ToolAction::Command,
            "Edit" | "Write" | "edit" | "write" | "MultiEdit" | "NotebookEdit" => ToolAction::Edit,
            "Agent" | "Task" | "subagent" => ToolAction::SubAgent,
            _ => ToolAction::Other,
        };
        let mut activity = Self::new(action);
        if matches!(action, ToolAction::Read | ToolAction::Edit)
            && let Some(path) = input["file_path"]
                .as_str()
                .or_else(|| input["path"].as_str())
        {
            activity.paths.push(path.into());
        }
        activity
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AgentCall {
    pub operation: AgentOperation,
    pub sender: Option<String>,
    pub targets: Vec<AgentTarget>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum AgentOperation {
    Spawn,
    /// Native notification that a child started, independent of a tool call.
    Started,
    SendMessage,
    SendInput,
    FollowUp,
    Wait,
    Interrupt,
    Resume,
    Close,
    List,
    #[serde(other)]
    Other,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AgentTarget {
    pub conversation_id: String,
    pub status: Option<String>,
    pub message: Option<String>,
}

impl MessageBlock {
    pub fn agent_call(&self) -> Option<&AgentCall> {
        match self {
            Self::Tool {
                activity: Some(activity),
                ..
            } => activity.collaboration.as_deref(),
            _ => None,
        }
    }

    /// A tool may link to an existing agent without creating or owning it.
    pub fn child_links<'a>(&'a self, owner: &'a str) -> impl Iterator<Item = &'a str> {
        let (single, spawned) = match self {
            Self::Tool {
                conversation_id,
                state,
                ..
            } => match self.agent_call() {
                Some(call)
                    if *state == ToolState::Completed
                        && (call.operation == AgentOperation::Started
                            || (call.operation == AgentOperation::Spawn
                                && call.sender.as_deref() == Some(owner))) =>
                {
                    (None, call.targets.as_slice())
                }
                Some(_) => (None, &[][..]),
                None => (conversation_id.as_deref(), &[][..]),
            },
            _ => (None, &[][..]),
        };
        single
            .into_iter()
            .chain(spawned.iter().map(|target| target.conversation_id.as_str()))
            .filter(move |id| *id != owner)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum MessageBlock {
    Text {
        text: String,
    },
    Reasoning {
        text: String,
    },
    Tool {
        #[serde(rename = "toolID")]
        tool_id: Option<String>,
        title: String,
        state: ToolState,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        activity: Option<ToolActivity>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        interrupted: bool,
        output: Option<String>,
        #[serde(default)]
        conversation_id: Option<String>,
    },
    Notice {
        text: String,
    },
    RuntimeFailure {
        failure: RuntimeFailureKind,
        detail: String,
        retry: Option<RuntimeRetry>,
    },
    ContextCompaction {
        text: String,
    },
    Image {
        media_type: Option<String>,
        source: ImageSource,
    },
    File {
        path: String,
        bytes: u64,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum ImageSource {
    Path {
        path: String,
        /// Digest of the bytes actually sent. A path from native history
        /// alone gives us no evidence about the original file contents.
        #[serde(
            default,
            rename = "contentSha256",
            skip_serializing_if = "Option::is_none"
        )]
        content_sha256: Option<[u8; 32]>,
    },
    Data {
        data: String,
    },
}

impl ImageSource {
    pub fn sent_file(path: String, bytes: &[u8]) -> Self {
        Self::Path {
            path,
            content_sha256: Some(Sha256::digest(bytes).into()),
        }
    }

    fn content_digest(&self) -> Option<[u8; 32]> {
        match self {
            Self::Path { content_sha256, .. } => *content_sha256,
            Self::Data { data } => {
                let mut bytes = base64::read::DecoderReader::new(
                    data.as_bytes(),
                    &base64::engine::general_purpose::STANDARD,
                );
                let mut hash = Sha256::new();
                std::io::copy(&mut bytes, &mut hash).ok()?;
                Some(hash.finalize().into())
            }
        }
    }

    pub fn from_data_url(url: &str) -> Option<(Option<String>, Self)> {
        let (header, data) = url.strip_prefix("data:")?.split_once(',')?;
        let media_type = header.strip_suffix(";base64")?;
        Some((
            (!media_type.is_empty()).then(|| media_type.to_owned()),
            Self::Data { data: data.into() },
        ))
    }
}

#[cfg(test)]
mod input_content_tests {
    use super::*;

    fn input(id: &str, blocks: Vec<MessageBlock>) -> Message {
        Message {
            id: id.into(),
            role: MessageRole::User,
            completed: true,
            timestamp_unix_ms: None,
            timestamp_is_observed: false,
            blocks,
            turn_settings: None,
            turn_usage: None,
            branch_point: None,
            agent_source: None,
            phase: None,
            delivery: Default::default(),
        }
    }

    fn text(text: &str) -> MessageBlock {
        MessageBlock::Text { text: text.into() }
    }

    fn image(data: &str, media_type: Option<&str>) -> MessageBlock {
        MessageBlock::Image {
            media_type: media_type.map(str::to_owned),
            source: ImageSource::Data { data: data.into() },
        }
    }

    #[test]
    fn confirmed_identity_uses_only_evidence_of_changed_input() {
        let original = input(
            "user",
            vec![
                text("check"),
                MessageBlock::File {
                    path: "/live/file.txt".into(),
                    bytes: 10,
                },
                image("YWJj", Some("image/png")),
                image("ZGVm", Some("image/jpeg")),
            ],
        );
        let replay = input(
            "user",
            vec![
                image("ZGVm", None),
                text("check\n\n附件：\n- /native/file.txt"),
                image("YWJj", Some("IMAGE/PNG")),
            ],
        );
        assert!(original.same_input_content(&replay));
        let mut unrelated = replay.clone();
        unrelated.id = "other".into();
        assert!(!original.same_input_content(&unrelated));

        let mut changed = replay.clone();
        changed.blocks[2] = image("YWJk", None);
        assert!(!original.same_input_content(&changed));
        changed.blocks[1] = text("changed\n\n附件：\n- /native/file.txt");
        assert!(!original.same_input_content(&changed));

        let partial = input("user", vec![text("check")]);
        assert!(original.same_input_content(&partial));
        let cohub = input("user", vec![text("check\nFiles:\n- `/native/file.txt`")]);
        assert!(original.same_input_content(&cohub));
    }

    #[test]
    fn content_only_pairing_compares_order_and_image_digests() {
        let live = input(
            "temporary",
            vec![
                text("check"),
                MessageBlock::Image {
                    media_type: Some("image/png".into()),
                    source: ImageSource::sent_file("/live/image.png".into(), b"abc"),
                },
            ],
        );
        let mut replay = input("native", vec![text("check"), image("YWJj", None)]);
        assert!(live.same_input_content(&replay));
        replay.blocks[1] = image("YWJk", Some("IMAGE/PNG"));
        assert!(!live.same_input_content(&replay));
        replay.blocks[1] = image("YWJj", None);
        replay.blocks.reverse();
        assert!(!live.same_input_content(&replay));
        replay.id = live.id.clone();
        assert!(live.same_input_content(&replay));
    }
}
