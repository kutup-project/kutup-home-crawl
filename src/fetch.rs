//! Plain HTTP downloads, following redirects by hand so every hop is checked again.

use std::time::Duration;

use futures_util::StreamExt;
use tokio::sync::Semaphore;
use url::Url;

use crate::config;
use crate::guard;

const MAX_REDIRECTS: usize = 5;

pub struct Fetcher {
    cfg: config::Fetch,
    permits: Semaphore,
}

/// A downloaded response (any status; callers decide what an error page means).
#[derive(Debug, Clone)]
pub struct Fetched {
    pub final_url: Url,
    pub status: u16,
    pub content_type: String,
    pub body: Vec<u8>,
}

impl Fetched {
    pub fn is_html(&self) -> bool {
        self.content_type.is_empty() || self.content_type.contains("html")
    }

    pub fn is_text(&self) -> bool {
        self.content_type.starts_with("text/")
            || self.content_type.contains("json")
            || self.content_type.contains("xml")
    }
}

impl Fetcher {
    pub fn new(cfg: &config::Fetch) -> Self {
        Self {
            cfg: cfg.clone(),
            permits: Semaphore::new(cfg.concurrency),
        }
    }

    pub fn allow_private(&self) -> &[String] {
        &self.cfg.allow_private_hosts
    }

    pub async fn get(&self, start: &Url) -> Result<Fetched, String> {
        self.get_with_timeout(start, Duration::from_secs(self.cfg.timeout_secs))
            .await
    }

    pub async fn get_with_timeout(
        &self,
        start: &Url,
        timeout: Duration,
    ) -> Result<Fetched, String> {
        let _permit = self.permits.acquire().await.map_err(|_| "shutting down")?;
        let mut url = start.clone();
        for _ in 0..=MAX_REDIRECTS {
            let resp = self.once(&url, timeout).await?;
            let status = resp.status();
            if status.is_redirection() {
                let loc = resp
                    .headers()
                    .get(reqwest::header::LOCATION)
                    .and_then(|v| v.to_str().ok())
                    .ok_or("redirect without a location")?;
                url = url
                    .join(loc)
                    .map_err(|_| "invalid redirect location".to_string())?;
                continue;
            }
            let content_type = resp
                .headers()
                .get(reqwest::header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("")
                .to_ascii_lowercase();
            let body = read_limited(resp, self.cfg.max_bytes).await?;
            return Ok(Fetched {
                final_url: url,
                status: status.as_u16(),
                content_type,
                body,
            });
        }
        Err("too many redirects".into())
    }

    async fn once(&self, url: &Url, timeout: Duration) -> Result<reqwest::Response, String> {
        let addrs = guard::resolve(url, &self.cfg.allow_private_hosts).await?;
        let host = url.host_str().unwrap_or_default().trim_matches(['[', ']']);
        let client = reqwest::Client::builder()
            .timeout(timeout)
            .redirect(reqwest::redirect::Policy::none())
            .user_agent(&self.cfg.user_agent)
            // connect only to the addresses checked above (no second DNS lookup)
            .resolve_to_addrs(host, &addrs)
            .no_proxy()
            .build()
            .map_err(|_| "could not build the request".to_string())?;
        client
            .get(url.clone())
            .header(
                reqwest::header::ACCEPT,
                "text/html,application/xhtml+xml,application/xml;q=0.9,text/plain;q=0.8,*/*;q=0.5",
            )
            .header(reqwest::header::ACCEPT_LANGUAGE, "en-US,en;q=0.9")
            .send()
            .await
            .map_err(|e| {
                if e.is_timeout() {
                    "timed out".to_string()
                } else {
                    "could not connect".to_string()
                }
            })
    }
}

async fn read_limited(resp: reqwest::Response, max: usize) -> Result<Vec<u8>, String> {
    if resp.content_length().is_some_and(|n| n as usize > max) {
        return Err(format!("page is larger than {} MB", max / 1_000_000));
    }
    let mut out = Vec::new();
    let mut body = resp.bytes_stream();
    while let Some(chunk) = body.next().await {
        let chunk = chunk.map_err(|_| "download interrupted".to_string())?;
        if out.len() + chunk.len() > max {
            return Err(format!("page is larger than {} MB", max / 1_000_000));
        }
        out.extend_from_slice(&chunk);
    }
    Ok(out)
}
