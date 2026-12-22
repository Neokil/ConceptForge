-- Automatic retries of transient failures; retried jobs go behind every fresh job.
ALTER TABLE jobs ADD COLUMN auto_retries INTEGER NOT NULL DEFAULT 0;
