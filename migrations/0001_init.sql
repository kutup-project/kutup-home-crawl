-- Downloaded pages, keyed by the requested URL. Formats are derived from the stored HTML,
-- so one entry serves every combination of formats and options.
CREATE TABLE pages (
    url          TEXT    PRIMARY KEY,
    final_url    TEXT    NOT NULL,
    status       INTEGER NOT NULL,
    content_type TEXT    NOT NULL,
    body         TEXT    NOT NULL,
    rendered     INTEGER NOT NULL DEFAULT 0,  -- 1 = HTML after JavaScript ran
    fetched_at   INTEGER NOT NULL             -- unix seconds
);
CREATE INDEX pages_fetched ON pages (fetched_at);

-- Crawl jobs and the documents they produced.
CREATE TABLE crawls (
    id         TEXT    PRIMARY KEY,
    url        TEXT    NOT NULL,
    status     TEXT    NOT NULL CHECK (status IN ('scraping', 'completed', 'failed', 'cancelled')),
    total      INTEGER NOT NULL DEFAULT 0,
    completed  INTEGER NOT NULL DEFAULT 0,
    error      TEXT,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);

CREATE TABLE crawl_docs (
    crawl_id TEXT    NOT NULL REFERENCES crawls (id) ON DELETE CASCADE,
    seq      INTEGER NOT NULL,
    url      TEXT    NOT NULL,
    doc      TEXT    NOT NULL,                -- JSON document as returned by the API
    PRIMARY KEY (crawl_id, seq)
);
