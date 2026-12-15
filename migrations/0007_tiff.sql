-- Whether the upload was a TIFF, which is stored as it came beside the PNG
-- made of it, for the album's owner alone.
ALTER TABLE images ADD COLUMN tiff INTEGER NOT NULL DEFAULT 0;
