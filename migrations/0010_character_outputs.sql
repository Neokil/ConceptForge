CREATE TABLE character_outputs (
    id INTEGER PRIMARY KEY,
    job_id INTEGER NOT NULL UNIQUE REFERENCES jobs(id) ON DELETE CASCADE,
    kind TEXT NOT NULL CHECK (kind IN ('view', 'rig', 'animation')),
    name TEXT NOT NULL,
    prompt TEXT,
    mode TEXT,
    rig_id INTEGER REFERENCES character_outputs(id) ON DELETE CASCADE,
    filename TEXT,
    approved BOOLEAN NOT NULL DEFAULT 0,
    run_key TEXT NOT NULL UNIQUE,
    remote_id TEXT,
    mesh_path TEXT,
    modly_url TEXT
);
