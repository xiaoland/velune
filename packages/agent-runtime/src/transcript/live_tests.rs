use super::*;
use serde_json::{Value, json};

fn turn(input: Value, running: bool) -> Value {
    let messages: Vec<Message> = serde_json::from_value(input).unwrap();
    let mut projection = TranscriptProjection::default();
    projection.apply(TranscriptEvent::Replace {
        messages: &messages,
        executions: &Executions::default(),
    });
    projection.apply(TranscriptEvent::ExecutionState(if running {
        RunState::Running
    } else {
        RunState::Idle
    }));
    serde_json::to_value(&projection.turns()[0]).unwrap()
}

fn user() -> Value {
    json!({"id":"u","role":"user","completed":true,"blocks":[{"kind":"text","text":"Go"}]})
}

fn assistant(id: &str, blocks: Value, completed: bool) -> Value {
    json!({"id":id,"role":"assistant","completed":completed,"blocks":blocks})
}

fn call(id: &str, state: &str) -> Value {
    json!({"kind":"tool","toolID":id,"title":id,"state":state,"activity":{"action":"command","paths":[]}})
}

fn reasoning() -> Value {
    json!({"kind":"reasoning","text":"**Reading the fixture**\n\nLooking."})
}

#[test]
fn the_turn_reports_its_observed_work_phase() {
    // Just sent: nothing to show yet, so the placeholder is live.
    let sent = turn(json!([user()]), true);
    assert_eq!(sent["segments"][0]["live"], json!({"kind":"awaiting"}));

    // Thinking: the reasoning entry, not a separate row.
    let thinking = turn(
        json!([user(), assistant("a", json!([reasoning()]), false)]),
        true,
    );
    let id = thinking["segments"][0]["workSteps"][0]["range"]["id"].clone();
    assert_eq!(
        thinking["segments"][0]["live"],
        json!({"kind":"step","id":id})
    );

    // A running tool batch: the batch carries it, with its running title.
    let running = turn(
        json!([
            user(),
            assistant(
                "a",
                json!([
                    reasoning(),
                    call("one", "completed"),
                    call("two", "running")
                ]),
                false
            )
        ]),
        true,
    );
    let batch = &running["segments"][0]["workSteps"][1]["group"];
    assert_eq!(batch["calls"].as_array().unwrap().len(), 2);
    assert_eq!(running["segments"][0]["live"], json!({"kind":"toolCalls"}));
    assert_eq!(batch["activeCallIds"], json!([batch["calls"][1]["id"]]));

    // Tools finished, next thought not here yet: the placeholder, so the row does not vanish.
    let between = turn(
        json!([
            user(),
            assistant("a", json!([call("one", "completed")]), false)
        ]),
        true,
    );
    assert_eq!(between["segments"][0]["live"], json!({"kind":"awaiting"}));

    // Streaming reply text carries its own motion.
    let replying = turn(
        json!([
            user(),
            assistant(
                "a",
                json!([reasoning(), {"kind":"text","text":"Done so far"}]),
                false
            )
        ]),
        true,
    );
    assert_eq!(replying["segments"][0]["live"], Value::Null);

    // Counter-example: a finished turn has nothing in progress.
    let done = turn(
        json!([
            user(),
            assistant(
                "a",
                json!([reasoning(), call("one", "completed"), {"kind":"text","text":"Done"}]),
                true
            )
        ]),
        false,
    );
    assert_eq!(done["segments"][0]["live"], Value::Null);

    // Counter-example: waiting on the user's approval is not "in progress".
    let approval = turn(
        json!([
            user(),
            assistant("a", json!([call("one", "pending")]), false)
        ]),
        false,
    );
    assert_eq!(approval["segments"][0]["live"], Value::Null);
}

#[test]
fn tool_calls_across_batches_take_precedence_over_later_reasoning_and_completed_calls() {
    let input = json!([
        user(),
        assistant("first", json!([call("foreground", "running")]), true),
        assistant("thought", json!([reasoning()]), true),
        assistant(
            "second",
            json!([
                call("child-agent", "running"),
                call("completed", "completed")
            ]),
            true
        ),
        assistant("later", json!([reasoning()]), false)
    ]);
    let live = turn(input.clone(), true);
    assert_eq!(live["segments"][0]["live"], json!({"kind":"toolCalls"}));
    let groups = live["segments"][0]["workSteps"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|step| step.get("group"))
        .collect::<Vec<_>>();
    assert_eq!(groups.len(), 2);
    for group in groups {
        assert_eq!(group["activeCallIds"], json!([group["calls"][0]["id"]]));
    }
    let settled = turn(input, false);
    assert_eq!(
        settled["segments"][0]["live"],
        Value::Null,
        "historical unresolved records do not resurrect a settled turn"
    );
}

#[test]
fn a_queued_tool_is_waiting_for_execution_without_an_active_call() {
    let queued = turn(
        json!([
            user(),
            assistant("a", json!([call("queued", "pending")]), false)
        ]),
        true,
    );
    assert_eq!(queued["segments"][0]["live"], json!({"kind":"toolCalls"}));
    assert_eq!(
        queued["segments"][0]["workSteps"][0]["group"]["activeCallIds"],
        json!([])
    );
}
