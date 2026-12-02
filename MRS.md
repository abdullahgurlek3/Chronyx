# Chronyx — Merge Request (MR) Plan

This document breaks down the implementation of **Chronyx** (defined in [SPEC.md](./SPEC.md), [SPEC_GUI.md](./SPEC_GUI.md), and [SPEC_DOCKER.md](./SPEC_DOCKER.md)) into small, reviewable, independently testable Merge Requests.

---

## MR Dependency Graph

```text
MR-01 (Core & Line Protocol)
  ├──► MR-02 (Storage: Codecs, WAL, TSM)
  │      └──► MR-03 (Storage: TSI, Shards & Engine)
  │             ├──► MR-04 (Query Engine: SQL & Aggregations)
  │             │      └──► MR-05 (HTTP Server, Auth & CLI)
  │             │             ├──► MR-06 (Web GUI: Explorer, Write & Admin)
  │             │             └──► MR-07 (Docker, Compose & CI)
```

---

## MR-01: Workspace Scaffold & Core Domain (`chronyx-core`)
- **Branch**: `feat/mr-01-core-line-protocol`
- **Depends on**: None
- **Status**: Implemented in workspace
- **Scope**:
  - Initialize Cargo workspace (`Cargo.toml`) with `chronyx-core`, `chronyx-storage`, `chronyx-query`, `chronyx-server`, and `chronyx-cli`.
  - Define core types: `FieldType`, `FieldValue`, `Precision`, `Point`, `SeriesKey`, `BucketConfig`, `ApiToken`, `TokenScope`, and `ChronyxError`.
  - Implement InfluxDB Line Protocol parser (`parse_line_protocol`) with escaping, typed fields (`i`, `u`, `float`, `bool`, `"string"`), optional timestamps, and line-level error reporting.
  - Implement `ChronyxConfig` (`chronyx.toml`) with `CHRONYX_*` environment variable overrides.
- **Files**:
  - `Cargo.toml`
  - `crates/chronyx-core/Cargo.toml`
  - `crates/chronyx-core/src/{lib,error,model,line_protocol,config}.rs`
- **Acceptance Criteria**:
  - `cargo test -p chronyx-core` passes Line Protocol parsing and config override unit tests.

---

## MR-02: Storage Codecs, WAL & TSM File Format (`chronyx-storage` Part 1)
- **Branch**: `feat/mr-02-storage-wal-tsm`
- **Depends on**: `MR-01`
- **Status**: Implemented in workspace
- **Scope**:
  - Implement time-series compression codecs (`codec.rs`): Delta-of-Delta + ZigZag + Varint (timestamps), Gorilla XOR (`f64`), ZigZag delta (`i64`/`u64`), bit-packing (`bool`), and Zstd (`String`).
  - Implement segmented Write-Ahead Log (`wal.rs`) with `CWAL` framing, CRC32 checksums, configurable `fsync` modes, rotation, and crash-recovery replay.
  - Implement immutable columnar TSM writer, reader, index block pruning, and `TsmSummary` inspection (`tsm.rs`).
- **Files**:
  - `crates/chronyx-storage/Cargo.toml`
  - `crates/chronyx-storage/src/{codec,wal,tsm}.rs`
- **Acceptance Criteria**:
  - Round-trip codec unit tests pass for all 5 field types and nanosecond timestamps.
  - WAL replay recovers un-flushed batches and ignores truncated tail records safely.

---

## MR-03: TSI Inverted Index, Shards & Storage Engine (`chronyx-storage` Part 2)
- **Branch**: `feat/mr-03-tsi-shards-engine`
- **Depends on**: `MR-02`
- **Status**: Implemented in workspace
- **Scope**:
  - Implement `RoaringBitmap`-backed Time-Series Inverted Index (`tsi.rs`) with snapshot persistence and schema discovery.
  - Implement time-partitioned `Shard` (`shard.rs`) with `BTreeMap` MemTable, last-write-wins deduplication, flush to L0 TSM, and TSM compaction.
  - Implement `StorageEngine` (`engine.rs`) managing buckets, tokens, downsampling task metadata, $O(1)$ shard retention reaper, env bootstrap (`CHRONYX_INIT_*`), and telemetry counters.
- **Files**:
  - `crates/chronyx-storage/src/{tsi,shard,engine,lib}.rs`
- **Acceptance Criteria**:
  - `cargo test -p chronyx-storage` passes end-to-end write → flush → query tests.

---

## MR-04: SQL Time-Series Query Engine (`chronyx-query`)
- **Branch**: `feat/mr-04-query-engine`
- **Depends on**: `MR-03`
- **Status**: Implemented in workspace
- **Scope**:
  - Parse SQL `SELECT` statements via `sqlparser` (`GenericDialect`).
  - Extract time-range bounds (`now() - interval '1h'`, RFC3339, epoch ns) and tag equality predicates for shard/TSM/TSI pruning.
  - Support `time_bucket` / `date_bin`, `GROUP BY` tags + time buckets, and aggregations (`count`, `sum`, `mean`/`avg`, `min`, `max`, `first`, `last`), plus raw `SELECT *` queries.
- **Files**:
  - `crates/chronyx-query/Cargo.toml`
  - `crates/chronyx-query/src/lib.rs`
- **Acceptance Criteria**:
  - `cargo test -p chronyx-query` passes `time_bucket` + tag filter + aggregation tests.

---

## MR-05: Axum HTTP Server, Auth Middleware & CLI (`chronyx-server`, `chronyx-cli`)
- **Branch**: `feat/mr-05-server-and-cli`
- **Depends on**: `MR-04`
- **Status**: Pending
- **Scope**:
  - Build `chronyx-server` using `axum` + `tower-http` (gzip/zstd decompression, CORS, tracing):
    - Ingestion: `POST /api/v2/write`, `POST /write`
    - Query: `POST /api/v2/query`, `GET /query` (JSON & CSV output)
    - Management: `/api/v2/buckets`, `/schema`, `/shards`, `/tasks`, `/tokens`, `/api/v2/auth/status`
    - Operations: `GET /health` (readiness after WAL replay), `GET /metrics` (Prometheus text format)
    - Bearer token auth middleware scoped by `Read` / `Write` / `Admin`.
    - Background loops: periodic WAL `fsync`, compaction, retention reaper, and graceful `SIGTERM` shutdown.
  - Build `chronyx-cli` (`chronyx server`, `chronyx cli`, `chronyx inspect <tsm-file>`, `chronyx healthcheck`).
- **Files**:
  - `crates/chronyx-server/{Cargo.toml,src/...}`
  - `crates/chronyx-cli/{Cargo.toml,src/...}`
  - `chronyx.toml`
- **Acceptance Criteria**:
  - `cargo build --workspace` succeeds cleanly.
  - Integration test writes Line Protocol via HTTP and queries it back via `/api/v2/query`.

---

## MR-06: Embedded Web GUI (`ui/` + `rust-embed`)
- **Branch**: `feat/mr-06-web-gui`
- **Depends on**: `MR-05`
- **Status**: Pending
- **Scope**:
  - Scaffold `ui/` (Vite + React + TypeScript + Tailwind CSS + `uPlot` / `ECharts`).
  - Implement views from [SPEC_GUI.md](./SPEC_GUI.md): Sign-In, Overview Dashboard, Data Explorer (schema sidebar, SQL editor, time-range picker, charts, table + CSV/JSON export), Write Data workbench, Buckets & Shard Inspector, Downsampling Tasks, Tokens, and System Telemetry.
  - Embed `ui/dist/` into `chronyx-server` via `rust-embed` with SPA `index.html` fallback.
- **Files**:
  - `ui/{package.json,tsconfig.json,vite.config.ts,index.html,src/...}`
  - `crates/chronyx-server/src/ui.rs`
- **Acceptance Criteria**:
  - `npm run build` produces `ui/dist/`.
  - Opening `http://localhost:8086/` serves the Web GUI and executes queries against `/api/v2/query`.

---

## MR-07: Docker, Compose & Healthcheck Hardening
- **Branch**: `feat/mr-07-docker-compose`
- **Depends on**: `MR-06`
- **Status**: Pending
- **Scope**:
  - Create multi-stage `Dockerfile` (`node:22-alpine` → `rust:1.83-bookworm` → `debian:bookworm-slim` non-root `UID 10001`).
  - Create `docker-compose.yml` with persistent `chronyx_data` volume, `CHRONYX_INIT_*` bootstrap env vars, `stop_grace_period: 30s`, `HEALTHCHECK`, and optional `--profile demo` Telegraf collector (`deploy/telegraf.conf`).
  - Create `.dockerignore` to keep build contexts fast.
- **Files**:
  - `Dockerfile`
  - `.dockerignore`
  - `docker-compose.yml`
  - `deploy/telegraf.conf`
- **Acceptance Criteria**:
  - `docker build -t chronyx:latest .` succeeds.
  - `docker compose up -d` passes healthcheck and persists data across container restarts.
