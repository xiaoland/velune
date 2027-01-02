use super::continuation::{ContextImporter, HandoffPlan};
use super::execution_workers::{ExecutionSuccess, OperationOutcome};
use super::*;
use velune_agent_runtime::probe::ProbeCancellation;
use velune_agent_runtime::{
    creation::{DataRetention, Retained},
    import::Context,
};

pub(crate) type PreparedContext = Arc<Retained<Context>>;

struct Export {
    source: runtime_source::RuntimeSourceKey,
    native_id: String,
    target_name: String,
}

impl Export {
    fn load(
        &self,
        reader: Option<&runtime_source::Reader>,
    ) -> Result<Retained<Context>, RuntimeError> {
        export_handoff_context(
            self.source.kind(),
            self.source.runtime_id(),
            &self.native_id,
            reader.unwrap_or_else(|| self.source.reader()),
            &self.target_name,
        )
    }
}

pub(super) fn export_handoff_context(
    kind: RuntimeKind,
    runtime_id: &str,
    native_id: &str,
    reader: &runtime_source::Reader,
    target_name: &str,
) -> Result<Retained<Context>, RuntimeError> {
    use runtime_source::Reader;
    let read = match reader {
        Reader::Pi(config) => {
            let location = pi_location::PiLocation::resolve(config, runtime_id, native_id)?;
            velune_agent_runtime::history::export_pi_context(config, location.path())
                .map(|context| Retained::from_parts(context, DataRetention::default()))
        }
        Reader::Native(config)
            if matches!(kind, RuntimeKind::Codex166 | RuntimeKind::ClaudeCode) =>
        {
            velune_agent_runtime::history::export_context(config, native_id)
        }
        _ => {
            return Err(RuntimeError::invalid(
                "来源运行时尚不支持可靠导出原生上下文，未交接",
            ));
        }
    };
    read.map_err(|error| {
        if error.code() == "portable_summary_required" {
            let failure = crate::Failure::new(
                crate::FailureClass::Unsupported,
                format!("无法切换到「{target_name}」，此来源包含 Codex 加密历史。请在执行配置中选择「沿用当前」再发送，或先准备可移植摘要。"),
            )
            .with_code("portable_summary_required");
            RuntimeError::from(failure)
        } else {
            RuntimeError::context("导出原生上下文", error)
        }
    })
}

struct Import {
    exporter: Export,
    importer: ContextImporter,
    reader: browsing::HistoryRead,
    prepared: Option<PreparedContext>,
    managed: bool,
}

impl Import {
    fn load(
        self,
        source: &browsing::HistorySnapshot,
        reader: Option<&runtime_source::Reader>,
        verify_source: impl FnOnce() -> Result<(), RuntimeError>,
    ) -> Result<browsing::LoadedHistory, RuntimeError> {
        let cwd = source
            .conversation
            .cwd
            .as_deref()
            .ok_or_else(|| RuntimeError::invalid("交接来源缺少工作目录"))?;
        let export;
        let context = if let Some(prepared) = &self.prepared {
            prepared.as_ref().as_ref()
        } else {
            export = self.exporter.load(reader)?;
            export.as_ref()
        };
        verify_source()?;
        let imported = self.importer.run(Path::new(cwd), context, self.managed)?;
        let result = self
            .reader
            .clone()
            .with_native_id(imported.native_id)
            .load();
        if let Err(error) = result.as_ref()
            && let Some(owner) = imported.ownership
            && let runtime_source::Reader::Native(config) = self.reader.source().reader()
            && let Err(cleanup) = velune_agent_runtime::import::cleanup_owned_import(config, &owner)
        {
            return Err(RuntimeError::invalid_message(format!(
                "{error}；目标副本无法清理：{cleanup}；恢复路径：{}",
                owner.source_path().display()
            )));
        }
        result
    }
}

pub(super) struct HandoffIoResult {
    sources: editing::LoadedEditSources,
    target: Option<browsing::LoadedHistory>,
    conversation_id: String,
    native_id: String,
    message: super::attachments::PreparedMessage,
    options: super::model_selection::TurnOptions,
    cohub_source: velune_agent_runtime::cohub::CohubPromptSource,
    codex_mode: Option<velune_agent_runtime::native::CodexCollaborationMode>,
    summary_work_id: Option<String>,
    cancellation: Option<ProbeCancellation>,
}

impl CoreRuntime {
    pub(super) fn start_handoff_history(
        &mut self,
        prompt: conversations::Prompt,
        plan: HandoffPlan,
    ) -> Result<crate::SnapshotResult, RuntimeError> {
        let current = self
            .current_snapshot()
            .ok_or_else(|| RuntimeError::invalid("会话未打开"))?;
        let raw = self
            .session
            .projected()
            .ok_or_else(|| RuntimeError::invalid("会话未打开"))?;
        let reads = self.prepare_edit_sources(&current)?;
        let conversation_id = current.conversation.id.clone();
        let native_id = raw.conversation.id.clone();
        let (importer, summary_work_id) = if let HandoffPlan::Import(prepared) = plan {
            let work_id = prepared.as_ref().and(self.prepared_handoff_work_id.clone());
            let runtime = prompt.options.runtime();
            let source_runtime = self
                .resolve_runtime_address(&raw.conversation.runtime_id)
                .configured_instance()?;
            let source = self.runtime_source_key(source_runtime)?;
            let id = native_id
                .strip_prefix(&format!("{}:", source_runtime.id))
                .ok_or_else(|| {
                    RuntimeError::invalid_conversation_id(&native_id, &source_runtime.id)
                })?;
            (
                Some(Import {
                    exporter: Export {
                        source,
                        native_id: id.to_owned(),
                        target_name: prompt
                            .options
                            .selection()
                            .and_then(|model| self.turn_model_name(&runtime.id, model))
                            .unwrap_or_else(|| runtime.name.clone()),
                    },
                    importer: self.context_importer(runtime)?,
                    reader: self
                        .prepare_history_read(&runtime.id, &format!("{}:import", runtime.id))?,
                    prepared,
                    managed: matches!(
                        prompt.options.selection(),
                        Some(crate::ModelSelection::Managed { .. })
                    ),
                }),
                work_id,
            )
        } else {
            (None, None)
        };
        let message = prompt.message.expect("handoff input");
        let options = prompt.options;
        let codex_mode = prompt.codex_mode;
        let cohub_source = prompt.cohub_source;
        let cancellation = self
            .submission_cancellation
            .as_ref()
            .filter(|(id, _)| id == &current.conversation.id)
            .map(|(_, flag)| flag.clone());
        self.start_live_operation_with_outcome(LiveOperation::Handoff, move |_| {
            let load = || {
                Self::verify_submission_cancellation(cancellation.as_ref())?;
                let sources = reads.load()?;
                sources.verify_segments()?;
                let target = importer
                    .map(|importer| {
                        let reader = sources.tail_reader();
                        importer.load(sources.tail(), reader.as_deref(), || {
                            reads.load()?.check_sources(&sources.native_sources())
                        })
                    })
                    .transpose()?;
                Ok::<_, RuntimeError>(HandoffIoResult {
                    sources,
                    target,
                    conversation_id,
                    native_id,
                    message,
                    options,
                    cohub_source,
                    codex_mode,
                    summary_work_id,
                    cancellation,
                })
            };
            OperationOutcome::completed(
                load().map(|loaded| OperationCompletion::Handoff(Box::new(loaded))),
            )
        })?;
        self.snapshot_result()
    }

    pub(super) fn finish_handoff_history(
        &mut self,
        handoff: HandoffIoResult,
    ) -> Result<ExecutionSuccess, RuntimeError> {
        let imported = handoff.target.as_ref().map(|target| {
            (
                handoff.conversation_id.clone(),
                target.snapshot.conversation.runtime_id.clone(),
                target.snapshot.conversation.id.clone(),
            )
        });
        let result = self.deliver_loaded_handoff(handoff);
        let result = match (result, imported) {
            (Err(error), Some((id, runtime_id, native_id))) => {
                self.unassociated_import(id, runtime_id, native_id, error)
            }
            (result, _) => result?,
        };
        Ok(ExecutionSuccess::Continuation(Box::new(result)))
    }

    fn deliver_loaded_handoff(
        &mut self,
        handoff: HandoffIoResult,
    ) -> Result<crate::SnapshotResult, RuntimeError> {
        Self::verify_submission_cancellation(handoff.cancellation.as_ref())?;
        if !self
            .session
            .projected()
            .is_some_and(|snapshot| snapshot.conversation.id == handoff.native_id)
        {
            return Err(RuntimeError::invalid("准备交接时来源会话已改变"));
        }
        self.ensure_work_ended()?;
        self.require_input_access()?;
        let options = self.refresh_turn_options(&handoff.options, &handoff.native_id)?;
        let (source, projection) = self.finish_handoff_sources(handoff.sources)?;
        let target = handoff
            .target
            .map(|loaded| self.finish_history_read(loaded))
            .transpose()?;
        let raw = self
            .native_snapshot()
            .ok_or_else(|| RuntimeError::invalid("conversation is not active"))?;
        let history = self.seal_handoff_history(source, projection, &raw)?;
        let prompt = conversations::Prompt {
            message: Some(handoff.message),
            options,
            cohub_source: handoff.cohub_source,
            codex_mode: handoff.codex_mode,
            submission_id: None,
        };
        match target {
            Some(imported) => {
                self.continue_imported(prompt, history, imported, handoff.summary_work_id)
            }
            None => self.continue_quoted(prompt, history),
        }
    }
}
