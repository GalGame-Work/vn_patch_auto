# SPDX-License-Identifier: MPL-2.0
# License terms: https://www.mozilla.org/MPL/2.0/

FROM rust:1.100-bookworm AS builder
WORKDIR /app
COPY Cargo.toml Cargo.lock ./
COPY backend/Cargo.toml ./backend/Cargo.toml
COPY backend/migrations ./backend/migrations
RUN mkdir -p backend/src && printf 'fn main() {}\n' > backend/src/main.rs
RUN cargo build --locked --release --package vn-patch-auto
RUN rm -f target/release/deps/vn_patch_auto-*
COPY backend ./backend
RUN touch backend/src/main.rs && cargo build --locked --release --package vn-patch-auto

# OpenCode 直接打进镜像；默认 x86_64，构建 ARM64 时覆盖三个 ARG。
# 版本与 SHA-256 固定，下载后先校验再解包。
FROM debian:bookworm-slim AS opencode
ARG OPENCODE_VERSION=2.4.6
ARG OPENCODE_ASSET=opencode-linux-x64.tar.gz
ARG OPENCODE_SHA256=fea03236fe825c9fcdebe879dc227d88031580656769fb38742ccdd7cce90fa9
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates curl \
    && rm -rf /var/lib/apt/lists/* \
    && curl -fsSL --retry 3 -o /tmp/opencode.tar.gz \
       "https://github.com/anomalyco/opencode/releases/download/v${OPENCODE_VERSION}/${OPENCODE_ASSET}" \
    && echo "${OPENCODE_SHA256}  /tmp/opencode.tar.gz" | sha256sum -c - \
    && tar -xzf /tmp/opencode.tar.gz -C /usr/local/bin opencode \
    && chmod 0755 /usr/local/bin/opencode \
    && /usr/local/bin/opencode --version

FROM debian:bookworm-slim
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates curl jq libstdc++6 liblzma5 libbz2-1.0 \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --system --uid 10001 --create-home app \
    && mkdir -p /data/sandbox /data/opencode \
    && chown -R app:app /data
COPY --from=builder /app/target/release/vn-patch-auto /usr/local/bin/vn-patch-auto
COPY --from=opencode /usr/local/bin/opencode /usr/local/bin/opencode
COPY skills /app/skills
COPY docs/ARCHIVE_ANALYSIS.md /usr/share/doc/vn-patch-auto/ARCHIVE_ANALYSIS.md
COPY deploy/entrypoint.sh /usr/local/bin/vn-patch-entrypoint
RUN chmod 0755 /usr/local/bin/vn-patch-entrypoint
WORKDIR /app
ENV HOST=0.0.0.0 PORT=8080 DATABASE_URL=sqlite:/data/vn_patch.db \
    AGENT_SKILLS_DIR=/app/skills AGENT_SANDBOX_DIR=/data/sandbox \
    OPENCODE_PORT=4096 OPENCODE_SERVER_URL=http://127.0.0.1:4096 \
    OPENCODE_AUTOSTART=true
USER 10001:10001
EXPOSE 8080
VOLUME ["/data"]
ENTRYPOINT ["/usr/local/bin/vn-patch-entrypoint"]
