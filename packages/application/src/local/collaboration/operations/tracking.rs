use super::*;
use ledger::Observer;
use rmcp::model::{
    CreateTaskResult, DetailedTask, GetTaskResult, InputRequests, InputRequiredResult,
    InputResponses, Task, TaskPayload, TaskStatus,
};

#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) enum Tracking {
    Create(String),
    Form(String),
    Get {
        id: String,
        forms: bool,
    },
    Cancel(String),
    Answer {
        id: String,
        reference: Option<String>,
        responses: InputResponses,
    },
}

pub(in crate::local::collaboration) fn timestamp(ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(ms)
        .expect("host clock")
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

fn task(device: &str, item: &Observer) -> Task {
    Task::new(
        format!("{device}:{}", item.id),
        TaskStatus::Working,
        timestamp(item.created),
        timestamp(item.updated),
    )
    .with_ttl_ms(Observer::TTL_MS as u64)
}

impl CoreRuntime {
    pub(in crate::local::collaboration) fn mcp_tracking(
        &mut self,
        caller: &McpCaller,
        op: Tracking,
    ) -> Result {
        let device = self.mcp_device()?;
        let now = unix_ms_now();
        let principal = &caller.principal;
        let local_id = |id: String| {
            id.strip_prefix(&format!("{device}:"))
                .map(str::to_owned)
                .ok_or_else(missing)
        };
        let (mut item, forms) = match op {
            Tracking::Answer {
                id,
                reference,
                responses,
            } => {
                let mut item =
                    self.ledger()
                        .observer(principal, &local_id(id)?, reference.is_some(), now)?;
                if let Some(expected) = reference
                    && expected != turn_ref(&device, &item.conversation, &item.turn)
                {
                    return Err(invalid("跟踪引用与原请求不一致"));
                }
                let home = self.session.key;
                let result = self.answer_observer(caller, &device, &mut item, responses);
                self.focus_key(home);
                return result;
            }
            Tracking::Get { id, forms } => (
                self.ledger()
                    .observer(principal, &local_id(id)?, false, now)?,
                forms,
            ),
            Tracking::Cancel(id) => {
                let mut item = self
                    .ledger()
                    .observer(principal, &local_id(id)?, false, now)?;
                caller.authorize(&item.conversation, Action::Read)?;
                if item.terminal.is_none() && item.status != "cancelled" {
                    item.status = "cancelled".into();
                    item.updated = now;
                    item.question = None;
                    self.ledger().save_observer(&item)?;
                }
                return Ok(json!({}));
            }
            Tracking::Create(reference) => {
                let turn = self.tracked_turn(caller, &device, &reference)?;
                let item = self.ledger().observe(principal, &turn, false, now)?;
                return Ok(json!(CreateTaskResult::new(task(&device, &item))));
            }
            Tracking::Form(reference) => {
                let turn = self.tracked_turn(caller, &device, &reference)?;
                let snapshot =
                    self.mcp_track(caller, &TrackTarget::Turns(vec![reference.parse()?]))?;
                let Some((key, requests)) = Self::offer_form(&snapshot, None)? else {
                    return Ok(Value::Null);
                };
                let mut item = self.ledger().observe(principal, &turn, true, now)?;
                item.question = Some(key);
                item.status = "input_required".into();
                self.ledger().save_observer(&item)?;
                return Ok(json!(InputRequiredResult::new(
                    Some(requests),
                    Some(format!("{device}:{}", item.id))
                )));
            }
        };
        caller.authorize(&item.conversation, Action::Read)?;
        let previous = (item.status.clone(), item.question.clone());
        let mut message = None;
        let payload = if item.status == "cancelled" {
            TaskPayload::Cancelled
        } else if let Some(snapshot) = item.terminal.clone() {
            completed(snapshot)
        } else {
            let reference = turn_ref(&device, &item.conversation, &item.turn).parse()?;
            let mut snapshot = self.mcp_track(caller, &TrackTarget::Turns(vec![reference]))?;
            snapshot["timed_out"] = json!(false);
            let fact = &snapshot["turns"][0];
            if matches!(
                fact["state"].as_str(),
                Some("failed" | "completed" | "cancelled" | "outcome_unknown")
            ) {
                item.status = "completed".into();
                item.question = None;
                item.terminal = Some(snapshot.clone());
                completed(snapshot)
            } else if forms
                && let Some((key, requests)) = Self::offer_form(
                    &snapshot,
                    (item.status == "dismissed")
                        .then_some(item.question.as_deref())
                        .flatten(),
                )?
            {
                item.question = Some(key);
                item.status = "input_required".into();
                TaskPayload::InputRequired {
                    input_requests: requests,
                }
            } else {
                let waiting = fact["interactions"]
                    .as_array()
                    .is_some_and(|a| !a.is_empty());
                if !waiting || (forms && item.status != "dismissed") {
                    item.question = None;
                    item.status = "working".into();
                }
                if waiting {
                    message = Some(if item.status == "dismissed" {
                        "表单未提交，原问题仍可在 Velune 中处理"
                    } else {
                        "存在待处理交互，请在 Velune 中查看"
                    });
                } else if !fact["queue_paused"].is_null() {
                    message = Some("发送队列已暂停，请在 Velune 中处理");
                }
                TaskPayload::Working
            }
        };
        if previous != (item.status.clone(), item.question.clone()) {
            item.updated = now;
            self.ledger().save_observer(&item)?;
        }
        let mut info = task(&device, &item);
        if let Some(message) = message {
            info = info.with_status_message(message);
        }
        Ok(json!(GetTaskResult::new(DetailedTask::new(info, payload))))
    }

    fn tracked_turn(&self, caller: &McpCaller, device: &str, reference: &str) -> Result<String> {
        let Object::Turn { conversation, turn } = target_on(device, reference)? else {
            return Err(invalid("跟进需要 turn_ref"));
        };
        caller.authorize(&conversation, Action::Read)?;
        self.checked_turn(&conversation, &turn)?;
        Ok(turn)
    }

    fn offer_form(snapshot: &Value, skip: Option<&str>) -> Result<Option<(String, InputRequests)>> {
        for item in snapshot["turns"][0]["interactions"]
            .as_array()
            .into_iter()
            .flatten()
        {
            if item["recipient"] != "initiator" || item["questions"].is_null() {
                continue;
            }
            let Some(key) = item["ref"].as_str() else {
                continue;
            };
            if Some(key) == skip {
                continue;
            }
            let questions: Vec<InteractionQuestion> =
                serde_json::from_value(item["questions"].clone())
                    .map_err(|_| invalid("问题读取失败"))?;
            if let Some(form) = form(&questions) {
                return Ok(Some((key.into(), [(key.into(), form)].into())));
            }
        }
        Ok(None)
    }

    fn answer_observer(
        &mut self,
        caller: &McpCaller,
        device: &str,
        item: &mut Observer,
        responses: InputResponses,
    ) -> Result {
        if item.status != "input_required" || responses.len() != 1 {
            return Err(invalid("没有对应的待答表单"));
        }
        let (key, response) = responses.into_iter().next().expect("one input");
        if item.question.as_ref() != Some(&key) {
            return Err(invalid("答复与当前问题不匹配"));
        }
        match response["action"].as_str() {
            Some("accept") => {
                let content = response["content"]
                    .as_object()
                    .ok_or_else(|| invalid("缺少表单内容"))?;
                let mut answers = BTreeMap::new();
                for (name, value) in content {
                    let values = match value {
                        Value::String(s) => vec![s.clone()],
                        Value::Array(values) => values
                            .iter()
                            .map(|v| {
                                v.as_str()
                                    .map(str::to_owned)
                                    .ok_or_else(|| invalid("答案必须是文本"))
                            })
                            .collect::<Result<_>>()?,
                        _ => return Err(invalid("答案必须是文本或文本数组")),
                    };
                    answers.insert(name.clone(), values);
                }
                self.mcp_answer(
                    caller,
                    device,
                    api::Answer {
                        interaction_ref: key,
                        answers,
                        idempotency_key: None,
                    },
                )?;
                item.status = "working".into();
                item.question = None;
            }
            Some("cancel" | "decline") => item.status = "dismissed".into(),
            _ => return Err(invalid("未知表单操作")),
        }
        item.updated = unix_ms_now();
        self.ledger().save_observer(item)?;
        Ok(json!({}))
    }
}

fn completed(snapshot: Value) -> TaskPayload {
    // The Task tracks an observation. A failed agent turn is still a successful
    // read, with the failure and any resume plan in the normal tool envelope.
    let Value::Object(result) = json!(api::server::tool_result(Ok(snapshot))) else {
        unreachable!()
    };
    TaskPayload::Completed { result }
}

fn form(questions: &[InteractionQuestion]) -> Option<rmcp::model::InputRequest> {
    let mut properties = serde_json::Map::new();
    let mut required = vec![];
    for q in questions {
        let options: Vec<_> = q
            .options
            .iter()
            .map(|x| json!({"const":x.id,"title":x.label}))
            .collect();
        let mut schema = if q.multiple {
            if q.allow_other || options.is_empty() {
                return None;
            }
            json!({"type":"array","items":{"anyOf":options},"minItems":1})
        } else if !q.allow_other && !options.is_empty() {
            json!({"type":"string","oneOf":options})
        } else {
            json!({"type":"string"})
        };
        schema["title"] = json!(q.text);
        if q.allow_other && !q.options.is_empty() {
            schema["description"] = json!(
                q.options
                    .iter()
                    .map(|o| o.label.as_str())
                    .collect::<Vec<_>>()
                    .join(" / ")
            );
        }
        if properties.insert(q.id.clone(), schema).is_some() {
            return None;
        }
        required.push(&q.id);
    }
    serde_json::from_value(json!({"method":"elicitation/create","params":{
        "mode":"form","message":"请回答此轮次的业务问题",
        "requestedSchema":{"type":"object","properties":properties,"required":required}
    }}))
    .ok()
}
