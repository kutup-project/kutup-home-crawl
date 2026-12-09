# The published images, made from the files scripts/build-dist.sh left in dist/<arch>/ for each
# architecture (no compiling here; only Debian's packages are installed per platform):
#
#   docker buildx build -f deploy/release.Dockerfile --platform linux/amd64,linux/arm64 .
#
# The same layout as the Dockerfile at the top of the repository, which builds from source:
# Debian 13 slim with Chromium's headless shell and poppler-utils, unprivileged (65532, user
# kutup-crawl), /etc/kutup-crawl/config.toml, /var/lib/kutup-crawl.

FROM debian:trixie-slim
ARG TARGETARCH
RUN apt-get update \
 && apt-get install -y --no-install-recommends chromium-headless-shell poppler-utils ca-certificates \
 && rm -rf /var/lib/apt/lists/* \
 && groupadd --system --gid 65532 kutup-crawl \
 && useradd --system --uid 65532 --gid 65532 --home-dir /var/lib/kutup-crawl --no-create-home \
      --shell /usr/sbin/nologin kutup-crawl \
 && install -d -m 700 -o 65532 -g 65532 /var/lib/kutup-crawl
COPY --chmod=755 dist/${TARGETARCH}/kutup-crawl /usr/local/bin/kutup-crawl
COPY deploy/compose/config.toml /etc/kutup-crawl/config.toml
COPY dist/${TARGETARCH}/config.example.toml dist/${TARGETARCH}/LICENSE dist/${TARGETARCH}/THIRD-PARTY-LICENSES /usr/share/doc/kutup-crawl/
USER 65532:65532
VOLUME /var/lib/kutup-crawl
EXPOSE 3002
ENTRYPOINT ["/usr/local/bin/kutup-crawl"]
CMD ["/etc/kutup-crawl/config.toml"]
