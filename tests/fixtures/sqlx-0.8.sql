PRAGMA foreign_keys=OFF;
BEGIN TRANSACTION;
CREATE TABLE _sqlx_migrations (
    version BIGINT PRIMARY KEY,
    description TEXT NOT NULL,
    installed_on TIMESTAMP NOT NULL DEFAULT CURRENT_TIMESTAMP,
    success BOOLEAN NOT NULL,
    checksum BLOB NOT NULL,
    execution_time BIGINT NOT NULL
);
INSERT INTO _sqlx_migrations VALUES(1,'init','2026-11-22 17:56:33',1,x'92d04b3d671c2fe68ef53037c4220b206cb814c123204a9eff4bf70a276cb8da2927897e72415c3ccad8cd7aeb623abf',1486606);
INSERT INTO _sqlx_migrations VALUES(2,'pdfs','2026-11-22 17:56:33',1,x'23ba22daa838d226c79e822bfda6cad8685bec36d20e407f36ed5c77955c057312d24ce992356668e2b3de8dc7ff605f',1299735);
CREATE TABLE pages (
    url          TEXT    PRIMARY KEY,
    final_url    TEXT    NOT NULL,
    status       INTEGER NOT NULL,
    content_type TEXT    NOT NULL,
    body         TEXT    NOT NULL,
    rendered     INTEGER NOT NULL DEFAULT 0,  -- 1 = HTML after JavaScript ran
    fetched_at   INTEGER NOT NULL             -- unix seconds
, meta TEXT);
INSERT INTO pages VALUES('http://localhost:8000/','http://localhost:8000/',200,'text/html',unistr('<html><head><title>Home</title></head><body><h1>Hello</h1><p>Old data page with enough text to extract.</p><a href="/sub/a.html">a</a></body></html>\u000a'),0,1795370193,NULL);
INSERT INTO pages VALUES('http://localhost:8000/sub/a.html','http://localhost:8000/sub/a.html',200,'text/html',unistr('<html><head><title>A</title></head><body><h1>Page A</h1><p>Second page for the crawl.</p></body></html>\u000a'),0,1795370193,NULL);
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
INSERT INTO crawls VALUES('f60fdcc7-1869-493b-b89e-0ff5976f6de6','http://localhost:8000/','completed',2,2,NULL,1795370193,1795370193);
CREATE TABLE crawl_docs (
    crawl_id TEXT    NOT NULL REFERENCES crawls (id) ON DELETE CASCADE,
    seq      INTEGER NOT NULL,
    url      TEXT    NOT NULL,
    doc      TEXT    NOT NULL,                -- JSON document as returned by the API
    PRIMARY KEY (crawl_id, seq)
);
INSERT INTO crawl_docs VALUES('f60fdcc7-1869-493b-b89e-0ff5976f6de6',0,'http://localhost:8000/','{"markdown":"# Hello\n\nOld data page with enough text to extract.\n\n[a](http://localhost:8000/sub/a.html)","metadata":{"cacheState":"hit","cachedAt":"2026-11-22T17:56:33Z","contentType":"text/html","engine":"fetch","scrapeId":"7cbe7e8e-1776-43f7-b3c3-6600c195faab","sourceURL":"http://localhost:8000/","statusCode":200,"title":"Home","url":"http://localhost:8000/"}}');
INSERT INTO crawl_docs VALUES('f60fdcc7-1869-493b-b89e-0ff5976f6de6',1,'http://localhost:8000/sub/a.html','{"markdown":"# Page A\n\nSecond page for the crawl.","metadata":{"cacheState":"miss","cachedAt":"2026-11-22T17:56:33Z","contentType":"text/html","engine":"fetch","scrapeId":"f1fd2e06-8291-4312-b2a6-c4e22f438af2","sourceURL":"http://localhost:8000/sub/a.html","statusCode":200,"title":"A","url":"http://localhost:8000/sub/a.html"}}');
CREATE TABLE pdfs (
    url        TEXT    PRIMARY KEY,
    final_url  TEXT    NOT NULL,
    data       BLOB    NOT NULL,
    fetched_at INTEGER NOT NULL
);
CREATE INDEX pages_fetched ON pages (fetched_at);
CREATE INDEX pdfs_fetched ON pdfs (fetched_at);
COMMIT;
