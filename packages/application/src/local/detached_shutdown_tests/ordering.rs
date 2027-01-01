use super::*;

#[test]
fn newly_created_active_conversations_lead_the_list_in_creation_order() {
    let fixture = Fixture::new();
    let mut app = fixture.open();
    fixture.configure(&mut app, false);
    app.close().unwrap();
    drop(app);

    let service = ApplicationService::open(fixture.options()).unwrap();
    let create = |view: &ClientViewId| {
        let Response::CreateConversation(created) = service
            .execute(
                view.clone(),
                Command::CreateConversation {
                    runtime_id: RUNTIME.into(),
                    cwd: Some(fixture.path("")),
                    temporary: false,
                    project: None,
                    selection: None,
                },
            )
            .unwrap()
        else {
            panic!("expected created conversation");
        };
        created.snapshot.unwrap().conversation
    };
    let first = create(&fixture.view);
    std::thread::sleep(Duration::from_millis(20));
    let second = create(&ClientViewId("newer-tab".into()));
    for conversation in [&first, &second] {
        assert!(
            conversation.created_at_unix_ms.is_some(),
            "a Velune-created live session must carry its creation time before indexing"
        );
    }
    assert!(
        second.created_at_unix_ms > first.created_at_unix_ms,
        "the fixture must prove that the newer conversation has a later creation time"
    );

    let Response::ReadConfiguration(list) = service
        .execute(fixture.view.clone(), Command::ReadConfiguration)
        .unwrap()
    else {
        panic!("configuration response");
    };
    let positions = |id: &str| {
        list.conversations
            .iter()
            .position(|row| row.conversation.id == id)
    };
    let second_position = positions(&second.id).expect("newer active row is listed");
    let first_position = positions(&first.id).expect("older active row is listed");
    assert!(
        second_position < first_position,
        "the newest active conversation leads the list before cold indexing: {:?}",
        list.conversations
            .iter()
            .map(|row| row.conversation.id.clone())
            .collect::<Vec<_>>()
    );

    let Response::SendTurn(_) = service
        .execute(fixture.view.clone(), Fixture::send_command(&first.id))
        .unwrap()
    else {
        panic!("expected the user message to be accepted");
    };
    let Response::ReadConfiguration(after_send) = service
        .execute(fixture.view.clone(), Command::ReadConfiguration)
        .unwrap()
    else {
        panic!("configuration response");
    };
    let after_positions = |id: &str| {
        after_send
            .conversations
            .iter()
            .position(|row| row.conversation.id == id)
    };
    assert_eq!(
        (after_positions(&second.id), after_positions(&first.id)),
        (Some(second_position), Some(first_position)),
        "sending a user message must not reorder active conversations"
    );
    service.close(false).unwrap();
}
