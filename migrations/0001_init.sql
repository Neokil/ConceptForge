CREATE TABLE settings (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
);

CREATE TABLE concepts (
    id              INTEGER PRIMARY KEY,
    name            TEXT NOT NULL,
    folder_name     TEXT NOT NULL UNIQUE,
    source_filename TEXT NOT NULL,
    created_at      TEXT NOT NULL,
    updated_at      TEXT NOT NULL
);

CREATE TABLE entries (
    id          INTEGER PRIMARY KEY,
    concept_id  INTEGER NOT NULL REFERENCES concepts(id) ON DELETE CASCADE,
    number      INTEGER NOT NULL,
    title       TEXT NOT NULL,
    description TEXT NOT NULL,
    status      TEXT NOT NULL,
    folder_name TEXT NOT NULL,
    overrides   TEXT NOT NULL DEFAULT '{}',
    created_at  TEXT NOT NULL,
    updated_at  TEXT NOT NULL,
    UNIQUE (concept_id, number),
    UNIQUE (concept_id, folder_name)
);

CREATE TABLE iterations (
    id              INTEGER PRIMARY KEY,
    entry_id        INTEGER NOT NULL REFERENCES entries(id) ON DELETE CASCADE,
    number          INTEGER NOT NULL,
    title           TEXT NOT NULL,
    description     TEXT NOT NULL,
    positive_prompt TEXT,
    negative_prompt TEXT,
    changes_made    TEXT NOT NULL DEFAULT '[]',
    review_feedback TEXT,
    configuration   TEXT NOT NULL,
    status          TEXT NOT NULL,
    error           TEXT,
    created_at      TEXT NOT NULL,
    completed_at    TEXT,
    UNIQUE (entry_id, number)
);

CREATE TABLE images (
    id                INTEGER PRIMARY KEY,
    iteration_id      INTEGER NOT NULL REFERENCES iterations(id) ON DELETE CASCADE,
    variant           INTEGER NOT NULL,
    filename          TEXT,
    seed              INTEGER NOT NULL,
    comfyui_prompt_id TEXT,
    status            TEXT NOT NULL,
    selected          INTEGER NOT NULL DEFAULT 0,
    created_at        TEXT NOT NULL,
    UNIQUE (iteration_id, variant)
);

CREATE TABLE jobs (
    id           INTEGER PRIMARY KEY,
    iteration_id INTEGER NOT NULL REFERENCES iterations(id) ON DELETE CASCADE,
    status       TEXT NOT NULL,
    step         TEXT NOT NULL,
    progress     REAL NOT NULL DEFAULT 0,
    error        TEXT,
    attempts     INTEGER NOT NULL DEFAULT 0,
    created_at   TEXT NOT NULL,
    updated_at   TEXT NOT NULL
);

CREATE INDEX jobs_status ON jobs (status);
