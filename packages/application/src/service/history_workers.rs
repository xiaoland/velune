use super::{handoff::read_handoff_requirement_facts, *};

/// Proof that the caller is a history worker thread. Loads that read native files
/// require it, so the owner cannot run them by mistake.
pub(crate) struct WorkerContext(());

pub(super) struct HistoryJob {
    pub(super) completion: mpsc::Sender<Job>,
    pub(super) id: u64,
    pub(super) work: HistoryWork,
    pub(super) queued_at: Instant,
    pub(super) dispatch: tracing::Dispatch,
    pub(super) span: tracing::Span,
}

pub(super) enum HistoryWork {
    Task(HistoryTask),
    Conversation(ConversationHistoryRequest),
    Fork(Box<crate::local::editing::ForkRead>),
    ListRefresh(ListRefresh),
    ListWindow(ListWindowRead),
    TurnFailures(crate::local::turn_failures::TurnFailureRead),
    CohubLiveness(Vec<crate::local::live::CohubLivenessRead>),
    CohubObservation(Box<crate::local::live::CohubObservationRequest>),
    HandoffRequirements {
        history: velune_agent_runtime::history::HistoryConfig,
        native: Box<velune_agent_runtime::native::NativeConfig>,
        native_id: String,
    },
    StartHandoffSummary {
        native: Box<velune_agent_runtime::native::NativeConfig>,
        request: velune_agent_runtime::native::HandoffSummaryRequest,
    },
    RecoverHandoffFork {
        history: velune_agent_runtime::history::HistoryConfig,
        source_native_id: String,
        work_id: String,
        temporary_thread_id: Option<String>,
        temporary_fingerprint: Option<String>,
    },
    PrepareHandoffContext {
        history: velune_agent_runtime::history::HistoryConfig,
        source_native_id: String,
        source_provider_id: String,
        source_model_id: String,
        summary: Arc<Retained<PreparedHandoffSummary>>,
        work_id: String,
    },
}

pub(super) struct FinishedHistory {
    pub(super) id: u64,
    pub(super) result: HistoryResult,
    pub(super) completion: mpsc::Sender<Job>,
    pub(super) dispatch: tracing::Dispatch,
    pub(super) span: tracing::Span,
}

pub(super) enum HistoryResult {
    Continue(HistoryContinuation),
    Conversation(Box<LoadedConversationHistory>),
    Fork(Box<Result<crate::local::editing::LoadedFork, crate::Error>>),
    ListSourceIndexed(
        Box<LoadedHistoryIndex>,
        mpsc::Sender<Option<ListWindowRead>>,
    ),
    ListSourceSummarized(Box<LoadedListWindow>),
    ListRefreshed,
    ListWindowRead(Box<LoadedListWindow>),
    TurnFailures(Box<crate::local::turn_failures::LoadedTurnFailures>),
    CohubLiveness(Vec<(String, Result<Vec<String>, String>)>),
    CohubObservation(Box<crate::local::live::CohubObservationResult>),
    HandoffRequirements(Box<Result<Retained<HandoffRequirementFacts>, (String, String)>>),
    HandoffSummaryStarted {
        work_id: String,
        result: Box<Result<velune_agent_runtime::native::NativeSession, (String, String)>>,
    },
    HandoffForkRecovered {
        work_id: String,
        result: Result<velune_agent_runtime::native::HandoffSummaryRecovery, (String, String)>,
    },
    PreparedHandoffContext {
        work_id: String,
        result: Box<Result<Retained<velune_agent_runtime::import::Context>, (String, String)>>,
    },
}

type HistoryContinuation = Box<dyn FnOnce(&mut super::owner::Owner) + Send>;
type HistoryTask = Box<dyn FnOnce(Result<&WorkerContext, Failure>) -> HistoryContinuation + Send>;

impl super::owner::Owner {
    pub(super) fn schedule_history_task(
        &mut self,
        work: Box<dyn FnOnce(Result<(), Failure>) -> HistoryContinuation + Send>,
    ) {
        self.schedule_history_read_task(Box::new(move |worker| work(worker.map(|_| ()))));
    }

    pub(super) fn schedule_history_read_task(&mut self, work: HistoryTask) {
        let job = HistoryJob {
            completion: self.owner_sender.clone(),
            id: self.sequence,
            work: HistoryWork::Task(work),
            queued_at: Instant::now(),
            dispatch: tracing::dispatcher::get_default(Clone::clone),
            span: tracing::Span::current(),
        };
        if let Err(mpsc::SendError(job)) = self.history.foreground.send(job)
            && let HistoryWork::Task(work) = job.work
        {
            work(Err(Failure::new(
                velune_application_api::FailureClass::Unavailable,
                "会话历史读取服务不可用，请重新连接应用执行端",
            )))(self);
        }
    }
}

pub(super) struct HistoryWorkers {
    pub(super) foreground: mpsc::Sender<HistoryJob>,
    pub(super) index: mpsc::SyncSender<HistoryJob>,
    pub(super) maintenance: mpsc::SyncSender<HistoryJob>,
    stopped: Arc<AtomicBool>,
}

impl HistoryWorkers {
    pub(super) fn start() -> std::io::Result<Self> {
        let (foreground, foreground_rx) = mpsc::channel::<HistoryJob>();
        let (index, index_rx) = mpsc::sync_channel::<HistoryJob>(2);
        let (maintenance, maintenance_rx) = mpsc::sync_channel::<HistoryJob>(8);
        let stopped = Arc::new(AtomicBool::new(false));
        let foreground_rx = Arc::new(Mutex::new(foreground_rx));
        for (name, receiver) in [
            ("open-0", foreground_rx.clone()),
            ("open-1", foreground_rx),
            ("index", Arc::new(Mutex::new(index_rx))),
            ("maintenance", Arc::new(Mutex::new(maintenance_rx))),
        ] {
            let stopped = stopped.clone();
            std::thread::Builder::new()
                .name(format!("velune-history-{name}"))
                .spawn(move || {
                    let worker = WorkerContext(());
                    loop {
                        let job = receiver.lock().expect("history job queue").recv();
                        let Ok(HistoryJob { completion, id, work, queued_at, dispatch, span }) = job else {
                            break;
                        };
                        if stopped.load(Ordering::Acquire) {
                            break;
                        }
                        // Codex 分页已经拿到数据时，手机不必等只读进程退出。
                        // 仍由本工作线程收尾，然后才接受下一次读取。
                        let cleanup = matches!(&work, HistoryWork::Conversation(read) if read.reads_codex_page())
                            .then(velune_agent_runtime::reaping::Capture::start);
                        let result = tracing::dispatcher::with_default(&dispatch, || {
                            let _entered = span.enter();
                            match work {
                                HistoryWork::Task(work) => HistoryResult::Continue(work(Ok(&worker))),
                                HistoryWork::Conversation(request) => {
                                    let (runtime_id, conversation_id_sha256) = request.diagnostic_address();
                                    tracing::info!(target: "velune_application", event = "conversation_history_read", phase = "worker_queue", runtime_id, logical_conversation_id_sha256 = %conversation_id_sha256, elapsed_ms = queued_at.elapsed().as_millis() as u64);
                                    HistoryResult::Conversation(Box::new(request.load()))
                                }
                                HistoryWork::Fork(request) => {
                                    HistoryResult::Fork(Box::new(request.load()))
                                }
                                HistoryWork::ListRefresh(request) => {
                                    tracing::info!(target: "velune_application", event = "conversation_list", phase = "worker_queue", elapsed_ms = queued_at.elapsed().as_millis() as u64);
                                    let publish = |result| completion.send(Job::HistoryFinished(Box::new(FinishedHistory {
                                        id,
                                        result,
                                        completion: completion.clone(),
                                        dispatch: dispatch.clone(),
                                        span: span.clone(),
                                    }))).ok();
                                    request.load(|loaded| {
                                        let (window, work) = mpsc::channel();
                                        publish(HistoryResult::ListSourceIndexed(Box::new(loaded), window))?;
                                        work.recv().ok().flatten()
                                    }, |loaded| {
                                        let _ = publish(HistoryResult::ListSourceSummarized(Box::new(loaded)));
                                    });
                                    HistoryResult::ListRefreshed
                                }
                                HistoryWork::ListWindow(window) => {
                                    tracing::info!(target: "velune_application", event = "list_window_read", phase = "worker_queue", elapsed_ms = queued_at.elapsed().as_millis() as u64);
                                    HistoryResult::ListWindowRead(Box::new(window.load()))
                                }
                                HistoryWork::TurnFailures(read) => {
                                    HistoryResult::TurnFailures(Box::new(read.load(&worker)))
                                }
                                HistoryWork::CohubLiveness(targets) => {
                                    let results = targets
                                        .into_iter()
                                        .map(crate::local::live::CohubLivenessRead::load)
                                        .collect();
                                    HistoryResult::CohubLiveness(results)
                                }
                                HistoryWork::CohubObservation(request) => {
                                    HistoryResult::CohubObservation(Box::new(request.connect()))
                                }
                                HistoryWork::HandoffRequirements { history, native, native_id } => {
                                    tracing::info!(target: "velune_application", event = "handoff_requirements_read", phase = "worker_queue", elapsed_ms = queued_at.elapsed().as_millis() as u64);
                                    let result = read_handoff_requirement_facts(&history, &native, &native_id);
                                    HistoryResult::HandoffRequirements(Box::new(result))
                                }
                                HistoryWork::StartHandoffSummary { native, request } => {
                                    let work_id = request.work_id.clone();
                                    tracing::info!(target: "velune_application", event = "handoff_summary_start", phase = "worker_queue", work_id = %work_id, native_id = %request.source_native_id, elapsed_ms = queued_at.elapsed().as_millis() as u64);
                                    let result = match velune_agent_runtime::native::NativeSession::connect(*native) {
                                        Ok(mut session) => match session.begin_handoff_summary(request) {
                                            Ok(()) => Ok(session),
                                            Err(error) => {
                                                let failure = (error.code().to_owned(), error.to_string());
                                                let _ = session.shutdown();
                                                Err(failure)
                                            }
                                        },
                                        Err(error) => Err((error.code().to_owned(), error.to_string())),
                                    };
                                    HistoryResult::HandoffSummaryStarted { work_id, result: Box::new(result) }
                                }
                                HistoryWork::RecoverHandoffFork {
                                    history,
                                    source_native_id,
                                    work_id,
                                    temporary_thread_id,
                                    temporary_fingerprint,
                                } => {
                                    tracing::info!(target: "velune_application", event = "handoff_fork_recovery", phase = "worker_queue", elapsed_ms = queued_at.elapsed().as_millis() as u64);
                                    let result = velune_agent_runtime::history::recover_codex_handoff_summary(
                                        &history,
                                        &source_native_id,
                                        &work_id,
                                        temporary_thread_id.as_deref(),
                                        temporary_fingerprint.as_deref(),
                                    )
                                    .map_err(|error| (error.code().to_owned(), error.to_string()));
                                    HistoryResult::HandoffForkRecovered { work_id, result }
                                }
                                HistoryWork::PrepareHandoffContext {
                                    history,
                                    source_native_id,
                                    source_provider_id,
                                    source_model_id,
                                    summary,
                                    work_id,
                                } => {
                                    tracing::info!(target: "velune_application", event = "handoff_context_prepare", phase = "worker_queue", elapsed_ms = queued_at.elapsed().as_millis() as u64);
                                    let result = (|| {
                                        let matches = velune_agent_runtime::history::verify_codex_handoff_summary_source(
                                            &history,
                                            &source_native_id,
                                            &source_provider_id,
                                            &source_model_id,
                                            &summary.source_turn_id,
                                            &summary.source_fingerprint,
                                        )
                                        .map_err(|error| (error.code().to_owned(), error.to_string()))?;
                                        if !matches {
                                            return Err(("source_changed".into(), "摘要准备后来源会话已改变，请重新准备".into()));
                                        }
                                        let context = velune_agent_runtime::history::export_codex_context_with_summary(
                                            &history,
                                            &source_native_id,
                                            &summary.text,
                                        )
                                        .map_err(|error| (error.code().to_owned(), error.to_string()))?;
                                        let still_matches = velune_agent_runtime::history::verify_codex_handoff_summary_source(
                                            &history,
                                            &source_native_id,
                                            &source_provider_id,
                                            &source_model_id,
                                            &summary.source_turn_id,
                                            &summary.source_fingerprint,
                                        )
                                        .map_err(|error| (error.code().to_owned(), error.to_string()))?;
                                        if !still_matches {
                                            return Err(("source_changed".into(), "准备导入期间来源会话已改变，请重新准备".into()));
                                        }
                                        Ok(context)
                                    })();
                                    HistoryResult::PreparedHandoffContext { work_id, result: Box::new(result) }
                                }
                            }
                        });
                        if completion.send(Job::HistoryFinished(Box::new(FinishedHistory { id, result, completion: completion.clone(), dispatch, span }))).is_err() {
                            break;
                        }
                        drop(cleanup);
                    }
                })?;
        }
        Ok(Self {
            foreground,
            index,
            maintenance,
            stopped,
        })
    }
}

impl Drop for HistoryWorkers {
    fn drop(&mut self) {
        self.stopped.store(true, Ordering::Release);
    }
}
