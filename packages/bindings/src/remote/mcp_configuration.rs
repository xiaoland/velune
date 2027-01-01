use super::*;
use serde_json::{Value, json};
use std::{collections::BTreeMap, io::Read, sync::Weak};
use velune_application::RemoteConfigBridge;
use velune_mcp::{self as api, Code, Error, RemoteSettingsSection as Section};
use velune_remote::{
    CredentialEdit, FacilityReachability, McpGatewayConfig, McpGatewayState, RemoteError,
    canonical_relay_url, validate_mcp_gateway_url,
};

const MAX_TOKEN_BYTES: u64 = 8192;
const MAX_METADATA_BYTES: usize = 64 * 1024;

pub(super) struct RemoteConfiguration {
    pub owner: Weak<ServiceOwner>,
    pub device_id: String,
    pub device_name: String,
    pub probe: fn(&RemoteRuntime, reqwest::Url, &str) -> &'static str,
}

fn unavailable() -> Error {
    Error::new(Code::Unavailable, "远控服务尚未启动")
}

fn invalid() -> Error {
    Error::new(Code::InvalidArgument, "中继或 MCP 网关配置无效")
}

fn conflict(revision: u64) -> Error {
    Error::new(Code::RevisionConflict, "配置已更改，请重新读取后提交")
        .with_details(json!({"revision":revision.to_string()}))
}

fn remote_error(error: RemoteError) -> Error {
    match error {
        RemoteError::Configuration | RemoteError::Capacity => invalid(),
        RemoteError::McpGatewayConflict { current_revision } => conflict(current_revision),
        RemoteError::Closed => unavailable(),
        _ => Error::new(Code::Unavailable, "无法读取或保存远控配置"),
    }
}

fn token_error() -> Error {
    Error::new(
        Code::InvalidArgument,
        "请提供一个有效的访问令牌或本机令牌文件",
    )
}

fn credential_token(input: api::RelayCredentialInput) -> api::Result<String> {
    let token = match (input.token, input.token_file) {
        (Some(token), None) => token,
        (None, Some(path)) if Path::new(&path).is_absolute() => {
            let mut options = std::fs::OpenOptions::new();
            options.read(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.custom_flags(libc::O_NONBLOCK);
            }
            let file = options.open(path).map_err(|_| token_error())?;
            let metadata = file.metadata().map_err(|_| token_error())?;
            if !metadata.is_file() || metadata.len() > MAX_TOKEN_BYTES {
                return Err(token_error());
            }
            let mut bytes = Vec::new();
            file.take(MAX_TOKEN_BYTES + 1)
                .read_to_end(&mut bytes)
                .map_err(|_| token_error())?;
            if bytes.len() as u64 > MAX_TOKEN_BYTES {
                return Err(token_error());
            }
            let text = std::str::from_utf8(&bytes).map_err(|_| token_error())?;
            let mut lines = text.lines();
            let line = lines.next().ok_or_else(token_error)?;
            if lines.next().is_some() {
                return Err(token_error());
            }
            line.trim_matches(' ').to_owned()
        }
        _ => return Err(token_error()),
    };
    if token.is_empty()
        || token.len() as u64 > MAX_TOKEN_BYTES
        || !token.bytes().all(|byte| byte.is_ascii_graphic())
    {
        return Err(token_error());
    }
    Ok(token)
}

fn relay_url(url: &str) -> api::Result<String> {
    canonical_relay_url(url)
        .map(|url| url.to_string())
        .map_err(remote_error)
}

impl RemoteConfiguration {
    fn owner(&self) -> api::Result<Arc<ServiceOwner>> {
        self.owner.upgrade().ok_or_else(unavailable)
    }

    fn identify(&self, mut value: Value) -> Value {
        value["device_id"] = json!(self.device_id);
        value["device_name"] = json!(self.device_name);
        value
    }

    fn relay_fact(&self, state: &NetworkState) -> api::Result {
        let saved = state.saved.as_ref().ok_or_else(unavailable)?;
        let candidates = state.relay_candidates.iter().map(|candidate| {
            json!({
                "url": candidate.url, "source": candidate.source, "enabled": candidate.enabled,
                "reachable": candidate.reachability == FacilityReachability::Reachable,
                "reachability": candidate.reachability, "credential_configured": candidate.credential_configured,
            })
        }).collect::<Vec<_>>();
        Ok(self.identify(json!({
            "revision": saved.revision.to_string(),
            "built_in": saved.relay.built_in,
            "urls": saved.relay.urls,
            "credentials": saved.credentials,
            "phase": state.phase,
            "applied_revision": state.applied_revision.map(|revision| revision.to_string()),
            "facilities": state.facilities,
            "relay_candidates": candidates,
        })))
    }

    fn gateway_fact(&self, state: McpGatewayState, network: &NetworkState) -> api::Result {
        let url = state
            .config
            .as_ref()
            .map(|config| validate_mcp_gateway_url(&config.mcp_url))
            .transpose()
            .map_err(remote_error)?;
        let origin = url
            .as_ref()
            .map(|url| format!("{}/", url.origin().ascii_serialization()));
        let candidate = origin.as_ref().and_then(|origin| {
            network
                .relay_candidates
                .iter()
                .find(|candidate| candidate.url == *origin)
        });
        Ok(self.identify(json!({
            "revision": state.revision.to_string(),
            "mcp_url": state.config.as_ref().map(|config| &config.mcp_url),
            "gateway_id": state.config.as_ref().map(|config| &config.gateway_id),
            "relay_origin": origin,
            "relay_configured": candidate.is_some_and(|candidate| candidate.enabled),
            "relay_credential_configured": origin.as_ref().is_some_and(|origin| network.saved.as_ref().is_some_and(|saved| {
                saved.credentials.iter().any(|credential| credential.url == *origin && credential.configured)
            })),
            "authorization": {
                "session_share": state.authorization.session_share,
                "device_control": state.authorization.session_control,
                "device_configuration": state.authorization.device_configuration,
            },
        })))
    }

    fn update_relay(
        &self,
        owner: &ServiceOwner,
        edit: api::RemoteRelayEdit,
        expected: u64,
    ) -> api::Result {
        let saved = owner
            .service
            .network_state()
            .map_err(remote_error)?
            .saved
            .ok_or_else(unavailable)?;
        if expected != saved.revision {
            return Err(conflict(saved.revision));
        }
        let mut relay = saved.relay.clone();
        if let Some(built_in) = edit.built_in {
            relay.built_in = built_in;
        }
        for url in edit.remove_urls.unwrap_or_default() {
            let url = relay_url(&url)?;
            relay.urls.retain(|configured| *configured != url);
        }
        for url in edit.add_urls.unwrap_or_default() {
            let url = relay_url(&url)?;
            if !relay.urls.contains(&url) {
                relay.urls.push(url);
            }
        }
        let mut credentials: BTreeMap<_, _> = saved
            .credentials
            .iter()
            .map(|entry| (entry.url.clone(), CredentialEdit::Keep))
            .collect();
        if let Some(url) = edit.remove_credential_url {
            credentials.remove(&relay_url(&url)?);
        }
        if let Some(input) = edit.set_credential {
            let url = relay_url(&input.url)?;
            credentials.insert(
                url,
                CredentialEdit::Set {
                    value: credential_token(input)?,
                },
            );
        }
        let credentials = credentials
            .into_iter()
            .map(|(url, credential)| RelayCredentialEdit { url, credential })
            .collect();
        let state = owner
            .apply_relay_settings(saved, relay, credentials)
            .map_err(|error| {
                if error == RemoteError::ConfigurationConflict
                    && let Ok(state) = owner.service.network_state()
                    && let Some(saved) = state.saved
                {
                    return conflict(saved.revision);
                }
                remote_error(error)
            })?;
        self.relay_fact(&state)
    }
}

impl RemoteConfigBridge for RemoteConfiguration {
    fn mcp_devices(&self) -> Vec<(String, String)> {
        let Some(snapshot) = self
            .owner
            .upgrade()
            .and_then(|o| o.service.read_state().ok())
        else {
            return Vec::new();
        };
        snapshot
            .contacts
            .into_iter()
            .filter(|c| {
                c.hosts_sessions
                    && !c.paused
                    && matches!(
                        c.confirmation,
                        velune_remote::ContactConfirmation::Confirmed { .. }
                    )
            })
            .map(|c| (c.peer_id, c.name))
            .collect()
    }

    fn route_mcp(
        &self,
        device: String,
        caller: String,
        operation: Value,
        reply: tokio::sync::oneshot::Sender<api::Result>,
    ) {
        let Some(owner) = self.owner.upgrade() else {
            let _ = reply.send(Err(unavailable()));
            return;
        };
        let service = owner.service.clone();
        owner.runtime.spawn(async move {
            let result = service.call_agent_mcp(&device, caller, operation).await;
            let _ = reply.send(result);
        });
    }

    fn read(&self, section: Section) -> api::Result {
        let owner = self.owner()?;
        let network = owner.service.network_state().map_err(remote_error)?;
        match section {
            Section::Relay => self.relay_fact(&network),
            Section::Gateway => self.gateway_fact(
                owner.service.mcp_gateway_state().map_err(remote_error)?,
                &network,
            ),
        }
    }

    fn update(&self, value: api::SectionValue, expected_revision: u64) -> api::Result {
        let owner = self.owner()?;
        match value {
            api::SectionValue::RemoteRelay(edit) => {
                self.update_relay(&owner, edit, expected_revision)
            }
            api::SectionValue::McpGateway(edit) => {
                let state = owner
                    .service
                    .update_mcp_gateway(
                        Some(McpGatewayConfig {
                            mcp_url: edit.mcp_url,
                            gateway_id: edit.gateway_id,
                        }),
                        Some(expected_revision),
                    )
                    .map_err(remote_error)?;
                self.gateway_fact(state, &owner.service.network_state().map_err(remote_error)?)
            }
            _ => Err(invalid()),
        }
    }

    fn validate(&self, section: Section) -> api::Result {
        let owner = self.owner()?;
        let network = owner.service.network_state().map_err(remote_error)?;
        match section {
            Section::Relay => {
                let fact = self.relay_fact(&network)?;
                let enabled = network
                    .relay_candidates
                    .iter()
                    .filter(|candidate| candidate.enabled)
                    .map(|candidate| &candidate.url)
                    .collect::<Vec<_>>();
                Ok(self.identify(json!({
                    "saved_revision": fact["revision"], "applied_revision": fact["applied_revision"],
                    "phase": fact["phase"], "enabled_relays": enabled, "facilities": network.facilities,
                })))
            }
            Section::Gateway => {
                let state = owner.service.mcp_gateway_state().map_err(remote_error)?;
                let mut fact = self.gateway_fact(state, &network)?;
                let status = if let Some(resource) = fact["mcp_url"].as_str() {
                    let resource_url = validate_mcp_gateway_url(resource).map_err(remote_error)?;
                    let metadata = resource_url
                        .join("/.well-known/oauth-protected-resource/mcp")
                        .map_err(|_| invalid())?;
                    (self.probe)(&owner.runtime, metadata, resource)
                } else {
                    "not_configured"
                };
                fact["configured"] = json!(!fact["mcp_url"].is_null());
                fact["oauth_metadata"] = json!(status);
                Ok(fact)
            }
        }
    }
}

pub(super) fn probe_metadata(
    runtime: &RemoteRuntime,
    url: reqwest::Url,
    resource: &str,
) -> &'static str {
    runtime.block_on(async {
        let client = reqwest::Client::builder()
            .https_only(true)
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(8))
            .build();
        match client {
            Ok(client) => fetch_metadata(&client, url, resource).await,
            Err(_) => "unavailable",
        }
    })
}

async fn fetch_metadata(
    client: &reqwest::Client,
    url: reqwest::Url,
    resource: &str,
) -> &'static str {
    let Ok(mut response) = client.get(url).send().await else {
        return "unreachable";
    };
    if response.status() != reqwest::StatusCode::OK {
        return "unexpected_http_status";
    }
    let mut body = Vec::new();
    loop {
        match response.chunk().await {
            Ok(Some(chunk)) if body.len() + chunk.len() <= MAX_METADATA_BYTES => {
                body.extend_from_slice(&chunk)
            }
            Ok(None) => break,
            _ => return "invalid_metadata",
        }
    }
    #[derive(serde::Deserialize)]
    struct Metadata {
        resource: String,
    }
    match serde_json::from_slice::<Metadata>(&body) {
        Ok(metadata)
            if validate_mcp_gateway_url(&metadata.resource)
                .is_ok_and(|url| url.as_str() == resource) =>
        {
            "verified"
        }
        Ok(_) => "resource_mismatch",
        Err(_) => "invalid_metadata",
    }
}

#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
mod tests {
    use super::*;
    use std::{
        fs,
        io::{BufRead, BufReader, Write},
        net::TcpListener,
        os::unix::net::UnixStream,
    };
    use velune_application::{ApplicationService, McpCaller, Options};
    use velune_test_support::TempRoot;

    #[test]
    fn token_file_is_bounded_and_accepts_one_utf8_line() {
        let root = TempRoot::new("mcp-relay-token");
        let file = root.join("token");
        let read = || {
            credential_token(api::RelayCredentialInput {
                url: "https://example.invalid/".into(),
                token: None,
                token_file: Some(file.to_str().unwrap().into()),
            })
        };
        for bad in [
            vec![b'a'; 8193],
            vec![0xff],
            b"first\nsecond".to_vec(),
            b"first second".to_vec(),
            b"one\t".to_vec(),
        ] {
            fs::write(&file, bad).unwrap();
            assert_eq!(read().unwrap_err().code, Code::InvalidArgument);
        }
        fs::write(&file, b" one \r\n").unwrap();
        assert_eq!(read().unwrap(), "one");
    }

    fn check_unattached_settings(
        mut call: impl FnMut(&'static str, Value) -> Value,
        home: &std::path::Path,
    ) {
        let before = call("velune_find", json!({"kind":"settings"}));
        let items = before["result"]["items"].as_array().unwrap();
        assert_eq!(items.len(), 7);
        assert_eq!(
            items
                .iter()
                .filter(|item| item["available"] == false)
                .count(),
            2
        );
        let unattached_ref = items
            .iter()
            .find(|item| item["section"] == "mcp_gateway")
            .unwrap()["ref"]
            .clone();
        assert_eq!(
            call("velune_read", json!({"ref":unattached_ref}))["error"]["code"],
            "unavailable"
        );

        assert!(
            call(
                "velune_find",
                json!({"kind":"settings","intent":"核对配置"})
            )["result"]["items"]
                .is_array()
        );
        assert_eq!(
            call("velune_find", json!({"kind":"invalid"}))["error"]["code"],
            "invalid_argument"
        );
        let feedback = call(
            "velune_send_feedback",
            json!({"category":"schema","message":"本机反馈","intent":"反馈配置问题"}),
        );
        assert_eq!(feedback["result"]["recorded"], true);
        let rows = velune_test_support::jsonl_records(&home.join("mcp-logs"));
        assert!(rows.iter().all(|r| r["entrypoint"] == "local_ipc"));
        assert!(rows.iter().any(|r| r["intent"] == "核对配置"));
        assert!(
            rows.iter()
                .any(|r| r["error"]["stage"] == "schema_validation")
        );
        assert!(
            rows.iter()
                .any(|r| r["error"]["stage"] == "execution" && r["error"]["code"] == "unavailable")
        );
        assert_eq!(
            rows.last().unwrap()["result"]["feedback_id"],
            feedback["result"]["feedback_id"]
        );
    }

    fn serve_oauth_metadata(
        metadata_mock: TcpListener,
        resource: String,
    ) -> std::thread::JoinHandle<()> {
        std::thread::spawn(move || {
            let (stream, _) = metadata_mock.accept().unwrap();
            let mut stream = BufReader::new(stream);
            stream
                .get_ref()
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut request = String::new();
            loop {
                let mut line = String::new();
                assert_ne!(stream.read_line(&mut line).unwrap(), 0);
                if line == "\r\n" {
                    break;
                }
                request.push_str(&line);
            }
            assert!(request.starts_with("GET /.well-known/oauth-protected-resource/mcp HTTP/"));
            assert!(!request.to_ascii_lowercase().contains("authorization:"));
            let body = json!({"resource":resource}).to_string();
            write!(
                stream.get_mut(),
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
        })
    }

    #[test]
    fn local_stdio_configures_and_validates_both_sections_without_exposing_credentials() {
        let root = TempRoot::new("mcp-relay-config");
        let home = root.dir("home");
        let app = ApplicationService::open(Options {
            home_directory: home.clone(),
            resources_directory: root.to_path_buf(),
        })
        .unwrap();
        let socket = root.join("ipc").join("mcp.sock");
        app.start_local_mcp(Some(socket.clone())).unwrap();
        let stream = UnixStream::connect(socket).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(15)))
            .unwrap();
        let mut io = BufReader::new(stream);
        fn send(io: &mut BufReader<UnixStream>, message: Value) {
            writeln!(io.get_mut(), "{message}").unwrap();
        }
        fn receive(io: &mut BufReader<UnixStream>) -> Value {
            let mut response = String::new();
            io.read_line(&mut response).unwrap();
            serde_json::from_str(&response).expect("MCP JSON-RPC response")
        }
        send(
            &mut io,
            json!({"jsonrpc":"2.0","id":0,"method":"initialize","params":{
                "protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"fixture","version":"1"}
            }}),
        );
        assert!(receive(&mut io)["result"]["serverInfo"].is_object());
        send(
            &mut io,
            json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
        );
        let mut call = |name, arguments| {
            send(
                &mut io,
                json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{
                    "name":name,"arguments":arguments
                }}),
            );
            let reply = receive(&mut io);
            assert!(reply["result"]["structuredContent"].is_object(), "{reply}");
            reply["result"]["structuredContent"].clone()
        };
        check_unattached_settings(&mut call, &home);
        let state_file = root.join("remote-state.json");
        let owner = ServiceOwner::bind(
            BindingRemoteOptions {
                identity_file: root.join("identity").to_str().unwrap().into(),
                state_file: state_file.to_str().unwrap().into(),
                device_name: "Fixture Mac".into(),
                relay: RelayConfig::default(),
                discovery: DiscoveryConfig::None,
                path_policy: PathPolicy::Automatic,
                bind_addresses: vec!["127.0.0.1:0".into()],
                request_timeout_ms: 1_000,
            },
            RemoteRuntime::new().unwrap(),
            None,
            velune_telemetry::ClientTelemetry::open(
                &home,
                velune_telemetry::TelemetryIdentity::new("macos", "fixture").unwrap(),
                false,
                None,
            )
            .unwrap(),
            Some(app.clone()),
        )
        .unwrap();
        let device_id = owner.service.read_state().unwrap().device_id;
        let relay_ref = format!("velune://devices/{device_id}/settings/remote_relay");
        let gateway_ref = format!("velune://devices/{device_id}/settings/mcp_gateway");
        let read = |reference: &str| json!({"ref":reference});
        let validate = |reference: &str| json!({"action":"validate","ref":reference});
        let update = |reference: &str, rev: &Value, section: &str, value: Value| {
            json!({
                "action":"update","ref":reference,"if_revision":rev,"value":{
                    "kind":"section","value":{"section":section,"value":value}
                }
            })
        };
        let initial_relay = call("velune_read", read(&relay_ref))["result"].clone();
        let initial_gateway = call("velune_read", read(&gateway_ref))["result"].clone();
        assert_eq!(initial_gateway["revision"], "0");
        assert_eq!(initial_gateway["device_name"], "Fixture Mac");
        assert!(initial_gateway["mcp_url"].is_null());
        assert_eq!(
            call("velune_configure", validate(&gateway_ref))["result"]["oauth_metadata"],
            "not_configured"
        );

        let metadata_mock = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = metadata_mock.local_addr().unwrap().port();
        let relay = format!("https://relay.invalid:{port}/");
        let resource = format!("{relay}mcp");
        let inline_token = "SYNTHETIC_INLINE_TOKEN_DO_NOT_ECHO";
        let file_token = "SYNTHETIC_FILE_TOKEN_DO_NOT_ECHO";
        let token_file = root.join("token");
        fs::write(&token_file, format!(" {file_token} \r\n")).unwrap();

        let inline_args = update(
            &relay_ref,
            &initial_relay["revision"],
            "remote_relay",
            json!({
                "add_urls":[relay], "set_credential":{"url":relay,"token":inline_token},
            }),
        );
        let inline = call("velune_configure", inline_args.clone());
        assert_eq!(
            inline["result"]["credentials"],
            json!([{"url":relay,"configured":true}])
        );
        assert_ne!(inline["result"]["revision"], initial_relay["revision"]);
        assert!(!inline.to_string().contains(inline_token));
        assert!(
            !call("velune_read", read(&relay_ref))
                .to_string()
                .contains(inline_token)
        );
        let stale = call("velune_configure", inline_args.clone());
        assert_eq!(stale["error"]["code"], "revision_conflict");
        assert_eq!(
            stale["error"]["details"]["revision"],
            inline["result"]["revision"]
        );
        assert!(!stale.to_string().contains(inline_token));

        let both = update(
            &relay_ref,
            &inline["result"]["revision"],
            "remote_relay",
            json!({
                "set_credential":{"url":relay,"token":inline_token,"token_file":token_file},
            }),
        );
        let rejected = call("velune_configure", both);
        assert_eq!(rejected["error"]["code"], "invalid_argument");
        assert!(!rejected.to_string().contains(inline_token));
        assert!(!rejected.to_string().contains(token_file.to_str().unwrap()));
        let updated = call(
            "velune_configure",
            update(
                &relay_ref,
                &inline["result"]["revision"],
                "remote_relay",
                json!({
                    "set_credential":{"url":relay,"token_file":token_file},
                }),
            ),
        );
        assert_ne!(updated["result"]["revision"], inline["result"]["revision"]);
        assert!(!updated.to_string().contains(file_token));
        let validation = call("velune_configure", validate(&relay_ref))["result"].clone();
        assert_eq!(validation["saved_revision"], updated["result"]["revision"]);
        assert_eq!(validation["applied_revision"], validation["saved_revision"]);
        assert_eq!(validation["phase"], "applied");
        assert_eq!(validation["enabled_relays"], json!([relay]));

        let gateway_id =
            DeviceIdentity::load_or_create(&root.join("gateway"), "Fixture Gateway".into())
                .unwrap()
                .id();
        let gateway_args = update(
            &gateway_ref,
            &json!("0"),
            "mcp_gateway",
            json!({"mcp_url":resource,"gateway_id":gateway_id}),
        );
        let gateway = call("velune_configure", gateway_args.clone())["result"].clone();
        assert_eq!(gateway["revision"], "1");
        assert_eq!(gateway["relay_origin"], relay);
        assert_eq!(gateway["relay_configured"], true);
        assert_eq!(
            gateway["authorization"],
            json!({"session_share":false,"device_control":false,"device_configuration":false})
        );
        assert_eq!(call("velune_read", read(&gateway_ref))["result"], gateway);
        assert_eq!(
            call("velune_configure", gateway_args.clone())["error"]["details"]["revision"],
            "1"
        );

        app.attach_remote_config(Arc::new(RemoteConfiguration {
            owner: Arc::downgrade(&owner),
            device_id: device_id.clone(),
            device_name: "Fixture Mac".into(),
            probe: |runtime, mut url, resource| {
                assert_eq!(url.scheme(), "https");
                assert_eq!(url.host_str(), Some("relay.invalid"));
                assert_eq!(url.path(), "/.well-known/oauth-protected-resource/mcp");
                url.set_scheme("http").unwrap();
                url.set_host(Some("127.0.0.1")).unwrap();
                let client = reqwest::Client::builder()
                    .no_proxy()
                    .timeout(Duration::from_secs(5))
                    .build()
                    .unwrap();
                runtime.block_on(fetch_metadata(&client, url, resource))
            },
        }))
        .unwrap();
        let server = serve_oauth_metadata(metadata_mock, resource);
        let validation = call("velune_configure", validate(&gateway_ref))["result"].clone();
        assert_eq!(validation["oauth_metadata"], "verified");
        assert_eq!(validation["relay_credential_configured"], true);
        server.join().unwrap();

        let remote = |arguments| {
            let request =
                serde_json::from_value(json!({"type":"configure","arguments":arguments})).unwrap();
            owner
                .runtime
                .block_on(app.call_mcp(
                    McpCaller::remote("local:stdio".into(), api::Scope::DeviceConfiguration),
                    request,
                ))
                .unwrap_err()
                .code
        };
        for arguments in [
            inline_args,
            gateway_args,
            validate(&relay_ref),
            validate(&gateway_ref),
        ] {
            assert_eq!(remote(arguments), Code::Forbidden);
        }
        for reference in [&relay_ref, &gateway_ref] {
            assert_eq!(
                remote(
                    json!({"action":"create","ref":reference,"expect_absent":"absent",
                "value":{"kind":"provider","name":"fixture","endpoint":"https://example.invalid/","protocol":"responses","models":[]}})
                ),
                Code::Forbidden
            );
        }
        for entry in fs::read_dir(&home).unwrap() {
            let entry = entry.unwrap();
            if entry
                .file_name()
                .to_string_lossy()
                .starts_with("mcp-ledger.sqlite3")
            {
                let bytes = fs::read(entry.path()).unwrap();
                let content = String::from_utf8_lossy(&bytes);
                assert!(!content.contains(inline_token) && !content.contains(file_token));
            }
        }
        assert!(home.join("mcp-ledger.sqlite3").exists());
        let ordinary = fs::read_to_string(&state_file).unwrap();
        assert!(!ordinary.contains(inline_token) && !ordinary.contains(file_token));
        let private =
            fs::read_to_string(state_file.with_file_name("remote-state.json.network-private.json"))
                .unwrap();
        assert!(private.contains(file_token) && !private.contains(inline_token));
        owner.close().unwrap();
        app.close(false).unwrap();
        let journal = json!(velune_test_support::jsonl_records(&home.join("mcp-logs"))).to_string();
        assert!(!journal.contains(inline_token) && !journal.contains(file_token));
    }
}
