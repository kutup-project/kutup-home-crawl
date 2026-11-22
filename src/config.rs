use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use anyhow::Context;
use serde::Deserialize;

/// Environment variable holding the API keys clients send as `Authorization: Bearer …`,
/// separated by commas (one per client). Unset means no authentication (only sensible on a
/// private address).
pub const KEY_ENV: &str = "KUTUP_CRAWL_API_KEY";

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    #[serde(default = "default_listen")]
    pub listen: SocketAddr,
    #[serde(default = "default_db")]
    pub db: PathBuf,
    #[serde(default)]
    pub fetch: Fetch,
    #[serde(default)]
    pub browser: Browser,
    #[serde(default)]
    pub search: Search,
    #[serde(default)]
    pub cache: Cache,
    #[serde(default)]
    pub crawl: Crawl,
    #[serde(default)]
    pub pdf: Pdf,
}

/// Plain HTTP downloads (`[fetch]`).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Fetch {
    pub user_agent: String,
    pub timeout_secs: u64,
    pub max_bytes: usize,
    /// Downloads running at the same time, across all requests.
    pub concurrency: usize,
    /// Hosts allowed even though they resolve to private addresses (e.g. an internal wiki).
    pub allow_private_hosts: Vec<String>,
}

impl Default for Fetch {
    fn default() -> Self {
        Self {
            user_agent: concat!(
                "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) ",
                "Chrome/141.0.0.0 Safari/537.36 kutup-crawl/",
                env!("CARGO_PKG_VERSION")
            )
            .into(),
            timeout_secs: 20,
            max_bytes: 25_000_000,
            concurrency: 8,
            allow_private_hosts: Vec::new(),
        }
    }
}

/// Headless Chromium for pages that need JavaScript (`[browser]`).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Browser {
    pub enabled: bool,
    /// Path or name of the Chromium binary; empty = look for chromium / chromium-browser / google-chrome.
    pub executable: String,
    /// Needed when running as root or in containers without user namespaces.
    pub no_sandbox: bool,
    /// Pages rendered at the same time.
    pub max_pages: usize,
    /// The browser is shut down after this many seconds without a page.
    pub idle_secs: u64,
    pub timeout_secs: u64,
    /// Extra wait after the load event, for pages that keep rendering (ms).
    pub settle_ms: u64,
}

impl Default for Browser {
    fn default() -> Self {
        Self {
            enabled: true,
            executable: String::new(),
            no_sandbox: false,
            max_pages: 2,
            idle_secs: 120,
            timeout_secs: 30,
            settle_ms: 1_000,
        }
    }
}

/// SearXNG for `/v2/search` (`[search]`).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Search {
    /// Base URL, e.g. "http://192.0.2.10:8888"; empty disables search.
    pub searxng_url: String,
    pub engines: String,
    pub language: String,
    pub timeout_secs: u64,
}

impl Default for Search {
    fn default() -> Self {
        Self {
            searxng_url: String::new(),
            engines: String::new(),
            language: "auto".into(),
            timeout_secs: 15,
        }
    }
}

/// Downloaded pages kept in SQLite (`[cache]`).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Cache {
    /// Default `maxAge` when a request doesn't send one (Firecrawl's default is two days).
    pub default_max_age_secs: u64,
    /// Entries older than this are deleted.
    pub keep_secs: u64,
}

impl Default for Cache {
    fn default() -> Self {
        Self {
            default_max_age_secs: 2 * 86_400,
            keep_secs: 7 * 86_400,
        }
    }
}

/// `/v2/crawl` limits (`[crawl]`).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Crawl {
    pub max_pages: usize,
    pub max_depth: usize,
    /// Pages of one crawl fetched at the same time.
    pub concurrency: usize,
    pub respect_robots: bool,
    /// Finished crawls (and their pages) are deleted after this.
    pub keep_secs: u64,
    /// Upper bound for `/v2/map` results.
    pub max_map_links: usize,
}

impl Default for Crawl {
    fn default() -> Self {
        Self {
            max_pages: 200,
            max_depth: 5,
            concurrency: 2,
            respect_robots: true,
            keep_secs: 86_400,
            max_map_links: 5_000,
        }
    }
}

/// PDF text and page images via poppler-utils (`[pdf]`).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Pdf {
    pub enabled: bool,
    pub pdftotext: String,
    pub pdftoppm: String,
    pub pdfinfo: String,
    pub timeout_secs: u64,
    /// Text is extracted up to this page.
    pub max_text_pages: usize,
    /// Pages rendered per `/v2/pdf/pages` request.
    pub max_images: usize,
    /// Longer side of a rendered page, in pixels.
    pub image_max_px: u32,
    pub jpeg_quality: u8,
}

impl Default for Pdf {
    fn default() -> Self {
        Self {
            enabled: true,
            pdftotext: "pdftotext".into(),
            pdftoppm: "pdftoppm".into(),
            pdfinfo: "pdfinfo".into(),
            timeout_secs: 30,
            max_text_pages: 300,
            max_images: 4,
            image_max_px: 1400,
            jpeg_quality: 80,
        }
    }
}

fn default_listen() -> SocketAddr {
    "127.0.0.1:3002".parse().expect("valid address")
}

fn default_db() -> PathBuf {
    "/var/lib/kutup-crawl/kutup-crawl.db".into()
}

impl Config {
    pub fn load(path: &Path) -> anyhow::Result<Self> {
        let text =
            std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        let cfg: Self =
            toml::from_str(&text).with_context(|| format!("parsing {}", path.display()))?;
        anyhow::ensure!(
            cfg.fetch.concurrency > 0,
            "fetch.concurrency must be at least 1"
        );
        anyhow::ensure!(
            cfg.browser.max_pages > 0,
            "browser.max_pages must be at least 1"
        );
        anyhow::ensure!(
            cfg.crawl.concurrency > 0,
            "crawl.concurrency must be at least 1"
        );
        Ok(cfg)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn minimal_config_uses_defaults() {
        let cfg: Config = toml::from_str("[search]\nsearxng_url = \"http://s:8888\"").unwrap();
        assert_eq!(cfg.listen.port(), 3002);
        assert!(cfg.browser.enabled);
        assert_eq!(cfg.cache.default_max_age_secs, 172_800);
        assert!(
            toml::from_str::<Config>("nope = 1").is_err(),
            "unknown keys are refused"
        );
    }

    /// The shipped example must load as it is and spell out the defaults.
    #[test]
    fn example_config_is_the_defaults() {
        let path = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/config.example.toml"));
        let example = Config::load(path).unwrap();
        let defaults: Config = toml::from_str("").unwrap();
        assert_eq!(format!("{example:?}"), format!("{defaults:?}"));
        assert!(
            example.search.searxng_url.is_empty(),
            "no placeholder address"
        );
    }
}
