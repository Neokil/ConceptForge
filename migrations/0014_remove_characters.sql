-- Characters (rigging and animation) are gone; their entries become ordinary object entries.
DELETE FROM jobs WHERE step = 'character';
DROP TABLE character_outputs;
DELETE FROM texture_backups WHERE kind = 'character';
ALTER TABLE entries DROP COLUMN animations;
ALTER TABLE entries DROP COLUMN character_model_mode;
ALTER TABLE entries DROP COLUMN entry_type;
