use crate::{jobs::insert_job_plan, remote_jobs::check_pinned_placement, StateStore};
use anyhow::{ensure, Context, Result};
use chrono::{DateTime, Duration, NaiveDate, NaiveTime, Utc};
use jiff::{
    tz::{AmbiguousOffset, TimeZone},
    Timestamp,
};
use kaien_config::jobs::JobSpec;
use rusqlite::{params, Connection, OptionalExtension, Row, TransactionBehavior};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ScheduleSpec {
    pub name: String,
    pub job: JobSpec,
    pub cadence: ScheduleCadence,
    pub missed: MissedPolicy,
    pub overlap: OverlapPolicy,
    pub retry_limit: u8,
    pub retry_backoff_secs: u32,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ScheduleCadence {
    Interval {
        seconds: u32,
    },
    Daily {
        hour: u32,
        minute: u32,
        timezone: String,
    },
}
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum MissedPolicy {
    Skip,
    CatchUpOne,
}
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum OverlapPolicy {
    Skip,
    QueueOne,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Schedule {
    pub id: Uuid,
    pub spec: ScheduleSpec,
    pub enabled: bool,
    pub next_run_at: Option<DateTime<Utc>>,
    pub last_run_at: Option<DateTime<Utc>>,
    pub last_job_run_id: Option<Uuid>,
    pub last_outcome: Option<String>,
    pub pending_due: Option<DateTime<Utc>>,
}
impl ScheduleSpec {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            !self.name.trim().is_empty() && self.name.len() <= 128,
            "Invalid schedule name"
        );
        self.job.validate()?;
        ensure!(
            self.retry_limit <= 3 && (1..=86400).contains(&self.retry_backoff_secs),
            "Invalid retry settings"
        );
        match &self.cadence {
            ScheduleCadence::Interval { seconds } => {
                ensure!((60..=31_536_000).contains(seconds), "Invalid interval")
            }
            ScheduleCadence::Daily {
                hour,
                minute,
                timezone,
            } => {
                NaiveTime::from_hms_opt(*hour, *minute, 0).context("Invalid daily time")?;
                TimeZone::get(timezone).context("Invalid IANA timezone")?;
            }
        }
        Ok(())
    }
    /// Strictly after the given instant. Folds use the earlier instant and
    /// gaps are skipped.
    pub fn next_after(&self, after: DateTime<Utc>) -> Result<DateTime<Utc>> {
        match &self.cadence {
            ScheduleCadence::Interval { seconds } => after
                .checked_add_signed(Duration::seconds(i64::from(*seconds)))
                .context("Schedule time overflow"),
            ScheduleCadence::Daily {
                hour,
                minute,
                timezone,
            } => {
                let tz = TimeZone::get(timezone)?;
                let mut date = local_date(&tz, after)?;
                for _ in 0..370 {
                    if let Some(t) = daily_at(&tz, date, *hour, *minute)? {
                        if t > after {
                            return Ok(t);
                        }
                    }
                    date = date.succ_opt().context("Schedule date overflow")?;
                }
                anyhow::bail!("No daily occurrence found")
            }
        }
    }
    fn latest_due(&self, first: DateTime<Utc>, now: DateTime<Utc>) -> Result<DateTime<Utc>> {
        match &self.cadence {
            ScheduleCadence::Interval { seconds } => {
                let n = (now - first).num_seconds() / i64::from(*seconds);
                first
                    .checked_add_signed(Duration::seconds(n * i64::from(*seconds)))
                    .context("Schedule time overflow")
            }
            ScheduleCadence::Daily {
                hour,
                minute,
                timezone,
            } => {
                let tz = TimeZone::get(timezone)?;
                let mut date = local_date(&tz, now)?;
                for _ in 0..370 {
                    if let Some(t) = daily_at(&tz, date, *hour, *minute)? {
                        if t <= now && t >= first {
                            return Ok(t);
                        }
                    }
                    date = date.pred_opt().context("Schedule date overflow")?;
                }
                Ok(first)
            }
        }
    }
}
fn local_date(tz: &TimeZone, at: DateTime<Utc>) -> Result<NaiveDate> {
    let ts = Timestamp::from_second(at.timestamp())?;
    Ok(tz.to_datetime(ts).date().to_string().parse()?)
}
fn daily_at(
    tz: &TimeZone,
    date: NaiveDate,
    hour: u32,
    minute: u32,
) -> Result<Option<DateTime<Utc>>> {
    NaiveTime::from_hms_opt(hour, minute, 0).context("Invalid daily time")?;
    let dt: jiff::civil::DateTime = format!("{date}T{hour:02}:{minute:02}:00").parse()?;
    let ambiguous = tz.to_ambiguous_timestamp(dt);
    if matches!(ambiguous.offset(), AmbiguousOffset::Gap { .. }) {
        return Ok(None);
    }
    let seconds = ambiguous.earlier()?.as_second();
    Ok(Some(
        DateTime::from_timestamp(seconds, 0).context("Schedule time overflow")?,
    ))
}

type LatestOccurrence = (String, u8, String, Option<i64>, Option<String>);
const SELECT: &str = "SELECT id,spec,enabled,next_run_at,last_run_at,last_job_run_id,last_outcome,pending_due FROM job_schedules";
fn parse_time(s: Option<String>) -> Result<Option<DateTime<Utc>>> {
    s.map(|s| Ok(DateTime::parse_from_rfc3339(&s)?.with_timezone(&Utc)))
        .transpose()
}
fn decode(row: &Row<'_>) -> Result<Schedule> {
    let id: String = row.get(0)?;
    let spec: String = row.get(1)?;
    let job: Option<String> = row.get(5)?;
    Ok(Schedule {
        id: Uuid::parse_str(&id)?,
        spec: serde_json::from_str(&spec)?,
        enabled: row.get(2)?,
        next_run_at: parse_time(row.get(3)?)?,
        last_run_at: parse_time(row.get(4)?)?,
        last_job_run_id: job.map(|s| Uuid::parse_str(&s)).transpose()?,
        last_outcome: row.get(6)?,
        pending_due: parse_time(row.get(7)?)?,
    })
}
fn get(conn: &Connection, id: Uuid) -> Result<Option<Schedule>> {
    let mut stmt = conn.prepare(&format!("{SELECT} WHERE id=?1"))?;
    let mut rows = stmt.query([id.to_string()])?;
    rows.next()?.map(decode).transpose()
}
fn create_occurrence(
    conn: &Connection,
    schedule: &Schedule,
    due: DateTime<Utc>,
    attempt: u8,
    now: DateTime<Utc>,
) -> Result<()> {
    let job_id = Uuid::new_v4();
    insert_job_plan(conn, &schedule.spec.job, job_id, now)?;
    conn.execute("INSERT INTO job_schedule_occurrences(schedule_id,scheduled_at,attempt,job_run_id) VALUES(?1,?2,?3,?4)",
        params![schedule.id.to_string(),due.to_rfc3339(),attempt,job_id.to_string()])?;
    conn.execute("UPDATE job_schedules SET last_run_at=?2,last_job_run_id=?3,last_outcome='planned',retry_suppressed=0 WHERE id=?1",
        params![schedule.id.to_string(),due.to_rfc3339(),job_id.to_string()])?;
    Ok(())
}
impl StateStore {
    pub fn create_job_schedule(
        &self,
        spec: &ScheduleSpec,
        _now: DateTime<Utc>,
    ) -> Result<Schedule> {
        spec.validate()?;
        self.check_job_placement(&spec.job)?;
        let id = Uuid::new_v4();
        let conn = self.pool.get()?;
        conn.execute(
            "INSERT INTO job_schedules(id,spec,enabled) VALUES(?1,?2,0)",
            params![id.to_string(), serde_json::to_string(spec)?],
        )?;
        get(&conn, id)?.context("Schedule missing after insert")
    }
    pub fn get_job_schedule(&self, id: Uuid) -> Result<Option<Schedule>> {
        get(&*self.pool.get()?, id)
    }
    pub fn list_job_schedules(&self) -> Result<Vec<Schedule>> {
        let conn = self.pool.get()?;
        let mut stmt = conn.prepare(&format!("{SELECT} ORDER BY id"))?;
        let mut rows = stmt.query([])?;
        let mut result = Vec::new();
        while let Some(row) = rows.next()? {
            result.push(decode(row)?);
        }
        Ok(result)
    }
    pub fn set_job_schedule_enabled(
        &self,
        id: Uuid,
        enabled: bool,
        now: DateTime<Utc>,
    ) -> Result<Option<Schedule>> {
        let mut conn = self.pool.get()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let Some(s) = get(&tx, id)? else {
            return Ok(None);
        };
        if s.enabled != enabled {
            let next = if enabled {
                check_pinned_placement(&tx, &s.spec.job)?;
                Some(s.spec.next_after(now)?.to_rfc3339())
            } else {
                None
            };
            tx.execute(
                "UPDATE job_schedules SET enabled=?2,next_run_at=?3,pending_due=NULL WHERE id=?1",
                params![id.to_string(), enabled, next],
            )?;
            if !enabled {
                tx.execute(
                    "UPDATE job_schedules SET retry_suppressed=1 WHERE id=?1",
                    [id.to_string()],
                )?;
                tx.execute("UPDATE job_runs SET status='cancelled',finished_at=?2,message='Schedule paused' WHERE status='planned' AND id IN (SELECT job_run_id FROM job_schedule_occurrences WHERE schedule_id=?1)",params![id.to_string(),now.to_rfc3339()])?;
            }
        }
        let result = get(&tx, id)?;
        tx.commit()?;
        Ok(result)
    }
    pub fn tick_job_schedules(&self, now: DateTime<Utc>) -> Result<Vec<Uuid>> {
        let mut conn = self.pool.get()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let schedules = {
            let mut stmt = tx.prepare(&format!("{SELECT} WHERE enabled=1 ORDER BY id"))?;
            let mut rows = stmt.query([])?;
            let mut result = Vec::new();
            while let Some(row) = rows.next()? {
                result.push(decode(row)?);
            }
            result
        };
        let mut ready = Vec::new();
        for s in schedules {
            s.spec.validate()?;
            // Only a known failed process exit is eligible for retry. A lost
            // process, timeout, cancellation or start failure is never retried.
            let latest: Option<LatestOccurrence> = tx.query_row(
                "SELECT o.scheduled_at,o.attempt,j.status,j.exit_code,j.finished_at FROM job_schedule_occurrences o JOIN job_runs j ON j.id=o.job_run_id WHERE o.schedule_id=?1 ORDER BY o.rowid DESC LIMIT 1",
                [s.id.to_string()], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?))).optional()?;
            let retry_suppressed: bool = tx.query_row(
                "SELECT retry_suppressed FROM job_schedules WHERE id=?1",
                [s.id.to_string()],
                |r| r.get(0),
            )?;
            let mut busy = false;
            if let Some((due, attempt, status, code, finished)) = latest {
                tx.execute(
                    "UPDATE job_schedules SET last_outcome=?2 WHERE id=?1",
                    params![s.id.to_string(), status],
                )?;
                busy = matches!(
                    status.as_str(),
                    "planned" | "starting" | "running" | "stopping" | "unknown"
                );
                if !retry_suppressed
                    && status == "failed"
                    && code.is_some_and(|c| c != 0)
                    && attempt < s.spec.retry_limit
                {
                    if let Some(finished) = parse_time(finished)? {
                        let due_retry = finished
                            .checked_add_signed(Duration::seconds(i64::from(
                                s.spec.retry_backoff_secs,
                            )))
                            .context("Retry time overflow")?;
                        if now < due_retry {
                            // Reserve the occurrence during backoff.
                            busy = true;
                        } else {
                            let due = parse_time(Some(due))?.context("Missing occurrence time")?;
                            create_occurrence(&tx, &s, due, attempt + 1, now)?;
                            busy = true;
                        }
                    }
                }
            }
            if !busy {
                if let Some(due) = s.pending_due {
                    create_occurrence(&tx, &s, due, 0, now)?;
                    tx.execute(
                        "UPDATE job_schedules SET pending_due=NULL WHERE id=?1",
                        [s.id.to_string()],
                    )?;
                    busy = true;
                }
            }
            if let Some(due) = s.next_run_at.filter(|t| *t <= now) {
                let latest_due = s.spec.latest_due(due, now)?;
                let next = s.spec.next_after(latest_due)?;
                tx.execute(
                    "UPDATE job_schedules SET next_run_at=?2 WHERE id=?1",
                    params![s.id.to_string(), next.to_rfc3339()],
                )?;
                // Skip stale occurrences after downtime. A short grace allows
                // normal scheduler polling delays.
                let stale = now.signed_duration_since(due) > Duration::seconds(60);
                let skip = s.spec.missed == MissedPolicy::Skip && stale;
                if !skip {
                    if busy {
                        if s.spec.overlap == OverlapPolicy::QueueOne && s.pending_due.is_none() {
                            tx.execute(
                                "UPDATE job_schedules SET pending_due=?2 WHERE id=?1",
                                params![s.id.to_string(), latest_due.to_rfc3339()],
                            )?;
                        }
                    } else {
                        create_occurrence(&tx, &s, latest_due, 0, now)?;
                    }
                }
            }
            let mut stmt = tx.prepare("SELECT j.id FROM job_schedule_occurrences o JOIN job_runs j ON j.id=o.job_run_id WHERE o.schedule_id=?1 AND j.status='planned' ORDER BY o.rowid")?;
            let rows = stmt.query_map([s.id.to_string()], |r| r.get::<_, String>(0))?;
            for row in rows {
                ready.push(Uuid::parse_str(&row?)?);
            }
        }
        tx.commit()?;
        Ok(ready)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kaien_config::jobs::{JobLimits, JobNetwork};
    fn time(s: &str) -> DateTime<Utc> {
        s.parse().unwrap()
    }
    fn spec() -> ScheduleSpec {
        ScheduleSpec {
            name: "test".into(),
            job: JobSpec {
                placement: None,
                name: "agent".into(),
                image: format!("registry.example.com/agent@sha256:{}", "a".repeat(64)),
                command: vec!["run".into()],
                secrets: vec![],
                volumes: vec![],
                limits: JobLimits {
                    memory_mb: 128,
                    cpu_millis: 1000,
                    pids: 32,
                },
                timeout_secs: 60,
                network: JobNetwork::None,
            },
            cadence: ScheduleCadence::Interval { seconds: 60 },
            missed: MissedPolicy::CatchUpOne,
            overlap: OverlapPolicy::QueueOne,
            retry_limit: 1,
            retry_backoff_secs: 10,
        }
    }
    #[test]
    fn daily_dst() {
        let mut s = spec();
        s.cadence = ScheduleCadence::Daily {
            hour: 2,
            minute: 30,
            timezone: "Europe/Berlin".into(),
        };
        assert_eq!(
            s.next_after(time("2026-03-28T02:00:00Z")).unwrap(),
            time("2026-03-30T00:30:00Z")
        );
        assert_eq!(
            s.next_after(time("2026-10-24T23:00:00Z")).unwrap(),
            time("2026-10-25T00:30:00Z")
        );
        assert_eq!(
            s.next_after(time("2026-10-25T00:45:00Z")).unwrap(),
            time("2026-10-26T01:30:00Z")
        );
    }
    #[test]
    fn durable_tick_pause_and_queue() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.db");
        let store = StateStore::open(&path).unwrap();
        let t = time("2026-01-01T00:00:00Z");
        let s = store.create_job_schedule(&spec(), t).unwrap();
        assert!(!s.enabled);
        store.set_job_schedule_enabled(s.id, true, t).unwrap();
        let first = store.tick_job_schedules(t + Duration::seconds(60)).unwrap();
        assert_eq!(first.len(), 1);
        assert!(store.claim_job_run(first[0]).unwrap());
        assert!(store
            .tick_job_schedules(t + Duration::seconds(120))
            .unwrap()
            .is_empty());
        assert!(store
            .get_job_schedule(s.id)
            .unwrap()
            .unwrap()
            .pending_due
            .is_some());
        drop(store);
        let store = StateStore::open(&path).unwrap();
        store
            .finish_job_run(
                first[0],
                crate::jobs::JobStatus::Starting,
                crate::jobs::JobStatus::Interrupted,
                None,
                None,
                "",
            )
            .unwrap();
        let queued = store
            .tick_job_schedules(t + Duration::seconds(121))
            .unwrap();
        assert_eq!(queued.len(), 1);
        assert_eq!(
            store
                .tick_job_schedules(t + Duration::seconds(121))
                .unwrap(),
            queued
        );
        store
            .set_job_schedule_enabled(s.id, false, t + Duration::seconds(122))
            .unwrap();
        assert!(store
            .tick_job_schedules(t + Duration::seconds(300))
            .unwrap()
            .is_empty());
        assert_eq!(
            store.get_job_run(queued[0]).unwrap().unwrap().status,
            crate::jobs::JobStatus::Cancelled
        );
    }
    #[test]
    fn missed_and_validation() {
        let dir = tempfile::tempdir().unwrap();
        let store = StateStore::open(dir.path().join("state.db")).unwrap();
        let t = time("2026-01-01T00:00:00Z");
        let mut s = spec();
        s.missed = MissedPolicy::Skip;
        let id = store.create_job_schedule(&s, t).unwrap().id;
        store.set_job_schedule_enabled(id, true, t).unwrap();
        assert!(store
            .tick_job_schedules(t + Duration::seconds(151))
            .unwrap()
            .is_empty());
        assert_eq!(
            store.get_job_schedule(id).unwrap().unwrap().next_run_at,
            Some(t + Duration::seconds(180))
        );
        s.cadence = ScheduleCadence::Interval { seconds: 0 };
        assert!(s.validate().is_err());
    }
    #[test]
    fn only_observed_nonzero_failure_retries() {
        let dir = tempfile::tempdir().unwrap();
        let store = StateStore::open(dir.path().join("state.db")).unwrap();
        let t = time("2026-01-01T00:00:00Z");
        let id = store.create_job_schedule(&spec(), t).unwrap().id;
        store.set_job_schedule_enabled(id, true, t).unwrap();
        let run = store.tick_job_schedules(t + Duration::seconds(60)).unwrap()[0];
        assert!(store.claim_job_run(run).unwrap());
        assert!(store.mark_job_running(run, "container").unwrap());
        assert!(store
            .finish_job_run(
                run,
                crate::jobs::JobStatus::Running,
                crate::jobs::JobStatus::Failed,
                Some(2),
                None,
                ""
            )
            .unwrap());
        store
            .pool
            .get()
            .unwrap()
            .execute(
                "UPDATE job_runs SET finished_at=?2 WHERE id=?1",
                params![run.to_string(), (t + Duration::seconds(61)).to_rfc3339()],
            )
            .unwrap();
        assert!(store
            .tick_job_schedules(t + Duration::seconds(70))
            .unwrap()
            .is_empty());
        let retry = store.tick_job_schedules(t + Duration::seconds(71)).unwrap();
        assert_eq!(retry.len(), 1);
        assert_ne!(retry[0], run);
        assert_eq!(
            store.tick_job_schedules(t + Duration::seconds(72)).unwrap(),
            retry
        );
    }
}
