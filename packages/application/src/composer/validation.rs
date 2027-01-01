use super::*;

pub(super) fn validate_id(id: &str) -> Result<(), Error> {
    if id.len() != 36
        || !id.bytes().enumerate().all(|(index, byte)| {
            if [8, 13, 18, 23].contains(&index) {
                byte == b'-'
            } else {
                byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)
            }
        })
    {
        return Err(Error::invalid("输入标识的格式无效"));
    }
    Ok(())
}

pub(super) fn validate_choices(content: &ComposerTargetChoices) -> Result<(), Error> {
    let mut choices = BTreeSet::new();
    if content.runtime_id.as_ref().is_some_and(String::is_empty)
        || content.runtime_id.is_some() != content.runtime_owner_id.is_some()
    {
        return Err(Error::invalid("所选代理及其所属设备的标识不完整"));
    }
    if let Some(owner) = &content.runtime_owner_id {
        validate_id(owner)?;
    }
    for choice in &content.choices {
        validate_id(&choice.owner_id)?;
    }
    if content.choices.iter().any(|choice| {
        choice.runtime_id.is_empty() || !choices.insert((&choice.owner_id, &choice.runtime_id))
    }) {
        return Err(Error::invalid("输入中有重复的代理选择或缺少代理标识"));
    }
    Ok(())
}

pub(super) fn validate_context(context: &ComposerContextKey) -> Result<(), Error> {
    if let ComposerContextKey::Conversation {
        owner_id,
        conversation_id,
    } = context
    {
        validate_id(owner_id)?;
        if conversation_id.is_empty() {
            return Err(Error::invalid("输入关联的会话标识为空"));
        }
    }
    Ok(())
}

pub(super) fn validate_name(name: &str) -> Result<(), Error> {
    if name.is_empty()
        || name == "."
        || name == ".."
        || name.len() > 240
        || name.contains(['/', '\\'])
        || name.chars().any(char::is_control)
    {
        return Err(Error::invalid("输入附件的名称无效"));
    }
    Ok(())
}

pub(super) fn validate_state(stored: &Stored) -> Result<(), Error> {
    validate_id(&stored.state.owner_id)?;
    let mut creations = BTreeSet::new();
    for creation in &stored.state.creations {
        validate_id(&creation.input_id)?;
        validate_id(&creation.owner_id)?;
        if creation.runtime_id.is_empty()
            || creation.conversation_id.is_empty()
            || creation.revision == 0
            || creation.revision > stored.state.revision
            || !creations.insert((&creation.owner_id, &creation.conversation_id))
            || !stored
                .state
                .inputs
                .iter()
                .any(|input| input.id == creation.input_id)
        {
            return Err(Error::invalid("输入目录中的会话创建记录无效"));
        }
    }
    let mut ids = BTreeSet::new();
    for input in &stored.state.inputs {
        validate_id(&input.id)?;
        if input.revision == 0 || !ids.insert(&input.id) {
            return Err(Error::invalid("输入目录中的输入记录无效"));
        }
    }
    let mut targets = BTreeSet::new();
    for target in &stored.state.targets {
        validate_context(&target.context)?;
        validate_choices(&target.choices)?;
        if target.revision == 0
            || target.revision > stored.state.revision
            || !targets.insert(&target.context)
            || (stored.unseeded_targets.contains(&target.context)
                && target.choices != ComposerTargetChoices::default())
        {
            return Err(Error::invalid("输入目录中的执行目标记录无效"));
        }
    }
    if !stored
        .unseeded_targets
        .iter()
        .all(|context| targets.contains(context))
    {
        return Err(Error::invalid("输入目录缺少待初始化的执行目标"));
    }
    if !targets.contains(&ComposerContextKey::NewConversation) {
        return Err(Error::invalid("输入目录缺少新会话的默认执行目标"));
    }
    let mut contexts = BTreeSet::new();
    for binding in &stored.state.bindings {
        validate_context(&binding.context)?;
        if binding.revision == 0
            || binding.revision > stored.state.revision
            || !ids.contains(&binding.input_id)
            || !contexts.insert(&binding.context)
        {
            return Err(Error::invalid("输入与会话的关联记录无效"));
        }
    }
    if !contexts.contains(&ComposerContextKey::NewConversation) {
        return Err(Error::invalid("输入目录缺少新会话的默认输入"));
    }
    let mut attachments = BTreeSet::new();
    for attachment in &stored.attachments {
        validate_id(&attachment.id)?;
        validate_name(&attachment.name)?;
        if !attachments.insert(&attachment.id)
            || attachment.delivery_issue.is_some()
                != (attachment.bytes > composer_attachment_byte_limit())
        {
            return Err(Error::invalid("输入目录中的附件记录无效"));
        }
    }
    for input in &stored.state.inputs {
        if input
            .content
            .attachments
            .iter()
            .any(|attachment| !stored.attachments.contains(attachment))
        {
            return Err(Error::invalid("输入目录中的附件记录无效"));
        }
    }
    Ok(())
}
