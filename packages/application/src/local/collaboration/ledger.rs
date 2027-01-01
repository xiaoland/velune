use std::path::Path;

use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use velune_mcp::{
    Code, Envelope, Error, Event, EventKind, INBOX_REF, InboxPage, Object, Recipient, Reference,
    Result, Scope, TerminalState,
};

mod events;
mod resumes;
mod tracking;
pub(super) use resumes::{Resume, ResumePlan};
pub(super) use tracking::Observer;

const RETAINED_EVENTS: u64 = 4096;

pub(super) enum Fact<'a> {
    Input(&'a str, Recipient),
    Finished(TerminalState, &'a [String]),
    Failed {
        plan: Option<&'a ResumePlan>,
        messages: &'a [String],
        error: Option<&'a Error>,
        diagnostics: &'a [&'a crate::conversation::MessageBlock],
    },
}

pub(super) struct Ledger(Connection);

pub(super) enum Admission {
    New,
    Prior(Result),
}

pub(super) struct Attachment {
    pub id: String,
    pub conversation: Option<String>,
    pub name: String,
    pub media_type: String,
    pub size: u64,
}

pub(super) struct NewTurn<'a> {
    pub id: &'a str,
    pub conversation: &'a str,
    pub principal: &'a str,
    pub notify: bool,
    pub wake_conversation: Option<&'a str>,
    pub first_turn_runtime: Option<&'a str>,
    pub state: &'a str,
}

pub(super) struct InitiatedTurn {
    pub id: String,
    pub conversation: String,
    pub state: String,
}

pub(super) struct Turn {
    pub(super) conversation: String,
    pub(super) principal: String,
    pub(super) state: String,
    pub(super) message_ids: Vec<String>,
    pub(super) revision: u64,
}

fn unavailable(error: impl std::fmt::Display) -> Error {
    tracing::warn!(%error, "Velune MCP ledger unavailable");
    Error::new(Code::Unavailable, "轮次账本不可用")
}

pub(super) fn identity() -> Result<String> {
    let mut bytes = [0u8; 24];
    getrandom::fill(&mut bytes).map_err(unavailable)?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

impl Ledger {
    pub(super) fn open(home: &Path) -> Result<Self> {
        let connection = Connection::open(home.join("mcp-ledger.sqlite3")).map_err(unavailable)?;
        connection.execute_batch(
            "CREATE TABLE IF NOT EXISTS mcp_meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS mcp_turns (
               id TEXT PRIMARY KEY, conversation TEXT NOT NULL, principal TEXT NOT NULL,
               state TEXT NOT NULL, messages TEXT NOT NULL DEFAULT '[]'
             );
             CREATE TABLE IF NOT EXISTS mcp_turn_failures (
               turn TEXT PRIMARY KEY REFERENCES mcp_turns(id) ON DELETE CASCADE,
               error TEXT, diagnostics TEXT, resume_error TEXT
             );
             CREATE INDEX IF NOT EXISTS mcp_turns_principal ON mcp_turns(principal);
             CREATE TABLE IF NOT EXISTS mcp_observers (
               id TEXT PRIMARY KEY, principal TEXT NOT NULL, turn TEXT NOT NULL,
               created INTEGER NOT NULL, updated INTEGER NOT NULL, inline INTEGER NOT NULL,
               status TEXT NOT NULL, question TEXT, terminal TEXT
             );
             CREATE INDEX IF NOT EXISTS mcp_observers_expiry ON mcp_observers(created);
             CREATE TABLE IF NOT EXISTS mcp_resumes (
               source TEXT PRIMARY KEY REFERENCES mcp_turns(id), due INTEGER NOT NULL,
               runtime TEXT NOT NULL, target BLOB NOT NULL, head BLOB NOT NULL,
               status TEXT NOT NULL, successor TEXT
             );
             CREATE INDEX IF NOT EXISTS mcp_due ON mcp_resumes(due) WHERE status='scheduled';
             CREATE TABLE IF NOT EXISTS mcp_first_turns (
               turn TEXT PRIMARY KEY, runtime TEXT NOT NULL
             );
             CREATE INDEX IF NOT EXISTS mcp_first_turns_runtime ON mcp_first_turns (runtime);
             CREATE TABLE IF NOT EXISTS mcp_receipts (
               principal TEXT NOT NULL, key TEXT NOT NULL, digest BLOB NOT NULL, receipt TEXT,
               PRIMARY KEY (principal, key)
             );
             CREATE TABLE IF NOT EXISTS mcp_effects (
               principal TEXT NOT NULL, key TEXT NOT NULL, effect TEXT NOT NULL,
               PRIMARY KEY (principal, key)
             );
             CREATE TABLE IF NOT EXISTS mcp_tokens (
               principal TEXT NOT NULL, token TEXT NOT NULL, target TEXT NOT NULL,
               PRIMARY KEY (principal, token),
               UNIQUE (principal, target)
             );
             CREATE TABLE IF NOT EXISTS mcp_attachments (
               id TEXT PRIMARY KEY, principal TEXT NOT NULL, conversation TEXT NOT NULL,
               file_id TEXT, name TEXT NOT NULL, media_type TEXT NOT NULL, size INTEGER NOT NULL,
               UNIQUE (principal, conversation, file_id)
             );
             CREATE TABLE IF NOT EXISTS mcp_answers (
               turn TEXT NOT NULL, interaction TEXT NOT NULL, digest BLOB NOT NULL, state TEXT NOT NULL,
               PRIMARY KEY (turn, interaction)
             );
             CREATE TABLE IF NOT EXISTS mcp_subscriptions (
               principal TEXT NOT NULL, turn TEXT NOT NULL, start_sequence INTEGER NOT NULL,
               enabled INTEGER NOT NULL, wake_conversation TEXT,
               PRIMARY KEY (principal, turn)
             );
             CREATE INDEX IF NOT EXISTS mcp_subscriptions_turn ON mcp_subscriptions (turn, enabled);
             CREATE TABLE IF NOT EXISTS mcp_events (
               sequence INTEGER PRIMARY KEY AUTOINCREMENT, turn TEXT NOT NULL, revision INTEGER NOT NULL,
               kind TEXT NOT NULL, subject TEXT NOT NULL, recipient TEXT
             );
             CREATE INDEX IF NOT EXISTS mcp_events_turn ON mcp_events (turn, sequence);
             CREATE TABLE IF NOT EXISTS mcp_event_keys (
               turn TEXT NOT NULL, kind TEXT NOT NULL, subject TEXT NOT NULL, sequence INTEGER NOT NULL,
               PRIMARY KEY (turn, kind, subject)
             );
             CREATE TABLE IF NOT EXISTS mcp_inbox (
               principal TEXT NOT NULL, sequence INTEGER NOT NULL, handled INTEGER NOT NULL DEFAULT 0,
               PRIMARY KEY (principal, sequence)
             );
             CREATE INDEX IF NOT EXISTS mcp_inbox_sequence ON mcp_inbox (sequence);
             CREATE TABLE IF NOT EXISTS mcp_inbox_gaps (
               principal TEXT NOT NULL, conversation TEXT NOT NULL, through_sequence INTEGER NOT NULL,
               PRIMARY KEY (principal, conversation)
             );
             UPDATE mcp_answers SET state = 'outcome_unknown' WHERE state = 'answering';",
        ).map_err(unavailable)?;
        let ledger = Self(connection);
        ledger.recover_open_turns()?;
        ledger.expire_observers(crate::local::unix_ms_now())?;
        Ok(ledger)
    }

    pub(super) fn device_id(&self) -> Result<String> {
        let existing = self
            .0
            .query_row(
                "SELECT value FROM mcp_meta WHERE key = 'device_id'",
                [],
                |row| row.get(0),
            )
            .optional()
            .map_err(unavailable)?;
        if let Some(id) = existing {
            return Ok(id);
        }
        let id = identity()?;
        self.set_device_id(&id)?;
        Ok(id)
    }

    pub(super) fn set_device_id(&self, id: &str) -> Result<()> {
        self.0
            .execute(
                "INSERT OR REPLACE INTO mcp_meta VALUES ('device_id', ?1)",
                [id],
            )
            .map_err(unavailable)?;
        Ok(())
    }

    fn attachment_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Attachment> {
        let conversation = row.get::<_, String>(1)?;
        Ok(Attachment {
            id: row.get(0)?,
            conversation: (!conversation.is_empty()).then_some(conversation),
            name: row.get(2)?,
            media_type: row.get(3)?,
            size: row.get(4)?,
        })
    }

    pub(super) fn attachment(&self, principal: &str, id: &str) -> Result<Option<Attachment>> {
        self.0
            .query_row(
                "SELECT id, conversation, name, media_type, size FROM mcp_attachments
             WHERE id = ?1 AND principal = ?2",
                params![id, principal],
                Self::attachment_row,
            )
            .optional()
            .map_err(unavailable)
    }

    pub(super) fn attachment_receipt(
        &self,
        principal: &str,
        conversation: Option<&str>,
        file_id: &str,
    ) -> Result<Option<Attachment>> {
        self.0
            .query_row(
                "SELECT id, conversation, name, media_type, size FROM mcp_attachments
             WHERE principal = ?1 AND conversation = ?2 AND file_id = ?3",
                params![principal, conversation.unwrap_or_default(), file_id],
                Self::attachment_row,
            )
            .optional()
            .map_err(unavailable)
    }

    pub(super) fn store_attachment(
        &self,
        principal: &str,
        file_id: Option<&str>,
        attachment: &Attachment,
    ) -> Result<()> {
        self.0
            .execute(
                "INSERT INTO mcp_attachments VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![
                    attachment.id,
                    principal,
                    attachment.conversation.as_deref().unwrap_or_default(),
                    file_id,
                    attachment.name,
                    attachment.media_type,
                    attachment.size
                ],
            )
            .map_err(unavailable)?;
        Ok(())
    }

    pub(super) fn token(&self, principal: &str, target: &str) -> Result<String> {
        let outstanding: Option<String> = self.0.query_row(
            "SELECT token FROM mcp_tokens t WHERE principal = ?1 AND target = ?2
             AND NOT EXISTS (SELECT 1 FROM mcp_receipts r WHERE r.principal = t.principal AND r.key = 'token:' || t.token)",
            params![principal, target], |row| row.get(0),
        ).optional().map_err(unavailable)?;
        if let Some(token) = outstanding {
            return Ok(token);
        }
        let token = identity()?;
        self.0
            .execute(
                "INSERT OR REPLACE INTO mcp_tokens VALUES (?1, ?2, ?3)",
                params![principal, token, target],
            )
            .map_err(unavailable)?;
        Ok(token)
    }

    pub(super) fn admit(
        &mut self,
        principal: &str,
        keys: &[String],
        digest: &[u8],
        token: Option<(&str, &str)>,
    ) -> Result<Admission> {
        self.admit_effect(principal, keys, digest, token, false)
            .map(|(admission, _)| admission)
    }

    pub(super) fn admit_effect(
        &mut self,
        principal: &str,
        keys: &[String],
        digest: &[u8],
        token: Option<(&str, &str)>,
        durable_effect: bool,
    ) -> Result<(Admission, Option<String>)> {
        let transaction = self.0.transaction().map_err(unavailable)?;
        let mut prior = None;
        let mut known_token = false;
        let mut effect: Option<String> = None;
        for key in keys {
            let stored: Option<(Vec<u8>, Option<String>)> = transaction
                .query_row(
                    "SELECT digest, receipt FROM mcp_receipts WHERE principal = ?1 AND key = ?2",
                    params![principal, key],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()
                .map_err(unavailable)?;
            if let Some((known, receipt)) = stored {
                known_token |= key.starts_with("token:");
                if known != digest || prior.as_ref().is_some_and(|prior| prior != &receipt) {
                    return Err(Error::new(
                        Code::IdempotencyConflict,
                        "该幂等键已用于另一请求",
                    ));
                }
                prior = Some(receipt);
                if durable_effect {
                    let known_effect: Option<String> = transaction
                        .query_row(
                            "SELECT effect FROM mcp_effects WHERE principal = ?1 AND key = ?2",
                            params![principal, key],
                            |row| row.get(0),
                        )
                        .optional()
                        .map_err(unavailable)?;
                    if effect.is_some() && known_effect.is_some() && effect != known_effect {
                        return Err(Error::new(
                            Code::IdempotencyConflict,
                            "幂等键属于不同的执行",
                        ));
                    }
                    effect = effect.or(known_effect);
                }
            }
        }
        if let Some((token, target)) = token
            && !known_token
        {
            let expected: Option<String> = transaction
                .query_row(
                    "SELECT target FROM mcp_tokens WHERE principal = ?1 AND token = ?2",
                    params![principal, token],
                    |row| row.get(0),
                )
                .optional()
                .map_err(unavailable)?;
            if expected.as_deref() != Some(target) {
                return Err(Error::new(
                    Code::InvalidArgument,
                    "submission_token 不属于调用方和目标",
                ));
            }
        }
        if durable_effect && prior.is_none() {
            effect = Some(identity()?);
        }
        let receipt = prior.as_ref().and_then(Option::as_deref);
        for key in keys {
            transaction
                .execute(
                    "INSERT OR IGNORE INTO mcp_receipts VALUES (?1, ?2, ?3, ?4)",
                    params![principal, key, digest, receipt],
                )
                .map_err(unavailable)?;
            if let Some(effect) = &effect {
                transaction
                    .execute(
                        "INSERT OR IGNORE INTO mcp_effects VALUES (?1, ?2, ?3)",
                        params![principal, key, effect],
                    )
                    .map_err(unavailable)?;
            }
        }
        transaction.commit().map_err(unavailable)?;
        let admission = match prior {
            None => Admission::New,
            Some(receipt) => Admission::Prior(Self::decode_receipt(receipt)),
        };
        Ok((admission, effect))
    }

    fn decode_receipt(receipt: Option<String>) -> Result {
        let receipt =
            receipt.ok_or_else(|| Error::new(Code::OutcomeUnknown, "原请求结果尚未确认"))?;
        match serde_json::from_str::<Envelope>(&receipt).map_err(unavailable)? {
            Envelope::Success { result } => Ok(result),
            Envelope::Failure { error } => Err(error),
        }
    }

    pub(super) fn receipt_turn(&self, principal: &str, key: &str) -> Result<Reference> {
        let receipt = self
            .0
            .query_row(
                "SELECT receipt FROM mcp_receipts WHERE principal = ?1 AND key = ?2",
                params![principal, key],
                |row| row.get::<_, Option<String>>(0),
            )
            .optional()
            .map_err(unavailable)?
            .ok_or_else(|| Error::new(Code::NotFound, "没有这个请求的回执"))?;
        Self::decode_receipt(receipt)?["turn_ref"]
            .as_str()
            .ok_or_else(|| Error::new(Code::InvalidArgument, "此回执未关联轮次"))?
            .parse()
    }

    pub(super) fn settle(
        &mut self,
        principal: &str,
        keys: &[String],
        result: &Result,
    ) -> Result<()> {
        if keys.is_empty() {
            return Ok(());
        }
        let receipt =
            serde_json::to_string(&Envelope::from(result.clone())).map_err(unavailable)?;
        let transaction = self.0.transaction().map_err(unavailable)?;
        for key in keys {
            transaction
                .execute(
                    "UPDATE mcp_receipts SET receipt = ?3 WHERE principal = ?1 AND key = ?2",
                    params![principal, key, receipt],
                )
                .map_err(unavailable)?;
        }
        transaction.commit().map_err(unavailable)
    }

    pub(super) fn begin_turn(&self, turn: NewTurn<'_>) -> Result<()> {
        let NewTurn {
            id,
            conversation,
            principal,
            notify,
            wake_conversation,
            first_turn_runtime,
            state,
        } = turn;
        let transaction = self.0.unchecked_transaction().map_err(unavailable)?;
        transaction.execute(
            "INSERT INTO mcp_turns (id, conversation, principal, state) VALUES (?1, ?2, ?3, ?4)",
            params![id, conversation, principal, state],
        ).map_err(unavailable)?;
        if let Some(runtime) = first_turn_runtime {
            transaction
                .execute(
                    "INSERT INTO mcp_first_turns VALUES (?1, ?2)",
                    params![id, runtime],
                )
                .map_err(unavailable)?;
        }
        if notify {
            transaction
                .execute(
                    "INSERT INTO mcp_subscriptions VALUES (?1, ?2, ?3, 1, ?4)",
                    params![
                        principal,
                        id,
                        Self::sequence(&transaction)?,
                        wake_conversation
                    ],
                )
                .map_err(unavailable)?;
        }
        transaction.commit().map_err(unavailable)
    }

    pub(super) fn first_success(&self, runtime: &str) -> Result<Option<(String, String)>> {
        self.0.query_row(
            "SELECT t.id, t.conversation FROM mcp_first_turns f JOIN mcp_turns t ON t.id = f.turn
             WHERE f.runtime = ?1 AND t.state = 'completed' ORDER BY f.rowid LIMIT 1",
            [runtime], |row| Ok((row.get(0)?, row.get(1)?)),
        ).optional().map_err(unavailable)
    }

    fn sequence(db: &Connection) -> Result<u64> {
        db.query_row(
            "SELECT coalesce((SELECT seq FROM sqlite_sequence WHERE name = 'mcp_events'), 0)",
            [],
            |row| row.get(0),
        )
        .map_err(unavailable)
    }

    fn recover_open_turns(&self) -> Result<()> {
        let mut statement = self
            .0
            .prepare(
                "SELECT id FROM mcp_turns
             WHERE state IN ('queued', 'sending', 'accepted', 'stop_requested', 'outcome_unknown')",
            )
            .map_err(unavailable)?;
        let turns = statement
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(unavailable)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(unavailable)?;
        for turn in turns {
            self.record(
                &turn,
                Fact::Failed {
                    plan: None,
                    messages: &[],
                    diagnostics: &[],
                    error: Some(&Error::new(
                        Code::OutcomeUnknown,
                        "宿主重启前未记录轮次结果，请检查会话后再决定是否重试",
                    )),
                },
            )?;
        }
        Ok(())
    }

    pub(super) fn watch(
        &self,
        principal: &str,
        turn: &Turn,
        id: &str,
        enabled: bool,
        wake_conversation: Option<&str>,
    ) -> Result<u64> {
        let db = self.0.unchecked_transaction().map_err(unavailable)?;
        let start: u64 = db
            .query_row(
                "SELECT coalesce(
               (SELECT start_sequence FROM mcp_subscriptions WHERE principal = ?1 AND turn = ?2),
               (SELECT min(sequence) - 1 FROM mcp_event_keys WHERE turn = ?2), ?3)",
                params![principal, id, Self::sequence(&db)?],
                |row| row.get(0),
            )
            .map_err(unavailable)?;
        db.execute(
            "INSERT INTO mcp_subscriptions VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT (principal, turn) DO UPDATE SET enabled = excluded.enabled,
                 wake_conversation = excluded.wake_conversation",
            params![principal, id, start, enabled, wake_conversation],
        )
        .map_err(unavailable)?;
        if enabled {
            db.execute(
                "INSERT OR IGNORE INTO mcp_inbox (principal, sequence)
                 SELECT ?1, sequence FROM mcp_events WHERE turn = ?2 AND sequence > ?3",
                params![principal, id, start],
            )
            .map_err(unavailable)?;
            db.execute(
                "INSERT INTO mcp_inbox_gaps
                 SELECT ?1, ?2, max(k.sequence) FROM mcp_event_keys k
                 WHERE k.turn = ?3 AND k.sequence > ?4 AND NOT EXISTS
                    (SELECT 1 FROM mcp_events e WHERE e.sequence = k.sequence)
                 HAVING count(*) > 0
                 ON CONFLICT (principal, conversation) DO UPDATE
                 SET through_sequence = max(through_sequence, excluded.through_sequence)",
                params![principal, turn.conversation, id, start],
            )
            .map_err(unavailable)?;
        }
        db.commit().map_err(unavailable)?;
        Ok(start)
    }

    pub(super) fn initiated_turns(
        &self,
        principal: &str,
        cursor: Option<&str>,
        history: bool,
        limit: usize,
    ) -> Result<Vec<InitiatedTurn>> {
        // Anchor on a stable turn ID so new submissions do not shift the next page.
        let before = match cursor {
            Some(id) => self
                .0
                .query_row(
                    "SELECT rowid FROM mcp_turns WHERE principal = ?1 AND id = ?2",
                    params![principal, id],
                    |row| row.get::<_, i64>(0),
                )
                .optional()
                .map_err(unavailable)?
                .ok_or_else(|| Error::new(Code::InvalidArgument, "无效的任务游标"))?,
            None => i64::MAX,
        };
        let mut statement = self
            .0
            .prepare(
                "SELECT id, conversation, state FROM mcp_turns
             WHERE principal = ?1 AND rowid < ?2
               AND (?3 OR state NOT IN ('completed','failed','cancelled')
                    OR id IN (SELECT source FROM mcp_resumes WHERE status='scheduled'))
             ORDER BY rowid DESC LIMIT ?4",
            )
            .map_err(unavailable)?;
        statement
            .query_map(params![principal, before, history, limit], |row| {
                Ok(InitiatedTurn {
                    id: row.get(0)?,
                    conversation: row.get(1)?,
                    state: row.get(2)?,
                })
            })
            .map_err(unavailable)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(unavailable)
    }

    pub(super) fn turn(&self, id: &str) -> Result<Turn> {
        let record: Option<(String, String, String, String, u64)> = self
            .0
            .query_row(
                "SELECT conversation, principal, state, messages,
                 (SELECT count(*) FROM mcp_event_keys WHERE turn = ?1) FROM mcp_turns WHERE id = ?1",
                [id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?)),
            )
            .optional()
            .map_err(unavailable)?;
        let (conversation, principal, state, messages, revision) =
            record.ok_or_else(|| Error::new(Code::NotFound, "没有这个轮次"))?;
        Ok(Turn {
            conversation,
            revision,
            principal,
            state,
            message_ids: serde_json::from_str(&messages).map_err(unavailable)?,
        })
    }

    pub(super) fn turn_state(&self, id: &str, state: &str, messages: &[String]) -> Result<()> {
        self.0
            .execute(
                "UPDATE mcp_turns SET state = ?2, messages = ?3 WHERE id = ?1",
                params![id, state, json!(messages).to_string()],
            )
            .map_err(unavailable)?;
        Ok(())
    }

    pub(super) fn answer(
        &self,
        turn: &str,
        interaction: &str,
    ) -> Result<Option<(Vec<u8>, String)>> {
        self.0
            .query_row(
                "SELECT digest, state FROM mcp_answers WHERE turn = ?1 AND interaction = ?2",
                params![turn, interaction],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
            .map_err(unavailable)
    }

    pub(super) fn claim_answer(&self, turn: &str, interaction: &str, digest: &[u8]) -> Result<()> {
        self.0
            .execute(
                "INSERT INTO mcp_answers VALUES (?1, ?2, ?3, 'answering')",
                params![turn, interaction, digest],
            )
            .map_err(unavailable)?;
        Ok(())
    }

    pub(super) fn settle_answer(
        &self,
        turn: &str,
        interaction: &str,
        state: Option<&str>,
    ) -> Result<()> {
        if let Some(state) = state {
            self.0
                .execute(
                    "UPDATE mcp_answers SET state = ?3 WHERE turn = ?1 AND interaction = ?2",
                    params![turn, interaction, state],
                )
                .map_err(unavailable)?;
        } else {
            self.0
                .execute(
                    "DELETE FROM mcp_answers WHERE turn = ?1 AND interaction = ?2",
                    params![turn, interaction],
                )
                .map_err(unavailable)?;
        }
        Ok(())
    }
}

pub(super) fn unknown() -> Error {
    Error::new(Code::OutcomeUnknown, "请求可能已受理，结果未确认")
}

pub(super) fn key(kind: &str, value: &str) -> Result<String> {
    if value.is_empty() || value.len() > 256 || value.chars().any(char::is_control) {
        return Err(Error::new(
            Code::InvalidArgument,
            "幂等标识必须非空且最多 256 字节",
        ));
    }
    Ok(format!("{kind}:{value}"))
}

pub(super) fn partial(reference: String, error: Error) -> Error {
    let mut fields = error.details.unwrap_or(Value::Null);
    if !fields.is_object() {
        fields = json!({});
    }
    fields["created_conversation_ref"] = json!(reference);
    Error {
        details: Some(fields),
        ..error
    }
}

#[cfg(test)]
mod tests;
