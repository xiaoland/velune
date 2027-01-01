use super::*;

#[test]
fn pi_resends_after_attachment_projection_changes() {
    use crate::conversation::ImageSource;

    let (mut app, root, id) =
        super::mutation_preconditions::prepare_mutation("unchanged", false, None);
    let file = root.join("report.txt");
    let image = root.join("image.png");
    let bytes = b"\x89PNG\r\n\x1a\nsynthetic";
    std::fs::write(&file, "synthetic report").unwrap();
    std::fs::write(&image, bytes).unwrap();
    let core = &mut app.runtime;
    let native_id = "pi:synthetic:user:0";
    let mut live = core.current_snapshot().unwrap();
    let message = live
        .messages
        .iter_mut()
        .find(|message| message.id == native_id)
        .unwrap();
    message.blocks.extend([
        MessageBlock::File {
            path: file.to_string_lossy().into_owned(),
            bytes: 16,
        },
        MessageBlock::Image {
            media_type: Some("image/png".into()),
            source: ImageSource::sent_file(image.to_string_lossy().into_owned(), bytes),
        },
    ]);
    let revision = core.edit_revision(&live).unwrap();
    core.session.set_history(live);

    let path = root.join("history.json");
    let mut history: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    history["messages"][2]["content"] = json!([
        {"type":"image", "mimeType":"IMAGE/PNG", "data":"iVBORw0KGgpzeW50aGV0aWM="},
        {"type":"text", "text":"original\n\n附件：\n- /native/report.txt"}
    ]);
    std::fs::write(&path, history.to_string()).unwrap();

    core.edit_message_with_revision(
        "pi",
        &id,
        native_id,
        EditPlacement::InPlace,
        None,
        Some(&revision),
        None,
        crate::ComposedTurn {
            text: "original".into(),
            attachments: vec![
                file.to_string_lossy().into_owned(),
                image.to_string_lossy().into_owned(),
            ],
            effort: None,
            permission_mode: None,
            ignore_daily_limit: false,
        },
        None,
    )
    .unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    loop {
        core.drain_runtime().unwrap();
        if std::fs::read_to_string(root.join("control.log"))
            .is_ok_and(|log| log == "branch\nsend\n")
        {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "Pi did not resend the confirmed input"
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    app.close_stopping_work().unwrap();
    drop(app);
    std::fs::remove_dir_all(root).unwrap();
}
