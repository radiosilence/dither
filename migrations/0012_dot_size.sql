-- Preserve the grid on previously published pictures. New edits start finer.
ALTER TABLE images ADD COLUMN dot_size INTEGER NOT NULL DEFAULT 4 CHECK (dot_size BETWEEN 2 AND 16);
UPDATE images SET dot_size = 8 WHERE effect <> 'original';
