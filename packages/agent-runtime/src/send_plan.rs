use velune_conversation::{AutoCompactionSetting, ModelAutoCompaction, ModelSelection};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RelaunchCause {
    PreparationChanged,
    StartupSettings,
    SideQuestion,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SendHold {
    Foreground,
    Interaction,
    PendingWrite,
    Connection,
}

#[derive(Debug, PartialEq, Eq)]
pub enum SendPlan {
    Write { live_changes: LiveChanges },
    Launch,
    Relaunch { cause: RelaunchCause },
    Hold { reason: SendHold },
}

#[derive(Debug, Default, PartialEq, Eq)]
pub enum LiveChanges {
    #[default]
    None,
    Claude(ClaudeLiveChanges),
    Acp {
        model: Option<String>,
        auto_compaction: Option<AutoCompactionSetting>,
    },
    PiModel {
        provider_id: String,
        model_id: String,
    },
    CodexModel(Option<String>),
    DeepSeekModel {
        provider_id: String,
        model_id: String,
    },
}

#[derive(Debug, PartialEq, Eq)]
pub struct ClaudeLiveChanges {
    pub(crate) model: Option<String>,
    pub(crate) effort: Option<Option<String>>,
    pub(crate) permission_mode: Option<String>,
}

impl ClaudeLiveChanges {
    pub(crate) fn is_empty(&self) -> bool {
        self.model.is_none() && self.effort.is_none() && self.permission_mode.is_none()
    }
}

/// A missing observation cannot establish that the runtime is using its default model.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreviousSelection<'a> {
    Unknown,
    RuntimeDefault,
    Selected(&'a ModelSelection),
}

impl<'a> PreviousSelection<'a> {
    pub fn observed(selection: Option<&'a ModelSelection>) -> Self {
        selection.map_or(Self::RuntimeDefault, Self::Selected)
    }
}

pub struct SendSettings<'a> {
    pub preparation_changed: bool,
    pub selection: Option<&'a ModelSelection>,
    pub previous_selection: PreviousSelection<'a>,
    pub auto_compactions: &'a [ModelAutoCompaction],
    pub effort: Option<&'a str>,
    pub permission_mode: Option<&'a str>,
}

impl SendSettings<'_> {
    pub(crate) fn selection_changed(&self) -> bool {
        self.previous_selection != PreviousSelection::observed(self.selection)
    }

    pub(crate) fn auto_compaction(
        &self,
        selection: Option<&ModelSelection>,
    ) -> Option<&AutoCompactionSetting> {
        let model = selection?;
        self.auto_compactions
            .iter()
            .find(|entry| &entry.model == model)
            .map(|entry| &entry.setting)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_model_observation_requires_a_fresh_plan_even_for_runtime_default() {
        let mut settings = SendSettings {
            preparation_changed: false,
            selection: None,
            previous_selection: PreviousSelection::Unknown,
            auto_compactions: &[],
            effort: None,
            permission_mode: None,
        };
        assert!(settings.selection_changed());
        settings.previous_selection = PreviousSelection::RuntimeDefault;
        assert!(!settings.selection_changed());
        let chosen = ModelSelection::Native {
            provider_id: None,
            model_id: "explicit".into(),
        };
        settings.selection = Some(&chosen);
        assert!(settings.selection_changed());
        settings.previous_selection = PreviousSelection::Selected(&chosen);
        assert!(!settings.selection_changed());
    }
}
