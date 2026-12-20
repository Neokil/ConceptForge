ALTER TABLE images ADD COLUMN model_filename TEXT;
ALTER TABLE images ADD COLUMN modly_run_id TEXT;
ALTER TABLE images ADD COLUMN modly_base_url TEXT;
ALTER TABLE images ADD COLUMN modly_model TEXT;
ALTER TABLE iterations ADD COLUMN saved_input TEXT;
