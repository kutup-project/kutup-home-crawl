#!/bin/sh
# Builds kutup-crawl in Docker and puts what an installation needs into OUT_DIR:
#
#   kutup-crawl                 the program, statically linked (musl), for this machine's architecture
#   config.example.toml         the example configuration
#   kutup-crawl.service         the systemd unit
#   egress.nft                  the nftables template (optional hardening, see the README)
#   LICENSE, THIRD-PARTY-LICENSES, README.md
#
# Usage: scripts/build-dist.sh SOURCE_DIR OUT_DIR
# Needs only Docker: Rust runs in the official rust:1-alpine image. The release workflow and
# install.sh both build this way. Chromium and poppler-utils are not part of the build; they
# are installed on the machine that runs kutup-crawl.
set -eu

src=$(cd "$1" && pwd)
out=$2

docker run --rm -v "$src":/src -w /src -e CARGO_TARGET_DIR=/src/target-musl rust:1-alpine sh -c '
  set -e
  apk add --no-cache musl-dev >/dev/null
  cargo build --release --locked
'

mkdir -p "$out"
cp "$src/target-musl/release/kutup-crawl" "$out/"
cp "$src/config.example.toml" "$src/deploy/kutup-crawl.service" "$src/deploy/egress.nft" \
  "$src/LICENSE" "$src/THIRD-PARTY-LICENSES" "$src/README.md" "$out/"
"$out/kutup-crawl" --version
