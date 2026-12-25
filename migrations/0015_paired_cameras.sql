-- Cameras that send photos by themselves, each paired by someone who typed the code it showed. `cameras` is what photos
-- were taken with, whichever way they came.
CREATE TABLE paired_cameras (
    id TEXT PRIMARY KEY,
    library TEXT NOT NULL REFERENCES libraries (id) ON DELETE CASCADE,
    -- Who paired it: what it sends is sent as them.
    account INTEGER NOT NULL REFERENCES users (id),
    -- The SHA-256 of the key it signs in with.
    key BLOB NOT NULL UNIQUE,
    -- What it calls itself, which is no other camera's.
    name TEXT NOT NULL,
    -- The import that what it sends is part of, until it has sent nothing for a while.
    import TEXT REFERENCES imports (id) ON DELETE SET NULL,
    -- The last of its files that was kept.
    file TEXT NOT NULL DEFAULT '',
    paired_at INTEGER NOT NULL,
    seen_at INTEGER NOT NULL
) STRICT;

CREATE INDEX paired_cameras_by_library ON paired_cameras (library);

-- Files of theirs that were not kept, each until it is. A camera may have been told that one arrived, so nothing else
-- says it is missing.
CREATE TABLE refused_files (
    camera TEXT NOT NULL REFERENCES paired_cameras (id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    why TEXT NOT NULL,
    at INTEGER NOT NULL,
    PRIMARY KEY (camera, name)
) STRICT, WITHOUT ROWID;
