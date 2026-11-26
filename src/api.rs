//! Firecrawl v2-compatible HTTP API (the subset this server implements).

use std::sync::Arc;

use axum::extract::{Path, Query, Request, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::crawl::{self, CrawlRequest, MapRequest};
use crate::db;
use crate::iso_time;
use crate::pdf;
use crate::scrape::{self, ScrapeError, ScrapeOptions, Scraper};
use crate::search::{self, SearchRequest};

#[derive(Clone)]
pub struct AppState {
    pub scraper: Arc<Scraper>,
    /// SHA-256 of each accepted API key (one per client); empty = no authentication.
    pub key_hashes: Vec<[u8; 32]>,
}

pub fn router(state: AppState) -> Router {
    let api = Router::new()
        .route("/v2/scrape", post(scrape_handler))
        .route("/v2/search", post(search_handler))
        .route("/v2/map", post(map_handler))
        .route("/v2/crawl", post(crawl_start))
        .route("/v2/crawl/{id}", get(crawl_status).delete(crawl_cancel))
        .route("/v2/crawl/{id}/errors", get(crawl_errors))
        .route("/v2/pdf/pages", post(pdf_pages))
        .route_layer(middleware::from_fn_with_state(state.clone(), auth));
    Router::new()
        .route("/health", get(health))
        .route("/v0/health/readiness", get(health))
        .merge(api)
        .fallback(not_found)
        .layer(tower_http::limit::RequestBodyLimitLayer::new(1 << 20))
        .layer(tower_http::trace::TraceLayer::new_for_http())
        .with_state(state)
}

pub fn hash_key(key: &str) -> [u8; 32] {
    Sha256::digest(key.as_bytes()).into()
}

async fn auth(State(st): State<AppState>, req: Request, next: Next) -> Response {
    if !st.key_hashes.is_empty() {
        let given = req
            .headers()
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.strip_prefix("Bearer "))
            .map(|k| hash_key(k.trim()));
        // comparing hashes keeps the comparison independent of the key's content
        if !given.is_some_and(|g| st.key_hashes.contains(&g)) {
            return error(
                StatusCode::UNAUTHORIZED,
                "UNAUTHORIZED",
                "missing or wrong API key",
            );
        }
    }
    next.run(req).await
}

fn error(status: StatusCode, code: &str, message: impl Into<String>) -> Response {
    (
        status,
        Json(json!({ "success": false, "code": code, "error": message.into() })),
    )
        .into_response()
}

fn scrape_error(e: ScrapeError) -> Response {
    let status = if e.client {
        StatusCode::BAD_REQUEST
    } else {
        StatusCode::INTERNAL_SERVER_ERROR
    };
    error(status, e.code, e.message)
}

async fn health(State(st): State<AppState>) -> Json<Value> {
    Json(json!({
        "status": "ok",
        "version": env!("CARGO_PKG_VERSION"),
        "browserRunning": st.scraper.browser.is_running().await,
    }))
}

async fn not_found() -> Response {
    error(
        StatusCode::NOT_FOUND,
        "NOT_FOUND",
        "not supported by this server (scrape, search, map and crawl are)",
    )
}

// --- scrape ---

#[derive(Deserialize)]
struct ScrapeBody {
    url: String,
    #[serde(flatten)]
    opts: ScrapeOptions,
}

async fn scrape_handler(State(st): State<AppState>, body: Option<Json<ScrapeBody>>) -> Response {
    let Some(Json(b)) = body else {
        return error(
            StatusCode::BAD_REQUEST,
            "BAD_REQUEST",
            "expected a JSON body with url",
        );
    };
    let url = match scrape::parse_url(&b.url) {
        Ok(u) => u,
        Err(e) => return scrape_error(e),
    };
    match st.scraper.scrape(&url, &b.opts).await {
        Ok(doc) => Json(json!({ "success": true, "data": doc })).into_response(),
        Err(e) => scrape_error(e),
    }
}

// --- search ---

async fn search_handler(State(st): State<AppState>, body: Option<Json<SearchRequest>>) -> Response {
    let Some(Json(req)) = body else {
        return error(
            StatusCode::BAD_REQUEST,
            "BAD_REQUEST",
            "expected a JSON body with query",
        );
    };
    match search::search(&st.scraper.cfg.search, &st.scraper, &req).await {
        Ok(web) => Json(json!({ "success": true, "data": { "web": web } })).into_response(),
        Err(e) => error(StatusCode::INTERNAL_SERVER_ERROR, "SEARCH_ERROR", e),
    }
}

// --- map ---

async fn map_handler(State(st): State<AppState>, body: Option<Json<MapRequest>>) -> Response {
    let Some(Json(req)) = body else {
        return error(
            StatusCode::BAD_REQUEST,
            "BAD_REQUEST",
            "expected a JSON body with url",
        );
    };
    let url = match scrape::parse_url(&req.url) {
        Ok(u) => u,
        Err(e) => return scrape_error(e),
    };
    match crawl::map(&st.scraper, &url, &req).await {
        Ok(links) => {
            let links: Vec<Value> = links.into_iter().map(|u| json!({ "url": u })).collect();
            Json(json!({ "success": true, "links": links })).into_response()
        }
        Err(e) => error(StatusCode::INTERNAL_SERVER_ERROR, "MAP_ERROR", e),
    }
}

// --- PDF pages as images (this server's own endpoint) ---

#[derive(Deserialize)]
#[serde(untagged)]
enum PageList {
    Spec(String),
    Numbers(Vec<usize>),
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PdfPagesBody {
    url: String,
    pages: PageList,
    max_age: Option<u64>,
}

async fn pdf_pages(State(st): State<AppState>, body: Option<Json<PdfPagesBody>>) -> Response {
    use base64::Engine;
    let Some(Json(b)) = body else {
        return error(
            StatusCode::BAD_REQUEST,
            "BAD_REQUEST",
            "expected a JSON body with url and pages",
        );
    };
    let cfg = &st.scraper.cfg.pdf;
    if !cfg.enabled {
        return error(
            StatusCode::NOT_FOUND,
            "NOT_FOUND",
            "PDFs are not enabled on this server",
        );
    }
    let url = match scrape::parse_url(&b.url) {
        Ok(u) => u,
        Err(e) => return scrape_error(e),
    };
    let data = match st.scraper.pdf_bytes(&url, b.max_age).await {
        Ok(d) => d,
        Err(e) => return scrape_error(e),
    };
    let total = match pdf::page_count(cfg, &data).await {
        Ok(n) => n,
        Err(e) => return error(StatusCode::BAD_REQUEST, "NOT_A_PDF", e),
    };
    let spec = match b.pages {
        PageList::Spec(s) => s,
        PageList::Numbers(v) => v.iter().map(usize::to_string).collect::<Vec<_>>().join(","),
    };
    let pages = match pdf::parse_pages(&spec, total) {
        Ok(p) => p,
        Err(e) => return error(StatusCode::BAD_REQUEST, "BAD_REQUEST", e),
    };
    if pages.len() > cfg.max_images {
        return error(
            StatusCode::BAD_REQUEST,
            "TOO_MANY_PAGES",
            format!("at most {} pages per request", cfg.max_images),
        );
    }
    let mut out = Vec::new();
    for p in pages {
        match pdf::render_page(cfg, &data, p).await {
            Ok(jpg) => out.push(json!({
                "page": p,
                "mimeType": "image/jpeg",
                "image": format!(
                    "data:image/jpeg;base64,{}",
                    base64::engine::general_purpose::STANDARD.encode(jpg)
                ),
            })),
            Err(e) => return error(StatusCode::INTERNAL_SERVER_ERROR, "RENDER_ERROR", e),
        }
    }
    Json(json!({
        "success": true,
        "data": { "url": url.as_str(), "numPages": total, "pages": out },
    }))
    .into_response()
}

// --- crawl ---

/// The address clients used to reach us (behind a reverse proxy: X-Forwarded-*).
fn base_url(headers: &HeaderMap) -> String {
    let get = |name: &str| headers.get(name).and_then(|v| v.to_str().ok());
    let host = get("x-forwarded-host")
        .or_else(|| get("host"))
        .unwrap_or("localhost");
    let proto = get("x-forwarded-proto").unwrap_or("http");
    format!("{proto}://{host}")
}

async fn crawl_start(
    State(st): State<AppState>,
    headers: HeaderMap,
    body: Option<Json<CrawlRequest>>,
) -> Response {
    let Some(Json(req)) = body else {
        return error(
            StatusCode::BAD_REQUEST,
            "BAD_REQUEST",
            "expected a JSON body with url",
        );
    };
    let url = match scrape::parse_url(&req.url) {
        Ok(u) => u,
        Err(e) => return scrape_error(e),
    };
    // refuse internal targets up front instead of failing in the background
    if let Err(e) = crate::guard::resolve(&url, st.scraper.fetcher.allow_private()).await {
        return error(StatusCode::BAD_REQUEST, "URL_BLOCKED", e);
    }
    match crawl::start(st.scraper.clone(), url, req).await {
        Ok(id) => Json(json!({
            "success": true,
            "id": id,
            "url": format!("{}/v2/crawl/{id}", base_url(&headers)),
        }))
        .into_response(),
        Err(e) => error(StatusCode::BAD_REQUEST, "BAD_REQUEST", e),
    }
}

#[derive(Deserialize)]
struct Page {
    skip: Option<i64>,
    limit: Option<i64>,
}

const STATUS_PAGE: i64 = 100;

async fn crawl_status(
    State(st): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Query(p): Query<Page>,
) -> Response {
    let pool = &st.scraper.pool;
    let crawl = match db::crawl(pool, &id).await {
        Ok(Some(c)) => c,
        Ok(None) => return error(StatusCode::NOT_FOUND, "NOT_FOUND", "no such crawl"),
        Err(e) => return error(StatusCode::INTERNAL_SERVER_ERROR, "DB_ERROR", e.to_string()),
    };
    let skip = p.skip.unwrap_or(0).max(0);
    let limit = p.limit.unwrap_or(STATUS_PAGE).clamp(1, STATUS_PAGE);
    let docs = match db::docs(pool, &id, skip, limit).await {
        Ok(d) => d,
        Err(e) => return error(StatusCode::INTERNAL_SERVER_ERROR, "DB_ERROR", e.to_string()),
    };
    let returned = docs.len() as i64;
    let data: Vec<Value> = docs
        .iter()
        .filter_map(|d| serde_json::from_str(d).ok())
        .collect();
    let next = (skip + returned < crawl.completed && returned == limit).then(|| {
        format!(
            "{}/v2/crawl/{id}?skip={}&limit={limit}",
            base_url(&headers),
            skip + returned
        )
    });
    let mut body = json!({
        "success": true,
        "status": crawl.status,
        "total": crawl.total,
        "completed": crawl.completed,
        "creditsUsed": crawl.completed,
        "expiresAt": iso_time(crawl.updated_at + st.scraper.cfg.crawl.keep_secs as i64),
        "next": next,
        "data": data,
    });
    if let Some(e) = crawl.error {
        body["error"] = json!(e);
    }
    Json(body).into_response()
}

async fn crawl_cancel(State(st): State<AppState>, Path(id): Path<String>) -> Response {
    match db::finish_crawl(&st.scraper.pool, &id, "cancelled", None, crate::now()).await {
        Ok(true) => Json(json!({ "success": true, "status": "cancelled" })).into_response(),
        Ok(false) => match db::crawl(&st.scraper.pool, &id).await {
            Ok(Some(c)) => Json(json!({ "success": true, "status": c.status })).into_response(),
            _ => error(StatusCode::NOT_FOUND, "NOT_FOUND", "no such crawl"),
        },
        Err(e) => error(StatusCode::INTERNAL_SERVER_ERROR, "DB_ERROR", e.to_string()),
    }
}

async fn crawl_errors(State(st): State<AppState>, Path(id): Path<String>) -> Response {
    match db::crawl(&st.scraper.pool, &id).await {
        Ok(Some(_)) => Json(json!({ "errors": [], "robotsBlocked": [] })).into_response(),
        Ok(None) => error(StatusCode::NOT_FOUND, "NOT_FOUND", "no such crawl"),
        Err(e) => error(StatusCode::INTERNAL_SERVER_ERROR, "DB_ERROR", e.to_string()),
    }
}
