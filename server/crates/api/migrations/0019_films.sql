-- RHEA-986: One-click film rendering engine, templates, and task queue.

CREATE TABLE IF NOT EXISTS film_templates (
    id              TEXT PRIMARY KEY,
    owner_id        INTEGER NOT NULL,
    name            TEXT NOT NULL,
    schema_version  INTEGER NOT NULL DEFAULT 1,
    definition_json TEXT NOT NULL,
    created_at      INTEGER NOT NULL,
    updated_at      INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS film_templates_owner_idx ON film_templates(owner_id, updated_at DESC);

CREATE TABLE IF NOT EXISTS film_jobs (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    owner_id        INTEGER NOT NULL,
    source_job_id   INTEGER,
    title           TEXT NOT NULL DEFAULT '',
    template_id     TEXT NOT NULL,
    music_id        TEXT NOT NULL,
    status          TEXT NOT NULL, -- queued | running | done | failed | cancelled
    stage           TEXT NOT NULL DEFAULT 'queued',
    progress        REAL NOT NULL DEFAULT 0.0,
    attempt_count   INTEGER NOT NULL DEFAULT 0,
    plan_json       TEXT NOT NULL,
    output_path     TEXT,
    output_size     INTEGER,
    duration_secs   REAL,
    width           INTEGER,
    height          INTEGER,
    fps             REAL,
    loudness_lufs   REAL,
    true_peak_dbtp  REAL,
    error_code      TEXT,
    error_message   TEXT,
    created_at      INTEGER NOT NULL,
    started_at      INTEGER,
    finished_at     INTEGER,
    updated_at      INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS film_jobs_owner_created_idx ON film_jobs(owner_id, created_at DESC);
CREATE INDEX IF NOT EXISTS film_jobs_status_id_idx ON film_jobs(status, id ASC);
