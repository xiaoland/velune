use super::{AnalyticsOpenError, WAIT};
use rusqlite::{Connection, ErrorCode, OpenFlags, TransactionBehavior, params};
use std::{
    fs, io,
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};

pub(super) const REQUEST_V1_DEFINITION: &str = "
request_id TEXT PRIMARY KEY, provider_id TEXT NOT NULL, provider_name TEXT NOT NULL,
model_record_key TEXT NOT NULL, provider_model_id TEXT NOT NULL, protocol TEXT NOT NULL,
started_at_ms INTEGER NOT NULL, terminal_at_ms INTEGER NOT NULL, elapsed_ms INTEGER NOT NULL,
first_output_ms INTEGER, terminal_elapsed_ms INTEGER, status INTEGER, outcome TEXT NOT NULL,
input_tokens INTEGER, output_tokens INTEGER, reasoning_output_tokens INTEGER, cached_input_tokens INTEGER,
cache_read_input_tokens INTEGER, cache_creation_input_tokens INTEGER, usage_reported INTEGER NOT NULL,
usage_complete INTEGER NOT NULL, uncached_input_tokens INTEGER";
pub(super) const REQUEST_V1_COLUMNS: &str = "
request_id,provider_id,provider_name,model_record_key,provider_model_id,protocol,
started_at_ms,terminal_at_ms,elapsed_ms,first_output_ms,terminal_elapsed_ms,status,outcome,
input_tokens,output_tokens,reasoning_output_tokens,cached_input_tokens,cache_read_input_tokens,
cache_creation_input_tokens,usage_reported,usage_complete,uncached_input_tokens";
const REQUEST_V2_COLUMNS: [(&str, &str); 9] = [
    ("root_request_id", "TEXT"),
    ("attempt_index", "INTEGER"),
    ("runtime_id", "TEXT"),
    ("runtime_name", "TEXT"),
    ("runtime_kind", "TEXT"),
    ("conversation_id", "TEXT"),
    ("turn_id", "TEXT"),
    ("execution_location", "TEXT"),
    ("correlation_gap", "TEXT"),
];
const REQUEST_V3_COLUMNS: [(&str, &str); 9] = [
    ("project_id", "TEXT"),
    ("estimated_cost_micros", "INTEGER"),
    ("cost_currency", "TEXT"),
    ("cost_rate_version", "TEXT"),
    ("system_tool_bytes", "INTEGER"),
    ("current_input_bytes", "INTEGER"),
    ("history_bytes", "INTEGER"),
    ("tool_result_bytes", "INTEGER"),
    ("timed_out", "INTEGER"),
];
const TURN_V3_COLUMNS: [(&str, &str); 1] = [("project_id", "TEXT")];
const ACTIVITY_V3_COLUMNS: [(&str, &str); 1] = [("output_bytes", "INTEGER")];

pub(super) const TURN_V2_COLUMNS: &str = "
turn_id,activity_id,execution_id,conversation_id,runtime_id,runtime_name,runtime_kind,
execution_location,execution_kind,model_source,model_record_key,model_label,effort,permission_mode,
started_at_ms,ended_at_ms,wall_duration_ms,human_wait_ms,observed_tool_active_ms,
human_wait_intervals_json,tool_intervals_json,outcome,tool_call_count,tool_failed_count,
compaction_count,runtime_failure_count,runtime_retry_count,sub_agent_count,background_task_count,
harness_input_tokens,harness_output_tokens,harness_cache_read_tokens,harness_cache_write_tokens,
harness_reasoning_tokens,harness_context_tokens,harness_context_window,
harness_session_cost_micro_usd,gateway_correlation_gap";
pub(super) const ACTIVITY_V2_COLUMNS: &str = "
turn_id,seq,kind,label,status,started_at_ms,ended_at_ms,duration_ms,reference_id";
pub(super) fn turn_columns() -> String {
    format!("{TURN_V2_COLUMNS}, project_id")
}
pub(super) fn activity_columns() -> String {
    format!("{ACTIVITY_V2_COLUMNS}, output_bytes")
}
const TURN_CONVERSATION_STARTED_INDEX: &str = "CREATE INDEX IF NOT EXISTS turn_conversation_started
     ON turn_execution(conversation_id, started_at_ms, turn_id)";
const SCHEMA_V2_ADDITIONS: &str = "
CREATE INDEX IF NOT EXISTS usage_terminal ON request_usage(terminal_at_ms DESC, request_id);
CREATE INDEX usage_turn ON request_usage(turn_id, started_at_ms) WHERE turn_id IS NOT NULL;
CREATE INDEX usage_runtime ON request_usage(runtime_id, terminal_at_ms DESC) WHERE runtime_id IS NOT NULL;
CREATE TABLE turn_execution (
    turn_id TEXT PRIMARY KEY, activity_id TEXT NOT NULL, execution_id TEXT NOT NULL,
    conversation_id TEXT NOT NULL, runtime_id TEXT NOT NULL, runtime_name TEXT NOT NULL,
    runtime_kind TEXT NOT NULL, execution_location TEXT NOT NULL, execution_kind TEXT NOT NULL,
    model_source TEXT NOT NULL, model_record_key TEXT, model_label TEXT, effort TEXT,
    permission_mode TEXT, started_at_ms INTEGER NOT NULL, ended_at_ms INTEGER NOT NULL,
    wall_duration_ms INTEGER NOT NULL, human_wait_ms INTEGER NOT NULL,
    observed_tool_active_ms INTEGER, human_wait_intervals_json TEXT NOT NULL,
    tool_intervals_json TEXT NOT NULL, outcome TEXT NOT NULL, tool_call_count INTEGER NOT NULL,
    tool_failed_count INTEGER NOT NULL, compaction_count INTEGER NOT NULL,
    runtime_failure_count INTEGER NOT NULL, runtime_retry_count INTEGER NOT NULL,
    sub_agent_count INTEGER NOT NULL, background_task_count INTEGER NOT NULL,
    harness_input_tokens INTEGER, harness_output_tokens INTEGER, harness_cache_read_tokens INTEGER,
    harness_cache_write_tokens INTEGER, harness_reasoning_tokens INTEGER, harness_context_tokens INTEGER,
    harness_context_window INTEGER, harness_session_cost_micro_usd INTEGER, gateway_correlation_gap TEXT
);
CREATE INDEX turn_ended ON turn_execution(ended_at_ms DESC, turn_id);
CREATE INDEX turn_conversation ON turn_execution(conversation_id, ended_at_ms DESC);
CREATE INDEX turn_runtime ON turn_execution(runtime_id, ended_at_ms DESC);
CREATE TABLE turn_activity (
    turn_id TEXT NOT NULL, seq INTEGER NOT NULL, kind TEXT NOT NULL, label TEXT NOT NULL,
    status TEXT NOT NULL, started_at_ms INTEGER NOT NULL, ended_at_ms INTEGER, duration_ms INTEGER,
    reference_id TEXT, PRIMARY KEY(turn_id, seq)
);
PRAGMA user_version=2;";

pub(super) fn prepare_schema(home: &Path, path: &Path) -> Result<(), AnalyticsOpenError> {
    let version = if path.try_exists()? {
        validate_schema(path)?
    } else {
        0
    };
    let mut db = Connection::open(path)?;
    db.busy_timeout(WAIT)?;
    if version == 4 {
        db.execute_batch(TURN_CONVERSATION_STARTED_INDEX)?;
        return Ok(());
    }
    let data_version: i64 = db.pragma_query_value(None, "data_version", |row| row.get(0))?;
    if version > 0 {
        let busy: bool = db.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| row.get(0))?;
        if busy {
            return Err(rusqlite::Error::SqliteFailure(
                rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_BUSY),
                Some("analytics migration checkpoint is busy".into()),
            )
            .into());
        }
    }
    let tx = db.transaction_with_behavior(TransactionBehavior::Exclusive)?;
    if version > 0 {
        let locked_version: i64 = tx.pragma_query_value(None, "data_version", |row| row.get(0))?;
        if data_version != locked_version {
            return Err(
                io::Error::other("analytics changed while acquiring the migration lock").into(),
            );
        }
        backup_before_v4(home, version)?;
    }
    if version == 1 {
        add_columns(&tx, "request_usage", &REQUEST_V2_COLUMNS)?;
        backfill_attempts(&tx)?;
    } else if version == 0 {
        let attribution = REQUEST_V2_COLUMNS
            .iter()
            .map(|(name, ty)| format!("{name} {ty}"))
            .collect::<Vec<_>>()
            .join(", ");
        tx.execute_batch(&format!(
            "CREATE TABLE request_usage ({REQUEST_V1_DEFINITION}, {attribution});"
        ))?;
    }
    if version < 2 {
        tx.execute_batch(SCHEMA_V2_ADDITIONS)?;
    }
    if version < 3 {
        add_columns(&tx, "request_usage", &REQUEST_V3_COLUMNS)?;
        add_columns(&tx, "turn_execution", &TURN_V3_COLUMNS)?;
        add_columns(&tx, "turn_activity", &ACTIVITY_V3_COLUMNS)?;
        tx.execute_batch(
            "CREATE INDEX request_root ON request_usage(root_request_id, attempt_index);",
        )?;
    }
    tx.execute_batch(
        "ALTER TABLE request_usage ADD COLUMN prompt_json TEXT; PRAGMA user_version=4;",
    )?;
    tx.execute_batch(TURN_CONVERSATION_STARTED_INDEX)?;
    tx.commit()?;
    db.execute_batch("PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL;")?;
    Ok(())
}

fn add_columns(db: &Connection, table: &str, columns: &[(&str, &str)]) -> rusqlite::Result<()> {
    for (name, ty) in columns {
        db.execute(&format!("ALTER TABLE {table} ADD COLUMN {name} {ty}"), [])?;
    }
    Ok(())
}

pub(super) fn validate_schema(path: &Path) -> Result<u32, AnalyticsOpenError> {
    let readonly = OpenFlags::SQLITE_OPEN_READ_ONLY;
    let journal_exists = |suffix: &str| {
        let mut journal = path.as_os_str().to_os_string();
        journal.push(suffix);
        Path::new(&journal).try_exists()
    };
    let db = if !journal_exists("-wal")?
        && !journal_exists("-journal")?
        && let Ok(mut uri) = url::Url::from_file_path(std::path::absolute(path)?)
        && uri.host().is_none()
    {
        uri.set_query(Some("immutable=1"));
        Connection::open_with_flags(uri.as_str(), readonly | OpenFlags::SQLITE_OPEN_URI)?
    } else {
        Connection::open_with_flags(path, readonly)?
    };
    db.busy_timeout(WAIT)?;
    let version = db
        .pragma_query_value(None, "user_version", |row| row.get::<_, i32>(0))
        .map_err(|error| schema_read_error(path, 0, error))? as u32;
    if !schema_matches(&db, version).map_err(|error| schema_read_error(path, version, error))? {
        return Err(unsupported_schema(path, version));
    }
    let integrity: String = db
        .query_row("PRAGMA quick_check(1)", [], |row| row.get(0))
        .map_err(|error| schema_read_error(path, version, error))?;
    if integrity != "ok" {
        return Err(unsupported_schema(path, version));
    }
    Ok(version)
}

fn schema_read_error(path: &Path, version: u32, error: rusqlite::Error) -> AnalyticsOpenError {
    match error.sqlite_error_code() {
        Some(ErrorCode::DatabaseCorrupt | ErrorCode::NotADatabase) => {
            unsupported_schema(path, version)
        }
        _ => error.into(),
    }
}

fn schema_matches(db: &Connection, version: u32) -> rusqlite::Result<bool> {
    let v1 = || REQUEST_V1_COLUMNS.split(',').map(str::trim);
    let table_count = || {
        db.query_row(
            "SELECT COUNT(*) FROM sqlite_master
             WHERE type = 'table' AND name NOT GLOB 'sqlite_*'",
            [],
            |row| row.get::<_, i64>(0),
        )
    };
    match version {
        0 => db.query_row(
            "SELECT NOT EXISTS(SELECT 1 FROM sqlite_master WHERE name NOT GLOB 'sqlite_*')",
            [],
            |row| row.get(0),
        ),
        1 => Ok(table_count()? == 1
            && primary_key_matches(db, "request_usage", &["request_id"])?
            && columns_match(db, "request_usage", v1())?),
        2..=4 => Ok(table_count()? == 3
            && columns_match(
                db,
                "request_usage",
                v1().chain(REQUEST_V2_COLUMNS.map(|(name, _)| name))
                    .chain(
                        REQUEST_V3_COLUMNS
                            .into_iter()
                            .filter(|_| version >= 3)
                            .map(|(name, _)| name),
                    )
                    .chain((version == 4).then_some("prompt_json")),
            )?
            && columns_match(
                db,
                "turn_execution",
                TURN_V2_COLUMNS.split(',').map(str::trim).chain(
                    TURN_V3_COLUMNS
                        .into_iter()
                        .filter(|_| version >= 3)
                        .map(|(name, _)| name),
                ),
            )?
            && columns_match(
                db,
                "turn_activity",
                ACTIVITY_V2_COLUMNS.split(',').map(str::trim).chain(
                    ACTIVITY_V3_COLUMNS
                        .into_iter()
                        .filter(|_| version >= 3)
                        .map(|(name, _)| name),
                ),
            )?
            && primary_key_matches(db, "request_usage", &["request_id"])?
            && primary_key_matches(db, "turn_execution", &["turn_id"])?
            && primary_key_matches(db, "turn_activity", &["turn_id", "seq"])?),
        _ => Ok(false),
    }
}

fn primary_key_matches(db: &Connection, table: &str, expected: &[&str]) -> rusqlite::Result<bool> {
    let mut statement =
        db.prepare("SELECT name FROM pragma_table_xinfo(?1) WHERE pk > 0 ORDER BY pk")?;
    let columns = statement
        .query_map([table], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(columns == expected)
}

fn columns_match<'a>(
    db: &Connection,
    table: &str,
    expected: impl Iterator<Item = &'a str>,
) -> rusqlite::Result<bool> {
    let mut statement = db.prepare(
        "SELECT name FROM pragma_table_xinfo(?1)
         WHERE EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1)
         ORDER BY cid",
    )?;
    let columns = statement
        .query_map([table], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(columns.iter().map(String::as_str).eq(expected))
}

fn backfill_attempts(db: &Connection) -> rusqlite::Result<()> {
    db.execute(
        "UPDATE request_usage SET root_request_id = request_id, attempt_index = 1",
        [],
    )?;
    let mut statement =
        db.prepare("SELECT request_id FROM request_usage WHERE instr(request_id, '/') > 0")?;
    let candidates = statement
        .query_map([], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut update = db.prepare(
        "UPDATE request_usage SET root_request_id = ?1, attempt_index = ?2 WHERE request_id = ?3",
    )?;
    for request_id in candidates {
        if let Some((root, suffix)) = request_id.rsplit_once('/')
            && !root.is_empty()
            && suffix.bytes().all(|byte| byte.is_ascii_digit())
            && let Ok(attempt) = suffix.parse::<u32>()
            && attempt > 0
        {
            update.execute(params![root, attempt, request_id])?;
        }
    }
    Ok(())
}

fn backup_before_v4(home: &Path, version: u32) -> io::Result<()> {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let name = format!("before-analytics-v4-from-v{version}-{stamp}");
    let staging = home.join(format!(".{name}.tmp"));
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(&staging)?;
    let result = (|| {
        let source = home.join("analytics.sqlite");
        let target = staging.join("analytics.sqlite");
        let mut input = fs::File::open(&source)?;
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut output = options.open(&target)?;
        if io::copy(&mut input, &mut output)? != input.metadata()?.len() {
            return Err(io::Error::other("incomplete analytics backup"));
        }
        output.sync_all()?;
        drop(output);
        if validate_schema(&target).ok() != Some(version) {
            return Err(io::Error::other(
                "analytics migration backup failed validation",
            ));
        }
        #[cfg(unix)]
        fs::File::open(&staging)?.sync_all()?;
        fs::rename(&staging, home.join(name))?;
        #[cfg(unix)]
        fs::File::open(home)?.sync_all()?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_dir_all(&staging);
    }
    result
}

fn unsupported_schema(path: &Path, version: u32) -> AnalyticsOpenError {
    AnalyticsOpenError::UnsupportedSchema {
        path: path.to_owned(),
        version,
    }
}
