ALTER TABLE entries ADD COLUMN character_model_mode TEXT NOT NULL DEFAULT 'multi_image'
    CHECK (character_model_mode IN ('single_image', 'multi_image'));
