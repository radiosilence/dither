-- Only the owner’s choice is stored. The public file remains the cleaned original.
ALTER TABLE images ADD COLUMN effect TEXT NOT NULL DEFAULT 'original'
    CHECK (effect IN ('original', 'pocket', 'paper', 'cga', 'st'));
