ALTER TABLE images ADD COLUMN model_review_feedback TEXT;
ALTER TABLE model_revisions ADD COLUMN review_selected INTEGER NOT NULL DEFAULT 0;
