use super::*;

#[test]
fn migrates_v1_wal_data_with_private_recoverable_backup() {
    let home = Home::new();
    let path = home.0.join("analytics.sqlite");
    let db = Connection::open(&path).unwrap();
    db.execute_batch(&format!(
        "PRAGMA journal_mode=WAL; PRAGMA wal_autocheckpoint=0;
         CREATE TABLE request_usage ({REQUEST_V1_DEFINITION});
         CREATE INDEX usage_terminal ON request_usage(terminal_at_ms DESC, request_id);
         PRAGMA user_version=1; PRAGMA wal_checkpoint(TRUNCATE);"
    ))
    .unwrap();

    let ids = [
        ("req-1", "req-1", 1),
        ("req-1/2", "req-1", 2),
        ("nested/req/004", "nested/req", 4),
        ("max/4294967295", "max", u32::MAX),
        ("overflow/4294967296", "overflow/4294967296", 1),
        ("zero/0", "zero/0", 1),
        ("plus/+2", "plus/+2", 1),
        ("negative/-2", "negative/-2", 1),
        ("empty/", "empty/", 1),
        ("/2", "/2", 1),
    ];
    for (index, (id, _, _)) in ids.iter().enumerate() {
        db.execute(
            "INSERT INTO request_usage VALUES (
                ?1,'provider','Provider','model','upstream','responses',
                10,20,10,3,9,200,'completed',?2,11,12,13,14,15,1,1,16
            )",
            params![id, index],
        )
        .unwrap();
    }
    assert!(
        fs::metadata(home.0.join("analytics.sqlite-wal"))
            .unwrap()
            .len()
            > 0
    );

    fn original_rows(db: &Connection) -> Vec<Vec<rusqlite::types::Value>> {
        let mut query = db
            .prepare(&format!(
                "SELECT {REQUEST_V1_COLUMNS} FROM request_usage ORDER BY request_id"
            ))
            .unwrap();
        query
            .query_map([], |row| (0..22).map(|index| row.get(index)).collect())
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap()
    }

    let original = original_rows(&db);
    let store = AnalyticsStore::open(&home.0).unwrap();
    assert_eq!(validate_schema(&path).unwrap(), 4);
    assert_eq!(original_rows(&db), original);
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM request_usage WHERE
        project_id IS NULL AND estimated_cost_micros IS NULL AND cost_currency IS NULL
        AND cost_rate_version IS NULL AND system_tool_bytes IS NULL AND current_input_bytes IS NULL
        AND history_bytes IS NULL AND tool_result_bytes IS NULL AND timed_out IS NULL",
            [],
            |row| row.get::<_, usize>(0)
        )
        .unwrap(),
        original.len()
    );

    let backup_directories = backups(&home);
    let [backup] = backup_directories.as_slice() else {
        panic!("expected exactly one migration backup");
    };
    assert!(backup.join("analytics.sqlite").is_file());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(backup).unwrap().permissions().mode() & 0o777,
            0o700
        );
        for entry in fs::read_dir(backup).unwrap() {
            assert_eq!(
                entry.unwrap().metadata().unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
    }
    let backup_path = backup.join("analytics.sqlite");
    assert_eq!(validate_schema(&backup_path).unwrap(), 1);
    let old = Connection::open_with_flags(backup_path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    assert_eq!(original_rows(&old), original);

    let mut rows = Vec::new();
    store
        .visit(0, 100, None, None, |row| {
            rows.push(row);
            Ok(())
        })
        .unwrap();
    assert_eq!(rows.len(), ids.len());
    for (id, root, attempt) in ids {
        let row = rows.iter().find(|row| row.request_id == id).unwrap();
        assert_eq!(row.root_request_id, root);
        assert_eq!(row.attempt_index, attempt);
        assert!(row.turn_id.is_none());
    }
    drop(store);
    drop(AnalyticsStore::open(&home.0).unwrap());
    assert_eq!(backups(&home), backup_directories);
}

#[test]
fn v1_schema_requires_primary_key_and_no_extra_tables_and_creates_partial_indexes() {
    let home = Home::new();
    let db = Connection::open(home.0.join("analytics.sqlite")).unwrap();
    db.execute_batch(
        "CREATE TABLE request_usage (
            request_id TEXT, provider_id TEXT NOT NULL, provider_name TEXT NOT NULL,
            model_record_key TEXT NOT NULL, provider_model_id TEXT NOT NULL, protocol TEXT NOT NULL,
            started_at_ms INTEGER NOT NULL, terminal_at_ms INTEGER NOT NULL, elapsed_ms INTEGER NOT NULL,
            first_output_ms INTEGER, terminal_elapsed_ms INTEGER, status INTEGER, outcome TEXT NOT NULL,
            input_tokens INTEGER, output_tokens INTEGER, reasoning_output_tokens INTEGER, cached_input_tokens INTEGER,
            cache_read_input_tokens INTEGER, cache_creation_input_tokens INTEGER, usage_reported INTEGER NOT NULL,
            usage_complete INTEGER NOT NULL, uncached_input_tokens INTEGER
        );
        PRAGMA user_version=1;",
    )
    .unwrap();
    drop(db);
    assert_rejected_unchanged(&home, 1);

    let home2 = Home::new();
    let db2 = Connection::open(home2.0.join("analytics.sqlite")).unwrap();
    db2.execute_batch(&format!(
        "CREATE TABLE request_usage ({REQUEST_V1_DEFINITION});
         CREATE TABLE turn_execution (bogus TEXT);
         PRAGMA user_version=1;"
    ))
    .unwrap();
    drop(db2);
    assert_rejected_unchanged(&home2, 1);

    let home3 = Home::new();
    drop(AnalyticsStore::open(&home3.0).unwrap());
    let db3 = Connection::open(home3.0.join("analytics.sqlite")).unwrap();
    for index in ["usage_turn", "usage_runtime"] {
        let partial: i64 = db3
            .query_row(
                "SELECT partial FROM pragma_index_list('request_usage') WHERE name = ?1",
                [index],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(partial, 1, "{index} should be a partial index");
    }
}

#[test]
fn v2_to_v4_preserves_all_tables_rows_and_keys_with_recoverable_backup() {
    use rusqlite::types::Value;

    let home = Home::new();
    let path = home.0.join("analytics.sqlite");
    let store = AnalyticsStore::open(&home.0).unwrap();
    let t = turn();
    store.record(request(&t));
    store.record_turn(TurnAnalyticsRecord {
        turn: t.clone(),
        activities: vec![TurnActivityRecord {
            seq: 3,
            kind: "tool".into(),
            label: "read".into(),
            status: "completed".into(),
            started_at_ms: 12,
            ended_at_ms: Some(14),
            duration_ms: Some(2),
            reference_id: Some("call-1".into()),
            output_bytes: None,
        }],
    });
    store.barrier().unwrap();
    drop(store);
    {
        let db = Connection::open(&path).unwrap();
        db.execute_batch(
            "DROP INDEX request_root;
             ALTER TABLE request_usage DROP COLUMN project_id;
             ALTER TABLE request_usage DROP COLUMN estimated_cost_micros;
             ALTER TABLE request_usage DROP COLUMN cost_currency;
             ALTER TABLE request_usage DROP COLUMN cost_rate_version;
             ALTER TABLE request_usage DROP COLUMN system_tool_bytes;
             ALTER TABLE request_usage DROP COLUMN current_input_bytes;
             ALTER TABLE request_usage DROP COLUMN history_bytes;
             ALTER TABLE request_usage DROP COLUMN tool_result_bytes;
             ALTER TABLE request_usage DROP COLUMN timed_out;
             ALTER TABLE request_usage DROP COLUMN prompt_json;
             ALTER TABLE turn_execution DROP COLUMN project_id;
             ALTER TABLE turn_activity DROP COLUMN output_bytes;
             PRAGMA user_version=2;",
        )
        .unwrap();
    }
    assert_eq!(validate_schema(&path).unwrap(), 2);
    let tables = [
        ("request_usage", 31),
        ("turn_execution", 38),
        ("turn_activity", 9),
    ];
    let snapshot = |db: &Connection, table, columns| -> Vec<Vec<Value>> {
        let mut query = db.prepare(&format!("SELECT * FROM {table}")).unwrap();
        query
            .query_map([], |row| {
                (0..columns).map(|column| row.get(column)).collect()
            })
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap()
    };
    let old = Connection::open(&path).unwrap();
    let before = tables.map(|(table, count)| snapshot(&old, table, count));
    drop(old);
    let upgraded = AnalyticsStore::open(&home.0).unwrap();
    assert_eq!(validate_schema(&path).unwrap(), 4);
    let [backup]: [PathBuf; 1] = backups(&home).try_into().expect("one backup");
    let restore = custom_restore(&home, &backup);
    assert_eq!(validate_schema(&restore).unwrap(), 2);
    let restored = Connection::open_with_flags(restore, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let migrated = Connection::open(&path).unwrap();
    assert_eq!(
        tables.map(|(table, count)| snapshot(&restored, table, count)),
        before
    );
    assert_eq!(
        tables.map(|(table, count)| snapshot(&migrated, table, count)),
        before
    );
    assert_eq!(
        migrated
            .query_row(
                "SELECT project_id FROM turn_execution WHERE turn_id=?1",
                [&t.turn_id],
                |row| row.get::<_, Option<String>>(0)
            )
            .unwrap(),
        None
    );
    assert_eq!(
        migrated
            .query_row(
                "SELECT output_bytes FROM turn_activity WHERE turn_id=?1 AND seq=3",
                [&t.turn_id],
                |row| row.get::<_, Option<u64>>(0)
            )
            .unwrap(),
        None
    );
    assert_eq!(
        migrated
            .query_row(
                "SELECT estimated_cost_micros FROM request_usage WHERE request_id='request/2'",
                [],
                |row| row.get::<_, Option<u64>>(0)
            )
            .unwrap(),
        None
    );
    assert!(
        migrated
            .execute("INSERT INTO turn_activity SELECT * FROM turn_activity", [])
            .is_err()
    );
    assert!(
        migrated
            .execute("INSERT INTO request_usage SELECT * FROM request_usage", [])
            .is_err()
    );
    assert!(
        migrated
            .execute(
                "INSERT INTO turn_execution SELECT * FROM turn_execution",
                []
            )
            .is_err()
    );
    drop(upgraded);
}
