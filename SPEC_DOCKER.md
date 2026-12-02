# Chronyx — Docker & Container Specification

This document specifies the containerization, runtime configuration, lifecycle, and Docker Compose topology for **Chronyx**.

---

## 1. Container Image Design (`Dockerfile`)

Chronyx uses a **multi-stage build** producing a minimal, non-root, multi-architecture (`linux/amd64`, `linux/arm64`) image.

### Build Stages
1. **Stage 1 (`ui-builder`)**:
   - Base: `node:22-alpine`
   - Installs GUI dependencies (`npm ci`) and builds the static SPA bundle (`npm run build` → `dist/`).
2. **Stage 2 (`server-builder`)**:
   - Base: `rust:1.83-bookworm` (optionally using `cargo-chef` for dependency layer caching).
   - Copies `ui/dist/` from `ui-builder` so `rust-embed` compiles the Web GUI directly into the `chronyx` binary.
   - Builds the release binary via `cargo build --release --locked --bin chronyx` with LTO and symbol stripping enabled.
3. **Stage 3 (`runtime`)**:
   - Base: `gcr.io/distroless/cc-debian12` or `debian:bookworm-slim` (with `ca-certificates` and `tzdata`).
   - Runs as non-root user `chronyx` (`UID=10001`, `GID=10001`).
   - Contains only the `chronyx` binary and default config template.

### OCI Labels, Ports & Volumes
- **Exposed Port**: `8086/tcp` (HTTP API, Line Protocol ingestion, Query API, `/metrics`, `/health`, and embedded Web GUI).
- **Volumes**:
  - `/var/lib/chronyx` — Persistent storage for WAL segments, TSM shards, TSI index, and metadata.
  - `/etc/chronyx` — Optional mount for `chronyx.toml`.
- **Entrypoint & Default Command**:
  - `ENTRYPOINT ["chronyx"]`
  - `CMD ["server", "--config", "/etc/chronyx/chronyx.toml"]`

---

## 2. Environment Variable Configuration

All `chronyx.toml` keys can be overridden at runtime via `CHRONYX_*` environment variables (precedence: CLI flags > Env Vars > `chronyx.toml` > Defaults).

| Environment Variable | Default | Description |
| :--- | :--- | :--- |
| `CHRONYX_SERVER_BIND_ADDRESS` | `0.0.0.0:8086` | HTTP + GUI listen address |
| `CHRONYX_STORAGE_DATA_DIR` | `/var/lib/chronyx` | Persistent data directory |
| `CHRONYX_STORAGE_WAL_FSYNC_MODE` | `periodic` | `every-write`, `periodic`, or `none` |
| `CHRONYX_STORAGE_WAL_FSYNC_INTERVAL_MS` | `100` | WAL fsync interval in `periodic` mode |
| `CHRONYX_STORAGE_CACHE_MAX_MEMORY_MB` | `512` | MemTable flush threshold |
| `CHRONYX_STORAGE_SHARD_DURATION_HOURS` | `24` | Time span per shard |
| `CHRONYX_STORAGE_DEFAULT_RETENTION_DAYS` | `30` | Default bucket retention |
| `CHRONYX_QUERY_MAX_CONCURRENT_QUERIES` | `32` | Max parallel queries |

### First-Run Bootstrap Variables
Applied idempotently on startup only when `/var/lib/chronyx` has no initialized metadata store:
- `CHRONYX_INIT_ADMIN_TOKEN`: Seeds the initial admin Bearer token.
- `CHRONYX_INIT_BUCKET`: Creates an initial bucket (e.g., `default` or `telegraf`).
- `CHRONYX_INIT_RETENTION_DAYS`: Retention policy for the initial bucket.

---

## 3. Lifecycle: Healthcheck & Graceful Shutdown

### Healthcheck
- `GET /health` returns `200 OK` (`{"status":"ok"}`) **only after** WAL replay and TSI index loading complete; returns `503 Service Unavailable` during startup recovery or shutdown.
- Dockerfile directive:
  ```dockerfile
  HEALTHCHECK --interval=15s --timeout=3s --start-period=10s --retries=3 \
    CMD ["chronyx", "healthcheck", "--url", "http://127.0.0.1:8086/health"]
  ```

### Graceful Shutdown (`SIGTERM` / `SIGINT`)
1. Mark `/health` as `503` and stop accepting new HTTP write/query requests.
2. Drain in-flight queries (up to a configurable grace period).
3. Flush active MemTable to L0 TSM and `fsync` WAL/metadata.
4. Exit with code `0` within Docker's `stop_grace_period` (recommended: `30s`).

---

## 4. Docker Compose Topology (`docker-compose.yml`)

```yaml
services:
  chronyx:
    image: chronyx:latest
    build:
      context: .
      dockerfile: Dockerfile
    container_name: chronyx
    ports:
      - "8086:8086"
    environment:
      CHRONYX_STORAGE_DATA_DIR: /var/lib/chronyx
      CHRONYX_INIT_BUCKET: metrics
      CHRONYX_INIT_RETENTION_DAYS: 30
      CHRONYX_INIT_ADMIN_TOKEN: ${CHRONYX_INIT_ADMIN_TOKEN:-dev-admin-token}
    volumes:
      - chronyx_data:/var/lib/chronyx
    stop_grace_period: 30s
    restart: unless-stopped
    healthcheck:
      test: ["CMD", "chronyx", "healthcheck", "--url", "http://127.0.0.1:8086/health"]
      interval: 15s
      timeout: 3s
      start_period: 10s
      retries: 3

  # Optional demo collector profile: docker compose --profile demo up
  telegraf:
    image: telegraf:1.32-alpine
    profiles: ["demo"]
    depends_on:
      chronyx:
        condition: service_healthy
    environment:
      CHRONYX_TOKEN: ${CHRONYX_INIT_ADMIN_TOKEN:-dev-admin-token}
    volumes:
      - ./deploy/telegraf.conf:/etc/telegraf/telegraf.conf:ro
    restart: unless-stopped

volumes:
  chronyx_data:
```

---

## 5. Security & Operational Best Practices

- **Read-Only Root Filesystem**: Compatible with `read_only: true` when `/var/lib/chronyx` (and `/tmp` if needed) are mounted as writable volumes.
- **Resource Limits**: Recommend setting `mem_limit` in Compose/Kubernetes at least `2x` `CHRONYX_STORAGE_CACHE_MAX_MEMORY_MB` to leave headroom for TSI bitmaps, query execution buffers, and OS page cache.
- **No Secrets in Image**: Tokens are injected via environment variables or mounted secret files, never baked into `Dockerfile` layers.
