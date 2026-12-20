DROP INDEX one_approved_model_per_image;
CREATE INDEX approved_models_per_image ON model_revisions (image_id) WHERE approved;

ALTER TABLE jobs ADD COLUMN idle_model_id INTEGER REFERENCES model_revisions(id) ON DELETE CASCADE;
CREATE INDEX jobs_idle_model ON jobs (idle_model_id) WHERE idle_model_id IS NOT NULL;
