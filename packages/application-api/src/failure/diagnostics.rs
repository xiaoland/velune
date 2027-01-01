use serde::Serialize;
use std::panic::Location;

const MAX_FRAMES: usize = 8;
const MAX_MESSAGE_BYTES: usize = 384;

#[derive(Clone, Debug, Default)]
pub struct FailureDiagnostics {
    origin: Option<&'static Location<'static>>,
    frames: Vec<Frame>,
    omitted_frames: usize,
    shutdown_work_ids: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
struct Frame {
    message: String,
    #[serde(rename = "code.file.path", skip_serializing_if = "Option::is_none")]
    file: Option<&'static str>,
    #[serde(rename = "code.line.number", skip_serializing_if = "Option::is_none")]
    line: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    omitted_before: Option<usize>,
}

impl Frame {
    fn new(message: &str, location: Option<&'static Location<'static>>) -> Self {
        let message = if message.len() > MAX_MESSAGE_BYTES {
            let end = message.floor_char_boundary(MAX_MESSAGE_BYTES - '…'.len_utf8());
            format!("{}…", &message[..end])
        } else {
            message.to_owned()
        };
        Self {
            message,
            file: location.map(Location::file),
            line: location.map(Location::line),
            omitted_before: None,
        }
    }
}

impl FailureDiagnostics {
    #[track_caller]
    pub fn capture() -> Self {
        Self::at(Location::caller())
    }

    pub fn at(location: &'static Location<'static>) -> Self {
        Self {
            origin: Some(location),
            ..Self::default()
        }
    }

    pub fn origin(&self) -> Option<&'static Location<'static>> {
        self.origin
    }

    pub fn set_shutdown_work_ids(&mut self, ids: Vec<String>) {
        self.shutdown_work_ids = ids;
    }

    pub fn shutdown_work_ids(&self) -> &[String] {
        &self.shutdown_work_ids
    }

    #[track_caller]
    pub fn context(mut self, message: &str, cause: &str) -> Self {
        let here = Location::caller();
        if self.frames.is_empty() {
            self.frames.push(Frame::new(cause, self.origin));
        }
        self.frames.insert(0, Frame::new(message, Some(here)));
        self.origin.get_or_insert(here);
        if self.frames.len() > MAX_FRAMES {
            self.omitted_frames += 1;
            self.frames.remove(MAX_FRAMES - 1);
            self.frames[MAX_FRAMES - 1].omitted_before = Some(self.omitted_frames);
        }
        self
    }

    pub fn chain_json(&self, detail: &str) -> String {
        if self.frames.is_empty() {
            serde_json::to_string(&[Frame::new(detail, self.origin)])
        } else {
            serde_json::to_string(&self.frames)
        }
        .expect("serialize diagnostic error frames")
    }
}

// Where a failure was raised is not part of what failed: a failure equals its
// copy after a wire round trip, which drops diagnostics.
impl PartialEq for FailureDiagnostics {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}
impl Eq for FailureDiagnostics {}

// Locations are only meaningful inside this process. Clients get the chain as
// JSON for copying, and anything they send back carries no diagnostics.
uniffi::custom_type!(FailureDiagnostics, Option<String>, {
    lower: |diagnostics| diagnostics.origin.map(|_| diagnostics.chain_json("")),
    try_lift: |_chain| Ok(FailureDiagnostics::default()),
});
