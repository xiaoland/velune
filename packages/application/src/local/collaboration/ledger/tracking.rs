use super::*;

pub(in crate::local::collaboration) struct Observer {
    pub id: String,
    pub turn: String,
    pub conversation: String,
    pub created: i64,
    pub updated: i64,
    pub status: String,
    pub question: Option<String>,
    pub terminal: Option<Value>,
}

impl Observer {
    pub const TTL_MS: i64 = 24 * 60 * 60 * 1000;
}

impl Ledger {
    pub(super) fn expire_observers(&self, now: i64) -> Result<()> {
        self.0
            .execute(
                "DELETE FROM mcp_observers WHERE created <= ?1",
                [now - Observer::TTL_MS],
            )
            .map(|_| ())
            .map_err(unavailable)
    }

    pub(in crate::local::collaboration) fn observe(
        &self,
        principal: &str,
        turn: &str,
        inline: bool,
        now: i64,
    ) -> Result<Observer> {
        self.expire_observers(now)?;
        let id = identity()?;
        self.0
            .execute(
                "INSERT INTO mcp_observers(id,principal,turn,created,updated,inline,status)
             VALUES (?1,?2,?3,?4,?4,?5,'working')",
                params![id, principal, turn, now, inline],
            )
            .map_err(unavailable)?;
        self.observer(principal, &id, inline, now)
    }

    pub(in crate::local::collaboration) fn observer(
        &self,
        principal: &str,
        id: &str,
        inline: bool,
        now: i64,
    ) -> Result<Observer> {
        self.0
            .query_row(
                "SELECT turn,conversation,created,updated,status,question,terminal
             FROM mcp_observers o JOIN mcp_turns t ON o.turn=t.id
             WHERE o.id=?1 AND o.principal=?2 AND inline=?3 AND created>?4",
                params![id, principal, inline, now - Observer::TTL_MS],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                        row.get(5)?,
                        row.get::<_, Option<String>>(6)?,
                    ))
                },
            )
            .optional()
            .map_err(unavailable)?
            .map(
                |(turn, conversation, created, updated, status, question, terminal)| {
                    Ok(Observer {
                        id: id.into(),
                        turn,
                        conversation,
                        created,
                        updated,
                        status,
                        question,
                        terminal: terminal
                            .map(|s| serde_json::from_str(&s))
                            .transpose()
                            .map_err(unavailable)?,
                    })
                },
            )
            .unwrap_or_else(|| Err(Error::new(Code::NotFound, "找不到跟踪记录或已过期")))
    }

    pub(in crate::local::collaboration) fn save_observer(&self, item: &Observer) -> Result<()> {
        self.0
            .execute(
                "UPDATE mcp_observers SET updated=?2,status=?3,question=?4,terminal=?5 WHERE id=?1",
                params![
                    item.id,
                    item.updated,
                    item.status,
                    item.question,
                    item.terminal.as_ref().map(Value::to_string)
                ],
            )
            .map(|_| ())
            .map_err(unavailable)
    }
}
