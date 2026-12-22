-- The model file a texture was first changed from, so the Texture-Improver can revert it.
CREATE TABLE texture_backups (
    kind     TEXT NOT NULL CHECK (kind IN ('character', 'object')),
    model_id INTEGER NOT NULL,
    filename TEXT NOT NULL,
    PRIMARY KEY (kind, model_id)
);
