# kutup-crawl

A small self-hosted web reader for LLM tools: turns pages into clean Markdown, searches through
SearXNG, maps and crawls sites. It speaks a subset of the **Firecrawl v2 API**, so existing
clients (`firecrawl-mcp`, the Firecrawl SDKs) work by pointing them at it.

- **One binary, SQLite, no queue servers.** About 40 MB of memory while idle.
- **Headless Chromium only when needed.** Pages are downloaded directly first; a page that looks
  script-rendered (or blocks plain downloads) is opened in Chromium, which starts on demand and
  stops again after `idle_secs` without a page.
- **Only public addresses.** Every hostname is resolved and checked (also on each redirect, and
  for every request a browser tab makes), so a page or a model can't point it at the internal
  network. `deploy/egress.nft` adds the same rule at the firewall.
- **Cache.** Downloaded pages are kept in SQLite; `maxAge` (ms) controls reuse like in Firecrawl.

## API

All endpoints take and return JSON; with `KUTUP_CRAWL_API_KEY` set (several keys, one per client,
separated by commas), send `Authorization: Bearer <key>`.

| Endpoint | What it does |
|---|---|
| `POST /v2/scrape` | `{url, formats?, onlyMainContent?, includeTags?, excludeTags?, waitFor?, timeout?, maxAge?, storeInCache?, engine?}` → `{success, data: {markdown, html?, rawHtml?, links?, metadata}}` |
| `POST /v2/search` | `{query, limit?, lang?, scrapeOptions?}` → `{success, data: {web: [{url, title, description, position, markdown?…}]}}` |
| `POST /v2/map` | `{url, search?, limit?, includeSubdomains?, sitemap?, ignoreQueryParameters?}` → `{success, links: [{url}]}` |
| `POST /v2/crawl` | `{url, limit?, maxDiscoveryDepth?, includePaths?, excludePaths?, crawlEntireDomain?, allowSubdomains?, allowExternalLinks?, sitemap?, delay?, maxConcurrency?, scrapeOptions?}` → `{success, id, url}` |
| `GET /v2/crawl/{id}` | `{status, total, completed, next, data: [documents]}` (100 per page, follow `next`) |
| `DELETE /v2/crawl/{id}` | cancels a running crawl |
| `POST /v2/pdf/pages` | this server's own: `{url, pages: "1-3" or [1,2], maxAge?}` → `{success, data: {numPages, pages: [{page, mimeType, image: "data:image/jpeg;base64,…"}]}}` (at most `pdf.max_images` pages per request) |
| `GET /health` | `{status, version, browserRunning}` (no key needed) |

- **Formats:** `markdown` (default), `html` (the cleaned content), `rawHtml`, `links`. Others
  (screenshot, json, summary, …) are refused with `UNSUPPORTED_FORMAT`.
- **`engine`** (this server's own option): `auto` (default), `fetch` (never the browser),
  `browser` (always). `waitFor` implies the browser.
- **Crawls** stay inside the start URL's path unless `crawlEntireDomain` is set, follow
  robots.txt (`crawl.respect_robots`) and are kept for `crawl.keep_secs` after they end.
- **PDFs** come back as their text, page by page (`<!-- page N -->` markers, `metadata.numPages`);
  scanned PDFs say so, and their pages can be rendered as images for a vision model.
- Not implemented: extract, batch scrape, agent, screenshots.

## Layout

```
src/         main, api (HTTP), scrape, extract (HTML → Markdown), fetch, browser (Chromium),
             search (SearXNG), crawl (map + crawl), pdf (poppler), guard (address checks), db, config
migrations/  SQLite schema (embedded, applied at start)
deploy/      systemd unit, nftables egress rules
```

## Development

```sh
cp config.example.toml config.toml   # set listen, db, search.searxng_url, browser.executable
cargo run -- config.toml
curl -s localhost:3002/v2/scrape -H 'Content-Type: application/json' \
     -d '{"url":"https://example.com"}'
cargo test && cargo clippy --all-targets
```

## Deployment (Debian 12)

```sh
cargo build --release --target x86_64-unknown-linux-musl
apt install chromium poppler-utils nftables
useradd --system --home /var/lib/kutup-crawl --shell /usr/sbin/nologin kutup-crawl
install -m 755 target/x86_64-unknown-linux-musl/release/kutup-crawl /usr/local/bin/
install -d /etc/kutup-crawl && install -m 644 config.example.toml /etc/kutup-crawl/config.toml
install -m 600 /dev/null /etc/kutup-crawl/env      # KUTUP_CRAWL_API_KEY=…
install -m 644 deploy/egress.nft /etc/kutup-crawl/ && nft -f /etc/kutup-crawl/egress.nft
install -m 644 deploy/kutup-crawl.service /etc/systemd/system/
systemctl daemon-reload && systemctl enable --now kutup-crawl
```

In an unprivileged container Chromium's sandbox usually can't start: set `browser.no_sandbox =
true` (the address checks and the egress rules still apply).

### firecrawl-mcp

```sh
FIRECRAWL_API_URL=https://crawl.example.com FIRECRAWL_API_KEY=<key> npx -y firecrawl-mcp
```

## License

**AGPL-3.0-only** — Copyright (c) 2026 Alperen Albayrak. See [LICENSE](LICENSE).

The Kutup name and logo are not granted by the AGPL; see [TRADEMARK.md](https://github.com/kutupbt/kutup/blob/main/TRADEMARK.md) in the main repository.
