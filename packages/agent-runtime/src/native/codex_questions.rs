use crate::conversation::{
    AsyncQuestionDelivery, InteractionKind, InteractionOption, InteractionQuestion,
    RuntimeInteraction,
};
use serde_json::Value;

pub(super) fn project(
    item: &Value,
    conversation_id: &str,
    turn: Option<&str>,
    sub_agent: bool,
) -> Option<RuntimeInteraction> {
    if item["type"] != "agentMessage" {
        return None;
    }
    let id = item["id"].as_str()?;
    let questions = item["questions"]
        .as_array()?
        .iter()
        .enumerate()
        .map(|(index, question)| {
            Some(InteractionQuestion {
                id: index.to_string(),
                text: question["title"].as_str()?.to_owned(),
                options: question["options"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|option| {
                        let label = option.as_str()?;
                        Some(InteractionOption {
                            id: label.into(),
                            label: label.into(),
                            approval_kind: None,
                        })
                    })
                    .collect(),
                secret: false,
                default_text: None,
                multiline: false,
                allow_other: true,
                multiple: false,
            })
        })
        .collect::<Option<Vec<_>>>()?;
    if questions.is_empty() || questions.iter().any(|q| q.text.trim().is_empty()) {
        return None;
    }
    Some(RuntimeInteraction {
        source: Some(crate::conversation::InteractionSource {
            conversation_id: conversation_id.to_owned(),
            turn_id: turn.map(str::to_owned),
            sub_agent,
            approval: None,
        }),
        tool_id: None,
        id: format!("codex-async:{id}"),
        kind: InteractionKind::AsyncUserInput {
            questions,
            delivery: crate::conversation::AsyncQuestionDelivery::ConversationInput,
        },
    })
}

fn input(item: &Value) -> Option<String> {
    let content = match item["type"].as_str()? {
        "userMessage" => item["content"].as_array()?,
        "steeringUserMessage"
            if item["status"] == "accepted" || item["steerAcknowledged"] == true =>
        {
            item["input"].as_array()?
        }
        _ => return None,
    };
    Some(
        content
            .iter()
            .filter(|part| part["type"] == "text")
            .filter_map(|part| part["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n"),
    )
}

const REPLY_OPEN: &str = "<send_user_message_question_reply>";
const REPLY_CLOSE: &str = "</send_user_message_question_reply>";
const QUESTION_ID: &str = "request_user_input_async";

/// One answer in the envelope Codex clients send for an asynchronous question.
#[derive(serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct Answer {
    question_item_id: String,
    question: String,
    answer: String,
}
impl Answer {
    /// Codex clients match an answer to its question by ID alone.
    fn names(&self, item: &str, question: &str) -> bool {
        let Ok(Value::Array(id)) = serde_json::from_str::<Value>(&self.question_item_id) else {
            return false;
        };
        id.len() == 3
            && id[0] == QUESTION_ID
            && id[1] == item
            && id[2].as_u64().map(|index| index.to_string()).as_deref() == Some(question)
    }
}

/// The message that answers `interaction_id` in the form every Codex client
/// recognizes. Each answer is (question ID, question text, answer text).
/// `None` when the interaction is not a Codex conversation question.
pub fn codex_question_reply(
    interaction_id: &str,
    answers: &[(&str, &str, String)],
) -> Option<String> {
    let item = interaction_id.strip_prefix("codex-async:")?;
    let answers = answers
        .iter()
        .map(|(id, question, answer)| {
            let index = id.parse::<u64>().ok()?;
            Some(Answer {
                question_item_id: serde_json::json!([QUESTION_ID, item, index]).to_string(),
                question: (*question).to_owned(),
                answer: answer.clone(),
            })
        })
        .collect::<Option<Vec<_>>>()?;
    let body = serde_json::to_string(&answers).ok()?;
    Some(format!("{REPLY_OPEN}\n{body}\n{REPLY_CLOSE}"))
}

/// Replaces an answer envelope with the questions and answers it carries.
/// Every client shows this text as is, so it carries no words of its own.
pub fn codex_question_reply_text(text: &str) -> Option<String> {
    let answers = structured_answers(text)?;
    let (before, rest) = text.split_once(REPLY_OPEN)?;
    let (_, after) = rest.rsplit_once(REPLY_CLOSE)?;
    let answers = answers
        .iter()
        .map(|answer| format!("{}\n→ {}", answer.question, answer.answer))
        .collect::<Vec<_>>()
        .join("\n\n");
    Some(format!("{before}{answers}{after}"))
}
fn structured_answers(text: &str) -> Option<Vec<Answer>> {
    let text = text.rsplit("\n## My request:\n").next()?.trim();
    let text = if text.starts_with("[from: ") {
        let (sender, body) = text.split_once('\n')?;
        if !sender.ends_with(']') {
            return None;
        }
        body.trim().to_owned()
    } else if text.starts_with("<codex_multi_user_message>")
        && text.ends_with("</codex_multi_user_message>")
    {
        let (_, body) = text.split_once("<body>")?;
        let (body, _) = body.split_once("</body>")?;
        body.replace("&lt;", "<")
            .replace("&gt;", ">")
            .replace("&quot;", "\"")
            .replace("&apos;", "'")
            .replace("&amp;", "&")
    } else {
        text.to_owned()
    };
    let raw = text
        .trim()
        .strip_prefix(REPLY_OPEN)?
        .strip_suffix(REPLY_CLOSE)?
        .trim();
    let value: Value = serde_json::from_str(raw).ok()?;
    let answers = if value.is_array() {
        serde_json::from_value(value).ok()?
    } else {
        vec![serde_json::from_value(value).ok()?]
    };
    (!answers.is_empty()).then_some(answers)
}
fn conversation_questions(
    interaction: &mut RuntimeInteraction,
) -> Option<(&str, &mut Vec<InteractionQuestion>)> {
    let item = interaction.id.strip_prefix("codex-async:")?;
    match &mut interaction.kind {
        InteractionKind::AsyncUserInput {
            questions,
            delivery: AsyncQuestionDelivery::ConversationInput,
        } => Some((item, questions)),
        _ => None,
    }
}

/// Removes the questions that `item` answers.
pub(super) fn resolve_item(pending: &mut Vec<RuntimeInteraction>, item: &Value) -> bool {
    let Some(answers) = input(item).and_then(|text| structured_answers(&text)) else {
        return false;
    };
    let mut changed = false;
    pending.retain_mut(|interaction| {
        let Some((item, questions)) = conversation_questions(interaction) else {
            return true;
        };
        let before = questions.len();
        questions.retain(|question| {
            !answers
                .iter()
                .any(|answer| answer.names(item, &question.id))
        });
        changed |= questions.len() != before;
        !questions.is_empty()
    });
    changed
}

/// Codex clients offer only the latest turn's questions, so a new turn retires
/// every question asked before it, answered or not.
pub(super) fn retire_before(pending: &mut Vec<RuntimeInteraction>, turn: &str) -> bool {
    retire(pending, |asked| asked != Some(turn))
}

/// A turn that did not complete no longer offers its questions.
pub(super) fn retire_turn(pending: &mut Vec<RuntimeInteraction>, turn: &str) -> bool {
    retire(pending, |asked| asked == Some(turn))
}

fn retire(pending: &mut Vec<RuntimeInteraction>, retired: impl Fn(Option<&str>) -> bool) -> bool {
    let before = pending.len();
    pending.retain_mut(|interaction| {
        conversation_questions(interaction).is_none()
            || !retired(
                interaction
                    .source
                    .as_ref()
                    .and_then(|source| source.turn_id.as_deref()),
            )
    });
    pending.len() != before
}

/// Whether a turn in this native state still offers its questions.
pub(super) fn offers_questions(turn: &Value) -> bool {
    matches!(turn["status"].as_str(), Some("inProgress" | "completed"))
}

/// The open questions of a history whose newest turn is `latest`.
pub(super) fn pending(
    items: &[Value],
    latest: Option<&Value>,
    conversation_id: &str,
    sub_agent: bool,
) -> Vec<RuntimeInteraction> {
    let mut pending = Vec::new();
    let Some(turn) = latest
        .filter(|turn| offers_questions(turn))
        .and_then(|turn| turn["id"].as_str())
    else {
        return pending;
    };
    for entry in items {
        if entry["turnId"].as_str() != Some(turn) {
            continue;
        }
        let item = &entry["item"];
        pending.extend(project(item, conversation_id, Some(turn), sub_agent));
        resolve_item(&mut pending, item);
    }
    pending
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    fn project(item: &Value) -> Option<RuntimeInteraction> {
        super::project(item, "codex:thread", Some("turn"), false)
    }
    fn pending(items: &[Value]) -> Vec<RuntimeInteraction> {
        let latest = json!({"id":"turn","status":"completed"});
        super::pending(items, Some(&latest), "codex:thread", false)
    }

    #[test]
    fn questions_survive_as_nonblocking_interactions_without_rpc_ids() {
        let item = json!({"type":"agentMessage","id":"ask","delivery":"async","text":"question", "questions":[{"title":"Choose","options":["A","B"]},{"title":"Details","options":null}]});
        let interaction = project(&item).unwrap();
        assert_eq!(interaction.id, "codex-async:ask");
        assert!(!interaction.blocks_turn());
        let InteractionKind::AsyncUserInput { questions, .. } = interaction.kind else {
            panic!()
        };
        assert_eq!(questions.len(), 2);
        assert_eq!(questions[0].options[1].label, "B");
        assert!(questions[1].options.is_empty());
        assert!(
            project(&json!({"type":"agentMessage","id":"text","text":"ordinary reply"})).is_none()
        );
    }
    fn ask(id: &str, titles: &[&str]) -> Value {
        json!({"type":"agentMessage","id":id,"text":"synthetic question","delivery":"async",
            "questions": titles.iter().map(|title| json!({"title":title})).collect::<Vec<_>>()})
    }
    fn user(text: &str) -> Value {
        json!({"type":"userMessage","id":"answer","content":[{"type":"text","text":text}]})
    }
    fn reply(id: &str, index: usize, title: &str) -> Value {
        json!({"questionItemId":json!(["request_user_input_async",id,index]).to_string(),"question":title,"answer":"synthetic choice"})
    }
    fn envelope(answers: Value) -> String {
        format!(
            "<send_user_message_question_reply>\n{answers}\n</send_user_message_question_reply>"
        )
    }
    fn history(items: Vec<Value>) -> Vec<Value> {
        items
            .into_iter()
            .map(|item| json!({"turnId":"turn","item":item}))
            .collect()
    }
    #[test]
    fn native_typed_answers_remove_only_exact_questions_in_history_and_live() {
        let first = ask("ask", &["First?", "第二题？"]);
        let unrelated = ask("other", &["First?"]);
        let text = envelope(json!([reply("ask", 1, "第二题？")]));
        let mut active = vec![project(&first).unwrap(), project(&unrelated).unwrap()];
        assert!(resolve_item(&mut active, &user(&text)));
        let InteractionKind::AsyncUserInput { questions, .. } = &active[0].kind else {
            panic!()
        };
        assert_eq!(questions.len(), 1);
        assert_eq!(questions[0].id, "0");
        assert_eq!(active[1].id, "codex-async:other");
        let rest = user(&envelope(reply("ask", 0, "First?")));
        assert!(resolve_item(&mut active, &rest));
        assert_eq!(active.len(), 1);
        assert_eq!(active[0].id, "codex-async:other");
        let cold = pending(&history(vec![first, unrelated, user(&text), rest]));
        assert_eq!(cold, active);
    }
    #[test]
    fn formatter_single_array_context_and_multi_user_envelopes_are_language_independent() {
        let question = ask("ask", &["任意语言 / café?", "Another?"]);
        let answers = json!([
            reply("ask", 0, "任意语言 / café?"),
            reply("ask", 1, "Another?")
        ]);
        let raw = envelope(answers);
        let xml = raw
            .replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;");
        for text in [
            raw.clone(),
            format!("context\n## My request:\n{raw}"),
            format!("[from: synthetic-user]\n{raw}"),
            format!(
                "<codex_multi_user_message>\n<account_user_id>synthetic</account_user_id>\n<name>User</name>\n<email>local</email>\n<profile_picture_url></profile_picture_url>\n<body>{xml}</body>\n</codex_multi_user_message>"
            ),
        ] {
            assert!(pending(&history(vec![question.clone(), user(&text)])).is_empty());
        }
    }
    #[test]
    fn unrelated_stale_malformed_and_unaccepted_replies_do_not_dismiss() {
        let question = ask("ask", &["Choose?"]);
        let valid = envelope(reply("ask", 0, "Choose?"));
        for text in [
            "A later message".into(),
            "→ yes".into(),
            "intro\nChoose?\n→ yes".into(),
            envelope(reply("other", 0, "Choose?")),
            envelope(reply("ask", 1, "Choose?")),
            format!("quoted {valid}"),
            envelope(json!([reply("ask",0,"Choose?"),{"questionItemId":"broken"}])),
        ] {
            assert_eq!(
                pending(&history(vec![question.clone(), user(&text)])).len(),
                1,
                "{text}"
            );
        }
        assert_eq!(
            pending(&history(vec![user(&valid), question.clone()])).len(),
            1
        );
        for status in ["pending", "rejected"] {
            let steering = json!({"type":"steeringUserMessage","id":"s","status":status,"input":[{"type":"text","text":valid}]});
            assert_eq!(pending(&history(vec![question.clone(), steering])).len(), 1);
        }
        let steering = json!({"type":"steeringUserMessage","id":"s","status":"accepted","input":[{"type":"text","text":valid}]});
        assert!(pending(&history(vec![question.clone(), steering])).is_empty());
        let mut native = project(&question).unwrap();
        let InteractionKind::AsyncUserInput { delivery, .. } = &mut native.kind else {
            panic!()
        };
        *delivery = AsyncQuestionDelivery::NativeReply;
        let mut native = vec![native];
        assert!(!resolve_item(&mut native, &user(&valid)));
        assert_eq!(native.len(), 1);
    }
    #[test]
    fn only_the_latest_turn_offers_questions() {
        let entry = |turn: &str, item: Value| json!({"turnId":turn,"item":item});
        let asked = vec![entry("old", ask("ask", &["Choose?"]))];
        let open = |items: &[Value], id: &str, status: &str| {
            super::pending(
                items,
                Some(&json!({"id":id,"status":status})),
                "codex:thread",
                false,
            )
            .len()
        };
        assert_eq!(open(&asked, "old", "completed"), 1);
        assert_eq!(open(&asked, "old", "inProgress"), 1);
        assert_eq!(open(&asked, "old", "interrupted"), 0);
        assert_eq!(open(&asked, "old", "failed"), 0);
        // The user skipped the question natively and simply went on.
        let mut later = asked;
        later.push(entry("new", user("Never mind, do this instead")));
        assert_eq!(open(&later, "new", "inProgress"), 0);
    }
    #[test]
    fn an_answer_needs_only_the_question_id() {
        let question = ask("ask", &["Choose?"]);
        for answer in [
            json!({"questionItemId":reply("ask", 0, "")["questionItemId"],"question":"Reworded?","answer":"A"}),
            json!({"questionItemId":reply("ask", 0, "")["questionItemId"],"question":"Choose?","answer":""}),
        ] {
            assert!(pending(&history(vec![question.clone(), user(&envelope(answer))])).is_empty());
        }
    }
    #[test]
    fn a_velune_answer_closes_the_question_and_stays_readable() {
        let text = codex_question_reply(
            "codex-async:ask",
            &[
                ("0", "First?", "A".into()),
                ("1", "第二题？", "B\nC".into()),
            ],
        )
        .unwrap();
        let answered = history(vec![ask("ask", &["First?", "第二题？"]), user(&text)]);
        assert!(pending(&answered).is_empty());
        let readable = "First?\n→ A\n\n第二题？\n→ B\nC";
        let shown = super::super::codex::project_item(&user(&text), "synthetic").unwrap();
        assert_eq!(
            serde_json::to_value(&shown.blocks[0]).unwrap()["text"],
            readable
        );
        let context = format!("# Context\n## My request:\n{text}");
        assert_eq!(
            codex_question_reply_text(&context).unwrap(),
            format!("# Context\n## My request:\n{readable}")
        );
        assert!(codex_question_reply_text("quoted <send_user_message_question_reply>").is_none());
        assert!(codex_question_reply("native-request", &[]).is_none());
    }
}
