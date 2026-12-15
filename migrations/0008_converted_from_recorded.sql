-- A video asked to be kept as recorded that was converted after all, since
-- what a remux kept did not decode cleanly: its owner is told. Every video
-- before this was kept as asked, or failed.
ALTER TABLE images ADD COLUMN converted_from_recorded INTEGER NOT NULL DEFAULT 0;
