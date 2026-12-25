-- Photos belong to a library, and albums list them. A photo is several files, each kept as it arrived; what is shown of
-- it is made from one of them, and can be made again. Accounts stay; every album and image from before goes, its copies
-- recorded as strays, which the hourly sweep deletes from the store.

CREATE TABLE stray_keys (
    -- An object in the store that no row names, or may come not to.
    key TEXT PRIMARY KEY,
    -- The file it is, or was made of.
    file TEXT NOT NULL,
    since INTEGER NOT NULL
) STRICT;

INSERT INTO stray_keys (key, file, since)
SELECT p.prefix || '/' || substr(i.id, 1, 2) || '/' || i.id, i.id, 0
FROM (SELECT id FROM images UNION SELECT id FROM strays) i,
    (SELECT 'o' AS prefix UNION ALL SELECT 't' UNION ALL SELECT 'd' UNION ALL SELECT 'p' UNION ALL SELECT 'tiff') p;

INSERT OR IGNORE INTO stray_keys (key, file, since) SELECT 'upload/' || id, id, 0 FROM images WHERE state = 'processing';

DROP TABLE strays;
ALTER TABLE stray_keys RENAME TO strays;
CREATE INDEX strays_by_file ON strays (file);

DROP TABLE uploads;
DROP TABLE images;
DROP TABLE albums;
DROP TABLE views;
DROP TABLE visitors;
DROP TABLE referrers;
DROP TABLE fetchers;

CREATE TABLE libraries (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    -- The number of its latest change. Each write to it takes the next one, and marks the rows it touched.
    change INTEGER NOT NULL DEFAULT 0,
    -- When it last had a job taken up: the queue goes round the libraries by it.
    served_at INTEGER NOT NULL DEFAULT 0,
    created_at INTEGER NOT NULL
) STRICT;

CREATE TABLE members (
    library TEXT NOT NULL REFERENCES libraries (id) ON DELETE CASCADE,
    account INTEGER NOT NULL REFERENCES users (id),
    role TEXT NOT NULL CHECK (role IN ('owner', 'editor', 'viewer')),
    PRIMARY KEY (account, library)
) STRICT, WITHOUT ROWID;

CREATE INDEX members_by_library ON members (library);

CREATE TABLE cameras (
    id TEXT PRIMARY KEY,
    library TEXT NOT NULL REFERENCES libraries (id) ON DELETE CASCADE,
    -- Whose it is.
    account INTEGER NOT NULL REFERENCES users (id),
    make TEXT NOT NULL DEFAULT '',
    model TEXT NOT NULL,
    serial TEXT NOT NULL DEFAULT '',
    change INTEGER NOT NULL,
    UNIQUE (library, account, make, model, serial)
) STRICT;

-- One act of bringing photos in.
CREATE TABLE imports (
    id TEXT PRIMARY KEY,
    library TEXT NOT NULL REFERENCES libraries (id) ON DELETE CASCADE,
    account INTEGER NOT NULL REFERENCES users (id),
    -- What sent it: a browser, or an app by its name.
    source TEXT NOT NULL,
    began_at INTEGER NOT NULL,
    -- When its last file so far arrived.
    ended_at INTEGER,
    change INTEGER NOT NULL
) STRICT;

CREATE INDEX imports_by_library ON imports (library, began_at DESC);

CREATE TABLE photos (
    id TEXT PRIMARY KEY,
    library TEXT NOT NULL REFERENCES libraries (id) ON DELETE CASCADE,
    -- Who took it.
    account INTEGER NOT NULL REFERENCES users (id),
    camera TEXT REFERENCES cameras (id) ON DELETE SET NULL,
    import TEXT REFERENCES imports (id) ON DELETE SET NULL,
    name TEXT NOT NULL,
    -- What its files take between them.
    bytes INTEGER NOT NULL,

    -- What a worker made of it. `kind` is the format of its clean copy, `file` the file the copies are of, and
    -- `recipe` the version of how they are made.
    state TEXT NOT NULL CHECK (state IN ('ready', 'processing', 'failed')),
    failure TEXT NOT NULL DEFAULT '',
    kind TEXT NOT NULL,
    file TEXT NOT NULL,
    recipe INTEGER NOT NULL DEFAULT 0,
    width INTEGER NOT NULL DEFAULT 0,
    height INTEGER NOT NULL DEFAULT 0,
    animated INTEGER NOT NULL DEFAULT 0,
    display INTEGER NOT NULL DEFAULT 0,
    duration_ms INTEGER,
    audio INTEGER NOT NULL DEFAULT 0,
    as_recorded INTEGER NOT NULL DEFAULT 0,
    converted_from_recorded INTEGER NOT NULL DEFAULT 0,
    wash BLOB,

    -- What its files say of it (`details::Details`), as read. Never edited.
    said TEXT NOT NULL DEFAULT '{}',
    -- The outcome of that and of `edits`: what is shown, sorted and filtered.
    -- By the camera's clock, in milliseconds as though it were UTC, or when it was added if no file says.
    at INTEGER NOT NULL,
    caption TEXT NOT NULL DEFAULT '',
    effect TEXT NOT NULL DEFAULT 'original',
    dot_size INTEGER NOT NULL DEFAULT 4 CHECK (dot_size BETWEEN 2 AND 16),
    tweaks TEXT NOT NULL DEFAULT '{}',

    added_at INTEGER NOT NULL,
    trashed_at INTEGER,
    change INTEGER NOT NULL
) STRICT;

CREATE INDEX photos_by_date ON photos (library, at DESC, id) WHERE trashed_at IS NULL;
CREATE INDEX photos_by_change ON photos (library, change);
CREATE INDEX photos_by_file ON photos (file);
CREATE INDEX photos_trashed ON photos (trashed_at) WHERE trashed_at IS NOT NULL;
CREATE INDEX photos_unwashed ON photos (added_at DESC) WHERE wash IS NULL AND state = 'ready';

CREATE TABLE files (
    id TEXT PRIMARY KEY,
    library TEXT NOT NULL REFERENCES libraries (id) ON DELETE CASCADE,
    photo TEXT NOT NULL REFERENCES photos (id) ON DELETE CASCADE,
    role TEXT NOT NULL CHECK (role IN ('original', 'sidecar', 'edit', 'export')),
    -- What its bytes are (`format::Format`).
    format TEXT NOT NULL,
    name TEXT NOT NULL,
    -- The folder it came from, within what was sent.
    folder TEXT NOT NULL DEFAULT '',
    bytes INTEGER NOT NULL,
    sha256 BLOB NOT NULL,
    -- The file of the same photo it is a new version of. An original replaces none.
    replaces TEXT REFERENCES files (id) ON DELETE SET NULL CHECK (replaces IS NULL OR role <> 'original'),
    added_at INTEGER NOT NULL,
    change INTEGER NOT NULL
) STRICT;

CREATE INDEX files_by_photo ON files (photo);
CREATE INDEX files_by_hash ON files (library, sha256);
CREATE INDEX files_replaced ON files (replaces) WHERE replaces IS NOT NULL;

-- What has been set on a photo since its files said what they do: one row a field, the latest.
CREATE TABLE edits (
    photo TEXT NOT NULL REFERENCES photos (id) ON DELETE CASCADE,
    field TEXT NOT NULL,
    value TEXT NOT NULL,
    -- The account it was set as.
    account INTEGER REFERENCES users (id) ON DELETE SET NULL,
    -- The program that set it, or none for a person, whose edits no program replaces.
    program TEXT,
    set_at INTEGER NOT NULL,
    PRIMARY KEY (photo, field)
) STRICT, WITHOUT ROWID;

CREATE TABLE albums (
    id TEXT PRIMARY KEY,
    library TEXT NOT NULL REFERENCES libraries (id) ON DELETE CASCADE,
    -- Who made it.
    account INTEGER NOT NULL REFERENCES users (id),
    title TEXT NOT NULL DEFAULT '',
    description TEXT NOT NULL DEFAULT '',
    cover TEXT REFERENCES photos (id) ON DELETE SET NULL,
    -- Its shares answer nobody while it is.
    private INTEGER NOT NULL DEFAULT 0,
    accepts_hearts INTEGER NOT NULL DEFAULT 0,
    hearts INTEGER NOT NULL DEFAULT 0,
    next_position INTEGER NOT NULL DEFAULT 0,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    change INTEGER NOT NULL
) STRICT;

CREATE INDEX albums_by_library ON albums (library, created_at DESC);
CREATE INDEX albums_by_cover ON albums (cover) WHERE cover IS NOT NULL;

CREATE TABLE album_photos (
    album TEXT NOT NULL REFERENCES albums (id) ON DELETE CASCADE,
    photo TEXT NOT NULL REFERENCES photos (id) ON DELETE CASCADE,
    position INTEGER NOT NULL,
    PRIMARY KEY (album, photo)
) STRICT, WITHOUT ROWID;

CREATE INDEX album_photos_in_order ON album_photos (album, position, photo);
CREATE INDEX album_photos_by_photo ON album_photos (photo);

-- An address anyone can open, for one album or one photo.
CREATE TABLE shares (
    id TEXT PRIMARY KEY,
    library TEXT NOT NULL REFERENCES libraries (id) ON DELETE CASCADE,
    album TEXT REFERENCES albums (id) ON DELETE CASCADE,
    photo TEXT REFERENCES photos (id) ON DELETE CASCADE,
    -- Who made it.
    account INTEGER NOT NULL REFERENCES users (id),
    -- Pictures are given as they arrived, metadata included, rather than as their clean copies.
    metadata INTEGER NOT NULL DEFAULT 0,
    -- Every file can be downloaded, raws included, which are their metadata's too.
    originals INTEGER NOT NULL DEFAULT 0 CHECK (originals <= metadata),
    created_at INTEGER NOT NULL,
    change INTEGER NOT NULL,
    CHECK ((album IS NULL) <> (photo IS NULL))
) STRICT;

CREATE INDEX shares_by_album ON shares (album, created_at) WHERE album IS NOT NULL;
CREATE INDEX shares_by_photo ON shares (photo, created_at) WHERE photo IS NOT NULL;

-- What has gone from a library, for whoever was away when it went.
CREATE TABLE deletions (
    library TEXT NOT NULL REFERENCES libraries (id) ON DELETE CASCADE,
    change INTEGER NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('photo', 'album', 'share')),
    id TEXT NOT NULL,
    PRIMARY KEY (library, change, kind, id)
) STRICT, WITHOUT ROWID;

-- What the workers have to do: at most one job of a kind for a photo.
CREATE TABLE jobs (
    id TEXT PRIMARY KEY,
    library TEXT NOT NULL REFERENCES libraries (id) ON DELETE CASCADE,
    photo TEXT NOT NULL REFERENCES photos (id) ON DELETE CASCADE,
    -- `screen` reads a photo's files and makes the pictures shown of it.
    kind TEXT NOT NULL CHECK (kind IN ('screen')),
    -- What it takes of a worker (`format::Task`), by the file its pictures are to be made of.
    task TEXT NOT NULL CHECK (task IN ('picture', 'heif', 'video')),
    -- The file whose copies are being made, chosen as the job is taken up.
    file TEXT,
    -- A file came for the photo since the job was taken up, so it is done again once it ends.
    stale INTEGER NOT NULL DEFAULT 0,
    queued_at INTEGER NOT NULL,
    lease_until INTEGER,
    claimed_by TEXT,
    attempts INTEGER NOT NULL DEFAULT 0,
    UNIQUE (photo, kind)
) STRICT;

CREATE INDEX jobs_waiting ON jobs (library, task, queued_at);
CREATE INDEX jobs_claimed ON jobs (claimed_by) WHERE claimed_by IS NOT NULL;

-- Files on their way in. `photo` is the photo each will be a file of, made when the first of its files is in, and
-- `file` that file once it is.
CREATE TABLE uploads (
    id TEXT PRIMARY KEY,
    library TEXT NOT NULL REFERENCES libraries (id) ON DELETE CASCADE,
    account INTEGER NOT NULL REFERENCES users (id),
    import TEXT NOT NULL REFERENCES imports (id) ON DELETE CASCADE,
    photo TEXT NOT NULL,
    album TEXT REFERENCES albums (id) ON DELETE CASCADE,
    position INTEGER NOT NULL DEFAULT 0,
    name TEXT NOT NULL,
    folder TEXT NOT NULL DEFAULT '',
    size INTEGER NOT NULL,
    received INTEGER NOT NULL DEFAULT 0,
    file TEXT,
    error TEXT,
    as_recorded INTEGER NOT NULL DEFAULT 0,
    created_at INTEGER NOT NULL
) STRICT;

CREATE INDEX uploads_by_age ON uploads (created_at);
CREATE INDEX uploads_by_photo ON uploads (photo);

-- Counts of what each share served, by day. `photo` is empty for the share's own page.
CREATE TABLE views (
    share TEXT NOT NULL REFERENCES shares (id) ON DELETE CASCADE,
    photo TEXT NOT NULL,
    day INTEGER NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('page', 'original', 'display', 'thumb', 'preview')),
    hits INTEGER NOT NULL DEFAULT 0,
    views INTEGER NOT NULL DEFAULT 0,
    bytes INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (share, photo, day, kind)
) STRICT, WITHOUT ROWID;

CREATE TABLE visitors (
    share TEXT NOT NULL REFERENCES shares (id) ON DELETE CASCADE,
    photo TEXT NOT NULL,
    day INTEGER NOT NULL,
    visitors INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (share, photo, day)
) STRICT, WITHOUT ROWID;

CREATE TABLE referrers (
    share TEXT NOT NULL REFERENCES shares (id) ON DELETE CASCADE,
    photo TEXT NOT NULL,
    day INTEGER NOT NULL,
    host TEXT NOT NULL,
    hits INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (share, photo, day, host)
) STRICT, WITHOUT ROWID;

CREATE TABLE fetchers (
    share TEXT NOT NULL REFERENCES shares (id) ON DELETE CASCADE,
    photo TEXT NOT NULL,
    day INTEGER NOT NULL,
    fetcher TEXT NOT NULL,
    hits INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (share, photo, day, fetcher)
) STRICT, WITHOUT ROWID;
