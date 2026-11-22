//! One page in, one Firecrawl-style document out: cache, plain download, browser when needed.

use std::sync::Arc;
use std::time::Duration;

use serde::Deserialize;
use serde_json::{Map, Value, json};
use sqlx::SqlitePool;
use tracing::{debug, warn};
use url::Url;

use crate::browser::Browser;
use crate::config::Config;
use crate::db::{self, CachedPage};
use crate::extract::{self, Options};
use crate::fetch::{Fetched, Fetcher};
use crate::pdf;
use crate::{iso_time, now};

/// `scrapeOptions` / the body of `POST /v2/scrape` (unknown fields are ignored, like Firecrawl's
/// options this server has no use for: proxy, location, mobile, …).
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ScrapeOptions {
    pub formats: Vec<Format>,
    pub only_main_content: Option<bool>,
    pub include_tags: Vec<String>,
    pub exclude_tags: Vec<String>,
    /// Extra wait for the page to render, in ms (implies the browser).
    pub wait_for: u64,
    /// Overall time limit in ms.
    pub timeout: Option<u64>,
    /// Accept a cached copy at most this old, in ms (0 = always fetch).
    pub max_age: Option<u64>,
    pub store_in_cache: Option<bool>,
    pub remove_base64_images: Option<bool>,
    /// This server's own option: "auto" (default), "fetch" (never the browser) or "browser".
    pub engine: Option<String>,
}

/// A format as a name (`"markdown"`) or an object (`{"type": "markdown"}`).
#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum Format {
    Name(String),
    Object {
        #[serde(rename = "type")]
        kind: String,
    },
}

impl Format {
    fn name(&self) -> &str {
        match self {
            Format::Name(n) => n,
            Format::Object { kind } => kind,
        }
    }
}

const SUPPORTED: [&str; 4] = ["markdown", "html", "rawHtml", "links"];

#[derive(Debug)]
pub struct ScrapeError {
    pub code: &'static str,
    pub message: String,
    /// The request itself was wrong (400) rather than the site (500).
    pub client: bool,
}

impl ScrapeError {
    fn client(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            client: true,
        }
    }
    fn site(message: impl Into<String>) -> Self {
        Self {
            code: "SCRAPE_SITE_ERROR",
            message: message.into(),
            client: false,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Engine {
    Auto,
    Fetch,
    Browser,
}

pub struct Scraper {
    pub cfg: Arc<Config>,
    pub pool: SqlitePool,
    pub fetcher: Arc<Fetcher>,
    pub browser: Arc<Browser>,
}

/// A downloaded page before formats are applied.
struct Loaded {
    page: CachedPage,
    cache_hit: bool,
}

/// Accepts "example.com/x" as "https://example.com/x".
pub fn parse_url(raw: &str) -> Result<Url, ScrapeError> {
    let raw = raw.trim();
    let with_scheme = if raw.contains("://") {
        raw.to_string()
    } else {
        format!("https://{raw}")
    };
    let url = Url::parse(&with_scheme)
        .map_err(|_| ScrapeError::client("BAD_REQUEST", format!("not a valid URL: {raw}")))?;
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
        return Err(ScrapeError::client(
            "BAD_REQUEST",
            "only http and https URLs can be read",
        ));
    }
    Ok(url)
}

impl Scraper {
    pub fn validate(opts: &ScrapeOptions) -> Result<(), ScrapeError> {
        for f in &opts.formats {
            if !SUPPORTED.contains(&f.name()) {
                return Err(ScrapeError::client(
                    "UNSUPPORTED_FORMAT",
                    format!(
                        "format {:?} is not supported by this server (supported: {})",
                        f.name(),
                        SUPPORTED.join(", ")
                    ),
                ));
            }
        }
        if let Some(e) = &opts.engine
            && !matches!(e.as_str(), "auto" | "fetch" | "browser")
        {
            return Err(ScrapeError::client(
                "BAD_REQUEST",
                "engine must be auto, fetch or browser",
            ));
        }
        Ok(())
    }

    /// Scrapes `url` and returns the document (`markdown`, `html`, …, `metadata`).
    pub async fn scrape(&self, url: &Url, opts: &ScrapeOptions) -> Result<Value, ScrapeError> {
        Self::validate(opts)?;
        let loaded = self.load(url, opts).await?;
        Ok(self.document(url, opts, &loaded))
    }

    async fn load(&self, url: &Url, opts: &ScrapeOptions) -> Result<Loaded, ScrapeError> {
        let engine = match opts.engine.as_deref() {
            Some("fetch") => Engine::Fetch,
            Some("browser") => Engine::Browser,
            _ if opts.wait_for > 0 => Engine::Browser,
            _ => Engine::Auto,
        };
        let key = url.as_str();
        let max_age_secs = opts
            .max_age
            .map(|ms| ms / 1000)
            .unwrap_or(self.cfg.cache.default_max_age_secs);
        if max_age_secs > 0 {
            let since = now() - max_age_secs as i64;
            match db::page(&self.pool, key, since).await {
                Ok(Some(page)) if self.cache_usable(&page, engine, opts) => {
                    return Ok(Loaded {
                        page,
                        cache_hit: true,
                    });
                }
                Ok(_) => {}
                Err(e) => warn!("cache read failed: {e}"),
            }
        }

        let timeout = Duration::from_millis(opts.timeout.unwrap_or(60_000).clamp(1_000, 300_000));
        let page = tokio::time::timeout(timeout, self.download(url, opts, engine))
            .await
            .map_err(|_| ScrapeError::site("timed out"))??;

        if opts.store_in_cache.unwrap_or(true)
            && let Err(e) = db::put_page(&self.pool, key, &page).await
        {
            warn!("cache write failed: {e}");
        }
        Ok(Loaded {
            page,
            cache_hit: false,
        })
    }

    /// A cached copy serves this request unless the browser is wanted and the copy isn't rendered
    /// (asked for explicitly, or in auto mode when the stored page looks script-rendered).
    fn cache_usable(&self, page: &CachedPage, engine: Engine, opts: &ScrapeOptions) -> bool {
        if page.rendered {
            return true;
        }
        match engine {
            Engine::Fetch => true,
            Engine::Browser => false,
            Engine::Auto => {
                let is_html = page.content_type.is_empty() || page.content_type.contains("html");
                if !is_html || !self.browser.enabled() {
                    return true;
                }
                let url = Url::parse(&page.final_url);
                url.map(|u| {
                    let e = extract::extract(&page.body, &u, &extract_options(opts));
                    !extract::needs_js(&page.body, &e)
                })
                .unwrap_or(true)
            }
        }
    }

    async fn download(
        &self,
        url: &Url,
        opts: &ScrapeOptions,
        engine: Engine,
    ) -> Result<CachedPage, ScrapeError> {
        let browser_ok = self.browser.enabled();
        let looks_pdf = url.path().to_ascii_lowercase().ends_with(".pdf");
        if engine == Engine::Browser && !looks_pdf {
            return self.render(url, opts).await;
        }
        let fetched = match self.fetcher.get(url).await {
            Ok(f) => f,
            Err(e) if is_blocked(&e) => return Err(ScrapeError::client("URL_BLOCKED", e)),
            Err(e) if engine == Engine::Auto && browser_ok => {
                debug!(%url, "download failed ({e}), trying the browser");
                return self.render(url, opts).await;
            }
            Err(e) => return Err(ScrapeError::site(e)),
        };
        if pdf::is_pdf(&fetched.content_type, &fetched.body) {
            return self.pdf(url, &fetched).await;
        }
        if !fetched.is_html() && !fetched.is_text() {
            return Err(ScrapeError::site(format!(
                "unsupported content type {:?} (HTML, text and PDF only)",
                fetched.content_type
            )));
        }
        let body = String::from_utf8_lossy(&fetched.body).into_owned();
        let page = CachedPage {
            final_url: fetched.final_url.to_string(),
            status: fetched.status as i64,
            content_type: fetched.content_type.clone(),
            body,
            rendered: false,
            fetched_at: now(),
            meta: None,
        };
        if engine == Engine::Auto && browser_ok && fetched.is_html() {
            let e = extract::extract(&page.body, &fetched.final_url, &extract_options(opts));
            let blocked_status = matches!(page.status, 401 | 403 | 429 | 503);
            if extract::needs_js(&page.body, &e) || blocked_status {
                debug!(%url, status = page.status, "page looks script-rendered, trying the browser");
                match self.render(url, opts).await {
                    Ok(mut r) => {
                        if !blocked_status {
                            r.status = page.status;
                        }
                        return Ok(r);
                    }
                    Err(e) => debug!(%url, "browser failed: {}", e.message),
                }
            }
        }
        Ok(page)
    }

    async fn render(&self, url: &Url, opts: &ScrapeOptions) -> Result<CachedPage, ScrapeError> {
        let timeout = Duration::from_secs(self.cfg.browser.timeout_secs);
        let r = self
            .browser
            .render(url, opts.wait_for, timeout)
            .await
            .map_err(|e| {
                if is_blocked(&e) {
                    ScrapeError::client("URL_BLOCKED", e)
                } else {
                    ScrapeError::site(e)
                }
            })?;
        Ok(CachedPage {
            final_url: r.final_url.to_string(),
            status: 200,
            content_type: "text/html".into(),
            body: r.html,
            rendered: true,
            fetched_at: now(),
            meta: None,
        })
    }

    /// A PDF's text as the page body; the file itself is kept for rendering pages as images.
    async fn pdf(&self, url: &Url, fetched: &Fetched) -> Result<CachedPage, ScrapeError> {
        if !self.cfg.pdf.enabled {
            return Err(ScrapeError::site("PDFs are not enabled on this server"));
        }
        let text = pdf::text(&self.cfg.pdf, &fetched.body)
            .await
            .map_err(ScrapeError::site)?;
        let t = now();
        if let Err(e) = db::put_pdf(
            &self.pool,
            url.as_str(),
            fetched.final_url.as_str(),
            &fetched.body,
            t,
        )
        .await
        {
            warn!("could not store the PDF: {e}");
        }
        let mut meta = json!({ "numPages": text.pages });
        if let Some(title) = text.title {
            meta["title"] = json!(title);
        }
        Ok(CachedPage {
            final_url: fetched.final_url.to_string(),
            status: fetched.status as i64,
            content_type: "application/pdf".into(),
            body: text.markdown,
            rendered: false,
            fetched_at: t,
            meta: Some(meta.to_string()),
        })
    }

    /// The PDF at `url` (stored copy if fresh enough), for rendering pages.
    pub async fn pdf_bytes(
        &self,
        url: &Url,
        max_age_ms: Option<u64>,
    ) -> Result<Vec<u8>, ScrapeError> {
        let max_age = max_age_ms
            .map(|ms| ms / 1000)
            .unwrap_or(self.cfg.cache.default_max_age_secs);
        if max_age > 0
            && let Ok(Some((_, data))) =
                db::pdf(&self.pool, url.as_str(), now() - max_age as i64).await
        {
            return Ok(data);
        }
        let fetched = self.fetcher.get(url).await.map_err(|e| {
            if is_blocked(&e) {
                ScrapeError::client("URL_BLOCKED", e)
            } else {
                ScrapeError::site(e)
            }
        })?;
        if !pdf::is_pdf(&fetched.content_type, &fetched.body) {
            return Err(ScrapeError::client("NOT_A_PDF", "the URL is not a PDF"));
        }
        if let Err(e) = db::put_pdf(
            &self.pool,
            url.as_str(),
            fetched.final_url.as_str(),
            &fetched.body,
            now(),
        )
        .await
        {
            warn!("could not store the PDF: {e}");
        }
        Ok(fetched.body)
    }

    fn document(&self, url: &Url, opts: &ScrapeOptions, loaded: &Loaded) -> Value {
        let page = &loaded.page;
        let final_url = Url::parse(&page.final_url).unwrap_or_else(|_| url.clone());
        let formats: Vec<&str> = if opts.formats.is_empty() {
            vec!["markdown"]
        } else {
            opts.formats.iter().map(Format::name).collect()
        };
        let is_html = page.content_type.is_empty() || page.content_type.contains("html");
        let extracted = if is_html {
            extract::extract(&page.body, &final_url, &extract_options(opts))
        } else {
            extract::Extracted {
                markdown: page.body.clone(),
                html: String::new(),
                ..Default::default()
            }
        };

        let mut doc = Map::new();
        for f in &formats {
            match *f {
                "markdown" => doc.insert("markdown".into(), json!(extracted.markdown)),
                "html" => doc.insert("html".into(), json!(extracted.html)),
                "rawHtml" => doc.insert("rawHtml".into(), json!(page.body)),
                "links" => doc.insert("links".into(), json!(extracted.links)),
                _ => None,
            };
        }
        let mut meta = match serde_json::to_value(&extracted.meta) {
            Ok(Value::Object(m)) => m,
            _ => Map::new(),
        };
        if let Some(Ok(Value::Object(extra))) = page.meta.as_deref().map(serde_json::from_str) {
            meta.extend(extra);
        }
        meta.insert("sourceURL".into(), json!(url.as_str()));
        meta.insert("url".into(), json!(final_url.as_str()));
        meta.insert("statusCode".into(), json!(page.status));
        meta.insert("contentType".into(), json!(page.content_type));
        meta.insert("scrapeId".into(), json!(uuid::Uuid::new_v4().to_string()));
        meta.insert(
            "cacheState".into(),
            json!(if loaded.cache_hit { "hit" } else { "miss" }),
        );
        meta.insert("cachedAt".into(), json!(iso_time(page.fetched_at)));
        meta.insert(
            "engine".into(),
            json!(if page.rendered { "browser" } else { "fetch" }),
        );
        doc.insert("metadata".into(), Value::Object(meta));
        Value::Object(doc)
    }
}

fn extract_options(opts: &ScrapeOptions) -> Options {
    Options {
        only_main_content: opts.only_main_content.unwrap_or(true),
        include_tags: opts.include_tags.clone(),
        exclude_tags: opts.exclude_tags.clone(),
        remove_base64_images: opts.remove_base64_images.unwrap_or(true),
    }
}

fn is_blocked(e: &str) -> bool {
    e.contains("not a public address") || e.starts_with("only http")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn options_parse_like_firecrawl() {
        let o: ScrapeOptions = serde_json::from_value(json!({
            "formats": ["markdown", {"type": "links"}],
            "onlyMainContent": false,
            "maxAge": 0,
            "proxy": "stealth",
            "location": {"country": "TR"}
        }))
        .unwrap();
        assert_eq!(o.formats.len(), 2);
        assert_eq!(o.only_main_content, Some(false));
        assert_eq!(o.max_age, Some(0));
        assert!(Scraper::validate(&o).is_ok());

        let bad: ScrapeOptions =
            serde_json::from_value(json!({"formats": ["screenshot"]})).unwrap();
        let e = Scraper::validate(&bad).unwrap_err();
        assert_eq!(e.code, "UNSUPPORTED_FORMAT");
        assert!(e.client);
    }

    #[test]
    fn urls() {
        assert_eq!(
            parse_url("example.com/a").unwrap().as_str(),
            "https://example.com/a"
        );
        assert!(parse_url("ftp://example.com").is_err());
        assert!(parse_url("http://").is_err());
    }
}
