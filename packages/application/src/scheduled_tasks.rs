use crate::{
    Error, ScheduledRun, ScheduledRunPhase, ScheduledTask, ScheduledTaskStatus,
    ScheduledTasksState, TurnOutcome,
};
use rusqlite::{Connection, OptionalExtension, params};
use std::{collections::BTreeMap, path::Path};
mod import;
mod migration;
mod schedule;
pub(crate) use import::{import_one, preview_import, verify_source};
pub(crate) use schedule::preview;

pub(crate) fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .min(i64::MAX as u128) as i64
}
#[track_caller]
fn db(error: impl std::fmt::Display + 'static) -> Error {
    Error::context("定时任务存储", error)
}
pub(crate) fn id() -> Result<String, Error> {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes).map_err(|error| db(error))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

pub(crate) fn next_occurrence(task: &ScheduledTask, after: i64) -> Result<Option<i64>, Error> {
    Ok(occurrences(&task.rrule, &task.time_zone, after, 1)?
        .into_iter()
        .next())
}

fn occurrences(raw: &str, time_zone: &str, after: i64, count: u16) -> Result<Vec<i64>, Error> {
    use chrono::{TimeZone, Utc};
    use rrule::RRuleSet;
    let zone = time_zone
        .parse::<chrono_tz::Tz>()
        .map_err(|_| Error::invalid("请选择有效的 IANA 时区，例如 Asia/Shanghai"))?;
    let at = Utc
        .timestamp_millis_opt(after)
        .single()
        .ok_or_else(|| Error::invalid("调度时间超出范围"))?
        .with_timezone(&zone);
    let raw = raw.trim().replace("\r\n", "\n");
    if raw.len() > 4096 {
        return Err(Error::invalid("定时规则过长"));
    }
    let rule = if raw.contains("DTSTART") {
        raw
    } else {
        let rule = raw.strip_prefix("RRULE:").unwrap_or(&raw);
        format!(
            "DTSTART;TZID={}:{}\nRRULE:{rule}",
            time_zone,
            at.format("%Y%m%dT%H%M%S")
        )
    };
    let at = at.with_timezone(&rrule::Tz::Tz(zone));
    let set = rule
        .parse::<RRuleSet>()
        .map_err(|e| Error::context("定时规则无效", e))?;
    if set.get_dt_start().timezone().name() != time_zone {
        return Err(Error::invalid(
            "规则 DTSTART 的时区与任务时区不一致，请一起修改",
        ));
    }
    let result = set.after(at + chrono::Duration::milliseconds(1)).all(count);
    if !result.dates.is_empty() {
        return Ok(result
            .dates
            .iter()
            .map(|date| date.timestamp_millis())
            .collect());
    }
    if result.limited {
        return Err(Error::invalid(
            "定时规则在有限搜索内没有下一次触发，请简化或修正规则",
        ));
    }
    Ok(vec![])
}

pub(crate) fn anchor(task: &mut ScheduledTask) -> Result<(), Error> {
    task.rrule = schedule::normalize(&task.rrule, &task.time_zone, now())?;
    Ok(())
}

pub(crate) enum DispatchReceipt {
    Admitted,
    WaitingForControl,
    Unconfirmed(String),
}

enum Trigger<'a> {
    Scheduled { next: Option<i64> },
    Manual { effect: Option<&'a str> },
}

enum RunUpdate {
    Dispatch(DispatchReceipt),
    Turn {
        outcome: TurnOutcome,
        work_pending: bool,
    },
}

pub(crate) struct Store {
    pub(crate) changes: crate::data_changes::DataChanges,
    connection: Connection,
    pending_updates: BTreeMap<String, RunUpdate>,
}
impl Store {
    pub(crate) fn open(home: &Path) -> Result<Self, Error> {
        let path = home.join("scheduled-tasks.sqlite3");
        let mut connection = Connection::open(&path).map_err(|error| db(error))?;
        connection
            .busy_timeout(std::time::Duration::from_secs(2))
            .map_err(|error| db(error))?;
        migration::prepare(&mut connection, home)?;
        connection
            .execute_batch("PRAGMA journal_mode=WAL;")
            .map_err(|error| db(error))?;
        let mut store = Self {
            changes: Default::default(),
            connection,
            pending_updates: BTreeMap::new(),
        };
        for mut run in store.active_runs()? {
            match run.phase {
                ScheduledRunPhase::Dispatching | ScheduledRunPhase::Running => {
                    Self::finalize_phase(
                        &mut run,
                        Some("上次退出时运行尚未结算；请查看会话，未自动重发"),
                    );
                }
                ScheduledRunPhase::Waiting => {
                    run.phase = ScheduledRunPhase::Skipped;
                    run.detail = Some("应用退出期间的待执行触发已跳过".into());
                }
                _ => continue,
            }
            store.put_run(&run)?;
        }
        for mut task in store.tasks()? {
            if task.status == ScheduledTaskStatus::Active {
                match next_occurrence(&task, now()) {
                    Ok(next) => task.next_run_at_unix_ms = next,
                    Err(e) => {
                        task.status = ScheduledTaskStatus::NeedsConfiguration;
                        task.revision += 1;
                        task.issue = Some(e.to_string());
                        task.next_run_at_unix_ms = None;
                    }
                }
                store.put_task(&task)?;
            }
        }
        Ok(store)
    }
    pub(crate) fn tasks(&self) -> Result<Vec<ScheduledTask>, Error> {
        let mut statement = self
            .connection
            .prepare("SELECT definition FROM tasks ORDER BY id")
            .map_err(|error| db(error))?;
        statement
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(|error| db(error))?
            .map(|row| Ok(serde_json::from_str(&row.map_err(|error| db(error))?)?))
            .collect()
    }
    #[cfg(test)]
    pub(crate) fn runs(&self) -> Result<Vec<ScheduledRun>, Error> {
        self.query_runs(
            "SELECT body FROM runs WHERE phase IN ('Waiting','Dispatching','Running') \
             OR id IN (SELECT id FROM runs ORDER BY due DESC,id DESC LIMIT 200) \
             ORDER BY due DESC,id DESC",
        )
    }
    pub(crate) fn active_runs(&self) -> Result<Vec<ScheduledRun>, Error> {
        self.query_runs(
            "SELECT body FROM runs WHERE phase IN ('Waiting','Dispatching','Running') \
             ORDER BY due DESC,id DESC",
        )
    }
    pub(crate) fn waiting_runs(&self) -> Result<Vec<ScheduledRun>, Error> {
        self.query_runs("SELECT body FROM runs WHERE phase='Waiting' ORDER BY due,rowid")
    }
    fn query_runs(&self, sql: &str) -> Result<Vec<ScheduledRun>, Error> {
        let mut statement = self.connection.prepare(sql).map_err(|error| db(error))?;
        statement
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(|error| db(error))?
            .map(|row| Ok(serde_json::from_str(&row.map_err(|error| db(error))?)?))
            .collect()
    }
    pub(crate) fn state(&self) -> Result<ScheduledTasksState, Error> {
        Ok(ScheduledTasksState {
            tasks: self.tasks()?,
            runs: self.query_runs("SELECT body FROM runs ORDER BY due DESC,id DESC LIMIT 200")?,
            ..Default::default()
        })
    }
    pub(crate) fn checked(&self, id: &str, revision: u64) -> Result<ScheduledTask, Error> {
        self.tasks()?
            .into_iter()
            .find(|task| task.id == id && task.revision == revision)
            .ok_or_else(|| Error::invalid("任务已修改或删除，请刷新后重试"))
    }
    pub(crate) fn save(&mut self, mut task: ScheduledTask) -> Result<ScheduledTask, Error> {
        if task.name.trim().is_empty()
            || task.prompt.trim().is_empty()
            || task.name.len() > 512
            || task.prompt.len() > 128 * 1024
        {
            return Err(Error::invalid("请填写任务名称和指令（指令最多 128 KiB）"));
        }
        if task.id.is_empty() {
            if self.tasks()?.len() >= 256 {
                return Err(Error::invalid("最多保存 256 个定时任务"));
            }
            task.id = id()?;
            task.revision = 1;
            task.source = None;
        } else {
            let current = self.checked(&task.id, task.revision)?;
            task.source = current.source;
            task.revision += 1;
        }
        task.issue = None;
        anchor(&mut task)?;
        let next = next_occurrence(&task, now())?;
        if task.status == ScheduledTaskStatus::Active {
            verify_source(&task)?;
            if task.source.as_ref().is_some_and(|s| !s.handover_confirmed) {
                return Err(Error::invalid(
                    "请先在原宿主暂停任务、处理在途运行，再确认交接",
                ));
            }
            if next.is_none() {
                return Err(Error::invalid("此规则已无未来触发时间"));
            }
        }
        task.next_run_at_unix_ms = if task.status == ScheduledTaskStatus::Active {
            next
        } else {
            None
        };
        self.put_task(&task)?;
        Ok(task)
    }
    pub(crate) fn put_task(&mut self, task: &ScheduledTask) -> Result<(), Error> {
        self.connection.execute("INSERT INTO tasks VALUES(?1,?2) ON CONFLICT(id) DO UPDATE SET definition=excluded.definition", params![task.id, serde_json::to_string(task)?]).map_err(|error| db(error))?;
        self.changes
            .publish(velune_application_api::DataTopic::ScheduledTasks);
        Ok(())
    }
    pub(crate) fn pause(&mut self, mut task: ScheduledTask) -> Result<(), Error> {
        task.status = ScheduledTaskStatus::Paused;
        task.next_run_at_unix_ms = None;
        task.revision += 1;
        self.put_task(&task)
    }
    pub(crate) fn delete(&mut self, task: &ScheduledTask) -> Result<(), Error> {
        self.connection
            .execute("DELETE FROM tasks WHERE id=?1", [&task.id])
            .map_err(|error| db(error))?;
        self.changes
            .publish(velune_application_api::DataTopic::ScheduledTasks);
        for mut run in self
            .active_runs()?
            .into_iter()
            .filter(|r| r.task_id == task.id && r.phase == ScheduledRunPhase::Waiting)
        {
            run.phase = ScheduledRunPhase::Skipped;
            run.detail = Some("任务已删除".into());
            self.put_run(&run)?;
        }
        Ok(())
    }
    pub(crate) fn run(&self, id: &str) -> Result<Option<ScheduledRun>, Error> {
        self.connection
            .query_row("SELECT body FROM runs WHERE id=?1", [id], |row| {
                row.get::<_, String>(0)
            })
            .optional()
            .map_err(|error| db(error))?
            .map(|body| serde_json::from_str(&body).map_err(|error| error.into()))
            .transpose()
    }

    pub(crate) fn note_turn_result(
        &mut self,
        id: String,
        outcome: TurnOutcome,
        work_pending: bool,
    ) {
        if let Err(error) = self.record_update(
            id,
            RunUpdate::Turn {
                outcome,
                work_pending,
            },
        ) {
            tracing::warn!(target: "velune_application", event="scheduled_run_settlement_failed", detail=%error);
        }
    }

    pub(crate) fn retry_run_updates(&mut self) {
        for (id, update) in std::mem::take(&mut self.pending_updates) {
            if let Err(error) = self.record_update(id, update) {
                tracing::warn!(target: "velune_application", event="scheduled_run_update_failed", detail=%error);
            }
        }
    }

    pub(crate) fn has_pending_updates(&self) -> bool {
        !self.pending_updates.is_empty()
    }

    pub(crate) fn has_pending_run_update(&self, id: &str) -> bool {
        self.pending_updates.contains_key(id)
    }

    fn record_update(&mut self, id: String, update: RunUpdate) -> Result<(), Error> {
        if matches!(update, RunUpdate::Dispatch(_))
            && matches!(self.pending_updates.get(&id), Some(RunUpdate::Turn { .. }))
        {
            return Ok(());
        }
        let result = self.persist_update(&id, &update);
        if result.is_ok() {
            self.pending_updates.remove(&id);
        } else {
            self.pending_updates.insert(id, update);
        }
        result
    }

    fn persist_update(&mut self, id: &str, update: &RunUpdate) -> Result<(), Error> {
        let Some(mut run) = self.run(id)? else {
            return Ok(());
        };
        match update {
            RunUpdate::Dispatch(receipt) => {
                if run.turn_outcome.is_some() {
                    return Ok(());
                }
                let (phase, detail) = match receipt {
                    DispatchReceipt::Admitted => (ScheduledRunPhase::Running, None),
                    DispatchReceipt::WaitingForControl => (
                        ScheduledRunPhase::Waiting,
                        Some("等待外部客户端释放控制权；尚未发送".into()),
                    ),
                    DispatchReceipt::Unconfirmed(detail) => {
                        (ScheduledRunPhase::OutcomeUnknown, Some(detail.clone()))
                    }
                };
                if run.phase == phase && run.detail == detail {
                    return Ok(());
                }
                run.phase = phase;
                run.detail = detail;
            }
            RunUpdate::Turn {
                outcome,
                work_pending,
            } => {
                run.turn_outcome = Some(*outcome);
                if *outcome == TurnOutcome::Cancelled {
                    run.detail = Some("运行已由用户停止".into());
                }
                if *work_pending {
                    run.phase = ScheduledRunPhase::Running;
                } else {
                    Self::finalize_phase(&mut run, None);
                }
            }
        }
        self.put_run(&run)
    }

    fn finalize_phase(run: &mut ScheduledRun, unknown_detail: Option<&str>) {
        run.phase = match run.turn_outcome {
            Some(TurnOutcome::Completed) => ScheduledRunPhase::Completed,
            Some(TurnOutcome::Failed | TurnOutcome::Cancelled) => ScheduledRunPhase::Failed,
            None => {
                if let Some(detail) = unknown_detail {
                    run.detail = Some(detail.into());
                }
                ScheduledRunPhase::OutcomeUnknown
            }
        };
    }

    pub(crate) fn settle_inactive_run(
        &mut self,
        run: &mut ScheduledRun,
        unknown_detail: Option<&str>,
    ) -> Result<(), Error> {
        Self::finalize_phase(run, unknown_detail);
        self.put_run(run)
    }

    pub(crate) fn put_dispatch_result(
        &mut self,
        id: &str,
        receipt: DispatchReceipt,
    ) -> Result<(), Error> {
        self.record_update(id.to_owned(), RunUpdate::Dispatch(receipt))
    }

    pub(crate) fn put_run(&mut self, run: &ScheduledRun) -> Result<(), Error> {
        self.connection
            .execute(
                "UPDATE runs SET phase=?2,body=?3 WHERE id=?1",
                params![
                    run.id,
                    format!("{:?}", run.phase),
                    serde_json::to_string(run)?
                ],
            )
            .map_err(|error| db(error))?;
        self.changes
            .publish(velune_application_api::DataTopic::ScheduledTasks);
        Ok(())
    }
    pub(crate) fn claim_due(
        &mut self,
        task: &ScheduledTask,
        due: i64,
        next: Option<i64>,
    ) -> Result<(), Error> {
        let runs = self.query_runs(
            "SELECT body FROM runs WHERE phase IN ('Waiting','Dispatching','Running') \
             AND slot NOT LIKE 'manual:%'",
        )?;
        let executing = runs
            .iter()
            .filter(|run| {
                run.task_id == task.id
                    && matches!(
                        run.phase,
                        ScheduledRunPhase::Dispatching | ScheduledRunPhase::Running
                    )
            })
            .map(|run| run.due_at_unix_ms)
            .collect::<std::collections::BTreeSet<_>>();
        let queued = runs.iter().any(|run| {
            run.task_id == task.id
                && run.phase == ScheduledRunPhase::Waiting
                && !executing.contains(&run.due_at_unix_ms)
        });
        if queued {
            let mut task = task.clone();
            task.next_run_at_unix_ms = next;
            self.put_task(&task)
        } else {
            self.claim(task, due, next).map(|_| ())
        }
    }
    pub(crate) fn manual_runs(
        &self,
        task_id: &str,
        effect: &str,
    ) -> Result<Vec<ScheduledRun>, Error> {
        let mut runs = Vec::new();
        for slot in 0..32 {
            let Some(run) = self.run(&manual_run_id(effect, slot))? else {
                break;
            };
            if run.task_id != task_id {
                return Err(Error::invalid("定时任务运行身份不匹配"));
            }
            runs.push(run);
        }
        Ok(runs)
    }

    pub(crate) fn claim(
        &mut self,
        task: &ScheduledTask,
        due: i64,
        next: Option<i64>,
    ) -> Result<Vec<ScheduledRun>, Error> {
        self.claim_runs(task, due, Trigger::Scheduled { next })
    }

    pub(crate) fn claim_manual(
        &mut self,
        task: &ScheduledTask,
        due: i64,
        effect: Option<&str>,
    ) -> Result<Vec<ScheduledRun>, Error> {
        if let Some(effect) = effect {
            let runs = self.manual_runs(&task.id, effect)?;
            if !runs.is_empty() {
                return Ok(runs);
            }
        }
        self.claim_runs(task, due, Trigger::Manual { effect })
    }

    fn claim_runs(
        &mut self,
        task: &ScheduledTask,
        due: i64,
        trigger: Trigger<'_>,
    ) -> Result<Vec<ScheduledRun>, Error> {
        let cwds = match &task.target {
            crate::ScheduledTarget::NewConversation {
                working_directories,
                ..
            } if !working_directories.is_empty() => {
                working_directories.iter().cloned().map(Some).collect()
            }
            _ => vec![None],
        };
        let transaction = self.connection.transaction().map_err(|error| db(error))?;
        let mut claimed = Vec::with_capacity(cwds.len());
        for (slot, cwd) in cwds.into_iter().enumerate() {
            let run = ScheduledRun {
                id: match trigger {
                    Trigger::Manual {
                        effect: Some(effect),
                    } => manual_run_id(effect, slot),
                    _ => id()?,
                },
                task_id: task.id.clone(),
                definition_revision: task.revision,
                due_at_unix_ms: due,
                phase: ScheduledRunPhase::Waiting,
                turn_outcome: None,
                cwd: cwd.clone(),
                runtime_id: task.target.runtime_id().into(),
                conversation_id: None,
                detail: None,
            };
            let slot = match trigger {
                Trigger::Scheduled { .. } => cwd.unwrap_or_default(),
                Trigger::Manual { .. } => format!("manual:{}", run.id),
            };
            let inserted = transaction
                .execute(
                    "INSERT INTO runs VALUES(?1,?2,?3,?4,'Waiting',?5) \
                     ON CONFLICT(task_id,due,slot) DO NOTHING",
                    params![run.id, task.id, due, slot, serde_json::to_string(&run)?],
                )
                .map_err(|error| db(error))?;
            if inserted == 1 {
                claimed.push(run);
            }
        }
        if let Trigger::Scheduled { next } = trigger {
            let mut task = task.clone();
            task.next_run_at_unix_ms = next;
            transaction
                .execute(
                    "UPDATE tasks SET definition=?2 WHERE id=?1",
                    params![task.id, serde_json::to_string(&task)?],
                )
                .map_err(|error| db(error))?;
        }
        transaction.commit().map_err(|error| db(error))?;
        self.changes
            .publish(velune_application_api::DataTopic::ScheduledTasks);
        Ok(claimed)
    }
}

fn manual_run_id(effect: &str, slot: usize) -> String {
    format!("{effect}-{slot}")
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod source_database_tests {
    use super::*;
    #[test]
    fn file_pause_does_not_hide_running_old_host() {
        let home = std::env::temp_dir().join(format!("velune-host-state-{}", id().unwrap()));
        let source_dir = home.join("automations/task");
        std::fs::create_dir_all(&source_dir).unwrap();
        let path = source_dir.join("automation.toml");
        std::fs::write(&path,"version=1\nid='synthetic'\nname='合成任务'\nprompt='不执行模型'\nstatus='PAUSED'\nrrule='FREQ=DAILY'\n").unwrap();
        std::fs::create_dir(home.join("sqlite")).unwrap();
        let connection = Connection::open(home.join("sqlite/codex.db")).unwrap();
        connection.execute_batch("CREATE TABLE automations(id TEXT,status TEXT,next_run_at INTEGER);CREATE TABLE automation_runs(automation_id TEXT,status TEXT);INSERT INTO automations VALUES('synthetic','ACTIVE',NULL);").unwrap();
        let task = import_one(&path, "synthetic", "Asia/Shanghai").unwrap();
        assert!(verify_source(&task).is_err());
        connection.execute_batch("UPDATE automations SET status='PAUSED';INSERT INTO automation_runs VALUES('synthetic','IN_PROGRESS');").unwrap();
        assert!(verify_source(&task).is_err());
        connection
            .execute_batch("UPDATE automation_runs SET status='PENDING_REVIEW';")
            .unwrap();
        assert!(verify_source(&task).is_ok());
        drop(connection);
        std::fs::remove_dir_all(home).unwrap();
    }
}
