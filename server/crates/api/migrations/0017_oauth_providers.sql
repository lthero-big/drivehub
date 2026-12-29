-- RHEA-827: Google / GitHub login credentials managed from the admin UI.
-- A row overrides the DRIVEHUB_OAUTH_* environment variables of that provider; no row = env.
-- Duplicate (user, provider) rows may already exist in `identities`, so "one account per
-- provider" is enforced when linking instead of by a unique index that could fail here.
CREATE TABLE IF NOT EXISTS oauth_providers (
    provider        TEXT PRIMARY KEY NOT NULL,  -- google | github
    enabled         INTEGER NOT NULL DEFAULT 0,
    client_id       TEXT NOT NULL DEFAULT '',
    client_secret   TEXT,                       -- enc:v1:… (MasterKey), never plaintext
    last_check_code TEXT,
    last_check_at   INTEGER,
    updated_at      INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS identities_user ON identities(user_id);
