use super::*;

impl Ledger {
    pub(in crate::local::collaboration) fn record(
        &self,
        turn: &str,
        fact: Fact<'_>,
    ) -> Result<bool> {
        let db = self.0.unchecked_transaction().map_err(unavailable)?;
        let (kind, subject, recipient) = match fact {
            Fact::Failed { .. } => ("finished", TerminalState::Failed.as_str(), None),
            Fact::Input(id, recipient) => (
                "input",
                id,
                Some(match recipient {
                    Recipient::Initiator => "initiator",
                    Recipient::Human => "human",
                }),
            ),
            Fact::Finished(state, _) => ("finished", state.as_str(), None),
        };
        let revision: u64 = db
            .query_row(
                "SELECT count(*) + 1 FROM mcp_event_keys WHERE turn = ?1",
                [turn],
                |row| row.get(0),
            )
            .map_err(unavailable)?;
        let next = Self::sequence(&db)? + 1;
        if db
            .execute(
                "INSERT OR IGNORE INTO mcp_event_keys VALUES (?1, ?2, ?3, ?4)",
                params![turn, kind, subject, next],
            )
            .map_err(unavailable)?
            == 0
        {
            return Ok(false);
        }
        if let Fact::Failed {
            plan,
            error,
            diagnostics,
            ..
        } = fact
        {
            if let Some(plan) = plan {
                Self::schedule_resume(&db, turn, plan)?;
            }
            if error.is_some() || !diagnostics.is_empty() {
                db.execute(
                    "INSERT INTO mcp_turn_failures(turn, error, diagnostics) VALUES (?1, ?2, ?3)",
                    params![
                        turn,
                        error.map(|e| json!(e).to_string()),
                        (!diagnostics.is_empty()).then(|| json!(diagnostics).to_string())
                    ],
                )
                .map_err(unavailable)?;
            }
        }
        if let Fact::Finished(_, messages) | Fact::Failed { messages, .. } = fact {
            db.execute(
                "UPDATE mcp_turns SET state = ?2, messages = ?3 WHERE id = ?1",
                params![turn, subject, json!(messages).to_string()],
            )
            .map_err(unavailable)?;
            db.execute(
                "UPDATE mcp_inbox SET handled = 1 WHERE sequence IN
                 (SELECT sequence FROM mcp_events WHERE turn = ?1 AND kind = 'input')",
                [turn],
            )
            .map_err(unavailable)?;
        }
        db.execute(
            "INSERT INTO mcp_events VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![next, turn, revision, kind, subject, recipient],
        )
        .map_err(unavailable)?;
        db.execute(
            "INSERT INTO mcp_inbox (principal, sequence)
             SELECT principal, ?1 FROM mcp_subscriptions
             WHERE turn = ?2 AND enabled AND start_sequence < ?1",
            params![next, turn],
        )
        .map_err(unavailable)?;
        if next > RETAINED_EVENTS {
            let through = next - RETAINED_EVENTS;
            db.execute(
                "INSERT INTO mcp_inbox_gaps
                 SELECT i.principal, t.conversation, max(i.sequence)
                 FROM mcp_inbox i JOIN mcp_events e USING(sequence) JOIN mcp_turns t ON t.id = e.turn
                 WHERE i.sequence <= ?1 GROUP BY i.principal, t.conversation
                 ON CONFLICT (principal, conversation) DO UPDATE
                 SET through_sequence = max(through_sequence, excluded.through_sequence)",
                [through],
            ).map_err(unavailable)?;
            db.execute("DELETE FROM mcp_inbox WHERE sequence <= ?1", [through])
                .map_err(unavailable)?;
            db.execute("DELETE FROM mcp_events WHERE sequence <= ?1", [through])
                .map_err(unavailable)?;
        }
        db.commit().map_err(unavailable)?;
        Ok(true)
    }

    pub(in crate::local::collaboration) fn inbox(
        &self,
        principal: &str,
        scope: &Scope,
        device: &str,
        after: u64,
        limit: usize,
    ) -> Result<InboxPage> {
        let allowed = match scope {
            Scope::Device | Scope::SessionControl => None,
            Scope::DeviceConfiguration => Some("[]".into()),
            Scope::Sessions(sessions) => Some(
                json!(
                    sessions
                        .iter()
                        .filter_map(|(id, access)| access.read.then_some(id))
                        .collect::<Vec<_>>()
                )
                .to_string(),
            ),
        };
        let db = self.0.unchecked_transaction().map_err(unavailable)?;
        let through: u64 = db.query_row(
            "SELECT coalesce(max(through_sequence), 0) FROM mcp_inbox_gaps
             WHERE principal = ?1 AND (?2 IS NULL OR conversation IN (SELECT value FROM json_each(?2)))",
            params![principal, allowed], |row| row.get(0),
        ).map_err(unavailable)?;
        let mut events = Self::read_events(
            &db,
            "JOIN mcp_inbox i USING(sequence)
             WHERE i.principal = ?1 AND i.sequence > ?2
             AND (?3 IS NULL OR t.conversation IN (SELECT value FROM json_each(?3)))
             ORDER BY e.sequence LIMIT ?4",
            params![principal, after, allowed, limit + 1],
            device,
        )?;
        let has_more = events.len() > limit;
        events.truncate(limit);
        for event in &events {
            db.execute(
                "UPDATE mcp_inbox SET handled = 1 WHERE principal = ?1 AND sequence = ?2",
                params![principal, event.sequence],
            )
            .map_err(unavailable)?;
        }
        db.commit().map_err(unavailable)?;
        let gap = after < through;
        Ok(InboxPage {
            reference: INBOX_REF.into(),
            next_cursor: events
                .last()
                .map_or(after.max(through), |event| event.sequence)
                .to_string(),
            events,
            has_more,
            gap,
            earliest_cursor: gap.then(|| through.to_string()),
        })
    }

    pub(in crate::local::collaboration) fn wake_events(
        &self,
        device: &str,
        principal: &str,
        conversation: &str,
    ) -> Result<Vec<Event>> {
        Self::read_events(&self.0,
            "JOIN mcp_inbox i USING(sequence)
             JOIN mcp_subscriptions s ON s.turn = e.turn AND s.principal = i.principal
             WHERE i.principal = ?1 AND s.wake_conversation = ?2 AND s.enabled AND NOT i.handled
             AND (e.kind = 'finished' OR t.state = 'accepted' AND NOT EXISTS
                 (SELECT 1 FROM mcp_answers a WHERE a.turn = e.turn AND a.interaction = e.subject AND a.state IN ('answering', 'answered')))
             ORDER BY e.sequence",
            params![principal, conversation], device)
    }

    pub(in crate::local::collaboration) fn handle_wake(
        &self,
        principal: &str,
        sequence: u64,
        handled: bool,
    ) -> Result<()> {
        self.0
            .execute(
                "UPDATE mcp_inbox SET handled = ?3 WHERE principal = ?1 AND sequence = ?2",
                params![principal, sequence, handled],
            )
            .map_err(unavailable)?;
        Ok(())
    }

    fn read_events(
        db: &Connection,
        tail: &str,
        params: impl rusqlite::Params,
        device: &str,
    ) -> Result<Vec<Event>> {
        let mut statement = db
            .prepare(&format!(
            "SELECT e.sequence, e.turn, t.conversation, e.revision, e.kind, e.subject, e.recipient
             FROM mcp_events e JOIN mcp_turns t ON t.id = e.turn {tail}"
        ))
            .map_err(unavailable)?;
        let rows = statement
            .query_map(params, |row| {
                let sequence: u64 = row.get(0)?;
                let turn: String = row.get(1)?;
                let conversation: String = row.get(2)?;
                let kind: String = row.get(4)?;
                let subject: String = row.get(5)?;
                let kind = if kind == "input" {
                    EventKind::InputRequired {
                        interaction_ref: Reference::new(
                            device,
                            Object::Interaction {
                                conversation: conversation.clone(),
                                turn: turn.clone(),
                                interaction: subject,
                            },
                        )
                        .to_string(),
                        recipient: if row.get::<_, String>(6)? == "initiator" {
                            Recipient::Initiator
                        } else {
                            Recipient::Human
                        },
                    }
                } else {
                    EventKind::Finished {
                        terminal_state: match subject.as_str() {
                            "completed" => TerminalState::Completed,
                            "cancelled" => TerminalState::Cancelled,
                            _ => TerminalState::Failed,
                        },
                    }
                };
                Ok(Event {
                    event_id: format!("{device}:{sequence}"),
                    sequence,
                    turn_ref: Reference::new(
                        device,
                        Object::Turn {
                            conversation: conversation.clone(),
                            turn,
                        },
                    )
                    .to_string(),
                    conversation_ref: Reference::new(device, Object::Conversation(conversation))
                        .to_string(),
                    revision: row.get(3)?,
                    kind,
                })
            })
            .map_err(unavailable)?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(unavailable)
    }
}
