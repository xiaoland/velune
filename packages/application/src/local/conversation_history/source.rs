use super::*;

impl LoadedConversationHistory {
    /// A worker result is only valid for the association and source generation
    /// captured when the read started, including paged and unchanged results.
    pub(in crate::local) fn verify_source(&self, core: &CoreRuntime) -> Result<(), RuntimeError> {
        let captured_link = match &self.parts {
            HistoryParts::Linked { link, .. } => Some(link),
            _ => None,
        };
        if self.generation != core.history_source_generation(&self.id)
            || core.conversation_link(&self.id) != captured_link
            || self.sources.iter().any(|source| !source.is_current(core))
        {
            return Err(history_read_changed());
        }
        Ok(())
    }
}

impl CoreRuntime {
    pub(super) fn history_source_generation(&self, id: &str) -> u64 {
        self.history_source_generations
            .get(id)
            .copied()
            .unwrap_or_default()
    }

    pub(in crate::local) fn changed_history_sources(
        &self,
        links: &[ConversationLink],
    ) -> BTreeSet<String> {
        let previous: BTreeMap<_, _> = self
            .conversation_links
            .iter()
            .map(|link| (&link.id, link))
            .collect();
        let next: BTreeMap<_, _> = links.iter().map(|link| (&link.id, link)).collect();
        previous
            .iter()
            .filter(|(id, link)| next.get(*id) != Some(link))
            .map(|(_, link)| *link)
            .chain(
                next.iter()
                    .filter(|(id, link)| previous.get(*id) != Some(link))
                    .map(|(_, link)| *link),
            )
            .flat_map(|link| {
                std::iter::once(link.id.clone()).chain(
                    link.segments
                        .iter()
                        .map(|segment| segment.native_conversation_id.clone()),
                )
            })
            .collect()
    }

    pub(in crate::local) fn advance_history_source(&mut self, id: &str) {
        let generation = self
            .history_source_generations
            .entry(id.to_owned())
            .or_default();
        *generation = generation.wrapping_add(1);
        self.delivery.discard_history_pages(id);
        for session in std::iter::once(&mut self.session).chain(&mut self.parked) {
            if session.presents(id) {
                session.history_window = None;
                session.legacy_input_identities = None;
                session.source = None;
            }
        }
    }
}
