CREATE TABLE sync_outbox (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    queue TEXT NOT NULL,
    target BLOB NOT NULL,
    revision INTEGER NOT NULL DEFAULT 1,
    owner TEXT NOT NULL,
    frozen INTEGER,
    payload TEXT,
    immutable INTEGER NOT NULL DEFAULT 0 CHECK (immutable IN (0, 1)),
    payload_version INTEGER NOT NULL DEFAULT 1,
    checkpoint BLOB,
    checkpoint_version INTEGER,
    UNIQUE(queue, target),
    CHECK ((frozen IS NULL) = (payload IS NULL)),
    CHECK (frozen IS NULL OR frozen BETWEEN 1 AND revision),
    CHECK (immutable = 0 OR frozen IS NOT NULL)
);

-- Preserve the exact undecodable request outside the active queue.
CREATE TABLE sync_quarantine (
    seq INTEGER PRIMARY KEY,
    queue TEXT NOT NULL,
    target BLOB NOT NULL,
    owner TEXT NOT NULL,
    revision INTEGER NOT NULL,
    frozen INTEGER NOT NULL,
    payload BLOB NOT NULL,
    immutable INTEGER NOT NULL,
    payload_version INTEGER NOT NULL DEFAULT 1,
    checkpoint BLOB,
    checkpoint_version INTEGER
);
CREATE INDEX sync_quarantine_target ON sync_quarantine(queue,target);
CREATE INDEX sync_outbox_scan ON sync_outbox(queue,seq);
CREATE TABLE sync_cursor (
    stream TEXT PRIMARY KEY,
    position INTEGER NOT NULL CHECK(position >= 0)
) WITHOUT ROWID;
