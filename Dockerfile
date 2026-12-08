# Builds kutup-crawl from source into the same image as the published one
# (ghcr.io/kutup-project/kutup-home-crawl, made by deploy/release.Dockerfile):
#
#   docker build -t kutup-crawl .
#
# Debian 13 slim with Chromium and poppler-utils, unprivileged (65532, user kutup-crawl). The
# configuration is /etc/kutup-crawl/config.toml (deploy/compose/config.toml, can be mounted
# over), the database lives in the volume /var/lib/kutup-crawl. Chromium needs a writable /tmp
# (a tmpfs when the root file system is read-only); see deploy/compose/compose.yaml.

FROM rust:1-alpine AS build
RUN apk add --no-cache musl-dev
WORKDIR /src
COPY . .
RUN cargo build --release --locked && cp target/release/kutup-crawl /kutup-crawl

FROM debian:trixie-slim
RUN apt-get update \
 && apt-get install -y --no-install-recommends chromium poppler-utils ca-certificates \
 && rm -rf /var/lib/apt/lists/* \
 && groupadd --system --gid 65532 kutup-crawl \
 && useradd --system --uid 65532 --gid 65532 --home-dir /var/lib/kutup-crawl --no-create-home \
      --shell /usr/sbin/nologin kutup-crawl \
 && install -d -m 700 -o 65532 -g 65532 /var/lib/kutup-crawl
COPY --from=build /kutup-crawl /usr/local/bin/kutup-crawl
COPY deploy/compose/config.toml /etc/kutup-crawl/config.toml
COPY config.example.toml LICENSE THIRD-PARTY-LICENSES /usr/share/doc/kutup-crawl/
USER 65532:65532
VOLUME /var/lib/kutup-crawl
EXPOSE 3002
ENTRYPOINT ["/usr/local/bin/kutup-crawl"]
CMD ["/etc/kutup-crawl/config.toml"]
