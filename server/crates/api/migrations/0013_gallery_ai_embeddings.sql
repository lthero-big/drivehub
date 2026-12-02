-- RHEA-334: Multimodal image embeddings for creative gallery semantic search & visual similarity.

CREATE TABLE IF NOT EXISTS photo_embeddings (
    path       TEXT PRIMARY KEY,
    model      TEXT NOT NULL,
    dim        INTEGER NOT NULL,
    vector     BLOB NOT NULL,
    source_sig TEXT,
    updated_at INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS photo_embeddings_model_dim ON photo_embeddings(model, dim);
