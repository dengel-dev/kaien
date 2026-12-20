CREATE TABLE IF NOT EXISTS job_schedules (
 id TEXT PRIMARY KEY, spec TEXT NOT NULL, enabled INTEGER NOT NULL,
 next_run_at TEXT, last_run_at TEXT, last_job_run_id TEXT, last_outcome TEXT,
 pending_due TEXT, retry_suppressed INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE IF NOT EXISTS job_schedule_occurrences (
 schedule_id TEXT NOT NULL REFERENCES job_schedules(id),
 scheduled_at TEXT NOT NULL, attempt INTEGER NOT NULL,
 job_run_id TEXT NOT NULL UNIQUE REFERENCES job_runs(id),
 PRIMARY KEY(schedule_id, scheduled_at, attempt)
);
