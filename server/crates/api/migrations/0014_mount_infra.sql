-- RHEA-776: per-mount auto-index control, scan rate limiting, and persisted health state.
ALTER TABLE mounts ADD COLUMN auto_index INTEGER NOT NULL DEFAULT 1;
UPDATE mounts SET auto_index = CASE WHEN kind = 'fs' THEN 1 ELSE 0 END;
ALTER TABLE mounts ADD COLUMN index_rate_limit INTEGER NOT NULL DEFAULT 0;
ALTER TABLE mounts ADD COLUMN health_status TEXT NOT NULL DEFAULT 'unknown';
ALTER TABLE mounts ADD COLUMN health_error TEXT;
ALTER TABLE mounts ADD COLUMN health_checked_at INTEGER;
