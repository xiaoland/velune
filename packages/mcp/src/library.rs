use serde::{Deserialize, Deserializer, Serialize, de::DeserializeOwned};
use serde_json::Value;
use velune_application_api::{
    AssemblyContext, AssemblyOverride, AssemblyRule, ResourceBindingResolution, ResourceTemplate,
    RuntimeResourceKind,
};

// Some clients cached the original unconstrained schema as a JSON string.
// Decode it only at the boundary. All callers then use the same domain types.
fn decode<T: DeserializeOwned, E: serde::de::Error>(value: Value) -> Result<T, E> {
    match value {
        Value::String(text) => serde_json::from_str(&text),
        value => serde_json::from_value(value),
    }
    .map_err(E::custom)
}

fn payload<'de, D: Deserializer<'de>, T: DeserializeOwned>(input: D) -> Result<T, D::Error> {
    decode(Value::deserialize(input)?)
}

fn new_template<'de, D: Deserializer<'de>>(input: D) -> Result<ResourceTemplate, D::Error> {
    let mut value: Value = payload(input)?;
    if let Some(fields) = value.as_object_mut() {
        fields.entry("id").or_insert_with(|| "".into());
    }
    serde_json::from_value(value).map_err(serde::de::Error::custom)
}

fn overrides<'de, D: Deserializer<'de>>(
    input: D,
) -> Result<Option<Vec<AssemblyOverride>>, D::Error> {
    Option::<Vec<Value>>::deserialize(input)?
        .map(|items| items.into_iter().map(decode).collect())
        .transpose()
}

#[cfg(feature = "server")]
fn create_schema(schema: &mut schemars::Schema) {
    let object = schema.ensure_object();
    if let Some(required) = object.get_mut("required").and_then(Value::as_array_mut) {
        required.retain(|key| key != "id");
    }
    object["properties"]["id"] = serde_json::json!({"const":"","type":"string"});
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "server", derive(schemars::JsonSchema))]
pub struct LibraryRequest {
    /// 执行操作的设备 ID。省略时使用当前设备或会话引用中的设备。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device: Option<String>,
    #[serde(flatten)]
    pub operation: Library,
}

impl LibraryRequest {
    pub fn device(&self) -> crate::Result<Option<String>> {
        let reference = match &self.operation {
            Library::LoadedResources { conversation_ref }
            | Library::SetOverride {
                conversation_ref, ..
            } => Some(conversation_ref.as_str()),
            _ => None,
        };
        crate::referenced_device(self.device.as_deref(), reference, "conversation_ref")
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "server", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct LibraryTarget {
    pub runtime_id: String,
    /// 默认为 false，返回冲突。仅在确定以库内版本替换冲突文件时设置 true。
    #[serde(default)]
    pub overwrite: bool,
}

/// 资源库与装配规则。资源 ID 来自 list_templates，代理 ID 来自 velune_find 的 runtimes。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "server", derive(schemars::JsonSchema))]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum Library {
    /// 读取与资源库界面相同的目录，含模板摘要、代理、同步状态、未托管项和规则。
    Catalog {},
    /// 默认只列基本信息。details 同时列出来源、绑定的代理和条件规则，不读取正文。
    ListTemplates {
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        details: bool,
    },
    /// 列出本机仓库 HEAD 的资源和版本状态。省略 directory 使用最近收录的仓库。
    #[cfg_attr(feature = "server", schemars(extend("x-velune-local" = true)))]
    ListGit {
        /// 本机 Git 仓库根目录的绝对路径。
        directory: Option<String>,
    },
    /// 收录 list_git 选中的单项。更新已有资源还须传入该次读取的 if_version。
    #[cfg_attr(feature = "server", schemars(extend("x-velune-local" = true)))]
    ImportGit {
        directory: String,
        if_commit: String,
        kind: RuntimeResourceKind,
        name: String,
        if_version: Option<String>,
    },
    /// 列出指定代理中尚未托管的原生配置，不返回文件正文。
    ListNative {
        runtime_id: String,
    },
    /// 只收录副本。使用 list_native 给出的 kind、path，不改写或接管代理配置。
    ImportNative {
        runtime_id: String,
        kind: RuntimeResourceKind,
        path: String,
    },
    /// 只读预览 list_native 候选的模板正文和无法保留的字段。内容可能包含凭据。
    InspectNative {
        runtime_id: String,
        kind: RuntimeResourceKind,
        path: String,
    },
    /// 接管 list_native 中的配置，保存新模板并按原生格式同步。已有同名模板用 apply_template。
    AdoptNative {
        runtime_id: String,
        kind: RuntimeResourceKind,
        path: String,
    },
    /// 原生启用或重试同步，含内置 velune_local。逐项检查 outcome 与 binding。
    ApplyTemplate {
        template_id: String,
        #[cfg_attr(feature = "server", schemars(length(min = 1)))]
        targets: Vec<LibraryTarget>,
    },
    /// 在目标节点分发源节点的 read_template 结果。更新已有副本时传目标版本 if_version。
    DistributeTemplate {
        source_device_id: String,
        template: Box<ResourceTemplate>,
        if_version: Option<String>,
        #[serde(default)]
        targets: Vec<LibraryTarget>,
        initial_rule: Option<AssemblyRule>,
    },
    /// 检查实际原生内容。省略筛选项会检查所有代理和模板。
    SyncStatus {
        runtime_id: Option<String>,
        template_id: Option<String>,
    },
    /// 逐文件比较绑定的原生内容和库内内容。可能包含凭据。
    ReadDrift {
        runtime_id: String,
        template_id: String,
    },
    /// 只读预览 takeNative 将采用的模板与转换提示。
    ReadNative {
        runtime_id: String,
        template_id: String,
    },
    /// overwrite 以库覆盖，takeNative 采用原生版本并同步，unmanage 解绑保留文件，remove 解绑并移除未漂移的受管内容。
    ResolveBinding {
        runtime_id: String,
        template_id: String,
        resolution: ResourceBindingResolution,
    },
    /// 对照已打开会话的资源决定与代理实际报告。
    LoadedResources {
        conversation_ref: String,
    },
    /// 覆盖已打开会话的资源开关，inherit 恢复规则。下次启动生效。
    SetOverride {
        conversation_ref: String,
        template_id: String,
        mode: OverrideMode,
    },
    ReadTemplate {
        template_id: String,
    },
    /// 新建模板。省略 id，使用结果中的 summary.id。
    CreateTemplate {
        #[serde(deserialize_with = "new_template")]
        #[cfg_attr(feature = "server", schemars(transform = create_schema))]
        template: ResourceTemplate,
    },
    /// 更新已有模板。先用 read_template 读取，保留原 id。
    SaveTemplate {
        #[serde(deserialize_with = "payload")]
        template: ResourceTemplate,
    },
    DeleteTemplate {
        template_id: String,
    },
    ListRules {},
    /// 用非空 rule.id 新建或替换规则。先读 list_rules，避免覆盖同名标识。
    SaveRule {
        #[serde(deserialize_with = "payload")]
        rule: AssemblyRule,
    },
    DeleteRule {
        rule_id: String,
    },
    /// 预览条件装配，不写入或启动会话。explain 返回模板数、决定数和 items 中的逐项解释。enabled 为 null 表示未作决定，false 表示停用。
    Preview {
        #[serde(deserialize_with = "payload")]
        context: AssemblyContext,
        #[serde(default, deserialize_with = "overrides")]
        overrides: Option<Vec<AssemblyOverride>>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        explain: bool,
    },
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[cfg_attr(feature = "server", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum OverrideMode {
    Enable,
    Disable,
    Inherit,
}

impl Library {
    pub fn writes(&self) -> bool {
        match self {
            Self::Catalog {}
            | Self::ListTemplates { .. }
            | Self::ListGit { .. }
            | Self::ListNative { .. }
            | Self::InspectNative { .. }
            | Self::ReadTemplate { .. }
            | Self::SyncStatus { .. }
            | Self::ReadDrift { .. }
            | Self::ReadNative { .. }
            | Self::LoadedResources { .. }
            | Self::ListRules {}
            | Self::Preview { .. } => false,
            Self::ImportGit { .. }
            | Self::ImportNative { .. }
            | Self::AdoptNative { .. }
            | Self::ApplyTemplate { .. }
            | Self::DistributeTemplate { .. }
            | Self::ResolveBinding { .. }
            | Self::SetOverride { .. }
            | Self::CreateTemplate { .. }
            | Self::SaveTemplate { .. }
            | Self::DeleteTemplate { .. }
            | Self::SaveRule { .. }
            | Self::DeleteRule { .. } => true,
        }
    }
}
