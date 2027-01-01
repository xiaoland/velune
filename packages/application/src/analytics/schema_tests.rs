use super::reads::database_error;
use super::schema::{REQUEST_V1_COLUMNS, REQUEST_V1_DEFINITION, validate_schema};
use super::*;
use rusqlite::{OpenFlags, params};
use std::fs;
use velune_gateway::{AnalyticsOutcome, Protocol};

mod migration;

struct Home(PathBuf);
impl Home {
    fn new() -> Self {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let nonce = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "velune-analytics-schema-{}-{nonce}",
            std::process::id()
        ));
        std::fs::create_dir(&path).unwrap();
        Self(path)
    }
}
impl Drop for Home {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn assert_rejected_unchanged(home: &Home, version: u32) {
    let path = home.0.join("analytics.sqlite");
    let bytes = fs::read(&path).unwrap();
    let wal = home.0.join("analytics.sqlite-wal");
    let wal_bytes = fs::read(&wal).ok();
    assert!(matches!(
        AnalyticsStore::open(&home.0),
        Err(AnalyticsOpenError::UnsupportedSchema {
            path: error_path,
            version: error_version,
        }) if error_path == path && error_version == version
    ));
    assert_eq!(fs::read(path).unwrap(), bytes);
    assert_eq!(fs::read(wal).ok(), wal_bytes);
    assert!(backups(home).is_empty());
}

fn backups(home: &Home) -> Vec<PathBuf> {
    fs::read_dir(&home.0)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            path.file_name()
                .unwrap()
                .to_string_lossy()
                .contains("before-analytics-v4-from-")
        })
        .collect()
}

#[test]
fn unknown_or_unversioned_populated_database_is_rejected_unchanged() {
    for version in [0, 2, 3, 4, 99, 1] {
        let home = Home::new();
        let db = Connection::open(home.0.join("analytics.sqlite")).unwrap();
        db.execute_batch(
            "PRAGMA journal_mode=WAL;
             CREATE TABLE preserved(value TEXT);
             INSERT INTO preserved VALUES ('synthetic');",
        )
        .unwrap();
        db.pragma_update(None, "user_version", version).unwrap();
        assert_rejected_unchanged(&home, version);
    }

    let home = Home::new();
    fs::write(home.0.join("analytics.sqlite"), b"corrupt SQLite file").unwrap();
    assert_rejected_unchanged(&home, 0);
}

#[test]
fn all_three_v4_tables_require_exact_columns() {
    for change in [
        "ALTER TABLE request_usage ADD COLUMN unknown TEXT",
        "ALTER TABLE turn_execution ADD COLUMN unknown TEXT GENERATED ALWAYS AS (turn_id)",
        "ALTER TABLE turn_activity RENAME COLUMN label TO description",
    ] {
        let home = Home::new();
        drop(AnalyticsStore::open(&home.0).unwrap());
        let db = Connection::open(home.0.join("analytics.sqlite")).unwrap();
        db.execute_batch(change).unwrap();
        assert_rejected_unchanged(&home, 4);
    }
}

#[test]
fn fresh_database_creates_v4_without_backup() {
    for empty_file in [false, true] {
        let home = Home::new();
        let path = home.0.join("analytics.sqlite");
        if empty_file {
            fs::File::create(&path).unwrap();
        }
        drop(AnalyticsStore::open(&home.0).unwrap());
        assert_eq!(validate_schema(&path).unwrap(), 4);
        let db = Connection::open(&path).unwrap();
        for (table, count) in [
            ("request_usage", 41),
            ("turn_execution", 39),
            ("turn_activity", 10),
        ] {
            assert_eq!(
                db.query_row(
                    "SELECT count(*) FROM pragma_table_info(?1)",
                    [table],
                    |row| { row.get::<_, u32>(0) }
                )
                .unwrap(),
                count
            );
        }
        let journal: String = db
            .pragma_query_value(None, "journal_mode", |r| r.get(0))
            .unwrap();
        assert_eq!(journal, "wal");
        drop(db);
        drop(AnalyticsStore::open(&home.0).unwrap());
        assert!(backups(&home).is_empty());
    }
}

#[test]
fn v4_schema_rejects_extra_table_or_incorrect_primary_key_unchanged() {
    for schema_change in [
        "CREATE TABLE unknown(data TEXT);",
        "CREATE TEMP TABLE original_activity AS SELECT * FROM turn_activity;
         DROP TABLE turn_activity;
         CREATE TABLE turn_activity AS SELECT * FROM original_activity;",
    ] {
        let home = Home::new();
        drop(AnalyticsStore::open(&home.0).unwrap());
        let db = Connection::open(home.0.join("analytics.sqlite")).unwrap();
        db.execute_batch("DROP INDEX turn_conversation_started;")
            .unwrap();
        db.execute_batch(schema_change).unwrap();
        assert_rejected_unchanged(&home, 4);
        drop(db);
        assert_rejected_unchanged(&home, 4);
    }
}

#[test]
fn session_index_is_installed_on_fresh_and_existing_v4() {
    let home = Home::new();
    let path = home.0.join("analytics.sqlite");
    fn index_columns(db: &Connection) -> Vec<String> {
        db.prepare("SELECT name FROM pragma_index_info('turn_conversation_started') ORDER BY seqno")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap()
    }
    drop(AnalyticsStore::open(&home.0).unwrap());
    let db = Connection::open(&path).unwrap();
    assert_eq!(
        index_columns(&db),
        ["conversation_id", "started_at_ms", "turn_id"]
    );
    db.execute_batch("DROP INDEX turn_conversation_started")
        .unwrap();
    drop(db);
    assert_eq!(validate_schema(&path).unwrap(), 4);

    drop(AnalyticsStore::open(&home.0).unwrap());
    drop(AnalyticsStore::open(&home.0).unwrap());
    let db = Connection::open(&path).unwrap();
    assert_eq!(
        index_columns(&db),
        ["conversation_id", "started_at_ms", "turn_id"]
    );
    assert_eq!(validate_schema(&path).unwrap(), 4);
    assert!(backups(&home).is_empty());
}

#[test]
fn request_reader_defaults_nullable_attempt_metadata() {
    let home = Home::new();
    let store = AnalyticsStore::open(&home.0).unwrap();
    let db = Connection::open(home.0.join("analytics.sqlite")).unwrap();
    db.execute_batch(
        "INSERT INTO request_usage (
            request_id, provider_id, provider_name, model_record_key, provider_model_id,
            protocol, started_at_ms, terminal_at_ms, elapsed_ms, outcome, usage_reported,
            usage_complete
         ) VALUES ('nullable/2','p','Provider','m','Model','responses',10,20,10,'completed',0,0)",
    )
    .unwrap();
    let mut seen = 0;
    store
        .visit(0, 100, None, None, |row| {
            seen += 1;
            assert_eq!(row.root_request_id, "nullable/2");
            assert_eq!(row.attempt_index, 1);
            Ok(())
        })
        .unwrap();
    assert_eq!(seen, 1);
}

fn turn() -> TurnRow {
    TurnRow {
        turn_id: "turn-1".into(),
        activity_id: "activity".into(),
        execution_id: "execution".into(),
        conversation_id: "conversation".into(),
        runtime_id: "runtime".into(),
        runtime_name: "Runtime".into(),
        runtime_kind: "claude_code".into(),
        execution_location: "ssh".into(),
        execution_kind: "chat".into(),
        model_source: "gateway".into(),
        model_record_key: Some("model".into()),
        model_label: Some("Model".into()),
        effort: Some("high".into()),
        permission_mode: None,
        started_at_ms: 10,
        ended_at_ms: 50,
        wall_duration_ms: 40,
        human_wait_ms: 10,
        observed_tool_active_ms: Some(8),
        human_wait_intervals_json: "[[20,30]]".into(),
        tool_intervals_json: "[[32,40]]".into(),
        outcome: "completed".into(),
        tool_call_count: 3,
        tool_failed_count: 1,
        compaction_count: 2,
        runtime_failure_count: 4,
        runtime_retry_count: 5,
        sub_agent_count: 6,
        background_task_count: 7,
        harness_input_tokens: Some(100),
        harness_output_tokens: Some(200),
        harness_cache_read_tokens: Some(20),
        harness_cache_write_tokens: Some(30),
        harness_reasoning_tokens: Some(40),
        harness_context_tokens: Some(50),
        harness_context_window: Some(60),
        harness_session_cost_micro_usd: Some(70),
        gateway_correlation_gap: Some("shared_runner_background_work".into()),
        project_id: None,
    }
}

#[test]
fn session_usage_counts_only_observed_turns_before_the_transcript() {
    let home = Home::new();
    let store = AnalyticsStore::open(&home.0).unwrap();
    for row in [
        TurnRow {
            runtime_kind: velune_conversation::RuntimeKind::Cohub.id().into(),
            ..turn()
        },
        TurnRow {
            turn_id: "next".into(),
            ended_at_ms: 60,
            harness_input_tokens: None,
            harness_cache_read_tokens: None,
            harness_session_cost_micro_usd: Some(55),
            ..turn()
        },
        TurnRow {
            turn_id: "visible".into(),
            ended_at_ms: 70,
            ..turn()
        },
        TurnRow {
            turn_id: "other-harness".into(),
            runtime_id: "unrelated".into(),
            ..turn()
        },
    ] {
        store.record_turn(TurnAnalyticsRecord {
            turn: row,
            activities: Vec::new(),
        });
    }
    let prefix = store
        .session_usage_before("conversation", "runtime", 70)
        .unwrap();
    assert_eq!(prefix.input_tokens, Some(150));
    assert_eq!(prefix.cache_read_tokens, None);
    assert_eq!(prefix.output_tokens, Some(400));
    assert_eq!(prefix.session_cost_micro_usd, Some(55));
}

fn request(r: &TurnRow) -> AnalyticsRecord {
    AnalyticsRecord {
        request_id: "request/2".into(),
        root_request_id: "request".into(),
        attempt_index: 2,
        runtime_id: Some(r.runtime_id.clone()),
        runtime_name: Some(r.runtime_name.clone()),
        runtime_kind: Some(r.runtime_kind.clone()),
        conversation_id: Some(r.conversation_id.clone()),
        turn_id: Some(r.turn_id.clone()),
        execution_location: Some(r.execution_location.clone()),
        correlation_gap: r.gateway_correlation_gap.clone(),
        project_id: None,
        provider_id: "provider".into(),
        provider_name: "Provider".into(),
        model_record_key: r.model_record_key.clone().unwrap(),
        provider_model_id: "upstream".into(),
        protocol: Protocol::Responses,
        started_at_ms: 35,
        terminal_at_ms: 40,
        elapsed_ms: 5,
        first_output_ms: Some(2),
        terminal_elapsed_ms: Some(5),
        status: Some(200),
        outcome: AnalyticsOutcome::Completed,
        usage: Default::default(),
        usage_reported: false,
        usage_complete: false,
        prompt: None,
        payload_bytes: None,
        timed_out: None,
    }
}

#[test]
fn read_transaction_pins_turn_and_request_snapshot_across_writes() {
    let home = Home::new();
    let store = AnalyticsStore::open(&home.0).unwrap();
    let left = turn();
    let right = TurnRow {
        turn_id: "right".into(),
        conversation_id: "right-session".into(),
        ..left.clone()
    };
    store.record_turn(TurnAnalyticsRecord {
        turn: left.clone(),
        activities: vec![],
    });
    store
        .read_transaction(|tx| {
            assert_eq!(
                session_turns_in_tx(tx, &left.conversation_id, 0, 100, None)?,
                std::slice::from_ref(&left)
            );
            store.record_turn(TurnAnalyticsRecord {
                turn: right.clone(),
                activities: vec![],
            });
            store.record(request(&left));
            store.barrier()?;
            assert!(session_turns_in_tx(tx, &right.conversation_id, 0, 100, None)?.is_empty());
            assert!(
                read_requests_for_turns_in_tx(tx, [left.turn_id.as_str()].into_iter())?.is_empty()
            );
            Ok(())
        })
        .unwrap();
    store
        .read_transaction(|tx| {
            assert_eq!(
                session_turns_in_tx(tx, &right.conversation_id, 0, 100, None)?,
                std::slice::from_ref(&right)
            );
            assert_eq!(
                read_requests_for_turns_in_tx(tx, [left.turn_id.as_str()].into_iter())?.len(),
                1
            );
            Ok(())
        })
        .unwrap();
}

#[test]
fn turn_storage_round_trips_through_all_readers() {
    let home = Home::new();
    let store = AnalyticsStore::open(&home.0).unwrap();
    let turn = turn();
    let tool = TurnActivityRecord {
        seq: 2,
        kind: "tool".into(),
        label: "工具".repeat(65),
        status: "completed".into(),
        started_at_ms: 32,
        ended_at_ms: Some(40),
        duration_ms: Some(8),
        reference_id: Some("tool-2".into()),
        output_bytes: None,
    };
    let wait = TurnActivityRecord {
        seq: 1,
        kind: "human_wait".into(),
        label: "等待确认".into(),
        status: "completed".into(),
        started_at_ms: 20,
        ended_at_ms: Some(30),
        duration_ms: Some(10),
        reference_id: None,
        output_bytes: None,
    };
    store.record_turn(TurnAnalyticsRecord {
        turn: turn.clone(),
        activities: vec![tool.clone(), wait.clone()],
    });
    let other = TurnRow {
        turn_id: "turn-2".into(),
        conversation_id: "other".into(),
        runtime_id: "other-runtime".into(),
        ended_at_ms: 60,
        ..turn.clone()
    };
    store.record_turn(TurnAnalyticsRecord {
        turn: other.clone(),
        activities: vec![],
    });
    let retry = request(&turn);
    store.record(AnalyticsRecord {
        request_id: retry.root_request_id.clone(),
        attempt_index: 1,
        started_at_ms: 30,
        ..retry.clone()
    });
    store.record(retry.clone());
    store.record(AnalyticsRecord {
        request_id: "other-request".into(),
        root_request_id: "other-request".into(),
        attempt_index: 1,
        ..request(&other)
    });

    let mut rows = Vec::new();
    store
        .read_transaction(|tx| {
            visit_turns_in_tx(tx, 50, 61, &TurnFilter::default(), |row| {
                rows.push(row);
                Ok(())
            })
        })
        .unwrap();
    assert_eq!(rows, [other.clone(), turn.clone()]);
    let filter = TurnFilter {
        conversation_id: Some(turn.conversation_id.clone()),
        runtime_id: Some(turn.runtime_id.clone()),
    };
    let mut rows = Vec::new();
    store
        .read_transaction(|tx| {
            visit_turns_in_tx(tx, 50, 60, &filter, |row| {
                rows.push(row);
                Ok(())
            })
        })
        .unwrap();
    assert_eq!(rows, std::slice::from_ref(&turn));
    for (to_ms, filter) in [
        (50, filter),
        (
            61,
            TurnFilter {
                conversation_id: Some("other".into()),
                runtime_id: Some(turn.runtime_id.clone()),
            },
        ),
    ] {
        store
            .read_transaction(|tx| {
                visit_turns_in_tx(tx, 0, to_ms, &filter, |_| panic!("unexpected turn"))
            })
            .unwrap();
    }

    let turn_ids = [
        turn.turn_id.clone(),
        other.turn_id.clone(),
        turn.turn_id.clone(),
    ]
    .into_iter()
    .chain((0..201).map(|i| format!("turn-1-absent-{i}")))
    .collect::<Vec<_>>();
    let requests = store
        .read_transaction(|tx| {
            read_requests_for_turns_in_tx(tx, turn_ids.iter().map(String::as_str))
        })
        .unwrap();
    assert_eq!(
        requests
            .iter()
            .map(|r| r.request_id.as_str())
            .collect::<Vec<_>>(),
        ["request", "request/2", "other-request"]
    );
    assert!(
        store
            .read_transaction(|tx| read_requests_for_turns_in_tx(tx, std::iter::empty()))
            .unwrap()
            .is_empty()
    );

    let (detail, activities, requests) = store.read_turn_detail(&turn.turn_id).unwrap().unwrap();
    assert_eq!(detail, turn);
    assert_eq!(
        activities,
        [
            TurnActivityRow {
                turn_id: detail.turn_id.clone(),
                seq: wait.seq,
                kind: wait.kind,
                label: wait.label,
                status: wait.status,
                started_at_ms: wait.started_at_ms,
                ended_at_ms: wait.ended_at_ms,
                duration_ms: wait.duration_ms,
                reference_id: wait.reference_id,
                output_bytes: None,
            },
            TurnActivityRow {
                turn_id: detail.turn_id.clone(),
                seq: tool.seq,
                kind: tool.kind,
                label: "工具".repeat(60),
                status: tool.status,
                started_at_ms: tool.started_at_ms,
                ended_at_ms: tool.ended_at_ms,
                duration_ms: tool.duration_ms,
                reference_id: tool.reference_id,
                output_bytes: None,
            },
        ]
    );
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].attempt_index, 1);
    let row = &requests[1];
    assert_eq!(row.request_id, retry.request_id);
    assert_eq!(row.root_request_id, retry.root_request_id);
    assert_eq!(row.attempt_index, retry.attempt_index);
    assert_eq!(row.runtime_id, retry.runtime_id);
    assert_eq!(row.runtime_name, retry.runtime_name);
    assert_eq!(row.runtime_kind, retry.runtime_kind);
    assert_eq!(row.conversation_id, retry.conversation_id);
    assert_eq!(row.turn_id, retry.turn_id);
    assert_eq!(row.execution_location, retry.execution_location);
    assert_eq!(row.correlation_gap, retry.correlation_gap);
    assert!(store.read_turn_detail("unknown").unwrap().is_none());
}

#[test]
fn turn_and_activities_commit_together() {
    let home = Home::new();
    let store = AnalyticsStore::open(&home.0).unwrap();
    let turn = turn();
    let activity = TurnActivityRecord {
        seq: 1,
        kind: "tool".into(),
        label: "tool".into(),
        status: "running".into(),
        started_at_ms: 30,
        ended_at_ms: None,
        duration_ms: None,
        reference_id: None,
        output_bytes: None,
    };
    store.record_turn(TurnAnalyticsRecord {
        turn: turn.clone(),
        activities: vec![activity.clone(), activity],
    });
    assert!(store.read_turn_detail(&turn.turn_id).unwrap().is_none());
    assert_eq!(store.dropped(), 1);
    assert_eq!(
        store
            .read_transaction(|tx| tx
                .query_row("SELECT count(*) FROM turn_activity", [], |row| row
                    .get::<_, u32>(0))
                .map_err(database_error))
            .unwrap(),
        0
    );
}

fn custom_restore(home: &Home, backup: &Path) -> PathBuf {
    let restore = home.0.join("restore.sqlite");
    fs::copy(backup.join("analytics.sqlite"), &restore).unwrap();
    restore
}

#[test]
fn v3_upgrade_preserves_payload_without_inventing_prompt_categories() {
    let home = Home::new();
    let path = home.0.join("analytics.sqlite");
    drop(AnalyticsStore::open(&home.0).unwrap());
    let db = Connection::open(&path).unwrap();
    db.execute_batch("ALTER TABLE request_usage DROP COLUMN prompt_json;
        INSERT INTO request_usage (request_id,provider_id,provider_name,model_record_key,provider_model_id,protocol,
            started_at_ms,terminal_at_ms,elapsed_ms,outcome,usage_reported,usage_complete,system_tool_bytes)
        VALUES ('old','p','P','m','M','responses',1,2,1,'completed',0,0,123);
        PRAGMA user_version=3;").unwrap();
    drop(db);
    assert_eq!(validate_schema(&path).unwrap(), 3);
    drop(AnalyticsStore::open(&home.0).unwrap());
    assert_eq!(validate_schema(&path).unwrap(), 4);
    assert_eq!(backups(&home).len(), 1);
    let db = Connection::open(path).unwrap();
    assert!(db.query_row("SELECT system_tool_bytes=123 AND prompt_json IS NULL FROM request_usage WHERE request_id='old'", [], |r| r.get::<_,bool>(0)).unwrap());
}
