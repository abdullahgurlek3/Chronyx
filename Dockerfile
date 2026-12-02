# Stage 1: Build React Web GUI
FROM node:22-alpine AS ui-builder
WORKDIR /app/ui
COPY ui/package.json ./
RUN npm install --no-audit --no-fund
COPY ui/ ./
RUN npm run build

# Stage 2: Build Rust server & CLI binary
FROM rust:1.89-bookworm AS server-builder
WORKDIR /app
COPY Cargo.toml ./
COPY crates ./crates
COPY --from=ui-builder /app/ui/dist ./ui/dist
RUN cargo build --release --bin chronyx && strip target/release/chronyx

# Stage 3: Minimal non-root runtime
FROM debian:bookworm-slim AS runtime
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates tzdata \
    && rm -rf /var/lib/apt/lists/* \
    && groupadd -g 10001 chronyx \
    && useradd -u 10001 -g chronyx -m -s /usr/sbin/nologin chronyx \
    && mkdir -p /var/lib/chronyx /etc/chronyx \
    && chown -R chronyx:chronyx /var/lib/chronyx /etc/chronyx

COPY --from=server-builder /app/target/release/chronyx /usr/local/bin/chronyx
COPY chronyx.toml /etc/chronyx/chronyx.toml

USER chronyx
WORKDIR /var/lib/chronyx
ENV CHRONYX_STORAGE_DATA_DIR=/var/lib/chronyx
EXPOSE 8086
VOLUME ["/var/lib/chronyx", "/etc/chronyx"]

HEALTHCHECK --interval=15s --timeout=3s --start-period=10s --retries=3 \
  CMD ["chronyx", "healthcheck", "--url", "http://127.0.0.1:8086/health"]

ENTRYPOINT ["chronyx"]
CMD ["server", "--config", "/etc/chronyx/chronyx.toml"]
