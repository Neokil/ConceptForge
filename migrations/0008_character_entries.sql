ALTER TABLE entries ADD COLUMN entry_type TEXT NOT NULL DEFAULT 'object'
    CHECK (entry_type IN ('object', 'character'));

ALTER TABLE entries ADD COLUMN animations TEXT NOT NULL DEFAULT '[]'
    CHECK (json_valid(animations) AND json_type(animations) = 'array');
