use super::*;

fn codex_gateway(enabled: bool) -> GatewayConfig {
    GatewayConfig {
        id: "gateway".into(),
        name: "Synthetic gateway".into(),
        providers: vec![crate::config::ProviderDefinition {
            enabled,
            id: "provider".into(),
            name: "Synthetic provider".into(),
            protocol: crate::config::Protocol::Responses,
            endpoint: "https://example.invalid/v1".into(),
            execution_backend: ExecutionBackend::Http,
            request_profile: crate::config::RequestProfile::Native,
            quota_source: ProviderQuotaSource::CodexUsage,
            authentication: crate::provider_authentication::ProviderAuthentication {
                material: AuthenticationMaterial::CodexSubscription {
                    credential_id: "synthetic-credential".into(),
                    configured: true,
                },
                generation: 1,
            },
            quota_authentication: Default::default(),
            billing: Default::default(),
            models: Vec::new(),
            budget: None,
            quota_limits: Vec::new(),
            codex_client_version: None,
        }],
        routes: Vec::new(),
    }
}

fn service(home: PathBuf) -> SubscriptionQuota {
    SubscriptionQuota {
        history: Arc::new(crate::quota_history::QuotaHistory::new(
            home.join("quota-history"),
        )),
        home,
        scheduling: Default::default(),
        defer_identity_retirement: false,
        identity_changes: Arc::default(),
        identity_waker: Arc::default(),
        changes: OnceLock::new(),
        refresh_thread: OnceLock::new(),
        state: Mutex::new(State::default()),
    }
}

#[test]
fn disabling_a_provider_cancels_its_quota_collection_entry() {
    let home = velune_test_support::TempRoot::new("quota-disable");
    let service = service(home.dir("state"));
    let enabled = codex_gateway(true);
    service.configure(std::slice::from_ref(&enabled));
    let key = ("gateway".to_owned(), "provider".to_owned());
    let (cancel, receiver) = {
        let state = service.state.lock().unwrap();
        assert!(state.entries.contains_key(&key));
        let cancel = state.entries[&key].cancel.clone();
        let receiver = cancel.subscribe();
        (cancel, receiver)
    };

    let mut disabled = enabled;
    disabled.providers[0].enabled = false;
    service.configure(std::slice::from_ref(&disabled));

    {
        let state = service.state.lock().unwrap();
        assert!(
            !state.entries.contains_key(&key),
            "a disabled provider must not keep a background quota collection entry",
        );
    }
    assert!(
        *receiver.borrow(),
        "the removed collection receives its cancellation"
    );
    drop(cancel);
}
