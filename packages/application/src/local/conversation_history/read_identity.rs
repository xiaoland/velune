use super::*;

#[derive(PartialEq, Eq)]
pub(crate) struct HistoryReadIdentity {
    generation: u64,
    sources: Vec<runtime_source::RuntimeSourceKey>,
    link: Option<ConversationLink>,
}

impl ConversationHistoryRequest {
    pub(crate) fn read_identity(&self) -> Option<HistoryReadIdentity> {
        let (sources, link) = match &self.parts {
            HistoryParts::Native(Ok(read))
            | HistoryParts::Page((read, _))
            | HistoryParts::Submission((read, _)) => (vec![read.source().clone()], None),
            HistoryParts::Linked { link, parts } => {
                let sources = parts
                    .iter()
                    .map(|part| part.as_ref().ok().map(|read| read.source().clone()))
                    .collect::<Option<Vec<_>>>()?;
                (sources, Some(link.clone()))
            }
            _ => return None,
        };
        Some(HistoryReadIdentity {
            generation: self.generation,
            sources,
            link,
        })
    }
}

#[cfg(test)]
pub(crate) static STALL_TIMEOUT_ATTEMPTS: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);

#[cfg(test)]
pub(crate) static STALL_TIMEOUT_ENABLED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

#[cfg(test)]
pub(super) fn synthetic_timeout(
    runtime: &str,
    id: &str,
    generation: u64,
    reopens_projection: bool,
) -> Option<LoadedConversationHistory> {
    if runtime != "owner-stalls-timeout"
        || !STALL_TIMEOUT_ENABLED.load(std::sync::atomic::Ordering::Relaxed)
    {
        return None;
    }
    STALL_TIMEOUT_ATTEMPTS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    Some(LoadedConversationHistory {
        runtime_id: runtime.to_owned(),
        id: id.to_owned(),
        generation,
        parts: HistoryParts::Native(Err(crate::Failure::new(
            crate::FailureClass::Unavailable,
            "synthetic helper timeout",
        )
        .with_code("timeout")
        .into())),
        sources: Vec::new(),
        reopens_projection,
    })
}
