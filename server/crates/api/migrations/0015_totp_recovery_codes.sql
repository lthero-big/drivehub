-- RHEA-792: single-use TOTP recovery codes (hashed at rest, atomic consumption).
CREATE TABLE IF NOT EXISTS totp_recovery_codes (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    user_id    INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    code_hash  TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    used_at    INTEGER
);
CREATE UNIQUE INDEX IF NOT EXISTS idx_totp_recovery_codes_user_hash
    ON totp_recovery_codes(user_id, code_hash);
CREATE INDEX IF NOT EXISTS idx_totp_recovery_codes_user_unused
    ON totp_recovery_codes(user_id, used_at);
