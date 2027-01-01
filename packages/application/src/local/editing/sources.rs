use super::*;

type Link = crate::config::ConversationLink;
pub(super) type EditSources = (Link, Vec<browsing::HistorySnapshot>, Vec<Message>);

pub(crate) struct EditSourceRead {
    pub(super) link: Link,
    source_link: Option<Link>,
    parts: Vec<EditReadPart>,
}

enum EditReadPart {
    Native(browsing::HistoryRead),
    Retained(browsing::HistorySnapshot),
}

pub(crate) struct LoadedEditSources {
    link: Link,
    source_link: Option<Link>,
    parts: Vec<LoadedEditPart>,
}

enum LoadedEditPart {
    Native(browsing::LoadedHistory),
    Retained(browsing::HistorySnapshot),
}

impl EditSourceRead {
    pub(crate) fn load(&self) -> Result<LoadedEditSources, RuntimeError> {
        let parts = self
            .parts
            .iter()
            .enumerate()
            .map(|(index, part)| match part {
                EditReadPart::Native(read) => read
                    .clone()
                    .load_with_context(&self.link.id, Some(index))
                    .map(LoadedEditPart::Native),
                EditReadPart::Retained(snapshot) => {
                    snapshot.try_clone().map(LoadedEditPart::Retained)
                }
            })
            .collect::<Result<_, _>>()?;
        Ok(LoadedEditSources {
            link: self.link.clone(),
            source_link: self.source_link.clone(),
            parts,
        })
    }
}

impl LoadedEditSources {
    pub(in crate::local) fn reader(
        &self,
        index: usize,
    ) -> Option<std::borrow::Cow<'_, runtime_source::Reader>> {
        match self.parts.get(index)? {
            LoadedEditPart::Native(loaded) => Some(loaded.reader()),
            LoadedEditPart::Retained(_) => None,
        }
    }

    pub(in crate::local) fn tail_reader(
        &self,
    ) -> Option<std::borrow::Cow<'_, runtime_source::Reader>> {
        self.reader(self.parts.len() - 1)
    }

    pub(in crate::local) fn verify_segments(&self) -> Result<(), RuntimeError> {
        for (segment, part) in self.link.segments.iter().zip(&self.parts) {
            let snapshot = match part {
                LoadedEditPart::Native(loaded) => &loaded.snapshot,
                LoadedEditPart::Retained(snapshot) => snapshot,
            };
            continuation::verify_segment(segment, &snapshot.messages)
                .map_err(continuation::SegmentGap::into_error)?;
        }
        Ok(())
    }

    pub(in crate::local) fn tail(&self) -> &browsing::HistorySnapshot {
        match self.parts.last().expect("captured source tail") {
            LoadedEditPart::Native(loaded) => &loaded.snapshot,
            LoadedEditPart::Retained(snapshot) => snapshot,
        }
    }
    pub(in crate::local) fn native_sources(&self) -> Vec<&browsing::HistorySnapshot> {
        self.parts
            .iter()
            .map(|part| match part {
                LoadedEditPart::Native(loaded) => &loaded.snapshot,
                LoadedEditPart::Retained(snapshot) => snapshot,
            })
            .collect()
    }

    pub(in crate::local) fn check_sources(
        &self,
        expected: &[&browsing::HistorySnapshot],
    ) -> Result<(), RuntimeError> {
        if self.parts.len() != expected.len() {
            return Err(edit_history_changed("source_read"));
        }
        for (index, (part, baseline)) in self.parts.iter().zip(expected).enumerate() {
            let snapshot = match part {
                LoadedEditPart::Native(history) => &history.snapshot,
                LoadedEditPart::Retained(history) => history,
            };
            if snapshot.conversation.id != baseline.conversation.id {
                return Err(edit_history_changed("source_read"));
            }
            let original = checked_branch_prefix(&self.link, index, &baseline.messages)?;
            let fresh = checked_branch_prefix(&self.link, index, &snapshot.messages)?;
            if !super::baseline::same_edit_messages(original, fresh) {
                return Err(edit_history_changed("source_read"));
            }
        }
        Ok(())
    }

    pub(super) fn validate_source_configuration(
        &self,
        core: &CoreRuntime,
    ) -> Result<(), RuntimeError> {
        if core.link_of(&self.link.id) != self.source_link.as_ref()
            || self.parts.iter().any(|part| {
                matches!(part, LoadedEditPart::Native(history) if !history.source().is_current(core))
            })
        {
            return Err(edit_history_changed("source_read"));
        }
        Ok(())
    }

    pub(super) fn verify_visible_edit(
        &self,
        core: &CoreRuntime,
        current: &ConversationSnapshot,
    ) -> Result<(), RuntimeError> {
        self.validate_source_configuration(core)?;
        let boundaries = self
            .link
            .segments
            .iter()
            .enumerate()
            .map(|(index, segment)| core.boundary_message(segment, index))
            .collect();
        let displayed = self.display_for_fork(self.source_link.is_none(), boundaries)?;
        if !core.same_visible_edit_history(current, &displayed) {
            return Err(edit_history_changed("source_read"));
        }
        Ok(())
    }

    pub(super) fn display_for_fork(
        &self,
        simple: bool,
        boundaries: Vec<Message>,
    ) -> Result<Retained<Vec<Message>>, RuntimeError> {
        if simple {
            return Ok(self
                .tail()
                .try_clone()?
                .into_retained()
                .map(|snapshot| snapshot.messages));
        }
        let mut displayed = Vec::new();
        let mut retention = DataRetention::default();
        for ((index, (segment, part)), boundary) in self
            .link
            .segments
            .iter()
            .zip(&self.parts)
            .enumerate()
            .zip(boundaries)
        {
            let source = match part {
                LoadedEditPart::Native(history) => &history.snapshot,
                LoadedEditPart::Retained(history) => history,
            };
            let verified = continuation::verify_segment(segment, &source.messages)
                .map_err(continuation::SegmentGap::into_error)?;
            continuation::append_displayed_segment(
                &self.link,
                index,
                &mut displayed,
                verified.display(index),
                || boundary,
            );
            retention = retention.merge(
                source
                    .retention
                    .try_clone()
                    .map_err(|error| RuntimeError::context("分叉来源保留额度", error))?,
            );
        }
        Ok(Retained::from_parts(displayed, retention))
    }
}

impl CoreRuntime {
    pub(super) fn simple_source(&self, conversation_id: &str) -> bool {
        self.link_of(conversation_id).is_none_or(|link| {
            matches!(link.segments.as_slice(), [segment] if segment.cutoff.is_none() && segment.handoff.is_none() && segment.imported.is_none() && segment.excluded_message_ids.is_empty() && !segment.deleted)
        })
    }

    pub(in crate::local) fn link_of(
        &self,
        conversation_id: &str,
    ) -> Option<&crate::config::ConversationLink> {
        self.conversation_links
            .iter()
            .find(|link| link.id == conversation_id)
    }

    pub(in crate::local) fn prepare_edit_sources(
        &self,
        current: &ConversationSnapshot,
    ) -> Result<EditSourceRead, RuntimeError> {
        self.prepare_edit_sources_through(current, None)
    }

    pub(super) fn prepare_edit_sources_through(
        &self,
        current: &ConversationSnapshot,
        last_segment: Option<usize>,
    ) -> Result<EditSourceRead, RuntimeError> {
        let source_link = self.link_of(&current.conversation.id).cloned();
        let link = match &source_link {
            Some(link) => link.clone(),
            None => Link {
                id: current.conversation.id.clone(),
                segments: vec![
                    self.segment_reference(
                        self.session
                            .projected()
                            .ok_or_else(|| RuntimeError::invalid("会话未打开"))?,
                    )?,
                ],
            },
        };
        let parts =
            link.segments
                .iter()
                .take(last_segment.map_or(link.segments.len(), |index| index + 1))
                .map(|segment| {
                    if segment.runtime_type_id.uses_acp_client()
                        && self.session.projected().is_some_and(|raw| {
                            raw.conversation.id == segment.native_conversation_id
                        })
                    {
                        return Ok(EditReadPart::Retained(
                            self.owned_native_snapshot()?.expect("active ACP source"),
                        ));
                    }
                    self.with_segment_source(
                        segment,
                        |retained| Ok(EditReadPart::Retained(retained)),
                        |read| Ok(EditReadPart::Native(read)),
                    )
                })
                .collect::<Result<_, _>>()?;
        Ok(EditSourceRead {
            link,
            source_link,
            parts,
        })
    }

    pub(super) fn read_edit_sources(
        &mut self,
        current: &ConversationSnapshot,
        fork_target: Option<&str>,
    ) -> Result<EditSources, RuntimeError> {
        let loaded = self.prepare_edit_sources(current)?.load()?;
        self.finish_edit_sources(current, loaded, fork_target)
    }

    pub(super) fn finish_edit_sources(
        &mut self,
        current: &ConversationSnapshot,
        loaded: LoadedEditSources,
        fork_target: Option<&str>,
    ) -> Result<EditSources, RuntimeError> {
        let LoadedEditSources {
            link,
            source_link,
            parts,
        } = loaded;
        if self.link_of(&current.conversation.id) != source_link.as_ref() {
            return Err(edit_history_changed("source_read"));
        }
        let linked = source_link.is_some();
        let mut sources = Vec::new();
        let mut displayed = Vec::new();
        for ((index, segment), part) in link.segments.iter().enumerate().zip(parts) {
            let snapshot = match part {
                LoadedEditPart::Native(loaded) => self.finish_history_read(loaded)?,
                LoadedEditPart::Retained(snapshot) => snapshot,
            };
            let verified = continuation::verify_segment(segment, &snapshot.messages)
                .map_err(continuation::SegmentGap::into_error)?;
            if linked {
                continuation::append_displayed_segment(
                    &link,
                    index,
                    &mut displayed,
                    verified.display(index),
                    || self.boundary_message(segment, index),
                );
            } else {
                displayed.extend_from_slice(verified.native_messages());
            }
            sources.push(snapshot);
        }
        let matches = match fork_target {
            Some(target) => self.same_visible_fork_history(current, &displayed, target),
            None => self.same_visible_edit_history(current, &displayed),
        };
        if !matches {
            tracing::warn!(target: "velune_application", event = "conversation_edit_conflict", phase = "source_read", conversation_id = %current.conversation.id, runtime_id = %current.context_runtime_id, current_messages = current.messages.len(), source_messages = displayed.len());
            if let Err(error) =
                self.refresh_claude_edit_baseline(current, linked.then_some(&link), sources)
            {
                tracing::warn!(target: "velune_application", event = "conversation_edit_baseline_refresh_failed", conversation_id = %current.conversation.id, detail = %error);
            }
            return Err(edit_history_changed("source_read"));
        }
        Ok((link, sources, displayed))
    }

    pub(in crate::local) fn finish_handoff_sources(
        &self,
        loaded: LoadedEditSources,
    ) -> Result<
        (
            browsing::HistorySnapshot,
            Option<continuation::LogicalProjection>,
        ),
        RuntimeError,
    > {
        let LoadedEditSources {
            link,
            source_link,
            parts,
        } = loaded;
        if self.link_of(&link.id) != source_link.as_ref() {
            return Err(edit_history_changed("source_read"));
        }
        let mut parts = parts.into_iter();
        let mut next = || match parts.next().expect("each segment has a captured source") {
            LoadedEditPart::Native(loaded) => self.finish_history_read(loaded),
            LoadedEditPart::Retained(snapshot) => Ok(snapshot),
        };
        if let Some(link) = source_link {
            let (tail, projection) = self.read_link_with(&link, |_| next())?;
            projection.require_handoff_history(&tail.messages)?;
            Ok((tail, Some(projection)))
        } else {
            Ok((next()?, None))
        }
    }

    pub(super) fn refresh_claude_edit_baseline(
        &mut self,
        current: &ConversationSnapshot,
        link: Option<&crate::config::ConversationLink>,
        sources: Vec<browsing::HistorySnapshot>,
    ) -> Result<(), RuntimeError> {
        if self.session.conversation_id() != Some(current.conversation.id.as_str())
            || self.session.executing()
            || !self.session.can_reopen_execution()
            || self
                .resolve_runtime_address(&current.context_runtime_id)
                .configured_instance()?
                .type_id
                != RuntimeKind::ClaudeCode
        {
            return Ok(());
        }
        let mut sources = sources.into_iter();
        let mut next = || {
            sources
                .next()
                .ok_or_else(|| RuntimeError::invalid("会话缺少原生来源"))
        };
        let (snapshot, projection) = if let Some(link) = link {
            let (snapshot, projection) = self.read_link_with(link, |_| next())?;
            (snapshot, Some(projection))
        } else {
            (next()?, None)
        };
        self.invalidate_execution()?;
        self.present_history(snapshot, projection);
        Ok(())
    }

    pub(in crate::local) fn backup_edit_links(&self) -> Result<(), RuntimeError> {
        use std::io::Write;
        if self.repository.load_conversation_links()? != self.conversation_links {
            return Err(RuntimeError::invalid(
                "会话关联已在别处改变，请重新打开后再编辑",
            ));
        }
        let directory = self.options.home_directory.join("conversation-edits");
        let mut builder = std::fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.create(&directory)?;
        let mut nonce = [0; 16];
        getrandom::fill(&mut nonce)
            .map_err(|error| RuntimeError::invalid_message(error.to_string()))?;
        let name: String = nonce.iter().map(|byte| format!("{byte:02x}")).collect();
        let path = directory.join(format!("{name}.json"));
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let bytes = match std::fs::read(self.options.home_directory.join("conversation-links.json"))
        {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                serde_json::to_vec_pretty(
                    &json!({"schemaVersion":3,"links":self.conversation_links}),
                )?
            }
            Err(error) => return Err(error.into()),
        };
        let mut file = options.open(path)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
        #[cfg(unix)]
        std::fs::File::open(&directory)?.sync_all()?;
        Ok(())
    }
}
