//! kutup-crawl: a small self-hosted web reader for LLM tools.
//!
//! Scrape (page → Markdown), search (SearXNG + scraping the results), map and crawl, behind a
//! Firecrawl v2-compatible API so existing clients (firecrawl-mcp, the Firecrawl SDKs) work.
//! Pages that need JavaScript are rendered in headless Chromium, started on demand.
//!
//! Usage: kutup-crawl [CONFIG]   (default /etc/kutup-crawl/config.toml)
//!        kutup-crawl --help | --version

mod api;
mod browser;
mod config;
mod crawl;
mod db;
mod extract;
mod fetch;
mod guard;
mod pdf;
mod scrape;
mod search;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::Context;
use tokio::net::TcpListener;
use tokio::signal::unix::{SignalKind, signal};
use tracing::{info, warn};
use tracing_subscriber::EnvFilter;

pub fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or_default()
}

/// Unix seconds as "2026-11-03T17:01:17Z".
pub fn iso_time(secs: i64) -> String {
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    // civil-from-days (Howard Hinnant)
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        rem / 3_600,
        rem % 3_600 / 60,
        rem % 60
    )
}

fn main() -> anyhow::Result<()> {
    let path: PathBuf = std::env::args()
        .nth(1)
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("KUTUP_CRAWL_CONFIG").map(PathBuf::from))
        .unwrap_or_else(|| "/etc/kutup-crawl/config.toml".into());
    if path.as_os_str() == "-h" || path.as_os_str() == "--help" {
        println!("usage: kutup-crawl [CONFIG]\n       kutup-crawl --help | --version");
        return Ok(());
    }
    if path.as_os_str() == "-V" || path.as_os_str() == "--version" {
        println!("kutup-crawl {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| EnvFilter::new("kutup_crawl=info,tower_http=warn")),
        )
        .init();
    let cfg = Arc::new(config::Config::load(&path)?);
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?
        .block_on(serve(cfg, path))
}

async fn serve(cfg: Arc<config::Config>, path: PathBuf) -> anyhow::Result<()> {
    let pool = db::open(&cfg.db)
        .await
        .with_context(|| format!("opening {}", cfg.db.display()))?;
    // several keys (one per client) separated by commas
    let key_hashes: Vec<[u8; 32]> = std::env::var(config::KEY_ENV)
        .unwrap_or_default()
        .split(',')
        .map(str::trim)
        .filter(|k| !k.is_empty())
        .map(api::hash_key)
        .collect();
    if key_hashes.is_empty() {
        warn!(
            "{} is not set: the API is open to anyone who can reach it",
            config::KEY_ENV
        );
    }
    let fetcher = Arc::new(fetch::Fetcher::new(&cfg.fetch));
    let browser = browser::Browser::new(&cfg.browser, &cfg.fetch);
    let scraper = Arc::new(scrape::Scraper {
        cfg: cfg.clone(),
        pool: pool.clone(),
        fetcher,
        browser: browser.clone(),
    });

    // hourly: drop old cached pages and finished crawls
    let prune_pool = pool.clone();
    let (keep_pages, keep_crawls) = (cfg.cache.keep_secs as i64, cfg.crawl.keep_secs as i64);
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_secs(3_600));
        loop {
            tick.tick().await;
            let t = now();
            match db::prune(&prune_pool, t - keep_pages, t - keep_crawls).await {
                Ok((0, 0)) => {}
                Ok((p, c)) => info!(pages = p, crawls = c, "pruned old entries"),
                Err(e) => warn!("prune failed: {e}"),
            }
        }
    });

    info!(keys = key_hashes.len(), "API keys loaded");
    let app = api::router(api::AppState {
        scraper,
        key_hashes,
    });
    let listener = TcpListener::bind(cfg.listen)
        .await
        .with_context(|| format!("binding {}", cfg.listen))?;
    info!(
        listen = %cfg.listen,
        config = %path.display(),
        search = !cfg.search.searxng_url.is_empty(),
        browser = cfg.browser.enabled,
        "kutup-crawl running"
    );
    axum::serve(listener, app)
        .with_graceful_shutdown(async {
            let mut term = signal(SignalKind::terminate()).expect("signal handler");
            tokio::select! {
                _ = tokio::signal::ctrl_c() => {}
                _ = term.recv() => {}
            }
        })
        .await?;
    browser.shutdown().await;
    info!("stopped");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn iso_times() {
        assert_eq!(iso_time(0), "1970-01-01T00:00:00Z");
        assert_eq!(iso_time(1_793_725_277), "2026-11-03T17:01:17Z");
        assert_eq!(iso_time(951_782_400), "2000-02-29T00:00:00Z");
    }
}
