-- The length of the TIFF an image was uploaded as, which is stored as it came
-- beside the PNG made of it, for the album's owner alone; 0 for any other.
ALTER TABLE images ADD COLUMN tiff_bytes INTEGER NOT NULL DEFAULT 0;
