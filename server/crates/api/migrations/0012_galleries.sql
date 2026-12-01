-- RHEA-325: Public creative photo galleries & photo metadata / captions cache.

CREATE TABLE IF NOT EXISTS galleries (
    id             INTEGER PRIMARY KEY AUTOINCREMENT,
    slug           TEXT NOT NULL UNIQUE,
    title          TEXT NOT NULL,
    subtitle       TEXT NOT NULL DEFAULT '',
    description    TEXT NOT NULL DEFAULT '',
    root_path      TEXT NOT NULL,
    cover_path     TEXT,
    default_view   TEXT NOT NULL DEFAULT 'wall',
    theme          TEXT NOT NULL DEFAULT 'auto',
    visibility     TEXT NOT NULL DEFAULT 'public',
    password_hash  TEXT,
    allow_download INTEGER NOT NULL DEFAULT 0,
    strip_gps      INTEGER NOT NULL DEFAULT 1,
    show_exif      INTEGER NOT NULL DEFAULT 1,
    recursive      INTEGER NOT NULL DEFAULT 1,
    sort_order     TEXT NOT NULL DEFAULT 'taken_desc',
    enabled        INTEGER NOT NULL DEFAULT 1,
    owner_id       INTEGER NOT NULL DEFAULT 0,
    created_at     INTEGER NOT NULL,
    updated_at     INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS galleries_enabled_vis ON galleries(enabled, visibility);
CREATE INDEX IF NOT EXISTS galleries_root_path ON galleries(root_path);

CREATE TABLE IF NOT EXISTS photo_meta (
    path           TEXT PRIMARY KEY,
    size           INTEGER NOT NULL DEFAULT 0,
    modified_unix  INTEGER,
    width          INTEGER,
    height         INTEGER,
    dominant_color TEXT,
    taken_at       INTEGER,
    camera_make    TEXT,
    camera_model   TEXT,
    lens_model     TEXT,
    focal_length   TEXT,
    aperture       TEXT,
    shutter_speed  TEXT,
    iso            INTEGER,
    gps_lat        REAL,
    gps_lon        REAL,
    location_label TEXT,
    user_title     TEXT,
    user_caption   TEXT,
    ai_title       TEXT,
    ai_caption     TEXT,
    ai_tags        TEXT,
    ai_model       TEXT,
    ai_updated_at  INTEGER,
    hidden         INTEGER NOT NULL DEFAULT 0,
    featured       INTEGER NOT NULL DEFAULT 0,
    updated_at     INTEGER NOT NULL
);
