<div align="center">

<img src="docs/kutup-mark.svg" alt="Kutup Home" width="96" />

# kutup-crawl

**Web pages to clean Markdown for LLM tools, behind a Firecrawl-compatible API, with search through SearXNG.**

![Rust](https://img.shields.io/badge/Rust-1.94-000000?logo=rust) ![SQLite](https://img.shields.io/badge/SQLite-embedded-003B57?logo=sqlite) ![License](https://img.shields.io/badge/License-AGPL--3.0--only-green)

</div>

---

A small self-hosted web reader for LLM tools: turns pages into clean Markdown, searches through
SearXNG, maps and crawls sites. It speaks a subset of the **Firecrawl v2 API**, so existing
clients (`firecrawl-mcp`, the Firecrawl SDKs) work by pointing them at it.

kutup-crawl is part of **Kutup Home**, a set of self-hosted apps by the author of
[Kutup](https://github.com/kutup-project/kutup). Each app can be used alone, and so can this one: it
needs nothing from the others. Within Kutup Home,
[kutup-home-ai-chat](https://github.com/kutup-project/kutup-home-ai-chat) uses it to fetch web pages.
The repository is called `kutup-home-crawl`; the program, its package, user and paths are called
`kutup-crawl`.

> **Status:** early (0.1.0). It is in use in the author's own setup, and config keys or details
> of the API may still change.

- **One binary, SQLite, no queue servers.** About 40 MB of memory while idle.
- **Headless Chromium only when needed.** Pages are downloaded directly first; a page that looks
  script-rendered (or blocks plain downloads) is opened in Chromium, which starts on demand and
  stops again after `idle_secs` without a page.
- **Only public addresses.** Every hostname is resolved and checked (also on each redirect, and
  for every request a browser tab makes), so a page or a model can't point it at the internal
  network. See [Address checks](#address-checks) for what this covers and what it does not.
- **Cache.** Downloaded pages are kept in SQLite; `maxAge` (ms) controls reuse like in Firecrawl.

## API

All endpoints take and return JSON (request bodies up to 1 MiB). With `KUTUP_CRAWL_API_KEY` set
(several keys, one per client, separated by commas), the `/v2/…` endpoints need
`Authorization: Bearer <key>`; without it they are open to anyone who can reach the port. Errors
are `{success: false, code, error}`.

| Endpoint | What it does |
|---|---|
| `POST /v2/scrape` | `{url, formats?, onlyMainContent?, includeTags?, excludeTags?, removeBase64Images?, waitFor?, timeout?, maxAge?, storeInCache?, engine?}` → `{success, data: {markdown, html?, rawHtml?, links?, metadata}}` |
| `POST /v2/search` | `{query, limit?, lang?, scrapeOptions?}` → `{success, data: {web: [{url, title, description, position, markdown?…}]}}` (needs `search.searxng_url`; `limit` 1–20, default 5) |
| `POST /v2/map` | `{url, search?, limit?, includeSubdomains?, sitemap?, ignoreQueryParameters?}` → `{success, links: [{url}]}` |
| `POST /v2/crawl` | `{url, limit?, maxDiscoveryDepth?, includePaths?, excludePaths?, crawlEntireDomain?, allowSubdomains?, allowExternalLinks?, sitemap?, ignoreQueryParameters?, delay?, maxConcurrency?, scrapeOptions?}` → `{success, id, url}` |
| `GET /v2/crawl/{id}` | `{success, status, total, completed, creditsUsed, expiresAt, next, data: [documents]}` (at most 100 per page: `?skip=&limit=`, or follow `next`) |
| `DELETE /v2/crawl/{id}` | cancels a running crawl → `{success, status}` |
| `GET /v2/crawl/{id}/errors` | for client compatibility: always `{errors: [], robotsBlocked: []}` for a known crawl (per-page errors are not recorded) |
| `POST /v2/pdf/pages` | this server's own: `{url, pages: "1-3" or [1,2], maxAge?}` → `{success, data: {url, numPages, pages: [{page, mimeType, image: "data:image/jpeg;base64,…"}]}}` (at most `pdf.max_images` pages per request) |
| `GET /health` | `{status, version, browserRunning}` (no key needed) |
| `GET /v0/health/readiness` | the same answer as `/health`, under the path Firecrawl clients probe (no key needed) |

Any other path answers 404 with code `NOT_FOUND`.

- **Formats:** `markdown` (default), `html` (the cleaned content), `rawHtml`, `links`. Others
  (screenshot, json, summary, …) are refused with `UNSUPPORTED_FORMAT`.
- **`engine`** (this server's own option): `auto` (default), `fetch` (never the browser),
  `browser` (always). `waitFor` implies the browser.
- **`timeout`** (ms) limits one scrape as a whole: default 60 s, between 1 s and 5 min.
- **Crawls** stay inside the start URL's path unless `crawlEntireDomain` is set, follow
  robots.txt (`crawl.respect_robots`) and are kept for `crawl.keep_secs` after they end.
- **PDFs** come back as their text, page by page (`<!-- page N -->` markers, `metadata.numPages`);
  scanned PDFs say so, and their pages can be rendered as images for a vision model.
- Not implemented: extract, batch scrape, agent, screenshots.

## Requirements

To build: only Docker with [`scripts/build-dist.sh`](#build), which `install.sh` uses in a
clone. Without Docker:

- Rust 1.94 or newer (`rust-version` in `Cargo.toml`; edition 2024; install it with rustup where
  the distribution's package is older) and a C compiler (SQLite is compiled in). For the static musl build also the target (`rustup target add
  x86_64-unknown-linux-musl`) and a musl C compiler (`musl-tools` on Debian).

To run (Linux; other Unix systems are untested). `install.sh` installs Chromium and poppler-utils
with apt-get on Debian, and the container image includes both:

- **Chromium**, optional: only for pages that need JavaScript. The program looks for `chromium`,
  `chromium-browser`, `google-chrome`, `google-chrome-stable` or `chromium-headless-shell` in
  `PATH`, or uses `browser.executable`. Without it set `browser.enabled = false`; pages are then
  only downloaded.
- **poppler-utils**, optional: `pdftotext`, `pdfinfo` and `pdftoppm` are run for PDFs. Without
  them set `pdf.enabled = false`.
- **A SearXNG instance** with the JSON format enabled (`search: formats: [html, json]` in its
  `settings.yml`), optional: only for `/v2/search`.

## Layout

```
src/         main, api (HTTP), scrape, extract (HTML → Markdown), fetch, browser (Chromium),
             search (SearXNG), crawl (map + crawl), pdf (poppler), guard (address checks), db, config
migrations/  SQLite schema (embedded, applied at start)
deploy/      systemd unit, nftables egress rules (template), release.Dockerfile,
             compose/ (compose.yaml and the container's config.toml)
scripts/     build-dist.sh (builds in Docker, used by install.sh and the release workflow)
install.sh   installs or upgrades on Linux with systemd
Dockerfile   the container image, built from source
```

## Build

`scripts/build-dist.sh . dist` builds a static binary (musl) in Docker and collects everything an
installation needs in `dist/`; the release workflow and `install.sh` use it. Without it:

```sh
cargo build --release                                       # target/release/kutup-crawl
cargo build --release --target x86_64-unknown-linux-musl    # static: target/x86_64-unknown-linux-musl/release/kutup-crawl
```

The static build also works in the official Alpine image, which needs no cross toolchain; the
binary is written to `target-musl/release/kutup-crawl`:

```sh
docker run --rm -v "$PWD":/src -w /src -e CARGO_TARGET_DIR=/src/target-musl rust:1-alpine \
  sh -c "apk add --no-cache musl-dev && cargo build --release --locked"
```

## Development

```sh
cp config.example.toml config.toml   # then set db = "./kutup-crawl.db"; optionally search.searxng_url
cargo run -- config.toml             # listens on 127.0.0.1:3002
curl -s localhost:3002/v2/scrape -H 'Content-Type: application/json' \
     -d '{"url":"https://example.com"}'
cargo test && cargo clippy --all-targets
```

## Configuration

`kutup-crawl [CONFIG]`: the config file is the first argument, else `$KUTUP_CRAWL_CONFIG`, else
`/etc/kutup-crawl/config.toml`. The file must exist, but every key is optional;
[`config.example.toml`](config.example.toml) lists all of them with their defaults and can be
used as it is. Unknown keys are refused at start.

| Key | Default | |
|---|---|---|
| `listen` | `"127.0.0.1:3002"` | address and port |
| `db` | `"/var/lib/kutup-crawl/kutup-crawl.db"` | SQLite file (cache, crawls, PDFs), created at start |
| `fetch.user_agent` | a desktop Chrome string ending in `kutup-crawl/<version>` | also used by the browser |
| `fetch.timeout_secs` | `20` | one download |
| `fetch.max_bytes` | `25000000` | largest page or PDF |
| `fetch.concurrency` | `8` | downloads at the same time, all requests together (at least 1) |
| `fetch.allow_private_hosts` | `[]` | host names (or IP addresses, as written in the URL) that may be read although they are not public |
| `browser.enabled` | `true` | |
| `browser.executable` | `""` | empty = search `PATH` (see Requirements) |
| `browser.no_sandbox` | `false` | start Chromium with `--no-sandbox` |
| `browser.max_pages` | `2` | tabs at the same time (at least 1) |
| `browser.idle_secs` | `120` | Chromium stops after this long without a page |
| `browser.timeout_secs` | `30` | one page |
| `browser.settle_ms` | `1000` | wait after the load event |
| `search.searxng_url` | `""` | base URL of SearXNG; empty switches `/v2/search` off |
| `search.engines` | `""` | passed to SearXNG as `engines`; empty = its defaults |
| `search.language` | `"auto"` | used when a request has no `lang` |
| `search.timeout_secs` | `15` | |
| `cache.default_max_age_secs` | `172800` | used when a request sends no `maxAge` |
| `cache.keep_secs` | `604800` | cached pages older than this are deleted |
| `crawl.max_pages` | `200` | upper bound for a crawl's `limit` |
| `crawl.max_depth` | `5` | upper bound for `maxDiscoveryDepth` |
| `crawl.concurrency` | `2` | pages of one crawl at the same time (at least 1) |
| `crawl.respect_robots` | `true` | |
| `crawl.keep_secs` | `86400` | finished crawls are deleted after this |
| `crawl.max_map_links` | `5000` | upper bound for `/v2/map` |
| `pdf.enabled` | `true` | |
| `pdf.pdftotext`, `pdf.pdftoppm`, `pdf.pdfinfo` | the program names | path or name of each poppler program |
| `pdf.timeout_secs` | `30` | one poppler run |
| `pdf.max_text_pages` | `300` | text is extracted up to this page |
| `pdf.max_images` | `4` | pages per `/v2/pdf/pages` request |
| `pdf.image_max_px` | `1400` | longer side of a rendered page |
| `pdf.jpeg_quality` | `80` | |

Environment: `KUTUP_CRAWL_API_KEY` (the accepted API keys, separated by commas; unset = no
authentication, which is only sensible on a private address), `KUTUP_CRAWL_CONFIG` (config path),
`RUST_LOG` (log filter, default `kutup_crawl=info,tower_http=warn`).

## Address checks

The service fetches URLs chosen by its clients and by the pages it reads, so it refuses
everything that is not a public address:

- Only `http` and `https`. The host is resolved once; if any of its addresses is private,
  loopback, link-local, carrier-grade NAT, documentation, multicast or otherwise reserved (IPv4
  and IPv6, including IPv4 addresses wrapped in IPv6), the request is refused with `URL_BLOCKED`.
- Plain downloads connect to exactly the addresses that were checked (no second DNS lookup), and
  every redirect is checked the same way.
- In the browser, every request of a tab is paused and checked before it may continue; if the
  requests cannot be paused the page is not loaded.
- `fetch.allow_private_hosts` lists the exceptions.

Known limits of the browser path: Chromium resolves names itself after the check, so a host
whose DNS answer changes in between (DNS rebinding) is not caught there, and connections that
are not page requests (WebSockets) are not paused. The egress rules below close these gaps at
the firewall; without them, set `browser.enabled = false` if the machine can reach services you
would not expose to arbitrary web pages.

## Install

On Linux with systemd (x86-64 or ARM64), as root. The latest release, a static binary checked
against its SHA-256:

```sh
curl -fsSL https://raw.githubusercontent.com/kutup-project/kutup-home-crawl/main/install.sh | sudo sh
```

Or from a clone, which builds the checked-out commit in Docker (nothing else is needed):

```sh
git clone https://github.com/kutup-project/kutup-home-crawl
cd kutup-home-crawl
sudo ./install.sh                 # sudo ./install.sh --release   installs the latest release instead
```

On Debian the installer first installs the missing runtime packages (`chromium`,
`poppler-utils`, `ca-certificates`) with apt-get and says so. On Ubuntu, whose Chromium is a snap
that does not run inside the service's sandbox, it installs poppler-utils and asks for Google
Chrome (`browser.executable = "google-chrome-stable"`) or `browser.enabled = false`; on other
distributions it says what is missing and goes on. It creates the system user `kutup-crawl`, an
empty `/etc/kutup-crawl/env` (mode 600) and, on a first install, the config from
`config.example.toml`, and enables the service without starting it. Then:

```sh
"${EDITOR:-vi}" /etc/kutup-crawl/env     # a line KUTUP_CRAWL_API_KEY=… (several keys separated by commas)
systemctl start kutup-crawl
curl -s localhost:3002/health
```

Running the installer again upgrades: it stops the service (requests in progress finish first),
replaces the program and starts the service again. It never overwrites `config.toml`, `env` or
the unit file; the shipped versions are kept in `/usr/local/share/kutup-crawl/` for comparison
(with the egress template). A specific release: `... | sudo sh -s -- --release v0.1.0`.

By hand (Debian 13), with the binary from the [build](#build) step you used:

```sh
apt install chromium poppler-utils
useradd --system --home /var/lib/kutup-crawl --shell /usr/sbin/nologin kutup-crawl
install -m 755 target/x86_64-unknown-linux-musl/release/kutup-crawl /usr/local/bin/
install -d /etc/kutup-crawl && install -m 644 config.example.toml /etc/kutup-crawl/config.toml
install -m 600 /dev/null /etc/kutup-crawl/env      # then add a line KUTUP_CRAWL_API_KEY=…
install -m 644 deploy/kutup-crawl.service /etc/systemd/system/
systemctl daemon-reload && systemctl enable --now kutup-crawl
curl -s localhost:3002/health
```

The example config works unchanged: it listens on `127.0.0.1:3002` with search switched off. Set
`search.searxng_url` for `/v2/search`, and `listen` (or a reverse proxy) to reach it from other
machines; only the machines that use it should be able to. The unit needs
`/etc/kutup-crawl/env` to exist, even if empty.

In an unprivileged container Chromium's sandbox usually can't start: set `browser.no_sandbox =
true` (the address checks still apply, and so do the egress rules if you load them).

### Docker

Images for linux/amd64 and linux/arm64 are published with each release:
`ghcr.io/kutup-project/kutup-home-crawl:<version>` (and `:latest`). They are Debian 13 slim with
Chromium and poppler-utils, and run unprivileged (uid 65532). The image has its own
configuration, [`deploy/compose/config.toml`](deploy/compose/config.toml): it listens on all
addresses inside the container and starts Chromium with `--no-sandbox`, because Chromium's
sandbox needs user namespaces, which Docker's default seccomp profile does not allow. The
container is the boundary instead: no capabilities, `no-new-privileges`, a read-only root file
system; the address checks still apply to every request of a tab. The database lives in the
volume `/var/lib/kutup-crawl`. Chromium needs a writable `/tmp` (a tmpfs); it is started with
`--disable-dev-shm-usage`, so Docker's small `/dev/shm` is enough. With
[`deploy/compose/compose.yaml`](deploy/compose/compose.yaml):

```sh
mkdir kutup-crawl && cd kutup-crawl
curl -fsSLO https://raw.githubusercontent.com/kutup-project/kutup-home-crawl/main/deploy/compose/compose.yaml
curl -fsSLO https://raw.githubusercontent.com/kutup-project/kutup-home-crawl/main/deploy/compose/config.toml
install -m 600 /dev/null .env && "${EDITOR:-vi}" .env   # KUTUP_CRAWL_API_KEY=…
docker compose up -d
curl -s localhost:3002/health
```

The port is published on `127.0.0.1` only; publish it on a private address, or put a reverse
proxy in front, for the machines that use it. The [egress rules](#egress-rules-optional-hardening)
match the `kutup-crawl` user on the host and do not cover a container; there the same limits
need firewall rules for the container's network (for example in Docker's `DOCKER-USER` chain).

`docker build -t kutup-crawl .` builds the same image from source.

### Backup and upgrade

The database holds only the cache, finished crawls and stored PDFs, all
of which expire by themselves; it can be deleted while the service is stopped, and it is not
backed up. To upgrade, run `install.sh` again (see above); by hand, replace the binary and
restart; with Docker, change the image tag in `compose.yaml` and `docker compose up -d`. Schema
changes are applied at start. To go back to an older version, delete the database while the
service is stopped.

### Egress rules (optional hardening)

[`deploy/egress.nft`](deploy/egress.nft) is an nftables **template** that stops the
`kutup-crawl` user (and Chromium, which runs as it) from connecting to private networks at all,
whatever the program does. It is not needed for the service to work, and **it must be edited
before it is loaded**: it accepts two destinations before the reject rules, and both are
placeholder addresses.

1. `apt install nftables` and copy the file:
   `install -m 644 deploy/egress.nft /etc/kutup-crawl/egress.nft`
2. Edit `/etc/kutup-crawl/egress.nft` and replace:
   - `192.0.2.53` with the DNS resolver of the host (see `/etc/resolv.conf`; `127.0.0.53` with
     systemd-resolved). Resolvers are usually on a private or loopback address, which the reject
     rules below would otherwise block: with the placeholder left in, the service can no longer
     resolve any name. Repeat the rule for each resolver; delete it if the resolver is public.
   - `192.0.2.10` and port `8888` with the address and port of your SearXNG instance, which is
     normally on the private network too. Delete the rule if you don't use search.
   - Add a similar accept rule for each host in `fetch.allow_private_hosts`.
3. Check the syntax, then load it (the `kutup-crawl` user must exist):
   ```sh
   nft -c -f /etc/kutup-crawl/egress.nft
   nft -f /etc/kutup-crawl/egress.nft
   curl -s localhost:3002/v2/scrape -H 'Content-Type: application/json' \
        -H 'Authorization: Bearer <key>' -d '{"url":"https://example.com","maxAge":0}'
   ```
   If the scrape fails with "could not resolve", the DNS rule is wrong; `nft list table inet
   kutup_crawl_egress` shows the counters of the reject rules, `nft delete table inet
   kutup_crawl_egress` removes the rules again.
4. Rules loaded with `nft -f` are gone after a reboot. To keep them, add
   `include "/etc/kutup-crawl/egress.nft"` to `/etc/nftables.conf` and enable the service that
   loads that file (`systemctl enable nftables`), or load the file from a systemd unit of your
   own that runs `nft -f /etc/kutup-crawl/egress.nft` before `kutup-crawl.service`.

### firecrawl-mcp

```sh
FIRECRAWL_API_URL=https://crawl.example.com FIRECRAWL_API_KEY=<key> npx -y firecrawl-mcp
```

## Security

Please report vulnerabilities privately, see [SECURITY.md](SECURITY.md).

## Third-party licences

[`THIRD-PARTY-LICENSES`](THIRD-PARTY-LICENSES) lists the Rust crates compiled into the binary
with their licence texts. The MPL-2.0 crates among them (`cssparser`, `cssparser-macros`,
`selectors`, `dtoa-short`) are named in their own section with the address of their source. The
file is generated with
[cargo-about](https://github.com/EmbarkStudios/cargo-about) from `about.toml` and `about.hbs`;
regenerate it whenever `Cargo.lock` changes:

```sh
cargo install --locked --features cli cargo-about    # once
cargo about generate --locked about.hbs -o THIRD-PARTY-LICENSES
```

Chromium and poppler are separate programs under their own licences and are not distributed
with kutup-crawl.

## License

**AGPL-3.0-only** — Copyright (c) 2026 Alperen Albayrak. See [LICENSE](LICENSE).

The Kutup names and the three-diamond mark are not granted by the AGPL; see [TRADEMARK.md](TRADEMARK.md).
