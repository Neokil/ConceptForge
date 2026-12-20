CREATE TABLE model_revisions (
    id INTEGER PRIMARY KEY,
    image_id INTEGER NOT NULL REFERENCES images(id) ON DELETE CASCADE,
    number INTEGER NOT NULL,
    based_on INTEGER REFERENCES model_revisions(id) ON DELETE SET NULL,
    filename TEXT,
    approved INTEGER NOT NULL DEFAULT 0,
    feedback TEXT,
    reference_filename TEXT,
    reference_prompt TEXT,
    reference_negative_prompt TEXT,
    comfyui_prompt_id TEXT,
    modly_run_id TEXT,
    modly_base_url TEXT,
    modly_model TEXT,
    created_at TEXT NOT NULL,
    UNIQUE (image_id, number)
);

CREATE UNIQUE INDEX one_approved_model_per_image ON model_revisions (image_id) WHERE approved;

INSERT INTO model_revisions (image_id, number, filename, modly_run_id, modly_base_url, modly_model, created_at)
SELECT id, 1, model_filename, modly_run_id, modly_base_url, modly_model, created_at FROM images
WHERE model_filename IS NOT NULL OR modly_run_id IS NOT NULL;

ALTER TABLE images DROP COLUMN model_filename;
ALTER TABLE images DROP COLUMN modly_run_id;
ALTER TABLE images DROP COLUMN modly_base_url;
ALTER TABLE images DROP COLUMN modly_model;

UPDATE entries SET status = 'images_accepted'
WHERE status = 'accepted' AND EXISTS (
    SELECT 1 FROM iterations i JOIN images img ON img.iteration_id = i.id
    WHERE i.entry_id = entries.id AND i.number = (
        SELECT MAX(number) FROM iterations WHERE entry_id = entries.id
    ) AND img.selected AND img.status = 'done'
);
