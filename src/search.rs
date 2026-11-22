//! `/v2/search`: SearXNG results, optionally with each result page scraped.

use std::time::Duration;

use futures_util::{StreamExt, stream};
use serde::Deserialize;
use serde_json::{Value, json};
use url::Url;

use crate::config;
use crate::scrape::{ScrapeOptions, Scraper};

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchRequest {
    pub query: String,
    #[serde(default = "default_limit")]
    pub limit: usize,
    /// e.g. "en"; falls back to `search.language`.
    pub lang: Option<String>,
    #[serde(default)]
    pub scrape_options: Option<ScrapeOptions>,
}

fn default_limit() -> usize {
    5
}

/// Result pages scraped at the same time.
const SCRAPE_CONCURRENCY: usize = 3;
const MAX_LIMIT: usize = 20;

#[derive(Debug, Deserialize)]
struct SearxResponse {
    #[serde(default)]
    results: Vec<SearxResult>,
}

#[derive(Debug, Deserialize)]
struct SearxResult {
    url: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    content: String,
}

/// One web result: url, title, description (and the scraped document's fields when asked).
pub async fn search(
    cfg: &config::Search,
    scraper: &Scraper,
    req: &SearchRequest,
) -> Result<Vec<Value>, String> {
    if cfg.searxng_url.is_empty() {
        return Err("search is not configured (search.searxng_url)".into());
    }
    if req.query.trim().is_empty() {
        return Err("query is empty".into());
    }
    let limit = req.limit.clamp(1, MAX_LIMIT);
    let results = searx(cfg, &req.query, req.lang.as_deref(), limit).await?;

    let scrape = req
        .scrape_options
        .as_ref()
        .filter(|o| !o.formats.is_empty());
    let Some(opts) = scrape else {
        return Ok(results
            .into_iter()
            .enumerate()
            .map(|(i, r)| entry(&r, i))
            .collect());
    };
    if let Err(e) = Scraper::validate(opts) {
        return Err(e.message);
    }
    let docs: Vec<Value> = stream::iter(results.into_iter().enumerate())
        .map(|(i, r)| async move {
            let mut out = entry(&r, i);
            let scraped = match Url::parse(&r.url) {
                Ok(u) => scraper.scrape(&u, opts).await.map_err(|e| e.message),
                Err(_) => Err("not a valid URL".into()),
            };
            match (scraped, out.as_object_mut()) {
                (Ok(Value::Object(doc)), Some(o)) => o.extend(doc),
                (Err(e), Some(o)) => {
                    o.insert("error".into(), json!(e));
                }
                _ => {}
            }
            out
        })
        .buffered(SCRAPE_CONCURRENCY)
        .collect()
        .await;
    Ok(docs)
}

fn entry(r: &SearxResult, i: usize) -> Value {
    json!({
        "url": r.url,
        "title": r.title,
        "description": r.content,
        "position": i + 1,
    })
}

async fn searx(
    cfg: &config::Search,
    query: &str,
    lang: Option<&str>,
    limit: usize,
) -> Result<Vec<SearxResult>, String> {
    let base = cfg.searxng_url.trim_end_matches('/');
    let mut params = vec![
        ("q", query.to_string()),
        ("format", "json".into()),
        ("pageno", "1".into()),
        ("language", lang.unwrap_or(&cfg.language).to_string()),
        ("safesearch", "0".into()),
    ];
    if !cfg.engines.is_empty() {
        params.push(("engines", cfg.engines.clone()));
    }
    // SearXNG is ours and internal, so this request is not address-checked
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(cfg.timeout_secs))
        .build()
        .map_err(|_| "could not build the request".to_string())?;
    let resp = client
        .get(format!("{base}/search"))
        .query(&params)
        .send()
        .await
        .map_err(|e| format!("search failed: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!(
            "search failed: SearXNG answered HTTP {} (is the json format enabled?)",
            resp.status().as_u16()
        ));
    }
    let body: SearxResponse = resp
        .json()
        .await
        .map_err(|_| "search failed: unexpected SearXNG response".to_string())?;
    let mut seen = std::collections::HashSet::new();
    Ok(body
        .results
        .into_iter()
        .filter(|r| r.url.starts_with("http") && seen.insert(r.url.clone()))
        .take(limit)
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_defaults() {
        let r: SearchRequest =
            serde_json::from_value(json!({"query": "rust", "sources": ["web"]})).unwrap();
        assert_eq!(r.limit, 5);
        assert!(r.scrape_options.is_none());
        let s: SearxResponse = serde_json::from_value(json!({
            "results": [{"url": "https://a.example", "title": "A", "content": "about a", "engine": "x"}]
        }))
        .unwrap();
        assert_eq!(entry(&s.results[0], 0)["position"], 1);
    }
}
