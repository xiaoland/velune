use super::*;

fn ambiguous_trajectory_id() -> RuntimeError {
    RuntimeError::invalid("存在多条匹配的脱敏会话记录，请直接从会话视图导出")
}

impl CoreRuntime {
    pub(crate) fn export_conversation_trajectory(
        &self,
        runtime_id: &str,
        conversation_id: &str,
        options: &velune_application_api::TrajectoryExportOptions,
    ) -> Result<velune_application_api::TrajectoryExportResult, RuntimeError> {
        use super::turn_analytics::sanitize_conversation_id;
        let redacted_prefix = conversation_id
            .rsplit_once(':')
            .filter(|(prefix, _)| *prefix == "redacted" || prefix.ends_with(":redacted"))
            .map(|(prefix, _)| prefix);
        let source = if redacted_prefix.is_none() {
            Some(self.conversation_read_address(runtime_id, conversation_id)?)
        } else {
            None
        };
        let runtime_id = source
            .as_ref()
            .map_or(runtime_id, |source| source.source_runtime_id.as_str());
        let conversation_id = source
            .as_ref()
            .map_or(conversation_id, |source| source.logical_id.as_str());
        let sessions = std::iter::once(&self.session).chain(&self.parked);
        let export = |snapshot: &velune_conversation::ConversationSnapshot, runtime_id: &str| {
            let runtime = self
                .resolve_runtime_address(runtime_id)
                .configured_instance()?;
            Ok(crate::trajectory::export_snapshot_trajectory(
                snapshot,
                runtime.type_id,
                &runtime.name,
                options,
            ))
        };
        let export_linked = |snapshot, projection: &continuation::LogicalProjection| {
            let mut projected = self.decorate_snapshot_with(snapshot, Some(projection));
            projected
                .messages
                .retain(|message| !continuation::is_segment_gap(message));
            export(&projected, &projection.origin.runtime_id)
        };
        let mut links = self.conversation_links.iter().filter(|link| {
            link.id == conversation_id || sanitize_conversation_id(&link.id) == conversation_id
        });
        if let Some(link) = links.next() {
            if links.next().is_some() {
                return Err(ambiguous_trajectory_id());
            }
            if let Some((snapshot, projection)) = sessions.clone().find_map(|session| {
                let projection = session
                    .logical_projection
                    .as_ref()
                    .filter(|projection| &projection.link == link)?;
                Some((session.projected()?, projection))
            }) {
                return export_linked(snapshot.clone(), projection);
            }
            let (tail, projection) = self.read_link_with(link, |segment| {
                self.read_segment_with(segment, browsing::HistoryRead::load_for_trajectory)
            })?;
            return export_linked(*tail.snapshot, &projection);
        }

        let in_memory = sessions.filter_map(|session| {
            let snapshot = session.projected()?;
            let native = &snapshot.conversation;
            let matches = if redacted_prefix.is_some() {
                sanitize_conversation_id(&native.id) == conversation_id
                    || session
                        .public_id()
                        .is_some_and(|id| sanitize_conversation_id(id) == conversation_id)
            } else {
                (native.runtime_id == runtime_id || snapshot.context_runtime_id == runtime_id)
                    && (native.id == conversation_id || session.presents(conversation_id))
            };
            matches.then_some((native.id.as_str(), (session, snapshot)))
        });
        let (id, owner, present) = if let Some(prefix) = redacted_prefix {
            let mut candidates = BTreeMap::new();
            for (id, (session, snapshot)) in in_memory {
                candidates.entry(id.to_owned()).or_insert((
                    snapshot.conversation.runtime_id.as_str(),
                    Some((session, snapshot)),
                ));
            }
            for runtime in self.runtime_instances.iter().filter(|runtime| {
                self.runtime_execution_enabled(runtime)
                    && sanitize_conversation_id(&format!("{}:/", runtime.id))
                        .rsplit_once(':')
                        .is_some_and(|(owner_prefix, _)| owner_prefix == prefix)
            }) {
                for id in self.history_ids_for_trajectory(runtime)? {
                    if sanitize_conversation_id(&id) == conversation_id {
                        candidates.entry(id).or_insert((runtime.id.as_str(), None));
                    }
                }
            }
            let mut candidates = candidates.into_iter();
            let candidate = candidates.next().ok_or_else(|| {
                RuntimeError::invalid("未找到对应的原生会话记录，可能已被移走或超出历史范围")
            })?;
            if candidates.next().is_some() {
                return Err(ambiguous_trajectory_id());
            }
            let (id, (owner, present)) = candidate;
            (id, owner, present)
        } else {
            (
                conversation_id.to_owned(),
                runtime_id,
                in_memory.map(|(_, session)| session).next(),
            )
        };
        if let Some((session, snapshot)) = present {
            if let Some(projection) = &session.logical_projection {
                return export_linked(snapshot.clone(), projection);
            }
            return export(snapshot, &snapshot.conversation.runtime_id);
        }
        let snapshot = self
            .prepare_history_read(owner, &id)?
            .load_for_trajectory()?;
        export(&snapshot, owner)
    }
}
