-- The app checks an effect's name, so a new effect needs no new constraint. A
-- column's own CHECK goes only with the column.
ALTER TABLE images ADD COLUMN look TEXT NOT NULL DEFAULT 'original';
UPDATE images SET look = effect;
ALTER TABLE images DROP COLUMN effect;
ALTER TABLE images RENAME COLUMN look TO effect;
-- What the owner adjusted beside the effect, as JSON; a field left out is unadjusted.
ALTER TABLE images ADD COLUMN tweaks TEXT NOT NULL DEFAULT '{}';
