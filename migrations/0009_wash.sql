-- The colours a page's wash is drawn from, 16 by 16, worked out from the
-- picture by a worker. NULL until one has; empty when its thumbnail could not
-- be read, so that it is not asked for again.
ALTER TABLE images ADD COLUMN wash BLOB;
