use super::*;
use velune_application_api::{
    CommandKind, ComposerContextKey, ComposerTarget, ComposerTargetBasis, ComposerTargetChoices,
    ComposerTargetRequest, NextTurnInput, PermissionOptions, RuntimeUpdate,
};
use velune_application_api::{FailureClass, ManagedModelUnavailableReason};
use velune_test_support::TempRoot;

#[path = "application_tests/linked_file.rs"]
mod linked_file;
#[cfg(all(unix, feature = "external-control"))]
#[path = "application_tests/mcp.rs"]
mod mcp;
#[cfg(feature = "local-runtime")]
#[path = "application_tests/resume.rs"]
mod resume;

fn permission_read_failure() -> Failure {
    let mut failure = Failure::new(
        FailureClass::Unavailable,
        "Synthetic Space runtime read failure",
    )
    .with_code("cohub_capabilities_space_access_denied");
    failure.phase = "cohub_space_runtime_read".into();
    failure
}

const HOST_RECORD: &str = "/host-only/.claude/projects/p/session.jsonl";

struct Invocation {
    peer: String,
    kind: CommandKind,
    expected: Option<Revision>,
}

struct OwnerState {
    #[cfg(feature = "local-runtime")]
    window: Option<resume::Window>,
    revision: Revision,
    calls: Vec<Invocation>,
    mutations: usize,
}

struct RecordingOwner(Mutex<OwnerState>);

impl RecordingOwner {
    fn new() -> Self {
        Self(Mutex::new(OwnerState {
            #[cfg(feature = "local-runtime")]
            window: None,
            revision: Revision(41),
            calls: Vec::new(),
            mutations: 0,
        }))
    }

    fn kinds(&self) -> Vec<CommandKind> {
        self.0
            .lock()
            .unwrap()
            .calls
            .iter()
            .map(|call| call.kind)
            .collect()
    }
}

impl velune_remote::Handler for RecordingOwner {
    fn execute(
        &self,
        context: velune_remote::RequestContext,
        command: Command,
    ) -> velune_remote::HandlerFuture<'_> {
        Box::pin(async move {
            let mut state = self.0.lock().unwrap();
            state.calls.push(Invocation {
                peer: context.peer_id.clone(),
                kind: command.kind(),
                expected: context.execution.expected_revision,
            });
            let response = match command {
                Command::ReadComposerOwner => Response::ReadComposerOwner("synthetic-owner".into()),
                Command::ReadComposerTargetBasis { request, .. } => {
                    let owner_id = "synthetic-owner".to_owned();
                    let context = ComposerContextKey::Conversation {
                        owner_id: owner_id.clone(),
                        conversation_id: request.conversation_id.clone().unwrap(),
                    };
                    let runtime_id = request.runtime_id.clone();
                    Response::ReadComposerTargetBasis(ComposerTargetBasis {
                        request,
                        owner_id,
                        context,
                        default_runtime_id: runtime_id.clone(),
                        validated_managed_effort: None,
                        history_input: None,
                        input: NextTurnInput {
                            runtime_id,
                            runtime_type: None,
                            providers: Vec::new(),
                            catalog: None,
                            known_efforts: None,
                            permission_options: Some(PermissionOptions::Unknown {
                                cause: permission_read_failure(),
                            }),
                            turn_settings: Vec::new(),
                            conversation_runtime_id: None,
                            same_account_model_keys: Vec::new(),
                            model_record_key: None,
                            kept: None,
                            runtime_choices: None,
                            agent_permission: None,
                            new_conversation: Default::default(),
                            routes: vec![],
                        },
                    })
                }
                Command::ReadReasoningEfforts {
                    model_record_key, ..
                } => {
                    let reason = match model_record_key.as_str() {
                        "provider-disabled" => ManagedModelUnavailableReason::ProviderDisabled,
                        "route-disabled" => ManagedModelUnavailableReason::RouteDisabled,
                        "no-available-members" => ManagedModelUnavailableReason::NoAvailableMembers,
                        _ => ManagedModelUnavailableReason::Missing,
                    };
                    return Err(reason.failure());
                }
                Command::ReadConfiguration => {
                    let mut failure =
                        Failure::new(FailureClass::Unavailable, "synthetic history unavailable")
                            .with_code("timeout");
                    failure.phase = "history_index".into();
                    return Err(failure);
                }
                Command::ReadTranscriptFile {
                    message,
                    source: TranscriptFileSource::Link { href },
                    range: Some(range),
                    ..
                } => Response::ReadTranscriptFile(linked_file::reply(message, &href, range)),
                Command::ReadNativeStore { .. } => {
                    Response::ReadNativeStore(Some(velune_application_api::NativeStore {
                        path: HOST_RECORD.into(),
                        bytes: Some(4096),
                    }))
                }
                Command::ReadSessionInfo {
                    conversation_id, ..
                } => Response::ReadSessionInfo(velune_application_api::SessionInfo {
                    conversation_id,
                    sections: vec![velune_application_api::SessionInfoSection {
                        id: "identity".into(),
                        title: velune_application_api::LocalizedText::plain("标识与记录"),
                        rows: vec![velune_application_api::SessionInfoRow {
                            id: "identity.path".into(),
                            label: velune_application_api::LocalizedText::plain("原生记录位置"),
                            value: velune_application_api::SessionInfoValue::Text {
                                text: HOST_RECORD.into(),
                            },
                            copy_text: Some(HOST_RECORD.into()),
                        }],
                    }],
                }),
                Command::ReadConversationActivity { .. } => {
                    Response::ReadConversationActivity(ConversationActivity {
                        side_chats: vec![velune_application_api::SideChatActivity {
                            parent_conversation_id: "parent".into(),
                            side_chat_id: "side-chat:123".into(),
                            first_question: "Side question".into(),
                            choice: velune_application_api::TurnChoice {
                                effort: Some("high".into()),
                                ..Default::default()
                            },
                            runtime_id: "codex".into(),
                            unread: true,
                        }],
                        sessions: Vec::new(),
                        finished: Vec::new(),
                        cursor: 0,
                    })
                }
                Command::DeleteRuntime { id } if id == "unconfirmed" => {
                    let mut failure =
                        Failure::new(FailureClass::OutcomeUnknown, "synthetic operation")
                            .with_code("runtime_operation_indeterminate");
                    failure.phase = "runtime_management".into();
                    return Err(failure);
                }
                Command::DeleteRuntime { .. } => {
                    if context.execution.expected_revision != Some(state.revision) {
                        let mut error = Failure::new(FailureClass::Stale, "synthetic stale editor");
                        error.current_revision = Some(state.revision);
                        return Err(error);
                    }
                    state.revision.0 += 1;
                    state.mutations += 1;
                    Response::DeleteRuntime(RuntimeUpdate {
                        harness_executable_health: None,
                        runtime_instances: Vec::new(),
                        runtime_types: Vec::new(),
                        execution_invalidated: false,
                        runtime_availability: Default::default(),
                    })
                }
                #[cfg(feature = "local-runtime")]
                command if state.window.is_some() => {
                    state.window.as_mut().unwrap().execute(context, command)
                }
                _ => panic!("unexpected synthetic command"),
            };
            Ok(ApplicationReply {
                revision: state.revision,
                response,
            })
        })
    }
}

struct Fixture {
    host: VeluneRemoteEndpoint,
    client: Arc<VeluneRemoteEndpoint>,
    handler: Arc<RecordingOwner>,
    _state: TempRoot,
}

fn endpoint_options(directory: &TempRoot, name: &str) -> BindingRemoteOptions {
    BindingRemoteOptions {
        identity_file: directory
            .join(format!("{name}-identity"))
            .to_string_lossy()
            .into_owned(),
        state_file: directory
            .join(format!("{name}-state.json"))
            .to_string_lossy()
            .into_owned(),
        device_name: format!("Synthetic {name}"),
        relay: RelayConfig::default(),
        discovery: DiscoveryConfig::None,
        path_policy: PathPolicy::Automatic,
        bind_addresses: vec!["127.0.0.1:0".into()],
        request_timeout_ms: 5000,
    }
}

impl Fixture {
    fn new() -> Self {
        let directory = TempRoot::new("remote-preparation");
        let client =
            VeluneRemoteEndpoint::open(endpoint_options(&directory, "client"), None).unwrap();
        let handler = Arc::new(RecordingOwner::new());
        let host = VeluneRemoteEndpoint {
            owner: ServiceOwner::bind(
                endpoint_options(&directory, "host"),
                RemoteRuntime::new().unwrap(),
                Some(handler.clone()),
                client.owner.telemetry.clone(),
                #[cfg(all(unix, feature = "external-control"))]
                None,
            )
            .unwrap(),
        };
        Self {
            host,
            client,
            handler,
            _state: directory,
        }
    }

    fn connect(&self) -> Arc<VeluneApplication> {
        let invitation = self.host.create_invitation(60).unwrap();
        assert!(invitation.encoded.starts_with("velune://pair/v3/"));
        let pending = self.client.begin_pairing(invitation.encoded).unwrap();
        let peer = self.host.descriptor().unwrap().endpoint_id;
        assert!(
            self.client
                .connect(peer.clone(), "unapproved".into())
                .is_err()
        );
        assert!(
            self.handler.kinds().is_empty(),
            "preparation must remain behind control authorization"
        );
        self.host
            .approve_pairing(
                pending.attempt_id,
                self.client.descriptor().unwrap().endpoint_id,
            )
            .unwrap();
        self.client.pairing_status(peer.clone()).unwrap();
        self.client.connect(peer, "synthetic-view".into()).unwrap()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.client.shutdown().unwrap();
        self.host.shutdown().unwrap();
    }
}

#[test]
fn preparation_does_not_read_history_and_retains_the_edit_revision_contract() {
    let fixture = Fixture::new();
    let proxy = fixture.connect();
    assert_eq!(fixture.handler.kinds(), [CommandKind::ReadComposerOwner]);
    assert!(matches!(
        proxy.list(),
        Err(BindingError::Diagnostic {
            failure_class: FailureClass::Unavailable,
            detail, phase, code,
            ..
        }) if detail == "synthetic history unavailable" && code == "timeout" && phase == "history_index"
    ));
    assert_eq!(
        fixture.handler.kinds(),
        [
            CommandKind::ReadComposerOwner,
            CommandKind::ReadConfiguration
        ]
    );

    proxy.delete_runtime("synthetic".into()).unwrap();
    fixture.handler.0.lock().unwrap().revision = Revision(43);
    let activity = proxy.conversation_activity(0).unwrap();
    assert!(activity.sessions.is_empty());
    let [side] = activity.side_chats.as_slice() else {
        panic!("missing side chat across the paired connection")
    };
    assert_eq!(side.parent_conversation_id, "parent");
    assert_eq!(side.side_chat_id, "side-chat:123");
    assert_eq!(side.first_question, "Side question");
    assert_eq!(side.runtime_id, "codex");
    assert_eq!(side.choice.effort.as_deref(), Some("high"));
    assert!(side.unread);
    assert!(matches!(
        proxy.delete_runtime("synthetic".into()),
        Err(BindingError::Diagnostic {
            failure_class: FailureClass::Stale,
            detail,
            ..
        }) if detail == "synthetic stale editor"
    ));
    let state = fixture.handler.0.lock().unwrap();
    assert_eq!(state.mutations, 1);
    assert_eq!(state.calls.last().unwrap().expected, Some(Revision(42)));
    let client_id = fixture.client.descriptor().unwrap().endpoint_id;
    assert!(state.calls.iter().all(|call| call.peer == client_id));
}

#[test]
fn remote_diagnostics_keep_the_business_phase_and_request_identity() {
    let fixture = Fixture::new();
    let proxy = fixture.connect();
    assert!(matches!(
        proxy.delete_runtime("unconfirmed".into()),
        Err(BindingError::Diagnostic {
            code,
            phase,
            request_id: Some(request),
            operation_id,
            failure_class: FailureClass::OutcomeUnknown,
            ..
        }) if code == "runtime_operation_indeterminate" && phase == "runtime_management"
            && request.sequence > 0 && !operation_id.is_empty()
    ));
}

#[test]
fn remote_managed_model_failures_keep_the_typed_reason_across_the_wire() {
    let fixture = Fixture::new();
    let proxy = fixture.connect();
    for (key, reason) in [
        ("missing", ManagedModelUnavailableReason::Missing),
        (
            "provider-disabled",
            ManagedModelUnavailableReason::ProviderDisabled,
        ),
        (
            "route-disabled",
            ManagedModelUnavailableReason::RouteDisabled,
        ),
        (
            "no-available-members",
            ManagedModelUnavailableReason::NoAvailableMembers,
        ),
    ] {
        let Err(BindingError::Diagnostic {
            code,
            phase,
            detail,
            failure_class,
            ..
        }) = proxy.reasoning_efforts("runtime".into(), key.into())
        else {
            panic!("{key} unexpectedly succeeded")
        };
        assert_eq!(failure_class, FailureClass::RejectedInput, "{key}");
        assert_eq!(code, reason.code(), "{key}");
        assert_eq!(phase, "managed_model_selection", "{key}");
        assert_eq!(detail, reason.message(), "{key}");
    }
}

#[cfg(all(unix, feature = "local-runtime"))]
#[test]
fn io_closed_and_unsupported_failures_include_user_facing_copy() {
    let directory = TempRoot::new("binding-failures");
    let client = VeluneRemoteEndpoint::open(endpoint_options(&directory, "client"), None).unwrap();
    let local = VeluneApplication::open(BindingOptions {
        home_directory: directory.join("app").to_string_lossy().into_owned(),
        resources_directory: directory.to_string_lossy().into_owned(),
    })
    .unwrap();
    let view = local.with_client_view("closed-view".into()).unwrap();
    view.shutdown_stopping_work().unwrap();

    let cases = [
        (
            FailureClass::Io,
            client
                .start_local_control(directory.join("missing").to_string_lossy().into_owned())
                .unwrap_err(),
        ),
        (FailureClass::Closed, view.shutdown_impact().unwrap_err()),
        (
            FailureClass::Unsupported,
            local.remote_backend().err().expect("local backend"),
        ),
    ];
    client.shutdown().unwrap();
    for (
        class,
        BindingError::Diagnostic {
            failure_class,
            user_facing,
            request_id,
            ..
        },
    ) in cases
    {
        assert_eq!(failure_class, class);
        assert!(request_id.is_none());
        assert!(!user_facing.title.template.trim().is_empty(), "{class:?}");
        assert!(
            !user_facing.explanation.template.trim().is_empty(),
            "{class:?}"
        );
    }
}

/// A paired phone must show the paired host's record location. Reading it
/// locally would show the phone's own (nonexistent) path, or none at all.
#[test]
fn paired_device_session_info_and_native_store_come_from_the_host() {
    let fixture = Fixture::new();
    let proxy = fixture.connect();
    let info = proxy
        .session_info("runtime".into(), "session".into())
        .unwrap();
    assert_eq!(info.conversation_id, "session");
    assert_eq!(
        info.sections[0].rows[0].copy_text.as_deref(),
        Some(HOST_RECORD)
    );
    let store = proxy
        .native_store("runtime".into(), "session".into())
        .unwrap()
        .expect("the host reports its record");
    assert_eq!(store.path, HOST_RECORD);
    assert_eq!(store.bytes, Some(4096));
    let kinds = fixture.handler.kinds();
    assert!(kinds.contains(&CommandKind::ReadSessionInfo), "{kinds:?}");
    assert!(kinds.contains(&CommandKind::ReadNativeStore), "{kinds:?}");
}

#[test]
fn observed_composer_target_only_reads_the_basis_and_checks_the_context() {
    let fixture = Fixture::new();
    let proxy = fixture.connect();
    let request = ComposerTargetRequest {
        runtime_id: "runtime".into(),
        conversation_id: Some("session".into()),
    };
    let target = ComposerTarget {
        context: ComposerContextKey::Conversation {
            owner_id: "synthetic-owner".into(),
            conversation_id: "session".into(),
        },
        revision: 1,
        choices: ComposerTargetChoices::default(),
    };
    let prepared = proxy
        .prepare_observed_composer_target(request.clone(), target.clone(), None)
        .unwrap();
    assert_eq!(prepared.target, target);
    let next = velune_application_api::resolve_next_turn(prepared.basis);
    assert_eq!(
        next.permission_options,
        Some(PermissionOptions::Unknown {
            cause: permission_read_failure()
        })
    );
    assert_eq!(
        fixture.handler.kinds(),
        [
            CommandKind::ReadComposerOwner,
            CommandKind::ReadComposerTargetBasis
        ]
    );
    let different_owner = ComposerContextKey::Conversation {
        owner_id: "different-owner".into(),
        conversation_id: "session".into(),
    };
    assert!(matches!(
        proxy.prepare_observed_composer_target(
            request,
            ComposerTarget {
                context: different_owner,
                ..target
            },
            None,
        ),
        Err(BindingError::Diagnostic {
            failure_class: FailureClass::Stale,
            code,
            user_facing: copy,
            ..
        }) if code == "contract_failed"
            && copy.recovery.contains(&velune_application_api::RecoveryAction::Refresh)
    ));
    assert_eq!(fixture.handler.0.lock().unwrap().mutations, 0);
}

#[test]
fn preparation_revision_survives_network_replacement_but_not_owner_replacement() {
    let fixture = Fixture::new();
    let proxy = fixture.connect();
    let remote = proxy.remote_backend().unwrap();
    let before = remote.context().unwrap();
    let network_before = fixture.client.owner.service.network_state().unwrap();
    let saved = network_before.saved.unwrap();
    let request_timeout_ms = saved.request_timeout_ms + 1;
    let applied = fixture
        .client
        .owner
        .runtime
        .block_on(
            fixture
                .client
                .owner
                .service
                .apply_network(velune_remote::NetworkSettingsUpdate {
                    expected_revision: saved.revision,
                    config: EndpointConfig {
                        relay: saved.relay.clone(),
                        discovery: saved.discovery.clone(),
                        local_discovery: saved.local_discovery,
                        path_policy: saved.path_policy,
                        bind_addresses: saved.bind_addresses.clone(),
                        request_timeout: std::time::Duration::from_millis(request_timeout_ms),
                        relay_credentials: Vec::new(),
                    },
                    credentials: saved
                        .credentials
                        .iter()
                        .map(|credential| velune_remote::RelayCredentialEdit {
                            url: credential.url.clone(),
                            credential: velune_remote::CredentialEdit::Keep,
                        })
                        .collect(),
                    restore_lookup_urls: Vec::new(),
                }),
        )
        .unwrap();
    assert!(matches!(
        applied.phase,
        velune_remote::NetworkApplicationPhase::Applied
    ));
    fixture
        .client
        .owner
        .runtime
        .block_on(remote.controller.connect())
        .unwrap();
    let after = remote.context().unwrap();
    assert_ne!(before.connection_epoch, after.connection_epoch);
    assert_eq!(after.execution.expected_revision, Some(Revision(41)));
    remote.observe(&before, Revision(99), true).unwrap();
    assert_eq!(remote.state().unwrap().expected, Some(Revision(41)));
    assert_eq!(remote.state().unwrap().observed, Some(Revision(41)));

    remote.state().unwrap().descriptor.incarnation = "previous-owner".into();
    let changed = remote.context().unwrap();
    assert_eq!(changed.execution.expected_revision, None);
    assert_ne!(changed.user_epoch, after.user_epoch);
    remote.observe(&after, Revision(100), true).unwrap();
    assert_eq!(remote.state().unwrap().expected, None);
}
