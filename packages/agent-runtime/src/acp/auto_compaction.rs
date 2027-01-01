use super::{Client, ConfigOption, ConfigValue, Dependencies, Error, Result, Setting};
use velune_conversation::acp_config::current_model;

pub(super) struct Applied {
    model: String,
    option_id: String,
    value: ConfigValue,
    before: ConfigValue,
}

impl Client {
    pub(super) fn current_model_id(&self) -> Option<&str> {
        current_model(&self.options)
    }

    pub(super) fn restore_auto_compaction_on_close(&mut self) -> Result<()> {
        self.ensure_idle()?;
        Dependencies::wait(
            self,
            |chain| chain.then(Self::restore_auto_compaction),
            Self::handle,
        )
    }

    pub(super) fn write_auto_compaction(
        chain: &mut Dependencies<Self>,
        desired: Option<(String, ConfigValue)>,
    ) {
        let policy = desired.clone();
        chain.then(move |client| {
            if let Some(applied) = &client.auto_compaction
                && policy
                    .as_ref()
                    .is_some_and(|(id, value)| applied.option_id == *id && applied.value == *value)
                && client.current_model_id() == Some(applied.model.as_str())
                && client
                    .compaction_option(&applied.option_id)
                    .is_some_and(|option| {
                        option.value == applied.value && option.accepts(&applied.value)
                    })
            {
                return Ok(None);
            }
            client.restore_auto_compaction()
        });
        chain.then(move |client| {
            let Some((option_id, value)) = desired else {
                return Ok(None);
            };
            let Some(model) = client.current_model_id().map(str::to_owned) else {
                return Ok(None);
            };
            let Some(option) = client
                .compaction_option(&option_id)
                .filter(|option| option.accepts(&value) && option.value != value)
            else {
                return Ok(None);
            };
            let before = option.value.clone();
            client
                .config_setting(option_id.clone(), value.clone(), move |client| {
                    if client.current_model_id() != Some(model.as_str()) {
                        return Err(Error::new("ACP Agent 更换了自动压缩设置所对应的模型"));
                    }
                    client.auto_compaction = Some(Applied {
                        model,
                        option_id,
                        value,
                        before,
                    });
                    Ok(())
                })
                .map(Some)
        });
    }

    pub(super) fn restore_auto_compaction(&mut self) -> Result<Option<Setting<Self>>> {
        let Some(applied) = &self.auto_compaction else {
            return Ok(None);
        };
        if self.current_model_id() == Some(applied.model.as_str())
            && self
                .compaction_option(&applied.option_id)
                .is_some_and(|option| {
                    option.value == applied.value && option.accepts(&applied.before)
                })
        {
            return self
                .config_setting(
                    applied.option_id.clone(),
                    applied.before.clone(),
                    |client| {
                        client.auto_compaction = None;
                        Ok(())
                    },
                )
                .map(Some);
        }
        self.auto_compaction = None;
        Ok(None)
    }

    fn compaction_option(&self, option_id: &str) -> Option<&ConfigOption> {
        self.options
            .iter()
            .find(|option| option.id == option_id && option.can_bind_auto_compaction())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn reconcile(client: &mut Client, desired: Option<(&str, &ConfigValue)>) {
        let desired = desired.map(|(id, value)| (id.to_owned(), value.clone()));
        Dependencies::wait(
            client,
            |chain| Client::write_auto_compaction(chain, desired),
            Client::handle,
        )
        .unwrap();
    }

    fn send_and_finish(client: &mut Client, expected: &str) {
        client.send(expected, &[]).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while client.turn_running() && Instant::now() < deadline {
            client.poll().unwrap();
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(
            client.snapshot().unwrap().run_state,
            velune_conversation::RunState::Idle
        );
    }

    #[test]
    fn model_auto_compaction_uses_announced_options_and_restores_agent_values() {
        let (mut client, root) = super::super::tests::synthetic_client("model-auto-compaction");
        client.create(&root, "synthetic-acp").unwrap();
        assert_eq!(client.current_model_id(), Some("model/a"));
        assert!(client.config_options()[1].is_auto_compaction());
        assert!(!client.config_options()[2].can_bind_auto_compaction());

        let boolean = ConfigValue::Boolean(true);
        let selected = Some(("auto_compact_enabled", &boolean));
        reconcile(&mut client, selected);
        reconcile(&mut client, selected);
        send_and_finish(&mut client, "true");

        client.select_model("model/b").unwrap();
        assert_eq!(client.current_model_id(), Some("model/b"));
        assert!(!client.config_options()[1].is_auto_compaction());
        assert!(client.config_options()[1].can_bind_auto_compaction());
        reconcile(&mut client, selected);
        reconcile(&mut client, Some(("opaque/safety", &boolean)));
        send_and_finish(&mut client, r#""default""#);

        let mode = ConfigValue::Select("less".into());
        let custom = Some(("vendor.retention", &mode));
        reconcile(&mut client, custom);
        send_and_finish(&mut client, r#""less""#);
        client.load("synthetic", &root, "synthetic-acp").unwrap();
        send_and_finish(&mut client, r#""default""#);
        reconcile(&mut client, custom);
        client.restore_auto_compaction_on_close().unwrap();
        send_and_finish(&mut client, r#""default""#);
        client.shutdown().unwrap();

        assert_eq!(
            std::fs::read_to_string(root.join("setting-writes"))
                .unwrap()
                .lines()
                .collect::<Vec<_>>(),
            [
                "auto_compact_enabled",
                "auto_compact_enabled",
                "opaque/model-id",
                "vendor.retention",
                "vendor.retention",
                "vendor.retention",
                "vendor.retention"
            ]
        );
    }
}
