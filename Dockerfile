# Builds kutup-crawl from source into the same image as the published one
# (ghcr.io/kutup-project/kutup-home-crawl, made by deploy/release.Dockerfile):
#
#   docker build -t kutup-crawl .
#
# Debian 13 slim with Chromium's headless shell and poppler-utils, unprivileged (65532, user
# kutup-crawl). The configuration is /etc/kutup-crawl/config.toml (deploy/compose/config.toml,
# can be mounted over), the database lives in the volume /var/lib/kutup-crawl. Chromium needs a
# writable /tmp (a tmpfs when the root file system is read-only); see deploy/compose/compose.yaml.
#
# Layers go from what changes least to what changes most: the toolchains (the same in every
# Kutup Home app), the dependencies (built from Cargo.lock alone), then
# the sources. The dist stage is what scripts/build-dist.sh exports for a release, from the
# same layers.

# The toolchains: the same text in every Kutup Home app's Dockerfile, so a build of one app
# leaves layers the others start from.
FROM rust:1-alpine AS chef
RUN apk add --no-cache musl-dev && cargo install cargo-chef --locked --version 0.1.78
WORKDIR /src

FROM node:22-alpine AS pnpm
RUN npm install -g pnpm@12.28.0
WORKDIR /src/web

# What the server is built from (and only that: a change to the web app does not rebuild it).
# A file the code embeds with include_str! belongs here too.
FROM scratch AS rust-src
COPY Cargo.toml Cargo.lock /src/
COPY src /src/src
COPY migrations /src/migrations

FROM chef AS plan
COPY --from=rust-src /src ./
RUN cargo chef prepare --recipe-path recipe.json

FROM chef AS server
COPY --from=plan /src/recipe.json recipe.json
RUN cargo chef cook --release --locked --recipe-path recipe.json
COPY --from=rust-src /src ./
RUN cargo build --release --locked && install -D target/release/kutup-crawl /out/kutup-crawl

# What a release installs (scripts/build-dist.sh exports it): the same server as the image.
FROM scratch AS dist
COPY LICENSE README.md THIRD-PARTY-LICENSES config.example.toml deploy/egress.nft deploy/kutup-crawl.service /
COPY --from=server /out/kutup-crawl /

FROM debian:trixie-slim
RUN apt-get update \
 && apt-get install -y --no-install-recommends chromium-headless-shell poppler-utils ca-certificates \
 && rm -rf /var/lib/apt/lists/* \
 && groupadd --system --gid 65532 kutup-crawl \
 && useradd --system --uid 65532 --gid 65532 --home-dir /var/lib/kutup-crawl --no-create-home \
      --shell /usr/sbin/nologin kutup-crawl \
 && install -d -m 700 -o 65532 -g 65532 /var/lib/kutup-crawl
COPY deploy/compose/config.toml /etc/kutup-crawl/config.toml
COPY config.example.toml LICENSE THIRD-PARTY-LICENSES /usr/share/doc/kutup-crawl/
COPY --from=server /out/kutup-crawl /usr/local/bin/kutup-crawl
USER 65532:65532
VOLUME /var/lib/kutup-crawl
EXPOSE 3002
ENTRYPOINT ["/usr/local/bin/kutup-crawl"]
CMD ["/etc/kutup-crawl/config.toml"]
