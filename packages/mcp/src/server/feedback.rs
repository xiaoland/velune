use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Category {
    Usability,
    UnclearError,
    MissingCapability,
    Schema,
    Documentation,
    Blocked,
    Bug,
    Other,
}

#[derive(Default, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Severity {
    Minor,
    #[default]
    Friction,
    Blocking,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct Feedback {
    /// 最贴近问题的类别。
    pub category: Category,
    /// 描述实际遇到的困难，勿包含凭据、用户原文或附件。
    #[schemars(length(min=1,max=2000),extend("pattern"=r"\S"))]
    pub message: String,
    /// 相关工具名，可填写尚不存在的工具。
    #[schemars(length(min=1,max=128),extend("pattern"="^[a-zA-Z0-9_.-]+$"))]
    pub tool: Option<String>,
    /// 期望的行为或改进建议。
    #[schemars(length(max = 1000))]
    pub expected: Option<String>,
    /// 相关错误码，请勿填写完整错误消息。
    #[schemars(length(max = 64))]
    pub error_code: Option<String>,
    /// 对当前任务的影响，默认 friction。
    #[serde(default)]
    pub severity: Severity,
}

impl Feedback {
    pub fn validate(&self) -> Result<(), super::Validation> {
        let invalid = |path| {
            Err(super::Validation {
                path,
                reason: "invalid_value",
            })
        };
        if self.message.trim().is_empty() || self.message.chars().count() > 2000 {
            return invalid("message");
        }
        if self.tool.as_ref().is_some_and(|s| {
            s.is_empty()
                || s.len() > 128
                || !s
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
        }) {
            return invalid("tool");
        }
        if self
            .expected
            .as_ref()
            .is_some_and(|s| s.chars().count() > 1000)
        {
            return invalid("expected");
        }
        if self
            .error_code
            .as_ref()
            .is_some_and(|s| s.chars().count() > 64)
        {
            return invalid("error_code");
        }
        Ok(())
    }
}

#[derive(Serialize, JsonSchema)]
pub(crate) struct Receipt {
    pub feedback_id: String,
    pub recorded: bool,
    pub storage: Storage,
}

#[derive(Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Storage {
    Local,
}
