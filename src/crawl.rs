//! `/v2/map` (a site's URLs from its sitemaps and links) and `/v2/crawl` (scrape a site, page by
//! page, in the background; results are kept in SQLite until fetched).

use std::collections::{HashSet, VecDeque};
use std::sync::Arc;
use std::time::Duration;

use futures_util::StreamExt;
use futures_util::stream::FuturesUnordered;
use regex::Regex;
use serde::Deserialize;
use serde_json::Value;
use texting_robots::Robot;
use tracing::{info, warn};
use url::Url;

use crate::db;
use crate::now;
use crate::scrape::{Format, ScrapeOptions, Scraper};

/// Name matched against robots.txt `User-agent` lines.
const ROBOTS_AGENT: &str = "kutup-crawl";
/// Sitemap files read per map/crawl (an index counts, so do the sitemaps it lists).
const MAX_SITEMAPS: usize = 20;

// --- shared helpers ---

pub struct Site {
    host: String,
    include_subdomains: bool,
}

impl Site {
    pub fn new(base: &Url, include_subdomains: bool) -> Self {
        let host = base
            .host_str()
            .unwrap_or_default()
            .trim_start_matches("www.")
            .to_ascii_lowercase();
        Self {
            host,
            include_subdomains,
        }
    }

    fn contains(&self, u: &Url) -> bool {
        let h = u.host_str().unwrap_or_default().to_ascii_lowercase();
        let h = h.trim_start_matches("www.");
        h == self.host || (self.include_subdomains && h.ends_with(&format!(".{}", self.host)))
    }
}

fn normalize(u: &str, ignore_query: bool) -> Option<Url> {
    let mut u = Url::parse(u).ok()?;
    if !matches!(u.scheme(), "http" | "https") {
        return None;
    }
    u.set_fragment(None);
    if ignore_query {
        u.set_query(None);
    }
    Some(u)
}

async fn robots(scraper: &Scraper, base: &Url) -> Option<Robot> {
    let url = base.join("/robots.txt").ok()?;
    let f = scraper.fetcher.get(&url).await.ok()?;
    if f.status != 200 {
        return None;
    }
    Robot::new(ROBOTS_AGENT, &f.body).ok()
}

/// URLs listed in the site's sitemaps (robots.txt `Sitemap:` lines, else /sitemap.xml).
async fn sitemap_urls(
    scraper: &Scraper,
    base: &Url,
    robot: Option<&Robot>,
    max: usize,
) -> Vec<String> {
    let mut queue: VecDeque<String> = robot
        .map(|r| r.sitemaps.clone())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            base.join("/sitemap.xml")
                .map(|u| vec![u.to_string()])
                .unwrap_or_default()
        })
        .into();
    let mut read = 0;
    let mut out = Vec::new();
    while let Some(sm) = queue.pop_front() {
        if read >= MAX_SITEMAPS || out.len() >= max {
            break;
        }
        read += 1;
        let Ok(url) = Url::parse(&sm) else { continue };
        let Ok(f) = scraper.fetcher.get(&url).await else {
            continue;
        };
        if f.status != 200 {
            continue;
        }
        let xml = String::from_utf8_lossy(&f.body);
        let is_index = xml.contains("<sitemapindex");
        for loc in locs(&xml) {
            if is_index {
                queue.push_back(loc);
            } else {
                out.push(loc);
            }
        }
    }
    out.truncate(max);
    out
}

/// The `<loc>` values of a sitemap.
fn locs(xml: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = xml;
    while let Some(start) = rest.find("<loc>") {
        rest = &rest[start + 5..];
        let Some(end) = rest.find("</loc>") else {
            break;
        };
        let v = rest[..end]
            .trim()
            .trim_start_matches("<![CDATA[")
            .trim_end_matches("]]>")
            .replace("&amp;", "&");
        if !v.is_empty() {
            out.push(v);
        }
        rest = &rest[end..];
    }
    out
}

/// Scrape options with `links` added (needed to follow the page), and whether the caller asked for it.
fn with_links(opts: &ScrapeOptions) -> (ScrapeOptions, bool) {
    let mut o = opts.clone();
    if o.formats.is_empty() {
        o.formats.push(Format::Name("markdown".into()));
    }
    let asked = o.formats.iter().any(|f| {
        matches!(f, Format::Name(n) if n == "links")
            || matches!(f, Format::Object { kind } if kind == "links")
    });
    if !asked {
        o.formats.push(Format::Name("links".into()));
    }
    (o, asked)
}

// --- map ---

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct MapRequest {
    pub url: String,
    pub search: Option<String>,
    pub limit: usize,
    pub include_subdomains: bool,
    /// "include" (default), "skip" or "only".
    pub sitemap: String,
    pub ignore_query_parameters: bool,
}

impl Default for MapRequest {
    fn default() -> Self {
        Self {
            url: String::new(),
            search: None,
            limit: 5_000,
            include_subdomains: true,
            sitemap: "include".into(),
            ignore_query_parameters: true,
        }
    }
}

pub async fn map(scraper: &Scraper, base: &Url, req: &MapRequest) -> Result<Vec<String>, String> {
    let limit = req.limit.clamp(1, scraper.cfg.crawl.max_map_links);
    let site = Site::new(base, req.include_subdomains);
    let robot = robots(scraper, base).await;
    let mut candidates: Vec<String> = vec![base.to_string()];
    if req.sitemap != "skip" {
        candidates.extend(sitemap_urls(scraper, base, robot.as_ref(), limit * 2).await);
    }
    if req.sitemap != "only" {
        let opts = ScrapeOptions {
            formats: vec![Format::Name("links".into())],
            ..ScrapeOptions::default()
        };
        match scraper.scrape(base, &opts).await {
            Ok(doc) => {
                if let Some(links) = doc["links"].as_array() {
                    candidates.extend(links.iter().filter_map(|l| l.as_str().map(String::from)));
                }
            }
            Err(e) if candidates.len() <= 1 => return Err(e.message),
            Err(e) => warn!(%base, "map: page not readable: {}", e.message),
        }
    }
    let needle = req.search.as_deref().map(str::to_lowercase);
    let mut seen = HashSet::new();
    Ok(candidates
        .into_iter()
        .filter_map(|c| normalize(&c, req.ignore_query_parameters))
        .filter(|u| site.contains(u))
        .map(|u| u.to_string())
        .filter(|u| needle.as_ref().is_none_or(|n| u.to_lowercase().contains(n)))
        .filter(|u| seen.insert(u.clone()))
        .take(limit)
        .collect())
}

// --- crawl ---

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CrawlRequest {
    pub url: String,
    pub limit: Option<usize>,
    pub max_discovery_depth: Option<usize>,
    pub include_paths: Vec<String>,
    pub exclude_paths: Vec<String>,
    /// Follow links outside the start URL's path (still on the same site).
    pub crawl_entire_domain: bool,
    pub allow_subdomains: bool,
    pub allow_external_links: bool,
    /// "include" (default) or "skip".
    pub sitemap: String,
    pub ignore_query_parameters: bool,
    /// Seconds between page requests.
    pub delay: Option<f64>,
    pub max_concurrency: Option<usize>,
    pub scrape_options: ScrapeOptions,
}

impl Default for CrawlRequest {
    fn default() -> Self {
        Self {
            url: String::new(),
            limit: None,
            max_discovery_depth: None,
            include_paths: Vec::new(),
            exclude_paths: Vec::new(),
            crawl_entire_domain: false,
            allow_subdomains: false,
            allow_external_links: false,
            sitemap: "include".into(),
            ignore_query_parameters: false,
            delay: None,
            max_concurrency: None,
            scrape_options: ScrapeOptions::default(),
        }
    }
}

/// Which discovered URLs a crawl follows.
struct Filter {
    site: Site,
    prefix: String,
    entire_domain: bool,
    external: bool,
    include: Vec<Regex>,
    exclude: Vec<Regex>,
    ignore_query: bool,
}

impl Filter {
    fn new(start: &Url, req: &CrawlRequest) -> Result<Self, String> {
        let compile = |v: &[String]| -> Result<Vec<Regex>, String> {
            v.iter()
                .map(|p| Regex::new(p).map_err(|_| format!("invalid path pattern: {p}")))
                .collect()
        };
        Ok(Self {
            site: Site::new(start, req.allow_subdomains),
            prefix: start.path().trim_end_matches('/').to_string(),
            entire_domain: req.crawl_entire_domain,
            external: req.allow_external_links,
            include: compile(&req.include_paths)?,
            exclude: compile(&req.exclude_paths)?,
            ignore_query: req.ignore_query_parameters,
        })
    }

    fn accept(&self, raw: &str) -> Option<Url> {
        let u = normalize(raw, self.ignore_query)?;
        if !self.external && !self.site.contains(&u) {
            return None;
        }
        let path = u.path();
        if !self.entire_domain
            && self.site.contains(&u)
            && !(path == self.prefix || path.starts_with(&format!("{}/", self.prefix)))
        {
            return None;
        }
        if self.exclude.iter().any(|r| r.is_match(path)) {
            return None;
        }
        if !self.include.is_empty() && !self.include.iter().any(|r| r.is_match(path)) {
            return None;
        }
        // skip files that are obviously not pages
        let lower = path.to_ascii_lowercase();
        const SKIP: [&str; 14] = [
            ".jpg", ".jpeg", ".png", ".gif", ".webp", ".svg", ".ico", ".css", ".js", ".zip", ".gz",
            ".mp4", ".mp3", ".woff2",
        ];
        if SKIP.iter().any(|ext| lower.ends_with(ext)) {
            return None;
        }
        Some(u)
    }
}

/// Validates a crawl request and starts it in the background; returns the crawl id.
pub async fn start(scraper: Arc<Scraper>, start: Url, req: CrawlRequest) -> Result<String, String> {
    Scraper::validate(&req.scrape_options).map_err(|e| e.message)?;
    let filter = Filter::new(&start, &req)?;
    let id = uuid::Uuid::new_v4().to_string();
    db::create_crawl(&scraper.pool, &id, start.as_str(), now())
        .await
        .map_err(|e| format!("could not store the crawl: {e}"))?;
    let job_id = id.clone();
    tokio::spawn(async move {
        let pool = scraper.pool.clone();
        let outcome = run(&scraper, &job_id, start, req, filter).await;
        let (status, error) = match &outcome {
            Ok(()) => ("completed", None),
            Err(e) => ("failed", Some(e.as_str())),
        };
        match db::finish_crawl(&pool, &job_id, status, error, now()).await {
            Ok(true) => info!(id = %job_id, status, "crawl finished"),
            Ok(false) => info!(id = %job_id, "crawl stopped (cancelled)"),
            Err(e) => warn!(id = %job_id, "could not finish crawl: {e}"),
        }
    });
    Ok(id)
}

async fn cancelled(scraper: &Scraper, id: &str) -> bool {
    !matches!(db::crawl(&scraper.pool, id).await, Ok(Some(c)) if c.status == "scraping")
}

async fn run(
    scraper: &Scraper,
    id: &str,
    start: Url,
    req: CrawlRequest,
    filter: Filter,
) -> Result<(), String> {
    let cfg = &scraper.cfg.crawl;
    let limit = req.limit.unwrap_or(cfg.max_pages).clamp(1, cfg.max_pages);
    let max_depth = req
        .max_discovery_depth
        .unwrap_or(cfg.max_depth)
        .min(cfg.max_depth);
    let concurrency = req
        .max_concurrency
        .unwrap_or(cfg.concurrency)
        .clamp(1, cfg.concurrency);
    let robot = if cfg.respect_robots {
        robots(scraper, &start).await
    } else {
        None
    };
    let delay = req
        .delay
        .or_else(|| robot.as_ref().and_then(|r| r.delay.map(f64::from)))
        .map(|s| Duration::from_secs_f64(s.clamp(0.0, 30.0)));
    let (opts, links_asked) = with_links(&req.scrape_options);

    let mut seen: HashSet<String> = HashSet::new();
    let mut queue: VecDeque<(Url, usize)> = VecDeque::new();
    seen.insert(start.to_string());
    queue.push_back((start.clone(), 0));
    if req.sitemap != "skip" {
        for u in sitemap_urls(scraper, &start, robot.as_ref(), limit * 4).await {
            if let Some(u) = filter.accept(&u)
                && seen.insert(u.to_string())
            {
                queue.push_back((u, 1));
            }
        }
    }

    let allowed = |u: &Url| robot.as_ref().is_none_or(|r| r.allowed(u.as_str()));
    let mut done = 0usize;
    let mut failed_start: Option<String> = None;
    let mut running = FuturesUnordered::new();

    loop {
        while running.len() < concurrency && done + running.len() < limit {
            let Some((url, depth)) = queue.pop_front() else {
                break;
            };
            if !allowed(&url) {
                continue;
            }
            let opts = &opts;
            running.push(async move {
                if let Some(d) = delay {
                    tokio::time::sleep(d).await;
                }
                (url.clone(), depth, scraper.scrape(&url, opts).await)
            });
        }
        let Some((url, depth, result)) = running.next().await else {
            break;
        };
        if cancelled(scraper, id).await {
            return Ok(());
        }
        match result {
            Ok(mut doc) => {
                if depth < max_depth
                    && let Some(links) = doc["links"].as_array()
                {
                    for l in links.iter().filter_map(Value::as_str) {
                        if let Some(u) = filter.accept(l)
                            && seen.insert(u.to_string())
                        {
                            queue.push_back((u, depth + 1));
                        }
                    }
                }
                if !links_asked && let Some(o) = doc.as_object_mut() {
                    o.remove("links");
                }
                db::add_doc(
                    &scraper.pool,
                    id,
                    done as i64,
                    url.as_str(),
                    &doc.to_string(),
                )
                .await
                .map_err(|e| format!("could not store a page: {e}"))?;
                done += 1;
            }
            Err(e) => {
                if url == start && done == 0 {
                    failed_start = Some(e.message);
                }
            }
        }
        let total = (done + running.len() + queue.len()).min(limit);
        let _ = db::crawl_progress(&scraper.pool, id, total as i64, done as i64, now()).await;
    }
    if done == 0 {
        return Err(failed_start.unwrap_or_else(|| "no pages could be read".into()));
    }
    let _ = db::crawl_progress(&scraper.pool, id, done as i64, done as i64, now()).await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sitemap_locs() {
        let xml = "<urlset><url><loc> https://a.example/x?a=1&amp;b=2 </loc></url>\
                   <url><loc><![CDATA[https://a.example/y]]></loc></url></urlset>";
        assert_eq!(
            locs(xml),
            vec!["https://a.example/x?a=1&b=2", "https://a.example/y"]
        );
    }

    #[test]
    fn crawl_filter() {
        let start = Url::parse("https://www.example.com/docs").unwrap();
        let req = CrawlRequest {
            exclude_paths: vec!["^/docs/old".into()],
            ..CrawlRequest::default()
        };
        let f = Filter::new(&start, &req).unwrap();
        assert!(f.accept("https://example.com/docs/intro#top").is_some());
        assert!(f.accept("https://www.example.com/docs").is_some());
        assert!(
            f.accept("https://example.com/blog").is_none(),
            "outside the start path"
        );
        assert!(f.accept("https://example.com/docs-other").is_none());
        assert!(
            f.accept("https://example.com/docs/old/a").is_none(),
            "excluded"
        );
        assert!(
            f.accept("https://other.example/docs/a").is_none(),
            "external"
        );
        assert!(
            f.accept("https://sub.example.com/docs/a").is_none(),
            "subdomain"
        );
        assert!(
            f.accept("https://example.com/docs/logo.png").is_none(),
            "not a page"
        );
        assert!(f.accept("mailto:a@example.com").is_none());

        let whole = CrawlRequest {
            crawl_entire_domain: true,
            allow_subdomains: true,
            include_paths: vec!["^/(docs|blog)".into()],
            ..CrawlRequest::default()
        };
        let f = Filter::new(&start, &whole).unwrap();
        assert!(f.accept("https://sub.example.com/blog/x").is_some());
        assert!(
            f.accept("https://example.com/about").is_none(),
            "not included"
        );
        assert!(
            Filter::new(
                &start,
                &CrawlRequest {
                    include_paths: vec!["(".into()],
                    ..CrawlRequest::default()
                }
            )
            .is_err()
        );
    }

    #[test]
    fn links_are_requested_for_following() {
        let (o, asked) = with_links(&ScrapeOptions::default());
        assert!(!asked);
        let names: Vec<_> = o
            .formats
            .iter()
            .map(|f| match f {
                Format::Name(n) => n.as_str(),
                Format::Object { kind } => kind.as_str(),
            })
            .collect();
        assert_eq!(names, vec!["markdown", "links"]);
    }
}
