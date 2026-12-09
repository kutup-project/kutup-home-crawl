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
# Needs only Docker: the Dockerfile's dist stage builds it, from the same layers as the image.
# The release workflow and install.sh both build this way. BUILD_FLAGS: more flags for
# docker build (the release workflow's layer cache).
set -eu

src=$(cd "$1" && pwd)
out=$2

mkdir -p "$out"
rm -rf "$out/web"
# shellcheck disable=SC2086 # BUILD_FLAGS is a list of flags
DOCKER_BUILDKIT=1 docker build ${BUILD_FLAGS:-} --target dist --output "type=local,dest=$out" "$src"
"$out/kutup-crawl" --version
