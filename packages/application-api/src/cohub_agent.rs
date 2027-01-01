pub const COHUB_AGENT_OF_SETTING: &str = "cohubAgentOf";

pub const COHUB_CLOUD_HARNESS: &str = "cohub";

pub const COHUB_RUNTIME_AGENTS_SETTING: &str = "cohubRuntimeAgents";

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportedCohubAgent {
    pub harness: String,
    pub runtime_id: String,
    pub enabled: bool,
    #[serde(default)]
    pub place: String,
}

pub fn imported_cohub_agents(
    settings: &std::collections::BTreeMap<String, String>,
) -> Vec<ImportedCohubAgent> {
    settings
        .get(COHUB_RUNTIME_AGENTS_SETTING)
        .and_then(|raw| serde_json::from_str::<Vec<ImportedCohubAgent>>(raw).ok())
        .unwrap_or_default()
}

pub fn set_imported_cohub_agents(
    settings: &mut std::collections::BTreeMap<String, String>,
    agents: &[ImportedCohubAgent],
) {
    if agents.is_empty() {
        settings.remove(COHUB_RUNTIME_AGENTS_SETTING);
    } else {
        settings.insert(
            COHUB_RUNTIME_AGENTS_SETTING.into(),
            serde_json::to_string(agents).expect("imported Cohub agents serialize"),
        );
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CohubAgent {
    pub instance_id: String,
    pub harness: String,
    pub runtime_id: String,
}

impl CohubAgent {
    pub fn new(instance_id: &str, harness: &str, runtime_id: &str) -> Option<Self> {
        let usable = |part: &str| {
            !part.is_empty() && !part.contains(['#', '@']) && !part.chars().any(char::is_control)
        };
        (usable(instance_id)
            && usable(harness)
            && usable(runtime_id)
            && harness != COHUB_CLOUD_HARNESS)
            .then(|| Self {
                instance_id: instance_id.to_owned(),
                harness: harness.to_owned(),
                runtime_id: runtime_id.to_owned(),
            })
    }

    pub fn parse(id: &str) -> Option<Self> {
        let (instance_id, rest) = id.split_once('#')?;
        let (harness, runtime_id) = rest.split_once('@')?;
        Self::new(instance_id, harness, runtime_id)
    }

    pub fn id(&self) -> String {
        format!("{}#{}@{}", self.instance_id, self.harness, self.runtime_id)
    }

    pub fn environment_id(&self) -> String {
        cohub_environment_id(&self.instance_id, &self.runtime_id)
    }
}

pub fn cohub_environment_id(instance_id: &str, runtime_id: &str) -> String {
    format!("{instance_id}@{runtime_id}")
}

pub fn parse_cohub_environment_id(id: &str) -> Option<(String, String)> {
    let (instance_id, runtime_id) = id.split_once('@')?;
    CohubAgent::new(instance_id, "harness", runtime_id)
        .map(|agent| (agent.instance_id, agent.runtime_id))
}

pub fn cohub_agent_instance_id(id: &str) -> &str {
    match id.split_once('#') {
        Some((instance, _)) if CohubAgent::parse(id).is_some() => instance,
        _ => id,
    }
}

pub fn cohub_permission_modes(reported: &[String]) -> Vec<crate::PermissionMode> {
    [
        ("auto", "自动", "按运行时的规则自动批准"),
        ("full_access", "完全访问", "不经确认执行全部操作"),
        (
            "read_only",
            "只读",
            "只读取，不修改文件或执行有副作用的命令",
        ),
    ]
    .into_iter()
    .filter(|(id, ..)| reported.iter().any(|mode| mode == id))
    .map(|(id, label, detail)| crate::PermissionMode {
        id: id.into(),
        label: label.into(),
        detail: detail.into(),
    })
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_agent_id_round_trips_and_names_its_instance() {
        let agent = CohubAgent::new("cohub-1", "claude", "rt-9").unwrap();
        assert_eq!(agent.id(), "cohub-1#claude@rt-9");
        assert_eq!(CohubAgent::parse(&agent.id()), Some(agent.clone()));
        assert_eq!(agent.environment_id(), "cohub-1@rt-9");
        assert_eq!(
            parse_cohub_environment_id("cohub-1@rt-9"),
            Some(("cohub-1".into(), "rt-9".into()))
        );
        assert_eq!(cohub_agent_instance_id(&agent.id()), "cohub-1");
        assert_eq!(cohub_agent_instance_id("cohub-1"), "cohub-1");
    }

    #[test]
    fn the_cloud_harness_and_malformed_ids_are_no_agents() {
        assert_eq!(CohubAgent::new("cohub-1", "cohub", "rt"), None);
        assert_eq!(CohubAgent::parse("cohub-1#claude"), None);
        assert_eq!(CohubAgent::parse("#claude@rt"), None);
        assert_eq!(CohubAgent::parse("a#b@c@d"), None);
        assert_eq!(cohub_agent_instance_id("a#b"), "a#b");
    }

    #[test]
    fn imported_agents_round_trip_through_settings() {
        let mut settings = std::collections::BTreeMap::new();
        let agent = ImportedCohubAgent {
            harness: "claude".into(),
            runtime_id: "rt".into(),
            enabled: true,
            place: "Cohub yuan".into(),
        };
        set_imported_cohub_agents(&mut settings, std::slice::from_ref(&agent));
        assert_eq!(imported_cohub_agents(&settings), [agent]);
        set_imported_cohub_agents(&mut settings, &[]);
        assert!(settings.is_empty());
        settings.insert(COHUB_RUNTIME_AGENTS_SETTING.into(), "not json".into());
        assert!(imported_cohub_agents(&settings).is_empty());
    }

    #[test]
    fn permission_modes_follow_what_the_runtime_reports() {
        let modes = cohub_permission_modes(&["inherit".into(), "read_only".into(), "auto".into()]);
        let ids: Vec<_> = modes.iter().map(|mode| mode.id.as_str()).collect();
        assert_eq!(ids, ["auto", "read_only"]);
    }
}
