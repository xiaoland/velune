use super::*;

pub(in crate::local::collaboration) struct ResumePlan {
    pub due: i64,
    pub runtime: String,
    pub target: Vec<u8>,
    pub head: Vec<u8>,
}

pub(in crate::local::collaboration) struct Resume {
    pub source: String,
    pub conversation: String,
    pub plan: ResumePlan,
}

impl Ledger {
    pub(super) fn schedule_resume(db: &Connection, source: &str, plan: &ResumePlan) -> Result<()> {
        db.execute(
            "INSERT INTO mcp_resumes (source,due,runtime,target,head,status)
             VALUES (?1,?2,?3,?4,?5,'scheduled')",
            params![source, plan.due, plan.runtime, plan.target, plan.head],
        )
        .map_err(unavailable)?;
        Ok(())
    }

    pub(in crate::local::collaboration) fn next_resume(&self) -> Result<Option<Resume>> {
        self.0
            .query_row(
                "SELECT source,conversation,due,runtime,target,head FROM mcp_resumes
             JOIN mcp_turns ON id=source WHERE status='scheduled' ORDER BY due LIMIT 1",
                [],
                |row| {
                    Ok(Resume {
                        source: row.get(0)?,
                        conversation: row.get(1)?,
                        plan: ResumePlan {
                            due: row.get(2)?,
                            runtime: row.get(3)?,
                            target: row.get(4)?,
                            head: row.get(5)?,
                        },
                    })
                },
            )
            .optional()
            .map_err(unavailable)
    }

    pub(in crate::local::collaboration) fn resume_status(
        &self,
        source: &str,
    ) -> Result<Option<(i64, String, Option<String>)>> {
        self.0
            .query_row(
                "SELECT due,status,successor FROM mcp_resumes WHERE source=?1",
                [source],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()
            .map_err(unavailable)
    }

    pub(in crate::local::collaboration) fn describe_failure(
        &self,
        turn: &str,
        fact: &mut Value,
    ) -> Result<()> {
        let values = self
            .0
            .query_row(
                "SELECT error, diagnostics, resume_error FROM mcp_turn_failures WHERE turn=?1",
                [turn],
                |row| Ok([row.get::<_, Option<String>>(0)?, row.get(1)?, row.get(2)?]),
            )
            .optional()
            .map_err(unavailable)?;
        if let Some([error, diagnostics, resume_error]) = values {
            let parse = |s: String| serde_json::from_str::<Value>(&s).map_err(unavailable);
            if let Some(e) = error {
                fact["error"] = parse(e)?;
            }
            if let Some(d) = diagnostics {
                fact["diagnostics"] = parse(d)?;
            }
            if let Some(e) = resume_error {
                fact["auto_resume"]["error"] = parse(e)?;
            }
        }
        Ok(())
    }

    pub(in crate::local::collaboration) fn end_resume(
        &self,
        source: &str,
        error: Option<&Error>,
    ) -> Result<bool> {
        let db = self.0.unchecked_transaction().map_err(unavailable)?;
        let status = if error.is_some() {
            "skipped"
        } else {
            "cancelled"
        };
        if db
            .execute(
                "UPDATE mcp_resumes SET status=?2 WHERE source=?1 AND status='scheduled'",
                params![source, status],
            )
            .map_err(unavailable)?
            == 0
        {
            return Ok(false);
        }
        if let Some(error) = error {
            db.execute(
                "INSERT INTO mcp_turn_failures(turn, resume_error) VALUES (?1, ?2)
                 ON CONFLICT(turn) DO UPDATE SET resume_error=excluded.resume_error",
                params![source, json!(error).to_string()],
            )
            .map_err(unavailable)?;
        }
        db.commit().map_err(unavailable)?;
        Ok(true)
    }

    pub(in crate::local::collaboration) fn supersede_resumes(
        &self,
        conversation: &str,
    ) -> Result<bool> {
        self.0
            .execute(
                "UPDATE mcp_resumes SET status='superseded' WHERE status='scheduled'
             AND source IN (SELECT id FROM mcp_turns WHERE conversation=?1)",
                [conversation],
            )
            .map(|count| count > 0)
            .map_err(unavailable)
    }

    // Commit the sole successor before any prompt can reach the agent. Recovery
    // treats a lost acknowledgement as an open turn, never as another attempt.
    pub(in crate::local::collaboration) fn claim_resume(
        &self,
        source: &str,
        turn: &str,
        now: i64,
    ) -> Result<bool> {
        let db = self.0.unchecked_transaction().map_err(unavailable)?;
        if db
            .execute(
                "UPDATE mcp_resumes SET status='dispatched', successor=?2
             WHERE source=?1 AND status='scheduled' AND due<=?3",
                params![source, turn, now],
            )
            .map_err(unavailable)?
            == 0
        {
            return Ok(false);
        }
        db.execute(
            "INSERT INTO mcp_turns (id,conversation,principal,state)
             SELECT ?2,conversation,principal,'sending' FROM mcp_turns WHERE id=?1",
            params![source, turn],
        )
        .map_err(unavailable)?;
        db.execute(
            "INSERT INTO mcp_subscriptions (principal,turn,start_sequence,enabled,wake_conversation)
             SELECT s.principal,?2,?3,1,s.wake_conversation FROM mcp_subscriptions s
             JOIN mcp_turns t ON s.turn=t.id AND s.principal=t.principal WHERE t.id=?1 AND s.enabled",
            params![source,turn,Self::sequence(&db)?],
        ).map_err(unavailable)?;
        db.commit().map_err(unavailable)?;
        Ok(true)
    }
}
