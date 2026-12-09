#!/bin/sh
# Installs or upgrades kutup-crawl on Linux with systemd. Run as root.
#
# The latest release (a static binary, checked against its SHA-256):
#   curl -fsSL https://raw.githubusercontent.com/kutup-project/kutup-home-crawl/main/install.sh | sudo sh
#
# From a clone (builds the checked-out commit in Docker):
#   git clone https://github.com/kutup-project/kutup-home-crawl
#   cd kutup-home-crawl
#   sudo ./install.sh
#
# Options:
#   --release [TAG]   download a release even inside a clone (default: the latest; e.g. v0.1.0)
#   -h, --help        this text
#
# On Debian, Chromium and poppler-utils are installed with apt-get when missing; elsewhere the
# installer says what to install. An existing configuration, env file and systemd unit are never
# overwritten. An upgrade stops the service (requests in progress finish first), replaces the
# program and starts it again.
set -eu

REPO=kutup-project/kutup-home-crawl
SERVICE=kutup-crawl
USER_NAME=kutup-crawl
BIN=/usr/local/bin/kutup-crawl
SHARE=/usr/local/share/kutup-crawl
ETC=/etc/kutup-crawl
CONFIG=$ETC/config.toml
ENV_FILE=$ETC/env
STATE=/var/lib/kutup-crawl
UNIT=/etc/systemd/system/$SERVICE.service

say() { printf '%s\n' "$*"; }
die() { printf 'install.sh: %s\n' "$*" >&2; exit 1; }

usage() { sed -n '2,20s/^# \{0,1\}//p' "$0" 2>/dev/null || say "see the comment at the top of install.sh"; }

# ---------------------------------------------------------------- arguments

mode=auto
tag=
while [ $# -gt 0 ]; do
  case $1 in
    --release)
      mode=release
      case ${2:-} in v*) tag=$2; shift ;; esac
      ;;
    -h | --help) usage; exit 0 ;;
    *) die "unknown option: $1 (see --help)" ;;
  esac
  shift
done

[ "$(id -u)" = 0 ] || die "run as root (sudo)"
[ "$(uname -s)" = Linux ] || die "Linux only"
command -v systemctl >/dev/null 2>&1 || die "systemd is required"

# A clone: install.sh sits next to kutup-crawl's Cargo.toml. Piped into sh, $0 is the shell.
here=
case $0 in
  */install.sh | install.sh)
    d=$(cd "$(dirname "$0")" && pwd)
    if [ -f "$d/Cargo.toml" ] && grep -q '^name = "kutup-crawl"' "$d/Cargo.toml"; then here=$d; fi
    ;;
esac
[ "$mode" = auto ] && { [ -n "$here" ] && mode=source || mode=release; }

stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT
pkg=$stage/pkg

# ---------------------------------------------------------------- get the files

fetch() { # URL FILE
  if command -v curl >/dev/null 2>&1; then
    curl -fsSL --proto '=https' --tlsv1.2 -o "$2" "$1"
  elif command -v wget >/dev/null 2>&1; then
    wget -q -O "$2" "$1"
  else
    die "curl or wget is required"
  fi
}

if [ "$mode" = release ]; then
  case $(uname -m) in
    x86_64 | amd64) arch=x86_64 ;;
    aarch64 | arm64) arch=aarch64 ;;
    *) die "no release for $(uname -m); build from a clone instead" ;;
  esac
  command -v sha256sum >/dev/null 2>&1 || die "sha256sum is required"
  asset=kutup-crawl-linux-$arch.tar.gz
  if [ -n "$tag" ]; then base=https://github.com/$REPO/releases/download/$tag
  else base=https://github.com/$REPO/releases/latest/download; fi
  say "Downloading $asset (${tag:-latest release})"
  fetch "$base/$asset" "$stage/$asset" || die "download failed: $base/$asset"
  fetch "$base/$asset.sha256" "$stage/$asset.sha256" || die "download failed: $base/$asset.sha256"
  (cd "$stage" && sha256sum -c --quiet "$asset.sha256") || die "checksum mismatch: $asset"
  tar -xzf "$stage/$asset" -C "$stage"
  mv "$stage/kutup-crawl" "$pkg"
else
  command -v docker >/dev/null 2>&1 || die "building needs Docker; or install a release: sudo ./install.sh --release"
  git() { command git -c safe.directory="$here" -C "$here" "$@"; }
  [ -z "$(git status --porcelain --untracked-files=no)" ] \
    || say "Note: uncommitted changes are not included; the build is of commit $(git rev-parse --short HEAD)."
  say "Building commit $(git rev-parse --short HEAD) in Docker (a few minutes)"
  mkdir "$stage/src"
  git archive HEAD | tar -x -C "$stage/src"
  sh "$stage/src/scripts/build-dist.sh" "$stage/src" "$pkg"
fi

[ -x "$pkg/kutup-crawl" ] && [ -f "$pkg/kutup-crawl.service" ] || die "the package is incomplete"
new=$("$pkg/kutup-crawl" --version | awk '{print $2}')

# ---------------------------------------------------------------- Chromium and poppler

# Both are optional for kutup-crawl (browser.enabled, pdf.enabled), but wanted by default.
installed() { dpkg-query -W -f='${Status}' "$1" 2>/dev/null | grep -q 'ok installed'; }

os_id=
# shellcheck disable=SC1091
[ -r /etc/os-release ] && os_id=$(. /etc/os-release && printf '%s %s' "${ID:-}" "${ID_LIKE:-}")
case " $os_id " in
  *" ubuntu "*) wanted="poppler-utils ca-certificates" ;; # Ubuntu's chromium is a snap, see below
  *" debian "*) wanted="chromium poppler-utils ca-certificates" ;;
  *) wanted= ;;
esac
if [ -n "$wanted" ] && command -v apt-get >/dev/null 2>&1; then
  missing=
  for p in $wanted; do installed "$p" || missing="$missing $p"; done
  if [ -n "$missing" ]; then
    say "Installing the runtime packages with apt-get:$missing"
    apt-get update -qq
    # shellcheck disable=SC2086 # a list of package names
    DEBIAN_FRONTEND=noninteractive apt-get install -y -qq --no-install-recommends $missing >/dev/null
  fi
fi
case " $os_id " in
  *" ubuntu "*)
    if ! command -v google-chrome-stable >/dev/null 2>&1 && ! command -v google-chrome >/dev/null 2>&1; then
      say "Note: Ubuntu packages Chromium only as a snap, which does not run inside the service's"
      say "      sandbox. For pages that need JavaScript install Google Chrome (the .deb from google.com)"
      say "      and set browser.executable = \"google-chrome-stable\" in $CONFIG, or set"
      say "      browser.enabled = false there."
    fi
    ;;
  *)
    found=
    for c in chromium chromium-browser google-chrome google-chrome-stable chromium-headless-shell; do
      command -v "$c" >/dev/null 2>&1 && found=1
    done
    [ -n "$found" ] || say "Note: no Chromium found. Install chromium (or google-chrome) for pages that need JavaScript, or set browser.enabled = false in $CONFIG."
    ;;
esac
command -v pdftotext >/dev/null 2>&1 \
  || say "Note: poppler-utils is not installed. Install it to read PDFs, or set pdf.enabled = false in $CONFIG."

# ---------------------------------------------------------------- install

old=
[ -x "$BIN" ] && old=$("$BIN" --version 2>/dev/null | awk '{print $2}')
was_active=
systemctl is-active --quiet "$SERVICE" && was_active=1

# A fixed system user, so the egress rules can match its traffic (see the README).
if ! id "$USER_NAME" >/dev/null 2>&1; then
  command -v useradd >/dev/null 2>&1 || die "useradd is required to create the user $USER_NAME"
  nologin=$(command -v nologin 2>/dev/null || echo /usr/sbin/nologin)
  useradd --system --user-group --home-dir "$STATE" --no-create-home --shell "$nologin" "$USER_NAME"
  say "Created the system user $USER_NAME"
fi

if [ -n "$was_active" ]; then
  say "Stopping $SERVICE (requests in progress finish first)"
  systemctl stop "$SERVICE"
fi

# The database holds only the cache, crawls and stored PDFs, which all expire by themselves, so
# there is no backup; schema changes are applied when the new version starts.
install -m 755 "$pkg/kutup-crawl" "$BIN.new"
mv -f "$BIN.new" "$BIN"

# The shipped example, unit and egress template, for comparison after an upgrade.
install -d "$SHARE"
install -m 644 "$pkg/config.example.toml" "$pkg/kutup-crawl.service" "$pkg/egress.nft" \
  "$pkg/LICENSE" "$pkg/THIRD-PARTY-LICENSES" "$SHARE/"

first=
if [ ! -e "$CONFIG" ]; then
  install -d "$ETC"
  install -m 644 "$pkg/config.example.toml" "$CONFIG"
  first=1
fi
# The unit reads the API keys from here; it must exist, even if empty.
[ -e "$ENV_FILE" ] || install -m 600 /dev/null "$ENV_FILE"
if [ ! -e "$UNIT" ]; then
  install -m 644 "$pkg/kutup-crawl.service" "$UNIT"
elif ! cmp -s "$pkg/kutup-crawl.service" "$UNIT"; then
  say "Note: $UNIT differs from the shipped unit; kept as is. Compare: diff $UNIT $SHARE/kutup-crawl.service"
fi
systemctl daemon-reload

if [ -n "$first" ]; then
  systemctl enable --quiet "$SERVICE"
  say ""
  say "kutup-crawl $new installed. Next:"
  say "  1. Add a line KUTUP_CRAWL_API_KEY=... to $ENV_FILE (without it the API needs no key)."
  say "  2. Optionally edit $CONFIG:"
  say "     search.searxng_url for /v2/search; listen to reach it from other machines"
  say "     (only the machines that use it should be able to)."
  say "  3. systemctl start $SERVICE && curl -s localhost:3002/health"
  say "  Optional hardening: the egress rules in $SHARE/egress.nft (see the README first)."
  exit 0
fi

if [ -n "$was_active" ]; then
  systemctl start "$SERVICE"
  sleep 2
  if ! systemctl is-active --quiet "$SERVICE"; then
    journalctl -u "$SERVICE" -n 20 --no-pager >&2 || true
    die "$SERVICE did not start"
  fi
fi
say "kutup-crawl ${old:-?} -> $new installed.${was_active:+ The service is running.}"
[ -n "$was_active" ] || say "The service is not running: systemctl start $SERVICE"
