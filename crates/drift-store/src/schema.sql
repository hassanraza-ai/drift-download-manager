CREATE TABLE jobs (
    id TEXT PRIMARY KEY NOT NULL,
    url TEXT NOT NULL,
    folder TEXT NOT NULL,
    name TEXT NOT NULL,
    status TEXT NOT NULL CHECK (status IN (
        'queued', 'downloading', 'pausing', 'paused', 'cancelling',
        'cancelled', 'failed', 'completed', 'repair'
    )),
    received INTEGER NOT NULL DEFAULT 0 CHECK (received >= 0),
    total INTEGER CHECK (total >= 0),
    path TEXT NOT NULL DEFAULT '',
    error TEXT NOT NULL DEFAULT '',
    sort_order INTEGER NOT NULL CHECK (sort_order >= 0),
    legacy_status TEXT,
    legacy_stage TEXT
) STRICT;

CREATE INDEX jobs_status ON jobs(status, sort_order);
CREATE INDEX jobs_sort_order ON jobs(sort_order);

CREATE TABLE settings (
    key TEXT PRIMARY KEY NOT NULL,
    value TEXT NOT NULL
) STRICT;

CREATE TABLE imports (
    name TEXT PRIMARY KEY NOT NULL
) STRICT;
