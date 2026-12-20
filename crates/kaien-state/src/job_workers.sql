CREATE TABLE IF NOT EXISTS job_workers (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL UNIQUE,
    spec TEXT NOT NULL,
    previous_spec TEXT,
    enabled INTEGER NOT NULL DEFAULT 0,
    generation INTEGER NOT NULL DEFAULT 1,
    current_run_id TEXT REFERENCES job_runs(id),
    restart_count INTEGER NOT NULL DEFAULT 0,
    last_heartbeat_at TEXT,
    last_error TEXT,
    retry_at TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS worker_attempts (
    run_id TEXT PRIMARY KEY REFERENCES job_runs(id),
    worker_id TEXT NOT NULL REFERENCES job_workers(id),
    generation INTEGER NOT NULL,
    attempt INTEGER NOT NULL,
    UNIQUE(worker_id,generation,attempt)
);
CREATE INDEX IF NOT EXISTS job_workers_enabled_idx ON job_workers(enabled);
CREATE INDEX IF NOT EXISTS job_workers_current_idx ON job_workers(current_run_id);
