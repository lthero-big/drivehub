-- RHEA-987: One-click film AI music composition ledger & idempotency tracking.

CREATE TABLE IF NOT EXISTS film_music_compositions (
    id                 INTEGER PRIMARY KEY AUTOINCREMENT,
    track_id           TEXT NOT NULL UNIQUE,
    owner_id           INTEGER NOT NULL,
    idempotency_key    TEXT NOT NULL,
    film_job_id        INTEGER,
    template_id        TEXT NOT NULL,
    status             TEXT NOT NULL, -- pending | done | fallback | failed
    provider           TEXT NOT NULL,
    model              TEXT NOT NULL,
    prompt             TEXT NOT NULL,
    cost_usd           REAL NOT NULL DEFAULT 0.0,
    charged            INTEGER NOT NULL DEFAULT 0,
    audio_file         TEXT,
    detected_bpm       REAL,
    alignment_ok       INTEGER NOT NULL DEFAULT 0,
    fallback_music_id  TEXT,
    notice             TEXT,
    error_message      TEXT,
    created_at         INTEGER NOT NULL,
    updated_at         INTEGER NOT NULL,
    UNIQUE(owner_id, idempotency_key)
);

CREATE INDEX IF NOT EXISTS film_music_comp_owner_idx ON film_music_compositions(owner_id, created_at DESC);
