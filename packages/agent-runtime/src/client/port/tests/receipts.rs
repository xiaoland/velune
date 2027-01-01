use super::*;

#[test]
fn pi_port_written_does_not_ack_prompt_or_renew_explicit_deadline() {
    let mut fixture = Fixture::new();
    let _sender = fixture.incoming();
    let deadline = Instant::now() + Duration::from_secs(20);
    let ticket = fixture.client.enqueue_pi(prompt(), Some(deadline)).unwrap();
    let until = Instant::now() + Duration::from_secs(2);
    loop {
        let evidence = phases(fixture.client.poll_pi());
        assert!(
            !evidence
                .iter()
                .any(|phase| matches!(phase, PiReceiptPhase::Accepted(_)))
        );
        if evidence.contains(&PiReceiptPhase::Written) {
            break;
        }
        assert!(Instant::now() < until);
        thread::sleep(Duration::from_millis(5));
    }
    let operation = &fixture.client.port.as_ref().unwrap().operations[&ticket.sequence];
    assert_eq!(operation.response_deadline, Some(deadline));
    assert!(operation.bytes.is_none());
    let default = fixture.client.enqueue_pi(prompt(), None).unwrap();
    assert!(
        fixture.client.port.as_ref().unwrap().operations[&default.sequence]
            .response_deadline
            .is_none()
    );
    let reply = fixture
        .client
        .enqueue_pi(
            PiOperation::DialogReply(
                json!({"type":"extension_ui_response","id":"dialog","value":"answer"}),
            ),
            Some(deadline),
        )
        .unwrap();
    assert!(
        fixture.client.port.as_ref().unwrap().operations[&reply.sequence].write_deadline
            <= Instant::now() + RESPONSE_TIMEOUT
    );
}

#[test]
fn pi_port_pending_and_unconsumed_evidence_reserve_replies_and_count_encoded_bytes() {
    let mut fixture = Fixture::new();
    let _sender = fixture.incoming();
    let assert_capacity_full = |result: Result<PiTicket>| {
        assert!(
            matches!(&result, Err(Error::Transport(detail))
                if detail == "Pi operation/evidence capacity full"),
            "expected capacity rejection: {result:?}"
        );
    };
    for _ in 0..OPERATIONS - RESERVED {
        fixture.client.enqueue_pi(prompt(), None).unwrap();
    }
    assert_capacity_full(fixture.client.enqueue_pi(prompt(), None));
    for index in 0..RESERVED - 2 {
        fixture.client.enqueue_pi(PiOperation::DialogReply(json!({"type":"extension_ui_response","id":format!("reply-{index}"),"value":"answer"})),None).unwrap();
    }
    assert_capacity_full(fixture.client.enqueue_pi(
        PiOperation::DialogReply(
            json!({"type":"extension_ui_response","id":"overflow","value":"answer"}),
        ),
        None,
    ));
    fixture
        .client
        .enqueue_pi(PiOperation::ClearQueue, None)
        .unwrap();
    fixture.client.enqueue_pi(PiOperation::Abort, None).unwrap();
    assert_capacity_full(fixture.client.enqueue_pi(PiOperation::Abort, None));
    let port = fixture.client.port.as_ref().unwrap();
    assert_eq!(
        port.bytes,
        port.operations
            .values()
            .map(|operation| operation.bytes.as_ref().unwrap().capacity())
            .sum::<usize>()
    );
    let ticket = port.operations.values().next().unwrap().ticket;
    assert!(fixture.client.abandon_queued_pi(ticket));
    assert_capacity_full(fixture.client.enqueue_pi(PiOperation::Abort, None));
    let deadline = Instant::now() + Duration::from_secs(2);
    let mut abandoned_receipts = 0;
    loop {
        abandoned_receipts += fixture
            .client
            .poll_pi()
            .iter()
            .filter(|item| {
                matches!(item, PiPortItem::Receipt(receipt)
                    if receipt.ticket == ticket && matches!(receipt.phase, PiReceiptPhase::NotSent))
            })
            .count();
        let admitted = fixture.client.enqueue_pi(PiOperation::Abort, None);
        if admitted.is_ok() {
            break;
        }
        assert_capacity_full(admitted);
        assert!(
            Instant::now() < deadline,
            "consumed evidence did not release capacity"
        );
        thread::yield_now();
    }
    assert_eq!(abandoned_receipts, 1);
    fixture.client.port.as_mut().unwrap().next = u64::MAX;
    fixture.client.port.as_mut().unwrap().operations.clear();
    let exhausted = fixture.client.enqueue_pi(PiOperation::Abort, None);
    assert!(
        matches!(&exhausted, Err(Error::Transport(detail)) if detail == "Pi sequence exhausted"),
        "expected checked sequence exhaustion: {exhausted:?}"
    );
}

#[test]
fn pi_reserved_writer_backpressure_keeps_frames_and_cancellation_order() {
    let mut fixture = Fixture::with_script(
        r#"
import json,pathlib,sys,time
root=pathlib.Path(__file__).parent
first=sys.stdin.buffer.read(1)
(root/'entered').write_text('actual first byte')
while not (root/'release').exists(): time.sleep(.001)
count=0
for line in iter(sys.stdin.buffer.readline,b''):
    if first:
        line=first+line
        first=b''
    value=json.loads(line)
    with (root/'wire').open('a') as output:
        output.write(json.dumps({'type':value['type'],'id':value['id']})+'\n')
    count+=1
    (root/'count').write_text(str(count))
"#,
    );
    let mut input = match prompt() {
        PiOperation::Prompt(input) => input,
        _ => unreachable!(),
    };
    input.text = "x".repeat(256 * 1024);
    let prompt = fixture
        .client
        .enqueue_pi(PiOperation::Prompt(input), None)
        .unwrap();
    fixture.client.poll_pi();
    let deadline = Instant::now() + Duration::from_secs(2);
    while !fixture.root.join("entered").exists() {
        assert!(
            Instant::now() < deadline,
            "helper did not enter the actual pipe"
        );
        thread::sleep(Duration::from_millis(2));
    }
    let mut controls = Vec::new();
    for index in 0..RESERVED - 2 {
        controls.push(fixture.client.enqueue_pi(PiOperation::DialogReply(json!({
            "type":"extension_ui_response","id":format!("reply-{index}"),"value":"answer"
        })), None).unwrap());
    }
    controls.push(
        fixture
            .client
            .enqueue_pi(PiOperation::ClearQueue, None)
            .unwrap(),
    );
    controls.push(fixture.client.enqueue_pi(PiOperation::Abort, None).unwrap());
    let last = *controls.last().unwrap();
    let original_deadline =
        fixture.client.port.as_ref().unwrap().operations[&last.sequence].write_deadline;
    let items = fixture.client.poll_pi();
    assert!(
        !fixture.client.pi_cleanup_required(),
        "temporary writer backpressure failed the connection: {items:?}"
    );
    assert!(
        items.is_empty(),
        "blocked input cannot publish delivery: {items:?}"
    );
    let port = fixture.client.port.as_ref().unwrap();
    assert!(
        controls
            .iter()
            .all(|ticket| port.operations.contains_key(&ticket.sequence))
    );
    assert!(port.operations[&last.sequence].bytes.is_some());
    assert_eq!(
        port.operations[&last.sequence].write_deadline,
        original_deadline
    );

    std::fs::write(fixture.root.join("release"), []).unwrap();
    let mut written = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(2);
    while written.len() < controls.len() + 1
        || std::fs::read_to_string(fixture.root.join("count"))
            .ok()
            .as_deref()
            != Some("9")
    {
        for item in fixture.client.poll_pi() {
            if let PiPortItem::Receipt(receipt) = item {
                assert_eq!(receipt.phase, PiReceiptPhase::Written);
                assert!(receipt.ticket == prompt || controls.contains(&receipt.ticket));
                assert!(
                    !written.contains(&receipt.ticket),
                    "physical write was reported twice"
                );
                written.push(receipt.ticket);
            }
        }
        assert!(!fixture.client.pi_cleanup_required());
        assert!(
            Instant::now() < deadline,
            "queued frames did not drain: {written:?}"
        );
        thread::sleep(Duration::from_millis(2));
    }
    let wire: Vec<Value> = std::fs::read_to_string(fixture.root.join("wire"))
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let commands: Vec<_> = wire
        .iter()
        .map(|item| item["type"].as_str().unwrap())
        .collect();
    assert_eq!(
        commands,
        [
            "prompt",
            "extension_ui_response",
            "extension_ui_response",
            "extension_ui_response",
            "extension_ui_response",
            "extension_ui_response",
            "extension_ui_response",
            "clear_queue",
            "abort"
        ]
    );
    let replies: Vec<_> = wire[1..7]
        .iter()
        .map(|item| item["id"].as_str().unwrap())
        .collect();
    assert_eq!(
        replies,
        [
            "reply-0", "reply-1", "reply-2", "reply-3", "reply-4", "reply-5"
        ]
    );
}

#[test]
fn pi_port_awaiting_user_is_intermediate_and_one_way_reply_can_only_be_written() {
    let mut fixture = Fixture::new();
    let sender = fixture.incoming();
    let ticket = fixture.client.enqueue_pi(prompt(), None).unwrap();
    fixture.client.poll_pi();
    let mut awaiting = response(&fixture.client, ticket, true);
    awaiting["data"]["disposition"] = json!("awaiting_user");
    sender.send(Incoming::Record(awaiting)).unwrap();
    let evidence = phases(fixture.client.poll_pi());
    assert!(
        evidence
            .iter()
            .any(|phase| matches!(phase, PiReceiptPhase::AwaitingUser(_)))
    );
    assert!(!evidence.iter().any(|phase| matches!(
        phase,
        PiReceiptPhase::Accepted(_) | PiReceiptPhase::Outcome(_)
    )));
    assert!(
        fixture
            .client
            .port
            .as_ref()
            .unwrap()
            .operations
            .contains_key(&ticket.sequence)
    );
    let reply = fixture
        .client
        .enqueue_pi(
            PiOperation::DialogReply(
                json!({"type":"extension_ui_response","id":"native-dialog","value":"answer"}),
            ),
            None,
        )
        .unwrap();
    sender
        .send(Incoming::Record(response(&fixture.client, reply, true)))
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(2);
    let mut written = false;
    while !written {
        for item in fixture.client.poll_pi() {
            if let PiPortItem::Receipt(receipt) = item
                && receipt.ticket == reply
            {
                assert_eq!(receipt.phase, PiReceiptPhase::Written);
                written = true;
            }
        }
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(5));
    }
    sender
        .send(Incoming::Record(response(&fixture.client, ticket, true)))
        .unwrap();
    assert!(
        phases(fixture.client.poll_pi())
            .iter()
            .any(|phase| matches!(phase, PiReceiptPhase::Outcome(_)))
    );
}

#[test]
fn pi_port_retains_a_legal_maximum_image_and_reserves_its_actual_encoded_allocation() {
    let mut fixture = Fixture::new();
    let image_path = fixture.root.join("synthetic.jpg");
    let mut bytes = vec![0; 20 * 1024 * 1024];
    bytes[..3].copy_from_slice(&[0xff, 0xd8, 0xff]);
    std::fs::write(&image_path, &bytes).unwrap();
    drop(bytes);
    let image = crate::TurnImage::read(&image_path, crate::ImageType::Jpeg).unwrap();
    let ticket = fixture
        .client
        .enqueue_pi(
            PiOperation::Prompt(crate::TurnInput {
                text: String::new(),
                effort: None,
                permission_mode: None,
                images: vec![image],
            }),
            None,
        )
        .unwrap();
    let port = fixture.client.port.as_ref().unwrap();
    let encoded = port.operations[&ticket.sequence].bytes.as_ref().unwrap();
    assert!(
        encoded.len() > 26 * 1024 * 1024,
        "full image is encoded, never truncated to the transport's 8 MiB queue budget"
    );
    assert_eq!(port.bytes, encoded.capacity());
    assert!(port.bytes <= PAYLOAD_BYTES);
    assert!(fixture.client.abandon_queued_pi(ticket));
}

#[test]
fn pi_port_rejected_thinking_never_dispatches_the_reserved_dependent_prompt() {
    let mut fixture = Fixture::new();
    let sender = fixture.incoming();
    let thinking = fixture
        .client
        .enqueue_pi(PiOperation::ThinkingLevel("high".into()), None)
        .unwrap();
    let PiOperation::Prompt(input) = prompt() else {
        unreachable!()
    };
    let dependent = fixture
        .client
        .enqueue_pi_with_dependency(PiOperation::Prompt(input), None, Some(thinking))
        .unwrap();
    assert!(
        fixture.client.port.as_ref().unwrap().bytes
            > fixture.client.port.as_ref().unwrap().operations[&thinking.sequence].size
    );
    sender
        .send(Incoming::Record(response(&fixture.client, thinking, false)))
        .unwrap();
    let items = fixture.client.poll_pi();
    let evidence = items
        .iter()
        .filter_map(|item| match item {
            PiPortItem::Receipt(receipt) if receipt.ticket == dependent => Some(&receipt.phase),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert!(matches!(
        evidence.as_slice(),
        [PiReceiptPhase::DependencyFailed(_)]
    ));
    assert!(!fixture.client.pi_cleanup_required());
    assert!(
        !fixture
            .client
            .port
            .as_ref()
            .unwrap()
            .operations
            .contains_key(&dependent.sequence)
    );
}
