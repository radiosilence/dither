-- Photos are shown on maps until someone in their library says otherwise.
ALTER TABLE libraries DROP COLUMN maps;
ALTER TABLE libraries ADD COLUMN maps INTEGER NOT NULL DEFAULT 1;
