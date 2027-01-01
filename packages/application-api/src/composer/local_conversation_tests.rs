use super::LocalConversation;

#[test]
fn local_identities_are_classified_and_runtime_ids_are_not() {
    assert_eq!(
        LocalConversation::of("draft:tab-1"),
        Some(LocalConversation::Draft)
    );
    assert_eq!(
        LocalConversation::of("draft:new-conversation"),
        Some(LocalConversation::Draft)
    );
    let side_chat = LocalConversation::side_chat_id(7);
    assert_eq!(side_chat, "side-chat:7");
    assert_eq!(
        LocalConversation::of(&side_chat),
        Some(LocalConversation::SideChat)
    );
    assert_eq!(LocalConversation::of("0198-native-session"), None);
    assert_eq!(LocalConversation::of("drafted"), None);
    assert_eq!(LocalConversation::draft_id("tab-1"), "draft:tab-1");
}

#[test]
fn client_conversations_map_to_their_composer_contexts() {
    use super::ComposerContextKey;
    let owner = || Some("owner".to_owned());
    let legacy = LocalConversation::LEGACY_NEW_CONVERSATION_ID;
    assert_eq!(
        ComposerContextKey::of_conversation(None, legacy.into()),
        Some(ComposerContextKey::NewConversation)
    );
    assert_eq!(
        ComposerContextKey::NewConversation.conversation_id(),
        legacy
    );
    assert_eq!(
        ComposerContextKey::of_conversation(owner(), LocalConversation::side_chat_id(1)),
        None
    );
    assert_eq!(
        ComposerContextKey::of_conversation(None, "native".into()),
        None
    );
    for id in [LocalConversation::draft_id("tab-1"), "native".into()] {
        let context = ComposerContextKey::of_conversation(owner(), id.clone()).unwrap();
        assert_eq!(context.conversation_id(), id);
    }
}

#[test]
fn old_input_updates_leave_atomic_creation_disabled() {
    let legacy: super::ComposerInputUpdate =
        serde_json::from_str(r#"{"revision":1,"state":null}"#).unwrap();
    assert!(!legacy.atomic_creation);
}
