CREATE TABLE IF NOT EXISTS job_secrets (
    job_name TEXT NOT NULL,
    name TEXT NOT NULL,
    encrypted_value TEXT NOT NULL,
    PRIMARY KEY (job_name, name)
);
CREATE TABLE IF NOT EXISTS job_run_secrets (
    run_id TEXT NOT NULL REFERENCES job_runs(id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    encrypted_value TEXT NOT NULL,
    PRIMARY KEY (run_id, name)
);
