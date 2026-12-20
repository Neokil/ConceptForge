ALTER TABLE entries ADD COLUMN model_quality TEXT NOT NULL DEFAULT 'auto'
    CHECK (model_quality IN ('auto', 'low', 'standard', 'high'));

ALTER TABLE model_revisions ADD COLUMN model_quality TEXT
    CHECK (model_quality IN ('low', 'standard', 'high'));
