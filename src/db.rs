use std::path::Path;
use std::str::FromStr;

use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions};
use sqlx::{FromRow, SqlitePool};

pub async fn open(path: &Path) -> anyhow::Result<SqlitePool> {
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir)?;
    }
    let opts = SqliteConnectOptions::from_str(&format!("sqlite://{}", path.display()))?
        .create_if_missing(true)
        .journal_mode(SqliteJournalMode::Wal)
        .foreign_keys(true);
    let pool = SqlitePoolOptions::new()
        .max_connections(4)
        .connect_with(opts)
        .await?;
    sqlx::migrate!().run(&pool).await?;
    Ok(pool)
}

#[cfg(test)]
pub async fn test_pool() -> SqlitePool {
    let opts = SqliteConnectOptions::from_str("sqlite::memory:")
        .unwrap()
        .foreign_keys(true);
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(opts)
        .await
        .unwrap();
    sqlx::migrate!().run(&pool).await.unwrap();
    pool
}

// --- cached pages ---

#[derive(Debug, Clone, FromRow)]
pub struct CachedPage {
    pub final_url: String,
    pub status: i64,
    pub content_type: String,
    pub body: String,
    pub rendered: bool,
    pub fetched_at: i64,
    /// Extra metadata as a JSON object (PDF title, page count).
    pub meta: Option<String>,
}

/// The stored page for `url` if it was fetched at or after `since`.
pub async fn page(pool: &SqlitePool, url: &str, since: i64) -> sqlx::Result<Option<CachedPage>> {
    sqlx::query_as(
        "SELECT final_url, status, content_type, body, rendered, fetched_at, meta
         FROM pages WHERE url = ? AND fetched_at >= ?",
    )
    .bind(url)
    .bind(since)
    .fetch_optional(pool)
    .await
}

pub async fn put_page(pool: &SqlitePool, url: &str, p: &CachedPage) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO pages (url, final_url, status, content_type, body, rendered, fetched_at, meta)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?)
         ON CONFLICT (url) DO UPDATE SET final_url = excluded.final_url, status = excluded.status,
             content_type = excluded.content_type, body = excluded.body,
             rendered = excluded.rendered, fetched_at = excluded.fetched_at, meta = excluded.meta",
    )
    .bind(url)
    .bind(&p.final_url)
    .bind(p.status)
    .bind(&p.content_type)
    .bind(&p.body)
    .bind(p.rendered)
    .bind(p.fetched_at)
    .bind(&p.meta)
    .execute(pool)
    .await?;
    Ok(())
}

// --- PDFs ---

/// A stored PDF fetched at or after `since`: (final URL, bytes).
pub async fn pdf(
    pool: &SqlitePool,
    url: &str,
    since: i64,
) -> sqlx::Result<Option<(String, Vec<u8>)>> {
    sqlx::query_as("SELECT final_url, data FROM pdfs WHERE url = ? AND fetched_at >= ?")
        .bind(url)
        .bind(since)
        .fetch_optional(pool)
        .await
}

pub async fn put_pdf(
    pool: &SqlitePool,
    url: &str,
    final_url: &str,
    data: &[u8],
    now: i64,
) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO pdfs (url, final_url, data, fetched_at) VALUES (?, ?, ?, ?)
         ON CONFLICT (url) DO UPDATE SET final_url = excluded.final_url, data = excluded.data,
             fetched_at = excluded.fetched_at",
    )
    .bind(url)
    .bind(final_url)
    .bind(data)
    .bind(now)
    .execute(pool)
    .await?;
    Ok(())
}

/// Deletes pages fetched before `pages_before` and crawls last touched before `crawls_before`.
pub async fn prune(
    pool: &SqlitePool,
    pages_before: i64,
    crawls_before: i64,
) -> sqlx::Result<(u64, u64)> {
    let p = sqlx::query("DELETE FROM pages WHERE fetched_at < ?")
        .bind(pages_before)
        .execute(pool)
        .await?
        .rows_affected();
    sqlx::query("DELETE FROM pdfs WHERE fetched_at < ?")
        .bind(pages_before)
        .execute(pool)
        .await?;
    let c = sqlx::query("DELETE FROM crawls WHERE updated_at < ? AND status != 'scraping'")
        .bind(crawls_before)
        .execute(pool)
        .await?
        .rows_affected();
    Ok((p, c))
}

// --- crawls ---

#[derive(Debug, Clone, FromRow)]
pub struct Crawl {
    pub status: String,
    pub total: i64,
    pub completed: i64,
    pub error: Option<String>,
    pub updated_at: i64,
}

pub async fn create_crawl(pool: &SqlitePool, id: &str, url: &str, now: i64) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO crawls (id, url, status, created_at, updated_at) VALUES (?, ?, 'scraping', ?, ?)",
    )
    .bind(id)
    .bind(url)
    .bind(now)
    .bind(now)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn crawl(pool: &SqlitePool, id: &str) -> sqlx::Result<Option<Crawl>> {
    sqlx::query_as("SELECT status, total, completed, error, updated_at FROM crawls WHERE id = ?")
        .bind(id)
        .fetch_optional(pool)
        .await
}

pub async fn crawl_progress(
    pool: &SqlitePool,
    id: &str,
    total: i64,
    completed: i64,
    now: i64,
) -> sqlx::Result<()> {
    sqlx::query("UPDATE crawls SET total = ?, completed = ?, updated_at = ? WHERE id = ?")
        .bind(total)
        .bind(completed)
        .bind(now)
        .bind(id)
        .execute(pool)
        .await?;
    Ok(())
}

/// Moves a running crawl to a final state; returns false if it had already ended (e.g. cancelled).
pub async fn finish_crawl(
    pool: &SqlitePool,
    id: &str,
    status: &str,
    error: Option<&str>,
    now: i64,
) -> sqlx::Result<bool> {
    let res = sqlx::query(
        "UPDATE crawls SET status = ?, error = ?, updated_at = ? WHERE id = ? AND status = 'scraping'",
    )
    .bind(status)
    .bind(error)
    .bind(now)
    .bind(id)
    .execute(pool)
    .await?;
    Ok(res.rows_affected() > 0)
}

pub async fn add_doc(
    pool: &SqlitePool,
    id: &str,
    seq: i64,
    url: &str,
    doc: &str,
) -> sqlx::Result<()> {
    sqlx::query("INSERT INTO crawl_docs (crawl_id, seq, url, doc) VALUES (?, ?, ?, ?)")
        .bind(id)
        .bind(seq)
        .bind(url)
        .bind(doc)
        .execute(pool)
        .await?;
    Ok(())
}

/// Documents of a crawl in the order they were scraped (raw JSON text).
pub async fn docs(pool: &SqlitePool, id: &str, skip: i64, limit: i64) -> sqlx::Result<Vec<String>> {
    let rows: Vec<(String,)> = sqlx::query_as(
        "SELECT doc FROM crawl_docs WHERE crawl_id = ? ORDER BY seq LIMIT ? OFFSET ?",
    )
    .bind(id)
    .bind(limit)
    .bind(skip)
    .fetch_all(pool)
    .await?;
    Ok(rows.into_iter().map(|r| r.0).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn pages_and_crawls() {
        let pool = test_pool().await;
        let p = CachedPage {
            final_url: "https://a.example/".into(),
            status: 200,
            content_type: "text/html".into(),
            body: "<p>x</p>".into(),
            rendered: false,
            fetched_at: 100,
            meta: None,
        };
        put_page(&pool, "https://a.example", &p).await.unwrap();
        assert!(
            page(&pool, "https://a.example", 50)
                .await
                .unwrap()
                .is_some()
        );
        assert!(
            page(&pool, "https://a.example", 101)
                .await
                .unwrap()
                .is_none(),
            "too old"
        );

        create_crawl(&pool, "c1", "https://a.example", 10)
            .await
            .unwrap();
        add_doc(&pool, "c1", 0, "https://a.example", "{}")
            .await
            .unwrap();
        crawl_progress(&pool, "c1", 3, 1, 11).await.unwrap();
        assert!(
            finish_crawl(&pool, "c1", "cancelled", None, 12)
                .await
                .unwrap()
        );
        assert!(
            !finish_crawl(&pool, "c1", "completed", None, 13)
                .await
                .unwrap(),
            "already ended"
        );
        let c = crawl(&pool, "c1").await.unwrap().unwrap();
        assert_eq!(
            (c.status.as_str(), c.total, c.completed),
            ("cancelled", 3, 1)
        );
        assert_eq!(docs(&pool, "c1", 0, 10).await.unwrap(), vec!["{}"]);

        put_pdf(
            &pool,
            "https://a.example/x.pdf",
            "https://a.example/x.pdf",
            b"%PDF-",
            100,
        )
        .await
        .unwrap();
        assert_eq!(
            pdf(&pool, "https://a.example/x.pdf", 50)
                .await
                .unwrap()
                .unwrap()
                .1,
            b"%PDF-".to_vec()
        );
        let (pages, crawls) = prune(&pool, 200, 200).await.unwrap();
        assert!(
            pdf(&pool, "https://a.example/x.pdf", 0)
                .await
                .unwrap()
                .is_none()
        );
        assert_eq!((pages, crawls), (1, 1));
        assert!(
            docs(&pool, "c1", 0, 10).await.unwrap().is_empty(),
            "docs go with the crawl"
        );
    }

    /// A database written by the previous sqlx line (0.8.6, at commit 93a032a: one scrape and
    /// one crawl against a local test site) must open as it is: the applied migrations still
    /// match their recorded checksums and the rows read back.
    #[tokio::test]
    async fn opens_a_database_written_with_sqlx_0_8() {
        let dir = std::env::temp_dir().join(format!("kutup-crawl-sqlx08-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("old.db");

        let raw = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(
                SqliteConnectOptions::new()
                    .filename(&path)
                    .create_if_missing(true),
            )
            .await
            .unwrap();
        sqlx::raw_sql(include_str!("../tests/fixtures/sqlx-0.8.sql"))
            .execute(&raw)
            .await
            .unwrap();
        raw.close().await;

        let pool = open(&path).await.expect("migrations validate");
        let applied: Vec<(i64, bool)> =
            sqlx::query_as("SELECT version, success FROM _sqlx_migrations ORDER BY version")
                .fetch_all(&pool)
                .await
                .unwrap();
        assert_eq!(applied, vec![(1, true), (2, true)], "nothing re-applied");

        let p = page(&pool, "http://localhost:8000/", 0)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            (p.status, p.rendered, p.fetched_at),
            (200, false, 1795370193)
        );
        assert!(p.body.contains("<h1>Hello</h1>") && p.meta.is_none());

        let id = "f60fdcc7-1869-493b-b89e-0ff5976f6de6";
        let c = crawl(&pool, id).await.unwrap().unwrap();
        assert_eq!(
            (c.status.as_str(), c.total, c.completed, c.error),
            ("completed", 2, 2, None)
        );
        let docs = docs(&pool, id, 0, 10).await.unwrap();
        assert_eq!(docs.len(), 2);
        assert!(docs[1].contains("# Page A"));

        // and it stays writable
        put_pdf(&pool, "http://localhost:8000/x.pdf", "u", b"%PDF-", 1)
            .await
            .unwrap();
        pool.close().await;
        let _ = std::fs::remove_dir_all(&dir);
    }
}
