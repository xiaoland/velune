use super::*;

pub(super) struct Settings {
    pub effort: Option<&'static str>,
    pub permission: Option<&'static str>,
    pub relaunch: Option<fn(&Peer) -> Command>,
    pub background: Option<fn(&mut Peer, bool)>,
    pub configure: Option<fn(&mut Peer, bool)>,
    pub check: fn(&Value),
    pub late_echo: fn(&mut Peer, &Value),
}

pub(super) fn switch(runtime: &Runtime, accept: bool) {
    let mut peer = Peer::new(runtime);
    let plan = &runtime.settings;
    let first = peer.start_turn("foreground");
    if let Some(background) = plan.background {
        background(&mut peer, true);
    }
    peer.fence();
    let before = peer.snapshot().unwrap();
    let previous = &before.transcript_turns[0];
    let add = peer.enqueue_configured("configured", plan.effort, plan.permission);
    let mut server = if runtime.server_queue.is_some() {
        Some(peer.begin(add))
    } else {
        Peer::queued("configured", peer.execute(add).unwrap());
        peer.signal(Signal::Completed, &first);
        None
    };
    if let Some(configure) = plan.configure {
        configure(&mut peer, accept);
        if !accept {
            peer.fence();
            assert_eq!(
                peer.requests(runtime.prompt).len(),
                1,
                "C10 unconfirmed model wrote a prompt"
            );
        }
    }
    let written = accept || plan.configure.is_none();
    if written {
        let request = peer.prompt("configured");
        assert_eq!(request["pid"], first["pid"], "C10 changed connection");
        (plan.check)(&request);
        peer.foreign_receipt(&request);
        if let Some(result) = &server {
            input::pending(result);
        } else {
            let waiting = peer.snapshot().unwrap();
            assert_eq!(
                waiting.follow_up.waiting,
                Some(QueueWait::DeliveryConfirmation)
            );
        }
        if !accept {
            peer.signal(Signal::Rejected, &request);
        } else if let Some(queue) = runtime.server_queue {
            (queue.promote)(&mut peer, &first, &request, server.take().unwrap());
        } else {
            peer.signal(Signal::Accepted, &request);
            (plan.late_echo)(&mut peer, &first);
            peer.signal(Signal::Echo, &request);
            peer.signal(Signal::Completed, &request);
        }
    }
    if accept {
        let ended = peer.snapshot_when("configured turn settled", |s| {
            s.run_state == RunState::Idle
                && s.follow_up.queue.is_empty()
                && s.transcript_turns.len() >= 2
        });
        assert_eq!(history::texts(&ended), ["foreground", "configured"]);
        let [old, next] = ended.transcript_turns.as_slice() else {
            panic!("unexpected turns {:?}", ended.transcript_turns)
        };
        assert_eq!(old.user_message_id, previous.user_message_id);
        assert_eq!(old.settings, previous.settings, "C10 previous turn changed");
        assert_ne!(next.user_message_id, old.user_message_id);
        let settings = next
            .settings
            .as_ref()
            .expect("settings on new user message");
        assert_eq!(
            settings.model_selection,
            Some((runtime.next)()),
            "{settings:?}"
        );
        assert_eq!(settings.effort.as_deref(), plan.effort);
        if let Some(mode) = plan.permission {
            assert_eq!(settings.permission_mode.as_deref(), Some(mode));
        }
        if let Some(relaunch) = plan.relaunch {
            let queued = Peer::queued("default", peer.execute(relaunch(&peer)).unwrap());
            assert_eq!(
                peer.snapshot().unwrap().follow_up.waiting,
                Some(QueueWait::SubAgents),
                "C10 must wait for background work before changing launch settings"
            );
            peer.execute(peer.edit_queue(SendQueueOperation::Remove {
                id: queued,
                expected_revision: None,
            }))
            .unwrap();
        }
    } else if let Some(result) = server {
        let error = response(result)
            .err()
            .expect("server rejected configured prompt");
        assert!(error.message.contains("rejected"), "{error:?}");
    } else {
        let failed = peer.snapshot_when("settings not applied", |s| {
            s.follow_up.paused == Some(QueuePause::SendFailed)
        });
        let [head] = failed.follow_up.queue.as_slice() else {
            panic!("rejected queue head")
        };
        assert_eq!(head.text, "configured");
        assert_eq!(
            head.edit_context.as_ref().unwrap().selection,
            Some((runtime.next)())
        );
    }
    if let Some(background) = plan.background {
        assert!(
            peer.snapshot().unwrap().follow_up.can_stop_sub_agents,
            "C10 lost background work"
        );
        background(&mut peer, false);
        peer.snapshot_when("background settled", |s| !s.follow_up.can_stop_sub_agents);
    }
    if accept && plan.relaunch.is_some() {
        // The launch configuration was changed while background work held the
        // connection. Remove the queued input, but still retire the stale host.
        peer.done();
    } else {
        peer.done_retained();
    }
    if written {
        assert_eq!(
            peer.requests(runtime.prompt).len(),
            2,
            "C10 unexpected fallback prompt"
        );
    }
}
