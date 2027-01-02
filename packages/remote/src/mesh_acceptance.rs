use crate::{
    protocol::{Envelope, Reply, Request},
    trust::TrustBundle,
    *,
};
use serde::{Serialize, de::DeserializeOwned};
use std::{
    future::Future,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use velune_application_api::{
    AgentRuntime, ApplicationReply, ChangeNotice, ClientViewId, CloudflareDeployEnvironment,
    CloudflareDeployRequest, CloudflareDeployResult, Command, CommandKind, ComposedTurn,
    ExecutionContext, LogicalWorkspace, LogicalWorkspaceInput, Response, Revision,
    RuntimeEnvironmentSpec, RuntimeExecution, RuntimeHome, RuntimeInstance, RuntimeKind,
    RuntimeTransport, RuntimeUpdate, RuntimeWorkspaceCapabilities, RuntimeWorkspaceCatalog,
    SendQueueOperation, SnapshotResult, WorkspaceCatalog, WorkspaceCommandRequest,
    WorkspaceCommandResult, WorkspaceProjectionOutcome, WorkspaceRemoveEffect,
    conversation::RuntimeInteractionReply,
};
mod business;
use business::{
    business_kinds, exercise_change_feed, exercise_history_operations, exercise_requests,
    wait_for_reply,
};
mod discovery;
mod workspace_commands;
use discovery::{connect_member, discover_member};
mod outbox;
mod recovery;
use recovery::assert_completed_send;

mod hello;
mod port_forward;
mod telemetry;
pub(crate) use hello::HelloProbe;

const WAIT: Duration = Duration::from_secs(30);
const RUNTIME: &str = "synthetic-runtime";
const CONVERSATION: &str = "synthetic-conversation";
const VIEW: &str = "synthetic-mesh-view";
const UNKNOWN_MESSAGE: &str = "synthetic-unknown-native-outcome";
const HELD_MESSAGE: &str = "synthetic-effect-held-across-relay-failure";

fn run(future: impl Future<Output = ()>) {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            tokio::time::timeout(Duration::from_secs(120), future)
                .await
                .expect("合成设备网络验收超时");
        });
}

async fn eventually(label: &str, mut condition: impl FnMut() -> bool) {
    tokio::time::timeout(WAIT, async {
        while !condition() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("等待失败：{label}"));
}

fn config() -> EndpointConfig {
    EndpointConfig {
        relay: RelayConfig::default(),
        discovery: DiscoveryConfig::None,
        local_discovery: false,
        bind_addresses: vec!["127.0.0.1:0".parse().unwrap()],
        request_timeout: Duration::from_secs(5),
        ..EndpointConfig::default()
    }
}

fn view() -> ClientViewId {
    ClientViewId(VIEW.into())
}

fn execution() -> ExecutionContext {
    ExecutionContext {
        expected_revision: Some(Revision(17)),
    }
}

fn read() -> Command {
    Command::ReadConversation {
        runtime_id: RUNTIME.into(),
        conversation_id: CONVERSATION.into(),
    }
}

fn send(text: &str) -> Command {
    Command::SendCurrentTurn {
        source_runtime_id: RUNTIME.into(),
        conversation_id: CONVERSATION.into(),
        turn: ComposedTurn {
            ignore_daily_limit: false,
            text: text.into(),
            effort: None,
            permission_mode: None,
            attachments: Vec::new(),
        },
    }
}

fn approve() -> Command {
    Command::ReplyRuntimeInteraction {
        runtime_id: RUNTIME.into(),
        conversation_id: CONVERSATION.into(),
        interaction_id: "synthetic-approval".into(),
        reply: RuntimeInteractionReply::Decision {
            option_id: "allow-once".into(),
        },
    }
}

#[derive(Debug, Clone)]
struct Invocation {
    operator: String,
    view: ClientViewId,
    execution: ExecutionContext,
    kind: CommandKind,
    queue_operation: Option<serde_json::Value>,
}

struct RecordingHandler {
    revision: u64,
    calls: Mutex<Vec<Invocation>>,
    sends: AtomicUsize,
    approvals: AtomicUsize,
    completed_sends: AtomicUsize,
    finish_held_send: tokio::sync::Semaphore,
}

impl RecordingHandler {
    fn new(revision: u64) -> Self {
        Self {
            revision,
            calls: Mutex::new(Vec::new()),
            sends: AtomicUsize::new(0),
            approvals: AtomicUsize::new(0),
            completed_sends: AtomicUsize::new(0),
            finish_held_send: tokio::sync::Semaphore::new(0),
        }
    }

    fn assert_operator(&self, operator: &str, expected: &[CommandKind]) {
        let calls = self.calls.lock().unwrap();
        assert_eq!(
            calls.iter().map(|call| call.kind).collect::<Vec<_>>(),
            expected
        );
        for call in calls.iter() {
            assert_eq!(call.operator, operator, "中转不得替换原始操作者");
            assert_eq!(call.view, view());
            assert_eq!(
                call.execution.expected_revision,
                execution().expected_revision
            );
        }
    }

    fn assert_idle(&self) {
        assert!(self.calls.lock().unwrap().is_empty(), "中转执行业务了");
        assert_eq!(self.sends.load(Ordering::SeqCst), 0);
        assert_eq!(self.approvals.load(Ordering::SeqCst), 0);
    }
}

fn fixture_workspace(name: String) -> LogicalWorkspace {
    LogicalWorkspace {
        id: "workspace".into(),
        name,
        description: None,
        default_branch: Some("main".into()),
        repository_url: None,
        projections: Vec::new(),
        created_at_unix_ms: 1,
        updated_at_unix_ms: 1,
    }
}

impl Handler for RecordingHandler {
    fn agent_mcp(
        &self,
        peer: String,
        caller: String,
        operation: serde_json::Value,
    ) -> McpFuture<'_> {
        Box::pin(async move {
            Ok(
                serde_json::json!({"owner": self.revision, "peer":peer, "caller":caller, "operation":operation}),
            )
        })
    }

    fn execute(&self, context: RequestContext, command: Command) -> HandlerFuture<'_> {
        Box::pin(async move {
            self.calls.lock().unwrap().push(Invocation {
                operator: context.peer_id,
                view: context.view,
                execution: context.execution,
                kind: command.kind(),
                queue_operation: match &command {
                    Command::EditSendQueue { operation, .. } => {
                        Some(serde_json::to_value(operation).unwrap())
                    }
                    _ => None,
                },
            });
            let mut snapshot = SnapshotResult {
                composer_target_basis: None,
                submission_receipt: None,
                continuation: None,
                snapshot: None,
                submitted_message_id: None,
            };
            let response = match command {
                Command::ListAgentRuntimes => Response::ListAgentRuntimes(Vec::new()),
                Command::ReadConversationHistoryPage { .. } => {
                    Response::ReadConversationHistoryPage(None)
                }
                Command::ReadConversationHistoryPayloads { .. } => {
                    Response::ReadMessagePayloads(Vec::new())
                }
                Command::DeclareOversizedComposerAttachment { name, bytes } => {
                    Response::UploadComposerAttachment(velune_application_api::ComposerAttachment {
                        id: "fixture-attachment".into(),
                        name,
                        bytes,
                        delivery_issue: velune_application_api::composer_attachment_size_issue(
                            bytes,
                        ),
                    })
                }
                Command::AwaitChanges { conversations, .. } => {
                    Response::AwaitChanges(ChangeNotice {
                        list: 10,
                        composer: 5,
                        conversations: conversations
                            .into_iter()
                            .skip(1)
                            .map(|watch| velune_application_api::ConversationChange {
                                observation: None,
                                runtime_id: watch.runtime_id,
                                conversation_id: watch.conversation_id,
                                since: watch.since,
                                update: velune_application_api::SnapshotUpdate::Absent,
                            })
                            .collect(),
                        topics: Vec::new(),
                    })
                }
                Command::InspectCloudflareDeployEnvironment => {
                    Response::CloudflareDeployEnvironment(CloudflareDeployEnvironment {
                        wrangler_available: true,
                        wrangler_version: Some("4.119.0".into()),
                        authenticated: true,
                        account_name: None,
                        account_id: None,
                        docker_available: true,
                        docker_version: None,
                        template_available: true,
                        detail: None,
                    })
                }
                Command::ListCloudflareSandboxes { .. } => {
                    Response::CloudflareSandboxes(Vec::new())
                }
                Command::DeployCloudflareSandbox { request } => {
                    let endpoint_url = "https://fixture.example.workers.dev".to_owned();
                    Response::CloudflareSandboxDeployed(CloudflareDeployResult {
                        runtime: AgentRuntime {
                            id: RUNTIME.into(),
                            name: "Synthetic Cloudflare runtime".into(),
                            spec: RuntimeEnvironmentSpec::CloudflareSandbox {
                                endpoint_url: endpoint_url.clone(),
                                sandbox_id: request.sandbox_id.clone(),
                                managed_home_root: None,
                                remote_resources_directory: None,
                            },
                            built_in: false,
                            environment_settings: Default::default(),
                            enabled: true,
                        },
                        endpoint_url,
                        worker_name: request.worker_name,
                        sandbox_id: request.sandbox_id,
                        instance_type: request.instance_type,
                        token_saved: true,
                    })
                }
                Command::ListWorkspaces => Response::WorkspaceCatalog(WorkspaceCatalog {
                    workspaces: vec![fixture_workspace("Example".into())],
                    runtime_descriptors: Vec::new(),
                }),
                Command::UpsertWorkspace { workspace } => {
                    Response::Workspace(fixture_workspace(workspace.name))
                }
                Command::DeleteWorkspace { .. } => Response::Ack,
                Command::AttachWorkspaceProjection { .. } => {
                    Response::WorkspaceProjection(WorkspaceProjectionOutcome::ApprovalRequired {
                        detail: "Approve in Cage".into(),
                    })
                }
                Command::DetachWorkspaceProjection { .. } => {
                    Response::Workspace(fixture_workspace("Example".into()))
                }
                Command::RunRuntimeCommand { request } => {
                    Response::RuntimeCommand(WorkspaceCommandResult {
                        runtime_id: request.runtime_id,
                        workspace_id: request.workspace_id,
                        resolved_cwd: "/project".into(),
                        exit_code: 0,
                        stdout: "fixture".into(),
                        stderr: String::new(),
                        truncated: false,
                        duration_ms: 1,
                        timed_out: false,
                    })
                }
                Command::ListRuntimeWorkspaces { runtime_id } => {
                    assert_eq!(runtime_id, RUNTIME);
                    Response::RuntimeWorkspaceCatalog(RuntimeWorkspaceCatalog {
                        runtime_id,
                        capabilities: RuntimeWorkspaceCapabilities {
                            can_list: true,
                            provision_modes: Vec::new(),
                            can_edit: false,
                            can_remove: false,
                            remove_effect: WorkspaceRemoveEffect::Unsupported,
                            can_refresh: false,
                        },
                        workspaces: Vec::new(),
                    })
                }
                Command::UpsertRuntimeWithExecution {
                    mut runtime,
                    execution,
                } => {
                    runtime.set_execution(execution).unwrap();
                    let cohub = RuntimeInstance {
                        id: "synthetic-cohub".into(),
                        type_id: RuntimeKind::Cohub,
                        ..runtime.clone()
                    };
                    Response::UpsertRuntimeWithExecution(RuntimeUpdate {
                        harness_executable_health: None,
                        runtime_instances: vec![runtime, cohub],
                        runtime_types: Vec::new(),
                        execution_invalidated: true,
                        runtime_availability: Default::default(),
                    })
                }
                Command::ReadConversation {
                    runtime_id,
                    conversation_id,
                } => {
                    assert_eq!(runtime_id, RUNTIME);
                    assert_eq!(conversation_id, CONVERSATION);
                    Response::ReadConversation(snapshot)
                }
                Command::CancelObservedTurn { turn_id, .. } if turn_id == "observed" => {
                    Response::Cancel(snapshot)
                }
                Command::EditSendQueue { .. } => Response::EditSendQueue(snapshot),
                Command::SendCurrentTurn {
                    source_runtime_id,
                    conversation_id,
                    turn,
                }
                | Command::SendTurn {
                    source_runtime_id,
                    conversation_id,
                    turn,
                    ..
                } => {
                    assert_eq!(source_runtime_id, RUNTIME);
                    assert_eq!(conversation_id, CONVERSATION);
                    let number = self.sends.fetch_add(1, Ordering::SeqCst) + 1;
                    if turn.text == UNKNOWN_MESSAGE {
                        return Err(velune_application_api::Failure::new(
                            velune_application_api::FailureClass::OutcomeUnknown,
                            "synthetic prompt receipt unavailable",
                        )
                        .with_code("runtime_operation_indeterminate"));
                    }
                    if turn.text == HELD_MESSAGE {
                        self.finish_held_send.acquire().await.unwrap().forget();
                    }
                    snapshot.submitted_message_id = Some(format!(
                        "synthetic-owner-{}-message-{number}",
                        self.revision
                    ));
                    self.completed_sends.fetch_add(1, Ordering::SeqCst);
                    Response::SendTurn(snapshot)
                }
                Command::ReplyRuntimeInteraction {
                    runtime_id,
                    conversation_id,
                    interaction_id,
                    reply,
                } => {
                    assert_eq!(runtime_id, RUNTIME);
                    assert_eq!(conversation_id, CONVERSATION);
                    assert_eq!(interaction_id, "synthetic-approval");
                    assert!(
                        matches!(reply, RuntimeInteractionReply::Decision { option_id }
                        if option_id == "allow-once")
                    );
                    self.approvals.fetch_add(1, Ordering::SeqCst);
                    Response::ReplyRuntimeInteraction(snapshot)
                }
                _ => panic!("验收不应触发其他业务命令"),
            };
            Ok(ApplicationReply {
                revision: Revision(self.revision),
                response,
                host_clock_unix_ms: None,
            })
        })
    }
}
struct Device {
    id: String,
    service: Arc<RemoteAccessService>,
    store: Arc<DeviceStore>,
    handler: Arc<RecordingHandler>,
}

impl Device {
    fn forwards(&self) -> u64 {
        self.service
            .network()
            .unwrap()
            .mesh
            .forwarded_streams_for_test()
    }
}

struct Phone {
    id: String,
    service: Arc<RemoteAccessService>,
    store: Arc<DeviceStore>,
}

impl Phone {
    async fn new(name: &str) -> Self {
        let identity = DeviceIdentity::generate(name.into()).unwrap();
        let id = identity.id();
        let store = Arc::new(DeviceStore::memory());
        let service = Arc::new(
            RemoteAccessService::bind(identity, config(), store.clone(), None)
                .await
                .unwrap(),
        );
        assert!(service.read_state().unwrap().control_ingress);
        service.set_control_ingress(false).unwrap();
        assert!(!service.read_state().unwrap().control_ingress);
        assert_isolated(&service);
        Self { id, service, store }
    }

    fn forwards(&self) -> u64 {
        forwarded(&self.service)
    }
}

fn assert_isolated(service: &RemoteAccessService) {
    let descriptor = service.descriptor().unwrap();
    assert!(descriptor.relay_urls.is_empty());
    assert!(descriptor.lookup_urls.is_empty());
    assert!(!descriptor.direct_addresses.is_empty());
    assert!(
        descriptor
            .direct_addresses
            .iter()
            .all(|address| address.ip().is_loopback())
    );
}

async fn full_device(name: &str, revision: u64) -> Device {
    bind_full_device(
        DeviceIdentity::generate(name.into()).unwrap(),
        Arc::new(DeviceStore::memory()),
        revision,
    )
    .await
}

async fn bind_full_device(
    identity: DeviceIdentity,
    store: Arc<DeviceStore>,
    revision: u64,
) -> Device {
    let id = identity.id();
    let handler = Arc::new(RecordingHandler::new(revision));
    let service = Arc::new(
        RemoteAccessService::bind(identity, config(), store.clone(), Some(handler.clone()))
            .await
            .unwrap(),
    );
    assert_isolated(&service);
    Device {
        id,
        service,
        store,
        handler,
    }
}

async fn persistent_full_device(home: &std::path::Path, name: &str, revision: u64) -> Device {
    bind_full_device(
        DeviceIdentity::load_or_create(&home.join("synthetic-identity.json"), name.into()).unwrap(),
        Arc::new(DeviceStore::open(&home.join("synthetic-members.json")).unwrap()),
        revision,
    )
    .await
}

fn forwarded(service: &RemoteAccessService) -> u64 {
    service.network().unwrap().mesh.forwarded_streams_for_test()
}

struct Chain {
    devices: Vec<Device>,
}

impl Chain {
    async fn new(names: &[&str]) -> Self {
        let mut devices = Vec::new();
        for (index, name) in names.iter().enumerate() {
            devices.push(full_device(name, (index as u64 + 1) * 100).await);
        }
        let chain = Self { devices };
        chain.block_shortcuts();
        chain
    }

    fn block_shortcuts(&self) {
        for (source, device) in self.devices.iter().enumerate() {
            for (target, other) in self.devices.iter().enumerate() {
                if source.abs_diff(target) > 1 {
                    device
                        .service
                        .network()
                        .unwrap()
                        .block_outgoing_for_test(&other.id, true)
                        .unwrap();
                }
            }
        }
    }

    async fn pair(&self) {
        for adjacent in self.devices.windows(2) {
            pair_devices(&adjacent[0], &adjacent[1]).await;
        }
    }

    async fn discover(&self, source: usize, target: usize) {
        let (source, target) = (&self.devices[source], &self.devices[target]);
        eventually("自动发现已传递授权的目标", || {
            source
                .service
                .read_state()
                .unwrap()
                .contacts
                .iter()
                .any(|contact| {
                    contact.peer_id == target.id
                        && contact.hosts_sessions
                        && matches!(contact.confirmation, ContactConfirmation::Confirmed { .. })
                })
        })
        .await;
        eventually("双方本机成员根均已取得互控证明", || {
            source.store.allows_control(&source.id, &target.id).unwrap()
                && target.store.allows_control(&target.id, &source.id).unwrap()
        })
        .await;
        assert_local_root(&source.store, &source.id, &target.id);
        assert_local_root(&target.store, &target.id, &source.id);
        assert!(
            matches!(
                source
                    .service
                    .connect_direct_client(&target.id, ClientSession::new().unwrap())
                    .await,
                Err(RemoteError::Unavailable)
            ),
            "拓扑未阻断普通 ALPN 的直达捷径"
        );
    }

    async fn connect_last(&self) -> Arc<Controller> {
        let first = &self.devices[0];
        let last = self.devices.last().unwrap();
        let controller = first.service.controller(&last.id).unwrap();
        tokio::time::timeout(WAIT, controller.connect())
            .await
            .unwrap()
            .unwrap();
        self.assert_route(&controller);
        assert_eq!(controller.descriptor().unwrap().endpoint_id, last.id);
        assert_eq!(
            controller.descriptor().unwrap().incarnation,
            last.service.descriptor().unwrap().incarnation
        );
        controller
    }

    fn assert_route(&self, controller: &Controller) {
        let expected: Vec<_> = self.devices[1..self.devices.len() - 1]
            .iter()
            .map(|device| device.id.clone())
            .collect();
        assert_via(controller, &expected);
    }

    async fn close(&self) {
        for device in &self.devices {
            device.service.close().await.unwrap();
        }
    }
}

async fn pair_devices(operator: &Device, target: &Device) {
    pair_services(&operator.service, &target.service).await;
}

async fn pair_services(operator: &Arc<RemoteAccessService>, target: &Arc<RemoteAccessService>) {
    let operator_id = operator.descriptor().unwrap().endpoint_id;
    let target_id = target.descriptor().unwrap().endpoint_id;
    let offer = target.create_invitation(Duration::from_secs(60)).unwrap();
    let pending = operator.begin_pairing(&offer).await.unwrap();
    assert_eq!(pending.phase, PairingPhase::AwaitingApproval);
    target
        .approve_pairing(&pending.attempt_id, &operator_id)
        .unwrap();
    let status = operator.pairing_status(&target_id).await.unwrap();
    assert!(matches!(status.phase, PairingPhase::Granted));
    assert!(
        target
            .read_state()
            .unwrap()
            .members
            .iter()
            .any(|member| member.peer_id == operator_id)
    );
}

fn block_link(left: &Device, right: &Device, blocked: bool) {
    block_services(&left.service, &right.service, blocked);
}

fn block_services(left: &RemoteAccessService, right: &RemoteAccessService, blocked: bool) {
    let left_id = left.descriptor().unwrap().endpoint_id;
    let right_id = right.descriptor().unwrap().endpoint_id;
    left.network()
        .unwrap()
        .block_outgoing_for_test(&right_id, blocked)
        .unwrap();
    right
        .network()
        .unwrap()
        .block_outgoing_for_test(&left_id, blocked)
        .unwrap();
}

fn assert_local_root(store: &DeviceStore, target: &str, operator: &str) {
    let proof = store.membership_proof(operator).unwrap();
    assert_eq!(proof.root, target);
    assert_eq!(proof.member, operator);
    let chain = &proof.statements;
    assert!(!chain.is_empty());
    assert_eq!(
        chain[0].issuer, target,
        "互控资格必须根植于目标本机正常配对形成的签名，不能只导入远端 grant"
    );
    assert!(chain.iter().all(|statement| !statement.revoked));
    assert_eq!(chain.last().unwrap().subject, operator);
    for adjacent in chain.windows(2) {
        assert_eq!(adjacent[0].subject, adjacent[1].issuer);
    }
    for statement in chain {
        statement.verify().unwrap();
    }
}

fn assert_phone_member(device: &Device, phone: &Phone) {
    assert!(device.store.is_member(&phone.id).unwrap());
    assert!(!device.store.contact(&phone.id).unwrap().hosts_sessions);
    let stored = device.store.snapshot().unwrap();
    let member = stored
        .members
        .iter()
        .find(|member| member.peer_id == phone.id)
        .expect("不可执行的手机仍须进入可见、可撤销的本机成员投影");
    assert_eq!(member.can_execute, Some(false));
    assert!(
        device
            .service
            .read_state()
            .unwrap()
            .members
            .iter()
            .any(|member| member.peer_id == phone.id && member.can_execute == Some(false))
    );
}

fn assert_via(controller: &Controller, expected: &[String]) {
    let status = controller.status().unwrap();
    assert!(
        matches!(status.phase, ControllerPhase::Connected),
        "{}",
        serde_json::to_string(&status).unwrap()
    );
    assert_eq!(status.via_device_ids, expected, "必须报告实际的完整中转链");
}

async fn next_path(observer: &mut PathObserver) -> PathObservation {
    tokio::time::timeout(WAIT, observer.next())
        .await
        .expect("路径观察未返回状态")
        .expect("路径观察应先返回快照")
}

fn assert_routed_path(observation: &PathObservation, target: &str, firsthop_id: u64) {
    assert_eq!(
        observation.status.peer_id, target,
        "路径观察必须归属逻辑目标"
    );
    assert_eq!(
        observation.status.connection_id, firsthop_id,
        "中转路径统计仍来源于物理首跳"
    );
    assert!(
        !observation.status.paths.is_empty(),
        "不能用空路径绕过类型检查"
    );
    assert!(
        observation
            .status
            .paths
            .iter()
            .all(|path| path.kind == PathKind::Other),
        "A 到 B 的物理直连不能被呈现为 A 到 C 的直连"
    );
}

async fn exercise_business(chain: &Chain, controller: &Controller) {
    let target = chain.devices.last().unwrap();
    let intermediaries = &chain.devices[1..chain.devices.len() - 1];
    let relays: Vec<_> = intermediaries
        .iter()
        .map(|device| &device.service)
        .collect();
    let via: Vec<_> = intermediaries
        .iter()
        .map(|device| device.id.clone())
        .collect();
    exercise_requests(controller, target, &relays, &via).await;
    target
        .handler
        .assert_operator(&chain.devices[0].id, &business_kinds());
    assert_eq!(target.handler.sends.load(Ordering::SeqCst), 1);
    assert_eq!(target.handler.approvals.load(Ordering::SeqCst), 1);
    for device in &chain.devices[..chain.devices.len() - 1] {
        device.handler.assert_idle();
    }
    assert!(
        chain.devices[0]
            .store
            .snapshot()
            .unwrap()
            .pending
            .is_empty()
    );
    assert_eq!(
        chain.devices[0]
            .service
            .read_state()
            .unwrap()
            .contacts
            .iter()
            .filter(|contact| contact.peer_id == target.id)
            .count(),
        1,
        "反复交换介绍不得复制目标身份"
    );
}
