use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct LocalizedText {
    pub template: String,
    pub args: Vec<String>,
}

impl LocalizedText {
    pub fn new(template: &str, args: impl IntoIterator<Item = String>) -> Self {
        Self {
            template: template.into(),
            args: args.into_iter().collect(),
        }
    }

    pub fn plain(template: &str) -> Self {
        Self::new(template, [])
    }
}
