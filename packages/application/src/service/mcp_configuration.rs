use super::*;
use crate::local::collaboration::mcp_failure;
use crate::{
    FailureClass, HarnessDiscoveryCandidate, ProviderImportPreview,
    local::{McpCaller, mcp_configuration as facts, model_selection::RuntimeCatalog, target_on},
};
use hmac::{Hmac, Mac};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use velune_mcp::{self as api, Code, Configure, Error as McpError, Object, Reference, Request};

mod discovery;
mod imports;

pub trait RemoteConfigBridge: Send + Sync {
    fn mcp_devices(&self) -> Vec<(String, String)> {
        Vec::new()
    }
    fn route_mcp(
        &self,
        _device: String,
        _caller: String,
        _operation: Value,
        reply: tokio::sync::oneshot::Sender<api::Result>,
    ) {
        let _ = reply.send(Err(facts::remote_unavailable()));
    }
    fn read(&self, section: api::RemoteSettingsSection) -> api::Result;
    fn update(&self, value: api::SectionValue, expected_revision: u64) -> api::Result;
    fn validate(&self, section: api::RemoteSettingsSection) -> api::Result;
}

pub(super) type Reply = tokio::sync::oneshot::Sender<api::Result>;
type Work = Box<dyn FnOnce() + Send>;

pub(super) struct ConfigurationWorker {
    jobs: mpsc::Sender<Work>,
    validation: BTreeMap<String, (Revision, Value)>,
    fingerprint_key: [u8; 32],
}

impl ConfigurationWorker {
    pub(super) fn start() -> std::io::Result<Self> {
        let mut fingerprint_key = [0; 32];
        getrandom::fill(&mut fingerprint_key).map_err(std::io::Error::other)?;
        let (jobs, receiver) = mpsc::channel::<Work>();
        std::thread::Builder::new()
            .name("velune-configuration-probe".into())
            .spawn(move || {
                for work in receiver {
                    work();
                }
            })?;
        Ok(Self {
            jobs,
            validation: BTreeMap::new(),
            fingerprint_key,
        })
    }

    pub(super) fn schedule(&self, work: Work) -> api::Result<()> {
        self.jobs
            .send(work)
            .map_err(|_| McpError::new(Code::Unavailable, "配置探测服务已停止，请重新连接后再探测"))
    }
}

fn unavailable() -> McpError {
    McpError::new(Code::Unavailable, "无法读取或探测设备配置")
}

fn configuration_failure(failure: Failure, reference: &str) -> McpError {
    let revision = failure.current_revision;
    let stale = failure.class() == FailureClass::Stale;
    let mut error = crate::local::collaboration::diagnostic(failure);
    let details = error.details.get_or_insert_with(|| json!({}));
    details["ref"] = json!(reference);
    if stale || revision.is_some() {
        error.code = Code::RevisionConflict;
    }
    if let Some(revision) = revision {
        details["revision"] = json!(revision.0.to_string());
    }
    error
}

fn conflict(reference: &str, revision: Revision, message: &str) -> McpError {
    McpError::new(Code::RevisionConflict, message)
        .with_details(json!({"ref":reference, "revision":revision.0.to_string()}))
}

fn candidate_changed(reference: &str, revision: Revision) -> McpError {
    conflict(reference, revision, "来源或目标已变化，请重新发现候选")
}

fn hash(input: &impl serde::Serialize) -> api::Result<String> {
    let bytes = serde_json::to_vec(input).map_err(|_| unavailable())?;
    Ok(format!("{:x}", Sha256::digest(bytes)))
}

fn harness_id(candidate: &HarnessDiscoveryCandidate) -> api::Result<String> {
    let h = &candidate.harness;
    let hash = hash(&(&h.runtime_id, h.type_id, &h.settings, &h.launch))?;
    Ok(format!("harness-{hash}"))
}

fn harness_fingerprint(candidate: &HarnessDiscoveryCandidate) -> api::Result<String> {
    hash(&(
        harness_id(candidate)?,
        &candidate.version,
        candidate.supported,
    ))
}

struct ProviderScan {
    source: String,
    adapter: String,
    gateway: String,
    preview: ProviderImportPreview,
}

impl ProviderScan {
    fn items(self, device: &str, key: &[u8; 32]) -> Vec<Value> {
        let source = self.source;
        self.preview.providers.into_iter().map(|provider| {
            let models = provider.models.into_iter().map(|model| json!({
                "key": model.candidate_key, "model_id": model.provider_model_id,
                "supported": model.can_import, "effort": model.reasoning_levels,
            })).collect::<Vec<_>>();
            let credential = match provider.credential_status.as_str() {
                "复制来源中的 API key" | "present" | "ready" | "signed_in" => "present",
                "沿用该运行时的 Claude Code 登录" | "oauth" | "login_required" => "login_required",
                "none" | "无需认证" => "not_required",
                _ => "missing",
            };
            let provider_id = provider.id;
            json!({
                "candidate_ref": Reference::new(device, Object::ProviderCandidate(provider_id.clone())).to_string(),
                "source": source,
                "adapter": self.adapter,
                "gateway": self.gateway,
                "version": self.preview.sdk_version,
                "fingerprint": provider_fingerprint(key, &source, &self.gateway, &provider_id, &self.preview.token),
                "supported": provider.can_import,
                "already_configured": provider.already_imported,
                "name": provider.name,
                "protocol": provider.protocol,
                "credential_status": credential,
                "models": models,
                "detail": if provider.can_import { "可从宿主原生配置导入选中的模型" } else { "该来源没有可导入模型" },
            })
        }).collect()
    }
}

fn provider_fingerprint(
    key: &[u8; 32],
    source: &str,
    gateway: &str,
    candidate: &str,
    token: &str,
) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("valid HMAC key");
    for field in [source, gateway, candidate, token] {
        mac.update(&(field.len() as u64).to_be_bytes());
        mac.update(field.as_bytes());
    }
    format!("{:x}", mac.finalize().into_bytes())
}

impl Owner {
    pub(super) fn handle_operation(
        &mut self,
        caller: McpCaller,
        operation: crate::local::collaboration::Operation,
        reply: Reply,
    ) {
        if let Some((caller, request, reply)) = self.application.runtime.route_mcp(
            caller,
            operation,
            reply,
            self.remote_config.as_deref(),
        ) {
            use crate::local::collaboration::LocalCall;
            match request {
                LocalCall::Core(request) => self.handle_mcp(caller, *request, reply),
                LocalCall::EnvironmentPaths(read) => {
                    let work = self.background(move |done| done(read()));
                    if let Err((reply, error)) = self.dispatch(Ok(work), reply) {
                        let _ = reply.send(Err(error));
                    }
                }
            }
        }
    }

    pub(super) fn handle_mcp(&mut self, caller: McpCaller, request: Request, reply: Reply) {
        if let Err(error) = caller.authorize_request(&request) {
            let _ = reply.send(Err(error));
            return;
        }
        if request.requires_configuration() && reply.is_closed() {
            return;
        }
        let result = match request {
            Request::Discover(discover) => self.start_discovery(discover, reply),
            Request::Configure(configure) => self.configure(caller, configure, reply),
            Request::Submit(submit) => {
                self.application.runtime.submit_mcp(caller, submit, reply);
                return;
            }
            mut request => {
                match self
                    .application
                    .runtime
                    .prepare_mcp_history(&caller, &mut request)
                {
                    Ok(Some(read)) => {
                        self.schedule_history_task(Box::new(move |availability| {
                            let loaded = availability.map(|_| read.load());
                            Box::new(move |owner| {
                                if matches!(
                                    &request,
                                    Request::Conversation(
                                        api::Conversation::Fork { .. }
                                            | api::Conversation::EditMessage { .. }
                                    )
                                ) {
                                    match loaded {
                                        Ok(history) => match owner
                                            .application
                                            .runtime
                                            .install_mcp_mutation_history(history)
                                        {
                                            Ok(()) => {
                                                owner.run_mcp_after_history(caller, request, reply)
                                            }
                                            Err(error) => {
                                                let _ = reply.send(Err(error));
                                            }
                                        },
                                        Err(_) => {
                                            let _ = reply.send(Err(McpError::new(
                                                Code::Unavailable,
                                                "会话历史读取服务已停止，请重新连接后再读取",
                                            )));
                                        }
                                    }
                                    return;
                                }
                                let result = loaded
                                    .map_err(|_| {
                                        McpError::new(
                                            Code::Unavailable,
                                            "会话历史读取服务已停止，请重新连接后再读取",
                                        )
                                    })
                                    .and_then(|history| {
                                        owner.application.runtime.finish_mcp_history(
                                            caller,
                                            request,
                                            Some(owner.revision.0),
                                            history,
                                        )
                                    });
                                let _ = reply.send(result);
                            })
                        }));
                    }
                    Ok(None) => {
                        self.run_mcp_after_history(caller, request, reply);
                    }
                    Err(error) => {
                        let _ = reply.send(Err(error));
                    }
                }
                return;
            }
        };
        if let Err((reply, error)) = result {
            let _ = reply.send(Err(error));
        }
    }

    fn run_mcp_after_history(&mut self, caller: McpCaller, request: Request, reply: Reply) {
        use crate::local::collaboration::{McpMutation, McpMutationPlan, mcp_failure};
        if let Request::Conversation(
            operation @ (api::Conversation::Fork { .. } | api::Conversation::EditMessage { .. }),
        ) = request
        {
            match self
                .application
                .runtime
                .prepare_mcp_mutation(&caller, operation)
            {
                Ok(McpMutationPlan::Run(receipt, McpMutation::Fork(read))) => {
                    self.start_mcp_fork_read(receipt, read, reply)
                }
                Ok(McpMutationPlan::Run(receipt, McpMutation::Edit(edit, Some(read)))) => {
                    self.schedule_history_task(Box::new(move |availability| {
                        let loaded = availability
                            .map_err(|_| {
                                McpError::new(
                                    Code::Unavailable,
                                    "会话历史读取服务已停止，请重新连接后再读取",
                                )
                            })
                            .and_then(|_| read.load().map_err(mcp_failure));
                        Box::new(move |owner| match loaded {
                            Ok(loaded) => owner.application.runtime.dispatch_mcp_edit(
                                receipt,
                                *edit,
                                Some(loaded),
                                reply,
                            ),
                            Err(error) => {
                                let _ = reply.send(
                                    owner.application.runtime.fail_mcp_mutation(&receipt, error),
                                );
                            }
                        })
                    }));
                }
                Ok(McpMutationPlan::Run(receipt, McpMutation::Edit(edit, None))) => self
                    .application
                    .runtime
                    .dispatch_mcp_edit(receipt, *edit, None, reply),
                Ok(McpMutationPlan::Reply(result)) => {
                    let _ = reply.send(result);
                }
                Err(error) => {
                    let _ = reply.send(Err(error));
                }
            }
        } else if let Request::Read(read) = &request
            && read.view == Some(api::View::Effective)
            && let Ok(Reference::Device {
                device,
                object: Object::Runtime(id),
            }) = read.reference.parse::<Reference>()
        {
            let reference = Reference::new(&device, Object::Runtime(id.clone())).to_string();
            let result = match self.read_or_execute_mcp(caller, request) {
                Ok(fact) => self.read_model_catalog(id, reference, fact, false, reply),
                Err(error) => Err((reply, error)),
            };
            if let Err((reply, error)) = result {
                let _ = reply.send(Err(error));
            }
        } else {
            let _ = reply.send(self.read_or_execute_mcp(caller, request));
        }
    }

    fn start_mcp_fork_read(
        &mut self,
        receipt: crate::local::collaboration::McpMutationReceipt,
        read: crate::local::editing::ForkRead,
        reply: Reply,
    ) {
        self.schedule_history_task(Box::new(move |availability| {
            let loaded = availability
                .map_err(|_| {
                    McpError::new(
                        Code::Unavailable,
                        "会话历史读取服务已停止，请重新连接后再读取",
                    )
                })
                .and_then(|_| {
                    read.load()
                        .map_err(crate::local::collaboration::mcp_failure)
                });
            Box::new(move |owner| {
                let result = loaded
                    .and_then(|loaded| owner.application.runtime.finish_mcp_fork(&receipt, loaded));
                match result {
                    Ok(Ok(next)) => owner.start_mcp_fork_read(receipt, next, reply),
                    Ok(Err(fact)) => {
                        let _ = reply.send(Ok(fact));
                    }
                    Err(error) => {
                        let _ = reply
                            .send(owner.application.runtime.fail_mcp_mutation(&receipt, error));
                    }
                }
            })
        }));
    }

    fn read_or_execute_mcp(&mut self, caller: McpCaller, request: Request) -> api::Result {
        let effective =
            matches!(&request, Request::Read(read) if read.view == Some(api::View::Effective));
        let mut fact = self.application.runtime.run_mcp(
            caller,
            request,
            Some(self.revision.0),
            self.remote_config.as_deref(),
        )?;
        if effective
            && let Some(key) = fact["ref"].as_str()
            && let Some((revision, validation)) = self.configuration_worker.validation.get(key)
        {
            fact["last_validation"] = validation.clone();
            fact["last_validation"]["current"] = json!(*revision == self.revision);
        }
        Ok(fact)
    }

    fn local_target(&mut self, request: &Request) -> api::Result<String> {
        let device = self.application.runtime.mcp_device()?;
        if request.device()?.is_some_and(|target| target != device) {
            return Err(McpError::new(Code::NotFound, "该引用属于其他设备"));
        }
        Ok(device)
    }

    fn dispatch(&self, work: api::Result<Background>, reply: Reply) -> DispatchResult {
        self.dispatch_probe(work, reply, false)
    }

    fn dispatch_probe(
        &self,
        work: api::Result<Background>,
        reply: Reply,
        settle: bool,
    ) -> DispatchResult {
        let work = match work {
            Ok(work) => work,
            Err(error) => return Err((reply, error)),
        };
        let queued = Arc::new(Mutex::new(Some(reply)));
        let accepted = queued.clone();
        if let Err(error) = self.configuration_worker.schedule(Box::new(move || {
            if let Some(reply) = accepted.lock().expect("configuration reply").take()
                && (settle || !reply.is_closed())
            {
                work(reply);
            }
        })) {
            return Err((
                queued.lock().expect("configuration reply").take().unwrap(),
                error,
            ));
        }
        Ok(())
    }

    fn background<F>(&self, run: F) -> Background
    where
        F: FnOnce(Box<dyn FnOnce(api::Result) + Send>) + Send + 'static,
    {
        Box::new(move |reply| {
            run(Box::new(move |result| {
                let _ = reply.send(result);
            }))
        })
    }

    fn configure(&mut self, caller: McpCaller, request: Configure, reply: Reply) -> DispatchResult {
        let device = match self.local_target(&Request::Configure(request.clone())) {
            Ok(device) => device,
            Err(error) => return Err((reply, error)),
        };
        let raw = request.reference().to_owned();
        let object = match target_on(&device, &raw) {
            Ok(object) => object,
            Err(error) => return Err((reply, error)),
        };
        let canonical = Reference::new(&device, object.clone()).to_string();
        if let Some(section) = request.remote_settings() {
            return self.configure_remote(section, request, canonical, reply);
        }
        let gateway_draft = matches!(
            &request,
            Configure::Update {
                value: api::ConfigurationEdit::Gateway(_),
                ..
            }
        );
        let change = match request {
            Configure::Preview { value, .. } => {
                let result = self
                    .application
                    .runtime
                    .mcp_gateway_preview(&device, &object, value)
                    .map(|mut fact| {
                        fact["ref"] = json!(canonical);
                        fact["revision"] = json!(self.revision.0.to_string());
                        fact["saved"] = json!(false);
                        fact
                    });
                let _ = reply.send(result);
                return Ok(());
            }
            Configure::Validate { .. } => {
                return self.validate_configuration(caller, object, canonical, reply);
            }
            Configure::CreateFromCandidate {
                candidate,
                fingerprint,
            } => {
                return self.import_candidate(
                    &device,
                    object,
                    canonical,
                    candidate,
                    fingerprint,
                    reply,
                );
            }
            Configure::Create { value, .. } => {
                if self.application.runtime.mcp_configuration_exists(&object) {
                    Err(conflict(&canonical, self.revision, "配置对象已存在"))
                } else {
                    facts::create(object.clone(), value).map(|cmd| (self.revision, cmd))
                }
            }
            Configure::Update {
                value, if_revision, ..
            } => api::parse_revision(&if_revision)
                .map(Revision)
                .and_then(|expected| {
                    self.application
                        .runtime
                        .mcp_update(&object, value)
                        .map(|cmd| (expected, cmd))
                }),
        };
        let (expected, command) = match change {
            Ok(change) => change,
            Err(error) => return Err((reply, error)),
        };
        if super::storage::is_presentation(&command) {
            self.save_device_presentation(expected, command, move |result| {
                let _ = reply.send(saved_configuration(&canonical, result));
            });
        } else {
            let before = gateway_draft
                .then(|| self.application.runtime.mcp_gateway_snapshot(&object))
                .flatten();
            let result = self
                .apply_mcp_config(&canonical, expected, command)
                .map(|mut receipt| {
                    if let Some(old) = before {
                        self.application.runtime.mcp_gateway_receipt(
                            &device,
                            &object,
                            &old,
                            &mut receipt,
                        );
                    }
                    receipt
                });
            let _ = reply.send(result);
        }
        Ok(())
    }

    fn configure_remote(
        &self,
        section: api::RemoteSettingsSection,
        request: Configure,
        canonical: String,
        reply: Reply,
    ) -> DispatchResult {
        let prepared = (|| {
            let bridge = self
                .remote_config
                .clone()
                .ok_or_else(facts::remote_unavailable)?;
            let update = match request {
                Configure::Update {
                    value: api::ConfigurationEdit::Section { value },
                    if_revision,
                    ..
                } if matches!(
                    (&value, section),
                    (
                        api::SectionValue::RemoteRelay(_),
                        api::RemoteSettingsSection::Relay
                    ) | (
                        api::SectionValue::McpGateway(_),
                        api::RemoteSettingsSection::Gateway
                    )
                ) =>
                {
                    Some((value, api::parse_revision(&if_revision)?))
                }
                Configure::Validate { .. } => None,
                _ => return Err(facts::invalid()),
            };
            Ok(self.background(move |done| {
                let result = match update {
                    Some((value, expected)) => bridge.update(value, expected),
                    None => bridge.validate(section),
                };
                done(
                    result
                        .map(|mut value| {
                            value["ref"] = json!(canonical);
                            value["section"] = json!(section.name());
                            value
                        })
                        .map_err(|mut error| {
                            if error.code == Code::RevisionConflict {
                                error.details.get_or_insert_with(|| json!({}))["ref"] =
                                    json!(canonical);
                            }
                            error
                        }),
                );
            }))
        })();
        self.dispatch(prepared, reply)
    }

    fn apply_mcp_config(
        &mut self,
        reference: &str,
        expected: Revision,
        command: Command,
    ) -> api::Result {
        saved_configuration(
            reference,
            self.execute_configuration(expected, command)
                .map(|reply| reply.revision),
        )
    }
}

type Background = Box<dyn FnOnce(Reply) + Send>;
type DispatchResult = std::result::Result<(), (Reply, McpError)>;

fn saved_configuration(reference: &str, result: Result<Revision, Failure>) -> api::Result {
    result
        .map(|revision| json!({"ref":reference, "saved":true, "revision":revision.0.to_string()}))
        .map_err(|error| configuration_failure(error, reference))
}

fn discovery_result(items: Vec<Value>, revision: Revision) -> Value {
    json!({"status":"scanned", "items":items, "revision":revision.0.to_string()})
}

fn validation_fact(revision: Revision, result: &str, models: Option<Value>) -> Value {
    let mut fact = json!({
        "revision":revision.0.to_string(), "result":result, "current":true,
        "checked_at_unix_ms":std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default().as_millis() as u64,
    });
    if let Some(models) = models {
        fact["models"] = models;
    }
    fact
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn configuration_intents_wait_for_an_available_probe_worker() {
        let worker = ConfigurationWorker::start().unwrap();
        let (ready, entered) = mpsc::channel();
        let (release, gate) = mpsc::channel();
        worker
            .schedule(Box::new(move || {
                ready.send(()).unwrap();
                gate.recv_timeout(Duration::from_secs(8)).unwrap();
            }))
            .unwrap();
        entered.recv_timeout(Duration::from_secs(5)).unwrap();
        let (sent, received) = mpsc::channel();
        let dispositions = (0..10)
            .map(|index| {
                let reply = sent.clone();
                worker.schedule(Box::new(move || reply.send(index).unwrap()))
            })
            .collect::<Vec<_>>();
        release.send(()).unwrap();
        for disposition in dispositions {
            disposition.unwrap();
        }
        for index in 0..10 {
            assert_eq!(
                received.recv_timeout(Duration::from_secs(5)).unwrap(),
                index
            );
        }
    }
}
