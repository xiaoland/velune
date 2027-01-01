//! Who started a conversation, decided in one place for every client.
//!
//! Evidence comes from two sources: what Velune itself did (a Composer, a
//! collaboration call, a schedule) and what a runtime's native record says
//! about its creating client. Absence of evidence is `Unknown`; it is never
//! read as the user.
use super::*;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash, uniffi::Enum)]
#[serde(rename_all = "lowercase")]
pub enum ConversationOrigin {
    Human,
    Agent,
    Automation,
    Unknown,
}

impl ConversationOrigin {
    pub fn from_initiator(initiator: Option<ConversationInitiator>) -> Self {
        match initiator {
            Some(ConversationInitiator::Human) => Self::Human,
            Some(ConversationInitiator::Agent) => Self::Agent,
            Some(ConversationInitiator::Automation) => Self::Automation,
            None => Self::Unknown,
        }
    }
}

/// A classification plus a stable, data-free code saying why.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OriginDecision {
    pub initiator: Option<ConversationInitiator>,
    pub reason: &'static str,
}

impl OriginDecision {
    const fn of(initiator: ConversationInitiator, reason: &'static str) -> Self {
        Self {
            initiator: Some(initiator),
            reason,
        }
    }

    pub fn origin(self) -> ConversationOrigin {
        ConversationOrigin::from_initiator(self.initiator)
    }
}

pub const CREATION_EVIDENCE_MISSING: &str = "creation_evidence_missing";

/// Codex creation metadata. `source` is the lowercase kind (`cli`, `vscode`,
/// `exec`, `appserver`, `mcp`, `subagent...`); `originator` is the
/// client name reported at `initialize`.
#[derive(Debug, Clone, Copy, Default)]
pub struct CodexOrigin<'a> {
    pub originator: Option<&'a str>,
    pub source: Option<&'a str>,
    pub thread_source: Option<&'a str>,
}

impl CodexOrigin<'_> {
    pub fn classify(&self) -> OriginDecision {
        use ConversationInitiator::{Agent, Human};
        let lower = |text: Option<&str>| text.map(|text| text.trim().to_ascii_lowercase());
        let originator = lower(self.originator);
        let source = lower(self.source).unwrap_or_default();
        let thread_source = lower(self.thread_source);
        let originator = originator.as_deref().unwrap_or_default();
        // Programmatic evidence first: a program driving an interactive client
        // still produced the thread on the program's behalf.
        if thread_source.as_deref() == Some("agent_created_thread") {
            return OriginDecision::of(Agent, "native_codex_agent_created_thread");
        }
        if matches!(originator, "acpsub" | "aither-acp") {
            return OriginDecision::of(Agent, "native_codex_programmatic_client");
        }
        if source.starts_with("subagent") {
            return OriginDecision::of(Agent, "native_codex_subagent");
        }
        if source == "exec" || originator == "codex_exec" {
            return OriginDecision::of(Agent, "native_codex_exec");
        }
        if source == "mcp" {
            return OriginDecision::of(Agent, "native_codex_mcp");
        }
        match (originator, source.as_str()) {
            // Velune names itself at `initialize`. Collaboration and schedules
            // are recorded by Velune and outrank this; what remains is the Composer.
            ("velune", _) => OriginDecision::of(Human, "native_codex_velune_client"),
            ("codex desktop", "vscode") => OriginDecision::of(Human, "native_codex_desktop"),
            ("codex_vscode", "vscode") => {
                OriginDecision::of(Human, "native_codex_vscode_extension")
            }
            (_, "cli") => OriginDecision::of(Human, "native_codex_cli"),
            _ => OriginDecision {
                initiator: None,
                reason: CREATION_EVIDENCE_MISSING,
            },
        }
    }
}

/// Claude Code stamps each record with the client that produced it.
/// `velune` is Velune's own launch (creation marks decide which kind);
/// `cli` and the editor/desktop shells are interactive. `sdk-*` is every `-p`
/// run, including Velune's own native launches, so it cannot tell a program
/// from Velune acting for the user and stays unknown.
pub fn classify_claude_entrypoint(entrypoint: Option<&str>) -> OriginDecision {
    use ConversationInitiator::Human;
    let entrypoint = entrypoint.map(|value| value.trim().to_ascii_lowercase());
    match entrypoint.as_deref() {
        Some("velune") => OriginDecision::of(Human, "native_claude_velune_client"),
        Some("cli" | "claude-vscode" | "claude-desktop") => {
            OriginDecision::of(Human, "native_claude_interactive")
        }
        Some(value) if value.starts_with("sdk") => OriginDecision {
            initiator: None,
            reason: "native_claude_sdk_ambiguous",
        },
        _ => OriginDecision {
            initiator: None,
            reason: CREATION_EVIDENCE_MISSING,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_is_not_the_user() {
        assert_eq!(
            ConversationOrigin::from_initiator(None),
            ConversationOrigin::Unknown
        );
        let decision = CodexOrigin::default().classify();
        assert_eq!(decision.origin(), ConversationOrigin::Unknown);
        assert_eq!(decision.reason, CREATION_EVIDENCE_MISSING);
    }

    #[test]
    fn claude_entrypoints_separate_interactive_from_sdk_and_unknown() {
        let origin = |value| classify_claude_entrypoint(value).origin();
        assert_eq!(origin(Some("cli")), ConversationOrigin::Human);
        assert_eq!(origin(Some("sdk-cli")), ConversationOrigin::Unknown);
        assert_eq!(origin(Some("sdk-ts")), ConversationOrigin::Unknown);
        assert_eq!(origin(Some("mystery")), ConversationOrigin::Unknown);
        assert_eq!(origin(None), ConversationOrigin::Unknown);
    }

    #[test]
    fn programmatic_evidence_outranks_an_interactive_client() {
        let decision = CodexOrigin {
            originator: Some("Codex Desktop"),
            source: Some("vscode"),
            thread_source: Some("agent_created_thread"),
        }
        .classify();
        assert_eq!(decision.origin(), ConversationOrigin::Agent);
    }
}
