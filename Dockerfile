# SPDX-License-Identifier: MPL-2.0
# License terms: https://www.mozilla.org/MPL/2.0/

FROM rust:1.100-bookworm AS builder
WORKDIR /app
COPY Cargo.toml Cargo.lock ./
COPY backend/Cargo.toml ./backend/Cargo.toml
COPY backend/migrations ./backend/migrations
RUN mkdir -p backend/src && printf 'fn main() {}\n' > backend/src/main.rs
RUN cargo build --release --package vn-patch-auto
RUN rm -f target/release/deps/vn_patch_auto-*
COPY backend ./backend
RUN touch backend/src/main.rs && cargo build --release --package vn-patch-auto

FROM debian:bookworm-slim
RUN useradd --system --uid 10001 --create-home app && mkdir -p /data && chown app:app /data
COPY --from=builder /app/target/release/vn-patch-auto /usr/local/bin/vn-patch-auto
ENV HOST=0.0.0.0 PORT=8080 DATABASE_URL=sqlite:/data/vn_patch.db
USER 10001:10001
EXPOSE 8080
VOLUME ["/data"]
ENTRYPOINT ["/usr/local/bin/vn-patch-auto"]
