# ---- web page ----
FROM --platform=$BUILDPLATFORM node:26-alpine@sha256:5f34ae846dc28d3666d2929d94301a3cf79ca946c36f467525ee869dfb171e33 AS ui
WORKDIR /src
COPY package.json package-lock.json vite.config.js ./
RUN npm ci
COPY resources/ resources/
RUN npm run build

# ---- server ----
# Built on the machine's own processor and cross-compiled, because compiling Rust under emulation takes hours.
FROM --platform=$BUILDPLATFORM rust:1-slim-trixie@sha256:80ef3a39857119e38e07dec5b547e64e0834a0454a94786fd3b4addf82d18f97 AS build
ARG TARGETARCH
ARG BUILDARCH
RUN set -eu; \
    packages="cmake make gcc g++ libc6-dev"; \
    if [ "$TARGETARCH" != "$BUILDARCH" ]; then packages="$packages crossbuild-essential-$TARGETARCH"; fi; \
    apt-get update; apt-get install -y --no-install-recommends $packages; \
    case "$TARGETARCH" in \
        amd64) rustup target add x86_64-unknown-linux-gnu ;; \
        arm64) rustup target add aarch64-unknown-linux-gnu ;; \
        *) echo "unsupported architecture: $TARGETARCH" >&2; exit 1 ;; \
    esac
ENV CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER=aarch64-linux-gnu-gcc \
    CC_aarch64_unknown_linux_gnu=aarch64-linux-gnu-gcc \
    CXX_aarch64_unknown_linux_gnu=aarch64-linux-gnu-g++ \
    CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER=x86_64-linux-gnu-gcc \
    CC_x86_64_unknown_linux_gnu=x86_64-linux-gnu-gcc \
    CXX_x86_64_unknown_linux_gnu=x86_64-linux-gnu-g++
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY src/ src/
RUN set -eu; \
    case "$TARGETARCH" in amd64) target=x86_64-unknown-linux-gnu ;; arm64) target=aarch64-unknown-linux-gnu ;; esac; \
    cargo build --release --locked --bin nzbforgeget --target "$target"; \
    cp "target/$target/release/nzbforgeget" /nzbforgeget

# ---- image ----
FROM debian:trixie-slim@sha256:faa19aad47c2bab02ff384beff2e98af8a452d6a089015a639b502e123d48979
ENV APP_ENV=production \
    APP_DEBUG=false \
    APP_BASE_PATH=/app \
    LOG_CHANNEL=stderr \
    SESSION_DRIVER=cookie \
    CACHE_STORE=memory \
    DB_CONNECTION=sqlite \
    DATABASE_URL=sqlite:////data/nzbforgeget.db \
    DATA_DIR=/data \
    PORT=6789
# par2 repairs, unrar and 7-Zip unpack. unrar is in Debian's non-free section (free to use, not open source).
RUN sed -i 's/^Components: main$/Components: main non-free/' /etc/apt/sources.list.d/debian.sources \
    && apt-get update && apt-get install -y --no-install-recommends ca-certificates par2 7zip unrar \
    && rm -rf /var/lib/apt/lists/* \
    && useradd -r -u 1000 nzbforgeget && mkdir /data && chown nzbforgeget /data
WORKDIR /app
COPY --from=build /nzbforgeget /app/nzbforgeget
COPY resources/views/ resources/views/
COPY --from=ui /src/public/build/ public/build/
COPY --chmod=755 docker/nzbforgeget.sh /usr/local/bin/nzbforgeget
USER nzbforgeget
VOLUME /data
# The web page and the APIs; 6881 is for other torrent clients, when TORRENTS=1.
EXPOSE 6789 6881
# Web page, NZBGet API and downloader in one process.
HEALTHCHECK --interval=60s --timeout=30s --start-period=60s --retries=5 CMD ["nzbforgeget", "health"]
CMD ["nzbforgeget", "start"]
