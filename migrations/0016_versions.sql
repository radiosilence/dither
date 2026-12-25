-- Whether the library's photos are shown on maps. Whoever draws them learns roughly where the photos were taken, so
-- there are none until someone in it asks.
ALTER TABLE libraries ADD COLUMN maps INTEGER NOT NULL DEFAULT 0;

-- What arrives is a new version of the photo it is sent for, rather than another file the camera made.
ALTER TABLE uploads ADD COLUMN edited INTEGER NOT NULL DEFAULT 0;

-- A sidecar sent by itself finds its photo by name.
CREATE INDEX files_by_name ON files (library, name COLLATE NOCASE) WHERE role = 'original';
