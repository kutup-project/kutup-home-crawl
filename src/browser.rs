//! Headless Chromium, started on the first page that needs JavaScript and shut down again after
//! `idle_secs` without one. Every request the page makes is paused and checked against the
//! public-address rules; images, media and fonts are not loaded at all.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use chromiumoxide::cdp::browser_protocol::fetch::{
    ContinueRequestParams, EnableParams, EventRequestPaused, FailRequestParams,
};
use chromiumoxide::cdp::browser_protocol::network::{ErrorReason, ResourceType};
use chromiumoxide::{Browser as Chrome, BrowserConfig, Page};
use futures_util::StreamExt;
use tokio::sync::{Mutex, Semaphore};
use tokio::task::JoinHandle;
use tracing::{debug, info, warn};
use url::Url;

use crate::config;
use crate::guard;

pub struct Browser {
    cfg: config::Browser,
    allow_private: Vec<String>,
    user_agent: String,
    pages: Semaphore,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    running: Option<Running>,
    active: usize,
    last_used: Option<Instant>,
}

struct Running {
    chrome: Arc<Chrome>,
    handler: JoinHandle<()>,
    // removed with the browser
    _profile: TempDir,
}

/// A rendered page.
pub struct Rendered {
    pub final_url: Url,
    pub html: String,
}

impl Browser {
    pub fn new(cfg: &config::Browser, fetch: &config::Fetch) -> Arc<Self> {
        let me = Arc::new(Self {
            cfg: cfg.clone(),
            allow_private: fetch.allow_private_hosts.clone(),
            user_agent: fetch.user_agent.clone(),
            pages: Semaphore::new(cfg.max_pages),
            state: Mutex::new(State::default()),
        });
        let reaper = Arc::downgrade(&me);
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_secs(10));
            loop {
                tick.tick().await;
                let Some(b) = reaper.upgrade() else { break };
                b.stop_if_idle().await;
            }
        });
        me
    }

    pub fn enabled(&self) -> bool {
        self.cfg.enabled
    }

    pub async fn is_running(&self) -> bool {
        self.state.lock().await.running.is_some()
    }

    /// Loads `url` in a fresh tab and returns the page's HTML after scripts ran.
    pub async fn render(
        &self,
        url: &Url,
        wait_ms: u64,
        timeout: Duration,
    ) -> Result<Rendered, String> {
        if !self.cfg.enabled {
            return Err("the browser is disabled".into());
        }
        // the first address check happens here, so an internal URL never reaches Chromium
        guard::resolve(url, &self.allow_private).await?;
        let _permit = self.pages.acquire().await.map_err(|_| "shutting down")?;
        let chrome = self.checkout().await?;
        let result = tokio::time::timeout(timeout, self.load(&chrome, url, wait_ms)).await;
        self.checkin().await;
        match result {
            Ok(r) => r,
            Err(_) => Err("the page did not finish loading in time".into()),
        }
    }

    async fn load(&self, chrome: &Chrome, url: &Url, wait_ms: u64) -> Result<Rendered, String> {
        let page = chrome
            .new_page("about:blank")
            .await
            .map_err(|e| format!("could not open a tab: {e}"))?;
        // without the request checks the tab must not load anything
        let guard_task = match self.intercept(&page).await {
            Ok(t) => t,
            Err(e) => {
                let _ = page.close().await;
                return Err(e);
            }
        };
        let out = async {
            page.set_user_agent(self.user_agent.as_str())
                .await
                .map_err(|e| format!("browser error: {e}"))?;
            page.goto(url.as_str())
                .await
                .map_err(|e| format!("could not load the page: {e}"))?;
            let settle = self.cfg.settle_ms.max(wait_ms);
            if settle > 0 {
                tokio::time::sleep(Duration::from_millis(settle)).await;
            }
            let html = page
                .content()
                .await
                .map_err(|e| format!("could not read the page: {e}"))?;
            let final_url = page
                .url()
                .await
                .ok()
                .flatten()
                .and_then(|u| Url::parse(&u).ok())
                .unwrap_or_else(|| url.clone());
            Ok(Rendered { final_url, html })
        }
        .await;
        guard_task.abort();
        let _ = page.close().await;
        out
    }

    /// Pauses every request of the page, lets through only public http(s) addresses. Fails when
    /// the requests cannot be paused, so a page is never loaded unchecked.
    async fn intercept(&self, page: &Page) -> Result<JoinHandle<()>, String> {
        let unavailable = |e: chromiumoxide::error::CdpError| {
            warn!("request interception unavailable: {e}");
            "the browser could not check the page's requests".to_string()
        };
        let mut events = page
            .event_listener::<EventRequestPaused>()
            .await
            .map_err(unavailable)?;
        page.execute(EnableParams::default())
            .await
            .map_err(unavailable)?;
        let page = page.clone();
        let allow = self.allow_private.clone();
        Ok(tokio::spawn(async move {
            // one address check per host and tab
            let mut verdicts: std::collections::HashMap<String, bool> = Default::default();
            while let Some(ev) = events.next().await {
                let id = ev.request_id.clone();
                let blocked = matches!(
                    ev.resource_type,
                    ResourceType::Image | ResourceType::Media | ResourceType::Font
                );
                let allowed =
                    !blocked && request_allowed(&ev.request.url, &allow, &mut verdicts).await;
                let res = if allowed {
                    page.execute(ContinueRequestParams::new(id))
                        .await
                        .map(|_| ())
                } else {
                    debug!(url = %ev.request.url, "blocked request");
                    page.execute(FailRequestParams::new(id, ErrorReason::BlockedByClient))
                        .await
                        .map(|_| ())
                };
                if res.is_err() {
                    break; // tab closed
                }
            }
        }))
    }

    async fn checkout(&self) -> Result<Arc<Chrome>, String> {
        let mut st = self.state.lock().await;
        if st.running.is_none() {
            st.running = Some(self.launch().await?);
        }
        st.active += 1;
        Ok(st.running.as_ref().expect("just started").chrome.clone())
    }

    async fn checkin(&self) {
        let mut st = self.state.lock().await;
        st.active = st.active.saturating_sub(1);
        st.last_used = Some(Instant::now());
    }

    async fn stop_if_idle(&self) {
        let mut st = self.state.lock().await;
        let idle = st
            .last_used
            .is_some_and(|t| t.elapsed() >= Duration::from_secs(self.cfg.idle_secs));
        if st.active == 0
            && idle
            && st.running.is_some()
            && let Some(r) = st.running.take()
        {
            stop(r).await;
            info!("browser stopped after {}s idle", self.cfg.idle_secs);
        }
    }

    pub async fn shutdown(&self) {
        if let Some(r) = self.state.lock().await.running.take() {
            stop(r).await;
        }
    }

    async fn launch(&self) -> Result<Running, String> {
        let exe = find_executable(&self.cfg.executable)
            .ok_or("no Chromium found (set browser.executable)")?;
        let profile = TempDir::new()?;
        let mut builder = BrowserConfig::builder()
            .chrome_executable(&exe)
            .new_headless_mode()
            .user_data_dir(&profile.0)
            .launch_timeout(Duration::from_secs(20))
            .request_timeout(Duration::from_secs(self.cfg.timeout_secs))
            .args([
                "--disable-gpu",
                "--disable-dev-shm-usage",
                "--disable-extensions",
                "--disable-background-networking",
                "--disable-sync",
                "--disable-default-apps",
                "--disable-component-update",
                "--dns-prefetch-disable",
                "--mute-audio",
                "--no-first-run",
                // no WebRTC connections around the request checks
                "--force-webrtc-ip-handling-policy=disable_non_proxied_udp",
                "--js-flags=--max-old-space-size=256",
            ]);
        if self.cfg.no_sandbox {
            builder = builder.no_sandbox();
        }
        let config = builder.build()?;
        let (chrome, mut handler) = Chrome::launch(config)
            .await
            .map_err(|e| format!("could not start Chromium: {e}"))?;
        let handler = tokio::spawn(async move {
            while let Some(ev) = handler.next().await {
                if ev.is_err() {
                    debug!("browser connection event error");
                }
            }
        });
        info!(exe = %exe.display(), "browser started");
        Ok(Running {
            chrome: Arc::new(chrome),
            handler,
            _profile: profile,
        })
    }
}

async fn stop(r: Running) {
    match Arc::try_unwrap(r.chrome) {
        Ok(mut chrome) => {
            let _ = chrome.close().await;
            let _ = chrome.wait().await;
        }
        Err(shared) => drop(shared), // killed on drop once the last tab is gone
    }
    r.handler.abort();
}

async fn request_allowed(
    raw: &str,
    allow: &[String],
    verdicts: &mut std::collections::HashMap<String, bool>,
) -> bool {
    let Ok(u) = Url::parse(raw) else {
        return false;
    };
    if matches!(u.scheme(), "data" | "blob" | "about") {
        return true;
    }
    let key = format!(
        "{}://{}:{}",
        u.scheme(),
        u.host_str().unwrap_or_default(),
        u.port_or_known_default().unwrap_or(0)
    );
    if let Some(v) = verdicts.get(&key) {
        return *v;
    }
    let ok = guard::resolve(&u, allow).await.is_ok();
    verdicts.insert(key, ok);
    ok
}

fn find_executable(configured: &str) -> Option<PathBuf> {
    let candidates: Vec<&str> = if configured.is_empty() {
        vec![
            "chromium",
            "chromium-browser",
            "google-chrome",
            "google-chrome-stable",
            // the browser without a desktop (Debian's chromium-headless-shell): what the image has
            "chromium-headless-shell",
        ]
    } else {
        vec![configured]
    };
    for c in candidates {
        let p = PathBuf::from(c);
        if p.is_absolute() {
            if p.is_file() {
                return Some(p);
            }
            continue;
        }
        let path = std::env::var_os("PATH")?;
        if let Some(found) = std::env::split_paths(&path)
            .map(|d| d.join(c))
            .find(|f| f.is_file())
        {
            return Some(found);
        }
    }
    None
}

/// A private profile directory per browser start, removed when the browser stops.
struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Result<Self, String> {
        let dir = std::env::temp_dir().join(format!("kutup-crawl-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).map_err(|e| format!("could not create a profile: {e}"))?;
        Ok(Self(dir))
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn tab_requests_follow_the_address_rules() {
        let mut v = Default::default();
        for bad in [
            "http://127.0.0.1:9222/json",
            "http://[::1]/",
            "http://169.254.169.254/latest/meta-data/",
            "http://2130706433/",
            "file:///etc/passwd",
            "ftp://192.0.2.1/",
            "ws://127.0.0.1/",
            "chrome://settings/",
            "view-source:http://127.0.0.1/",
            "not a url",
        ] {
            assert!(
                !request_allowed(bad, &[], &mut v).await,
                "{bad} must be refused"
            );
        }
        for ok in ["data:text/plain,x", "about:blank", "http://1.1.1.1/"] {
            assert!(
                request_allowed(ok, &[], &mut v).await,
                "{ok} must be allowed"
            );
        }
        assert!(
            request_allowed(
                "http://127.0.0.1/",
                &["127.0.0.1".into()],
                &mut Default::default()
            )
            .await
        );
    }
}
