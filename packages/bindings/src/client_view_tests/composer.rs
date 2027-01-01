use super::*;

#[test]
fn closed_composer_proxy_cannot_read_or_write_on_its_authority() {
    let fixture = Fixture::new();
    let owner = fixture.open();
    let view = owner.with_client_view("composer-view".into()).unwrap();
    let proxy = view.with_composer_authority(Some(owner.clone())).unwrap();
    let context = ComposerContextKey::NewConversation;
    let original = proxy
        .read_composer_target(context.clone())
        .unwrap()
        .unwrap();
    view.shutdown().unwrap();

    let assert_closed = |error| {
        assert!(matches!(
            error,
            BindingError::Diagnostic { failure_class: FailureClass::Closed, code, .. }
                if code == "application_closed"
        ));
    };
    assert_closed(proxy.list().unwrap_err());
    assert_closed(proxy.read_composer_target(context.clone()).unwrap_err());
    // Letting go of a view that closed with its application is already done.
    proxy.release_view().unwrap();
    let write = proxy.manage_composer_inputs(ComposerInputOperation::SaveTarget {
        context: context.clone(),
        expected_revision: Some(original.revision),
        choices: ComposerTargetChoices {
            choice_edited: true,
            ..Default::default()
        },
    });
    assert_closed(write.expect_err("closed proxy refused the write"));
    assert_eq!(
        owner.read_composer_target(context).unwrap().unwrap(),
        original
    );
    owner.shutdown().unwrap();
}
