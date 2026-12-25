-- Cameras that send photos by themselves, each paired by someone who typed the code it showed. `cameras` is what photos
-- were taken with, whichever way they came.
CREATE TABLE paired_cameras (
    id TEXT PRIMARY KEY,
    library TEXT NOT NULL REFERENCES libraries (id) ON DELETE CASCADE,
    -- Who paired it: what it sends is sent as them.
    account INTEGER NOT NULL REFERENCES users (id),
    -- The SHA-256 of the key it signs in with.
    key BLOB NOT NULL UNIQUE,
    -- What it calls itself.
    name TEXT NOT NULL,
    -- The import that what it sends is part of, until it has sent nothing for a while.
    import TEXT REFERENCES imports (id) ON DELETE SET NULL,
    -- The last file it offered, and why that one was not kept if it was not.
    file TEXT NOT NULL DEFAULT '',
    refused TEXT NOT NULL DEFAULT '',
    paired_at INTEGER NOT NULL,
    seen_at INTEGER NOT NULL
) STRICT;

CREATE INDEX paired_cameras_by_library ON paired_cameras (library);
