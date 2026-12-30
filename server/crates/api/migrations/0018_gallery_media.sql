-- RHEA-933: Public gallery video & audio toggles (default off) and cached media metadata.

ALTER TABLE galleries ADD COLUMN include_videos INTEGER NOT NULL DEFAULT 0;
ALTER TABLE galleries ADD COLUMN include_audio INTEGER NOT NULL DEFAULT 0;

ALTER TABLE photo_meta ADD COLUMN duration_secs REAL;
ALTER TABLE photo_meta ADD COLUMN media_probe_sig TEXT;
ALTER TABLE photo_meta ADD COLUMN has_cover INTEGER;
