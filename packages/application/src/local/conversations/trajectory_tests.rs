use super::*;
use crate::config::{ConversationCutoff, ConversationLink, ConversationSegmentReference};
use crate::{ClientViewId, Command, Response};
use serde_json::json;
use turn_analytics::sanitize_conversation_id;
use velune_test_support::TempRoot;

fn snapshot(runtime: &str, id: &str, text: &str) -> velune_conversation::ConversationSnapshot {
    serde_json::from_value(json!({
            "revision":1,"conversation":{"id":id,"runtimeId":runtime,"title":{"source":"untitled"}},
            "contextRuntimeId":runtime,"runState":"idle",
            "messages":[{"id":"m","role":"user","completed":true,"blocks":[{"kind":"text","text":text}]}],
            "transcriptItems":[],"transcriptOutline":[],"transcriptMessageIdentities":[],
            "actions":{"canSend":true,"canCancel":false,"canSwitch":true}
        })).unwrap()
}

fn runtime(id: &str, type_id: RuntimeKind) -> RuntimeInstance {
    RuntimeInstance {
        id: id.into(),
        enabled: true,
        name: id.into(),
        type_id,
        gateway_id: String::new(),
        settings: Default::default(),
    }
}

fn dispatch_export(
    app: &mut crate::Application,
    runtime_id: &str,
    id: &str,
) -> Result<Value, crate::Failure> {
    let Response::ExportConversationTrajectory(export) = app.execute_command(
        Command::ExportConversationTrajectory {
            runtime_id: runtime_id.into(),
            conversation_id: id.into(),
            options: serde_json::from_value(json!({})).unwrap(),
        },
        false,
        &ClientViewId("separate-view".into()),
    )?
    else {
        panic!("trajectory response");
    };
    Ok(serde_json::from_str(&export.json).unwrap())
}

#[cfg(unix)]
#[test]
fn trajectory_cold_pi_export_is_isolated_and_deduplicates_parked_history() {
    let home = TempRoot::new("trajectory-isolated-pi");
    let resources = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../agent-runtime/resources");
    let mut app = crate::Application::open(crate::Options {
        home_directory: home.dir("state"),
        resources_directory: resources.canonicalize().unwrap(),
    })
    .unwrap();
    let node = std::env::split_paths(&std::env::var_os("PATH").unwrap())
        .map(|path| path.join("node"))
        .find(|path| path.is_absolute() && path.is_file())
        .expect("Node is required for the Pi history helper test");
    let cli = home.write("sdk/cli.js", "");
    home.write(
        "sdk/package.json",
        r#"{
            "name":"@earendil-works/pi-coding-agent","version":"1.4.0","type":"module",
            "bin":{"pi":"cli.js"},"exports":{".":{"import":"./cli.js"}}
        }"#,
    );
    home.write(
        "sdk/dist/core/session-manager.js",
        r#"
import { readFileSync } from 'node:fs';
export const loadEntriesFromFile = path => readFileSync(path, 'utf8').trimEnd().split('\n').map(JSON.parse);
export const sessionEntryToContextMessages = entry => [entry.message];
export class SessionManager {
  static open() { throw new Error('Inspection must not open a writable session'); }
  static inMemory(cwd, dir, [header, ...entries]) {
    header.version = 3;
    return {
      getHeader: () => header, getCwd: () => header.cwd, getSessionId: () => header.id,
      getEntries: () => entries, getBranch: () => entries, getSessionName: () => null,
      buildSessionContext: () => ({})
    };
  }
}
"#,
    );
    let sessions = home.dir("sessions");
    let original = format!(
        "{}\n{}\n",
        json!({"type":"session","version":2,"id":"synthetic","cwd":home.path()}),
        json!({"type":"message","id":"entry","message":{"role":"user","content":"cold prompt"}}),
    );
    let path = home.write("sessions/old.jsonl", &original);
    let native_id = format!("pi:{}", path.display());
    let id = sanitize_conversation_id(&native_id);
    let mut pi = runtime("pi", RuntimeKind::Pi);
    pi.settings.extend([
        ("binary".into(), cli.display().to_string()),
        ("nodeBinary".into(), node.display().to_string()),
        ("agentDir".into(), home.path().display().to_string()),
        ("sessionDir".into(), sessions.display().to_string()),
    ]);
    app.runtime.runtime_instances = vec![pi, runtime("other", RuntimeKind::Acp)];
    let active = snapshot("other", "other:active", "active prompt");
    app.runtime.session.set_history(active.clone());

    let exported = dispatch_export(&mut app, "pi", "pi:pi-session:synthetic").unwrap();
    assert_eq!(exported["meta"]["source"], "pi");
    assert_eq!(exported["records"][0]["content"], "cold prompt");
    assert_eq!(fs::read(&path).unwrap(), original.as_bytes());
    assert!(app.runtime.history_listings.borrow().is_empty());
    assert_eq!(app.runtime.session.projected(), Some(&active));

    home.write("sessions/duplicate.jsonl", &original);
    let exported = dispatch_export(&mut app, "other", &id).unwrap();
    assert_eq!(exported["records"][0]["content"], "cold prompt");

    let mut parked = session::Session::default();
    parked.set_history(snapshot("pi", &native_id, "parked prompt"));
    app.runtime.parked.push(parked);
    let exported = dispatch_export(&mut app, "other", &id).unwrap();
    assert_eq!(exported["records"][0]["content"], "parked prompt");
    assert_eq!(app.runtime.session.projected(), Some(&active));
    assert!(app.runtime.parked[0].presents(&native_id));
    assert!(app.runtime.history_listings.borrow().is_empty());

    let mut alias = session::Session::default();
    alias.set_history(snapshot("pi", "pi:other-native", "different session"));
    alias.unsubmitted_draft = Some(UnsubmittedDraft {
        public_id: native_id,
        original_runtime_id: "pi".into(),
        runtime_id: "pi".into(),
        native_id: "pi:other-native".into(),
        creation_token: None,
    });
    app.runtime.parked.push(alias);
    let error = dispatch_export(&mut app, "other", &id).unwrap_err();
    assert!(error.to_string().contains("多条匹配"));
    let missing = dispatch_export(&mut app, "other", "pi:redacted:missing").unwrap_err();
    assert!(missing.to_string().contains("未找到"));
    assert_eq!(fs::read(&path).unwrap(), original.as_bytes());
}

#[test]
fn trajectory_exports_parked_logical_projection_through_origin_and_tail_addresses() {
    let home = TempRoot::new("trajectory-logical");
    let mut app = crate::Application::open(crate::Options {
        home_directory: home.dir("state"),
        resources_directory: home.dir("resources"),
    })
    .unwrap();
    let core = &mut app.runtime;
    core.runtime_instances = vec![
        runtime("pi", RuntimeKind::Pi),
        runtime("acp", RuntimeKind::Acp),
    ];
    let origin_id = "pi:/tmp/origin.jsonl";
    let mut origin = snapshot("pi", origin_id, "origin prompt");
    let mut hidden = snapshot("pi", origin_id, "excluded origin")
        .messages
        .remove(0);
    hidden.id = "hidden".into();
    origin.messages.push(hidden);
    let mut tail = snapshot("acp", "acp:tail", "hidden imported context");
    let mut visible = snapshot("acp", "acp:tail", "tail prompt")
        .messages
        .remove(0);
    visible.id = "new".into();
    tail.messages.push(visible);
    let mut source = core.segment_reference(&origin).unwrap();
    source.cutoff = Some(ConversationCutoff {
        message_count: 2,
        prefix_digest: continuation::prefix_digest(&origin.messages).unwrap(),
    });
    source.excluded_message_ids = vec!["hidden".into()];
    let target = ConversationSegmentReference {
        imported: Some(crate::config::ConversationImport {
            prefix: ConversationCutoff {
                message_count: 1,
                prefix_digest: continuation::prefix_digest(&tail.messages[..1]).unwrap(),
            },
            summary_work_id: None,
        }),
        ..core.segment_reference(&tail).unwrap()
    };
    let link = ConversationLink {
        id: origin_id.into(),
        segments: vec![source, target],
    };
    let (tail, projection) = core
        .read_link_with(&link, |segment| {
            if segment.runtime_instance_id == "pi" {
                Ok(origin.clone().into())
            } else {
                Ok(tail.clone().into())
            }
        })
        .unwrap();
    let mut parked = session::Session::default();
    parked.logical_projection = Some(projection);
    parked.set_history(tail);
    core.parked.push(parked);
    core.conversation_links.push(link);
    let active = snapshot("pi", "pi:active", "active prompt");
    core.session.set_history(active.clone());

    for id in [
        origin_id.to_owned(),
        sanitize_conversation_id(origin_id),
        "acp:tail".into(),
    ] {
        let exported = dispatch_export(&mut app, "acp", &id).unwrap();
        assert_eq!(exported["meta"]["source"], "pi");
        let prompts = exported["records"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|record| record["role"] == "user")
            .map(|record| record["content"].as_str().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(prompts, ["origin prompt", "tail prompt"]);
    }
    assert_eq!(app.runtime.session.projected(), Some(&active));
    assert!(app.runtime.parked[0].presents(origin_id));
}

struct LinkedHistoryFixture {
    _home: TempRoot,
    app: crate::Application,
    link: ConversationLink,
    snapshots: [velune_conversation::ConversationSnapshot; 3],
}

impl LinkedHistoryFixture {
    fn new(import_count: usize) -> Self {
        let home = TempRoot::new("linked-segment-verification");
        let mut app = crate::Application::open(crate::Options {
            home_directory: home.dir("state"),
            resources_directory: home.dir("resources"),
        })
        .unwrap();
        app.runtime.runtime_instances = vec![
            runtime("first", RuntimeKind::Acp),
            runtime("middle", RuntimeKind::Acp),
            runtime("last", RuntimeKind::Acp),
        ];
        let mut snapshots = [
            snapshot("first", "acp:first", "first prompt"),
            snapshot("middle", "acp:middle", "middle prompt"),
            snapshot("last", "acp:last", "last prompt"),
        ];
        let mut second = snapshot("middle", "acp:middle", "middle second")
            .messages
            .remove(0);
        second.id = "second".into();
        snapshots[1].messages.push(second);
        if import_count != 0 {
            let mut imported = snapshot("last", "acp:last", "copied prompt")
                .messages
                .remove(0);
            imported.id = "imported".into();
            snapshots[2].messages.insert(0, imported);
        }
        let mut segments: Vec<_> = snapshots
            .iter()
            .map(|snapshot| app.runtime.segment_reference(snapshot).unwrap())
            .collect();
        let cutoff = |messages: &[velune_conversation::Message]| ConversationCutoff {
            message_count: messages.len() as u64,
            prefix_digest: continuation::prefix_digest(messages).unwrap(),
        };
        for index in 0..2 {
            segments[index].cutoff = Some(cutoff(&snapshots[index].messages));
        }
        segments[2].imported = Some(crate::config::ConversationImport {
            prefix: cutoff(&snapshots[2].messages[..import_count]),
            summary_work_id: None,
        });
        let link = ConversationLink {
            id: "acp:first".into(),
            segments,
        };
        app.runtime.conversation_links.push(link.clone());
        Self {
            _home: home,
            app,
            link,
            snapshots,
        }
    }

    fn read(
        &self,
        missing: Option<usize>,
    ) -> Result<(browsing::HistorySnapshot, continuation::LogicalProjection), RuntimeError> {
        self.app.runtime.read_link_with(&self.link, |segment| {
            let index = self
                .link
                .segments
                .iter()
                .position(|candidate| candidate == segment)
                .unwrap();
            if missing == Some(index) {
                return Err(RuntimeError::invalid("synthetic native read denied"));
            }
            Ok(self.snapshots[index].clone().into())
        })
    }

    fn projected(&self, missing: Option<usize>) -> velune_conversation::ConversationSnapshot {
        let (tail, projection) = self
            .read(missing)
            .expect("healthy segments must still be readable");
        self.app
            .runtime
            .decorate_snapshot_with(*tail.snapshot, Some(&projection))
    }

    fn replace_text(&mut self, segment: usize, message: usize) {
        self.snapshots[segment].messages[message].blocks =
            vec![velune_conversation::MessageBlock::Text {
                text: "untrusted fixture text".into(),
            }];
    }
}

fn assert_linked_prompts(snapshot: &velune_conversation::ConversationSnapshot, expected: &[&str]) {
    use velune_conversation::{MessageBlock, MessageRole};
    let prompts: Vec<_> = snapshot
        .messages
        .iter()
        .filter(|message| message.role == MessageRole::User)
        .flat_map(|message| &message.blocks)
        .filter_map(|block| match block {
            MessageBlock::Text { text } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert!(
        prompts == expected,
        "projected user prompts differ from verified ranges"
    );
}

fn assert_segment_gap(
    snapshot: &velune_conversation::ConversationSnapshot,
    source: &str,
    reason: &str,
    before: &str,
    after: Option<&str>,
) {
    use velune_conversation::{MessageBlock, MessageRole};
    let position = snapshot
        .messages
        .iter()
        .position(|message| {
            message.role == MessageRole::System
                && message.blocks.iter().any(|block| {
                    matches!(block, MessageBlock::Notice { text } if text.contains(source)
                && text.contains(reason) && text.contains("重新打开"))
                })
        })
        .expect("missing segment-specific system notice");
    let has_prompt = |messages: &[velune_conversation::Message], prompt: &str| {
        messages
            .iter()
            .flat_map(|message| &message.blocks)
            .any(|block| matches!(block, MessageBlock::Text { text } if text == prompt))
    };
    assert!(has_prompt(&snapshot.messages[..position], before));
    if let Some(after) = after {
        assert!(has_prompt(&snapshot.messages[position + 1..], after));
    }
}

#[test]
fn linked_segment_verification_rejects_changed_sealed_body_and_recovers_on_reopen() {
    let mut fixture = LinkedHistoryFixture::new(1);
    let original = fixture.snapshots[1].clone();
    fixture.replace_text(1, 0);
    let projected = fixture.projected(None);
    assert_linked_prompts(&projected, &["first prompt", "last prompt"]);
    assert_segment_gap(
        &projected,
        "middle",
        "history_sealed_prefix_mismatch",
        "first prompt",
        Some("last prompt"),
    );

    fixture.snapshots[1] = original;
    let recovered = fixture.projected(None);
    assert_linked_prompts(
        &recovered,
        &[
            "first prompt",
            "middle prompt",
            "middle second",
            "last prompt",
        ],
    );
}

#[test]
fn linked_segment_verification_rejects_truncated_sealed_body() {
    let mut fixture = LinkedHistoryFixture::new(1);
    fixture.snapshots[1].messages.pop();
    let projected = fixture.projected(None);
    assert_linked_prompts(&projected, &["first prompt", "last prompt"]);
    assert_segment_gap(
        &projected,
        "middle",
        "history_sealed_prefix_mismatch",
        "first prompt",
        Some("last prompt"),
    );
}

#[test]
fn linked_segment_verification_reports_middle_read_error_and_keeps_tail() {
    let fixture = LinkedHistoryFixture::new(1);
    let projected = fixture.projected(Some(1));
    assert_linked_prompts(&projected, &["first prompt", "last prompt"]);
    assert_segment_gap(
        &projected,
        "middle",
        "synthetic native read denied",
        "first prompt",
        Some("last prompt"),
    );
}

#[test]
fn linked_segment_verification_reports_tail_read_error_in_place() {
    let fixture = LinkedHistoryFixture::new(1);
    let projected = fixture.projected(Some(2));
    assert_linked_prompts(
        &projected,
        &["first prompt", "middle prompt", "middle second"],
    );
    assert_segment_gap(
        &projected,
        "last",
        "synthetic native read denied",
        "middle second",
        None,
    );
}

#[test]
fn linked_segment_verification_checks_import_before_reading_or_redecorating_tail() {
    let mut fixture = LinkedHistoryFixture::new(1);
    let (_, projection) = fixture.read(None).unwrap();
    fixture.replace_text(2, 0);
    let decorated = fixture
        .app
        .runtime
        .decorate_snapshot_with(fixture.snapshots[2].clone(), Some(&projection));
    for snapshot in [fixture.projected(None), decorated] {
        assert_linked_prompts(
            &snapshot,
            &["first prompt", "middle prompt", "middle second"],
        );
        assert_segment_gap(
            &snapshot,
            "last",
            "history_import_prefix_mismatch",
            "middle second",
            None,
        );
    }
}

#[test]
fn linked_segment_verification_keeps_known_empty_import_and_exact_import() {
    for count in [0, 1] {
        let fixture = LinkedHistoryFixture::new(count);
        assert_linked_prompts(
            &fixture.projected(None),
            &[
                "first prompt",
                "middle prompt",
                "middle second",
                "last prompt",
            ],
        );
    }
}

#[test]
fn linked_segment_verification_exports_only_verified_records_and_omits_gaps() {
    let mut fixture = LinkedHistoryFixture::new(1);
    fixture.replace_text(1, 0);
    let (tail, projection) = fixture.read(None).unwrap();
    let mut parked = session::Session::default();
    parked.logical_projection = Some(projection);
    parked.set_history(tail);
    fixture.app.runtime.parked.push(parked);
    let export = dispatch_export(&mut fixture.app, "first", "acp:first").unwrap();
    let records = export["records"].as_array().unwrap();
    let prompts: Vec<_> = records
        .iter()
        .filter(|record| record["role"] == "user")
        .filter_map(|record| record["content"].as_str())
        .collect();
    assert!(
        prompts == ["first prompt", "last prompt"],
        "export contains unverified records"
    );
    assert!(
        !export
            .to_string()
            .contains("history_sealed_prefix_mismatch")
    );
}

#[test]
fn linked_segment_verification_reopens_cold_native_history_with_the_same_public_id() {
    let root = TempRoot::new("linked-cold-native-history");
    let project = root.dir("native/projects/synthetic");
    let ids = [
        "22f06040-64f4-4337-aa3d-92003f66d522",
        "92d7c668-03a3-49c2-a190-00365e9c49bb",
    ];
    let path = |id: &str| project.join(format!("{id}.jsonl"));
    let original = |id: &str, text: &str| {
        format!(
            "{}\n",
            json!({
                "type":"user","uuid":"u1","parentUuid":null,"sessionId":id,"cwd":root.path(),
                "message":{"role":"user","id":"u1","content":text}
            })
        )
    };
    fs::write(path(ids[0]), original(ids[0], "verified native archive")).unwrap();
    fs::write(path(ids[1]), original(ids[1], "independent native tail")).unwrap();
    let mut app = crate::Application::open(crate::Options {
        home_directory: root.dir("state"),
        resources_directory: root.path().to_owned(),
    })
    .unwrap();
    let mut claude = runtime("claude", RuntimeKind::ClaudeCode);
    claude.settings = serde_json::from_value(json!({
        "binary":root.join("unused"),"agentDir":root.join("native")
    }))
    .unwrap();
    app.runtime.runtime_instances = vec![claude];
    let public_id = format!("claude:{}", ids[0]);
    let first = app.runtime.read_history("claude", &public_id).unwrap();
    let last = app
        .runtime
        .read_history("claude", &format!("claude:{}", ids[1]))
        .unwrap();
    let mut sealed = app.runtime.segment_reference(&first).unwrap();
    sealed.cutoff = Some(ConversationCutoff {
        message_count: first.messages.len() as u64,
        prefix_digest: continuation::prefix_digest(&first.messages).unwrap(),
    });
    let tail = app.runtime.segment_reference(&last).unwrap();
    app.runtime.conversation_links.push(ConversationLink {
        id: public_id.clone(),
        segments: vec![sealed, tail],
    });
    let read = |app: &mut crate::Application| {
        let Response::ReadConversation(result) = app
            .execute_command(
                Command::ReadConversation {
                    runtime_id: "claude".into(),
                    conversation_id: public_id.clone(),
                },
                false,
                &ClientViewId("cold-history-fixture".into()),
            )
            .unwrap()
        else {
            panic!("conversation response")
        };
        let snapshot = result.snapshot.expect("public conversation snapshot");
        assert!(snapshot.conversation.id == public_id);
        serde_json::to_string(&snapshot).unwrap()
    };

    fs::write(path(ids[0]), original(ids[0], "changed native archive")).unwrap();
    let broken = read(&mut app);
    assert!(!broken.contains("changed native archive"));
    assert!(broken.contains("history_sealed_prefix_mismatch"));
    assert!(broken.contains("independent native tail"));

    fs::write(path(ids[0]), original(ids[0], "verified native archive")).unwrap();
    let restored = read(&mut app);
    assert!(restored.contains("verified native archive"));
    assert!(restored.contains("independent native tail"));
    assert!(!restored.contains("history_sealed_prefix_mismatch"));
}

#[test]
fn linked_segment_verification_checks_an_import_inside_its_sealed_range() {
    let mut fixture = LinkedHistoryFixture::new(0);
    fixture.link.segments[1]
        .cutoff
        .as_mut()
        .unwrap()
        .message_count = 1;
    fixture.link.segments[1]
        .cutoff
        .as_mut()
        .unwrap()
        .prefix_digest = continuation::prefix_digest(&fixture.snapshots[1].messages[..1]).unwrap();
    fixture.link.segments[1].imported = Some(crate::config::ConversationImport {
        prefix: ConversationCutoff {
            message_count: 2,
            prefix_digest: continuation::prefix_digest(&fixture.snapshots[1].messages).unwrap(),
        },
        summary_work_id: None,
    });

    let projected = fixture.projected(None);
    assert_linked_prompts(&projected, &["first prompt", "last prompt"]);
    assert_segment_gap(
        &projected,
        "middle",
        "history_import_prefix_mismatch",
        "first prompt",
        Some("last prompt"),
    );
}

#[test]
fn quoted_handoff_displays_only_the_request_and_rejects_a_changed_payload() {
    let fixture = LinkedHistoryFixture::new(0);
    let mut segment = fixture.link.segments.last().unwrap().clone();
    segment.imported = None;
    let id = &segment.native_conversation_id;
    let body = json!({"history":[{"text":"prior reply"}],"request":"next\nrequest"});
    let (handoff, payload) = continuation::quoted_handoff(id, &body.to_string());
    segment.handoff = Some(handoff);
    let messages = snapshot(&segment.runtime_instance_id, id, &payload).messages;
    let visible = continuation::verify_segment(&segment, &messages)
        .unwrap()
        .display(2);
    assert!(
        matches!(&visible[0].blocks[..], [velune_conversation::MessageBlock::Text { text }] if text == "next\nrequest")
    );
    let changed = snapshot(
        &segment.runtime_instance_id,
        id,
        &payload.replace("prior reply", "altered"),
    );
    assert!(continuation::verify_segment(&segment, &changed.messages).is_err());
}

#[test]
fn agent_switch_boundaries_follow_adjacent_visible_segments() {
    let boundaries = |fixture: &LinkedHistoryFixture| {
        fixture
            .projected(None)
            .messages
            .into_iter()
            .filter(|message| message.id.ends_with(":boundary"))
            .map(|message| message.id)
            .collect::<Vec<_>>()
    };
    let mut fixture = LinkedHistoryFixture::new(1);
    assert_eq!(
        boundaries(&fixture),
        ["segment-1:boundary", "segment-2:boundary"]
    );

    // The intermediate segment was fully replaced (its native records still exist).
    fixture.link.segments[1].excluded_message_ids = fixture.snapshots[1]
        .messages
        .iter()
        .map(|message| message.id.clone())
        .collect();
    assert_eq!(boundaries(&fixture), ["segment-2:boundary"]);

    // The two visible segments use the same agent, even though a different
    // agent's hidden segment lies between them.
    fixture.link.segments[2].runtime_instance_id =
        fixture.link.segments[0].runtime_instance_id.clone();
    assert!(boundaries(&fixture).is_empty());

    // The first segment is now also completely sealed away. There is no
    // preceding visible agent for a switch to the last segment.
    fixture.link.segments[2].runtime_instance_id = "last".into();
    fixture.link.segments[0].cutoff = Some(ConversationCutoff {
        message_count: 0,
        prefix_digest: continuation::prefix_digest(&[]).unwrap(),
    });
    assert!(boundaries(&fixture).is_empty());
}
