-- Downloaded PDFs (the pages table keeps their text), for rendering pages as images.
CREATE TABLE pdfs (
    url        TEXT    PRIMARY KEY,
    final_url  TEXT    NOT NULL,
    data       BLOB    NOT NULL,
    fetched_at INTEGER NOT NULL
);
CREATE INDEX pdfs_fetched ON pdfs (fetched_at);

-- Extra metadata found while downloading (e.g. a PDF's title and page count), as JSON.
ALTER TABLE pages ADD COLUMN meta TEXT;
