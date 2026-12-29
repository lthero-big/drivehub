-- RHEA-778: AI invocation usage logs, token accounting, cost estimation & budget enforcement.

CREATE TABLE IF NOT EXISTS ai_usage_logs (
    id                 INTEGER PRIMARY KEY AUTOINCREMENT,
    ts                 INTEGER NOT NULL,
    provider           TEXT NOT NULL,
    model              TEXT NOT NULL,
    task_type          TEXT NOT NULL,
    gallery_id         INTEGER,
    photo_rel          TEXT,
    input_tokens       INTEGER NOT NULL DEFAULT 0,
    output_tokens      INTEGER NOT NULL DEFAULT 0,
    total_tokens       INTEGER NOT NULL DEFAULT 0,
    image_count        INTEGER NOT NULL DEFAULT 0,
    latency_ms         INTEGER NOT NULL DEFAULT 0,
    estimated_cost_usd REAL NOT NULL DEFAULT 0.0,
    status             TEXT NOT NULL,
    error_msg          TEXT
);

CREATE INDEX IF NOT EXISTS ai_usage_logs_ts ON ai_usage_logs(ts DESC);
CREATE INDEX IF NOT EXISTS ai_usage_logs_gallery_id ON ai_usage_logs(gallery_id, ts DESC);
CREATE INDEX IF NOT EXISTS ai_usage_logs_model ON ai_usage_logs(model, ts DESC);
CREATE INDEX IF NOT EXISTS ai_usage_logs_status ON ai_usage_logs(status, ts DESC);
