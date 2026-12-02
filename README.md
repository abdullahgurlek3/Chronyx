<p align="center">
  <img src="./assets/chronyx-logo.svg" alt="Chronyx Logo" width="140" />
</p>

<h1 align="center">Chronyx</h1>

> **⚠️ Alpha Software Disclaimer**: Chronyx (`v0.1.0`) is currently in **alpha** and under active development. Storage file formats (TSM/WAL/TSI), configuration keys, and HTTP/SQL APIs may change with breaking updates. Please **be careful** when using it: thoroughly test upgrades, expect rough edges, and **do not use it as the sole store for critical or irreplaceable production data without independent backups**.

**Chronyx** is an InfluxDB-inspired, high-throughput time-series database written in **Rust**, featuring a custom TSM/TSI storage engine, SQL time-series query engine, embedded React Web GUI, and multi-stage Docker deployment.

---

## Features

- **InfluxDB Line Protocol Compatible**: `POST /api/v2/write` and `POST /write` (v1 alias) with `ns`, `us`, `ms`, `s` precision and gzip/zstd decompression.
- **TSM + TSI Storage Engine**:
  - Time-partitioned shards for $O(1)$ retention eviction.
  - Segmented CRC32-framed Write-Ahead Log (WAL) with configurable `fsync` modes (`every-write`, `periodic`, `none`) and crash-recovery replay.
  - Columnar TSM files with type-specific compression: Delta-of-Delta + ZigZag + Varint (timestamps), Gorilla XOR (`f64`), ZigZag delta (`i64`/`u64`), bit-packing (`bool`), and Zstd (`String`).
  - `RoaringBitmap`-backed Time-Series Inverted Index (TSI) for fast tag filtering.
- **SQL Time-Series Query Engine**: `SELECT` with `time_bucket(...)`, tag/time-range pruning, and aggregations (`count`, `sum`, `mean`/`avg`, `min`, `max`, `first`, `last`) via `POST /api/v2/query` and `GET /query`.
- **Embedded Web GUI**: React + TypeScript + Tailwind SPA embedded via `rust-embed` on port `8086` (Overview, Data Explorer, Line Protocol Workbench, Buckets, Telemetry).
- **Security & Observability**: Scoped Bearer tokens (`read`, `write`, `admin`), `/health` readiness check, and Prometheus `/metrics`.

---

## Quick Start (Docker Compose)

```bash
docker compose up -d
```

- **Web GUI & HTTP API**: `http://localhost:8086`
- **Bootstrap Admin Token**: Set `CHRONYX_INIT_ADMIN_TOKEN` in your `.env` or environment before starting Compose (create scoped tokens via `/api/v2/tokens` or the Web GUI).
- **Default Bucket**: `metrics` (30-day retention)

To also start the bundled **Telegraf** host-metrics collector:
```bash
docker compose --profile demo up -d
```

### Write & Query Examples

```bash
# Write Line Protocol
curl -X POST "http://localhost:8086/api/v2/write?bucket=metrics&precision=ns" \
  -H "Authorization: Token <YOUR_API_TOKEN>" \
  --data-binary 'cpu,host=web01,region=us-east usage_user=42.5,cores=8i'

# Query with SQL
curl -X POST "http://localhost:8086/api/v2/query" \
  -H "Authorization: Token <YOUR_API_TOKEN>" \
  -H "Content-Type: application/json" \
  -d '{
    "bucket": "metrics",
    "query": "SELECT time_bucket('\''1m'\'', time) AS bucket, host, mean(usage_user) AS avg_cpu FROM cpu WHERE region = '\''us-east'\'' GROUP BY bucket, host"
  }'
```

---

## Building from Source

Requires Rust `1.89+` (and Node.js `22+` if rebuilding `ui/`).

```bash
# Run workspace tests
cargo test --workspace

# Start server
cargo run --bin chronyx -- server --config chronyx.toml

# Interactive SQL REPL
cargo run --bin chronyx -- cli --bucket metrics --token <YOUR_API_TOKEN>

# Inspect a TSM file
cargo run --bin chronyx -- inspect ./data/buckets/<id>/shards/<shard>/tsm/00000001.tsm
```

---

## Architecture & Workspace Layout

```text
Chronyx/
├── crates/
│   ├── chronyx-core/      # Data model, Line Protocol parser, config, errors
│   ├── chronyx-storage/   # Codecs, WAL, TSM, RoaringBitmap TSI, Shards, StorageEngine
│   ├── chronyx-query/     # SQL parser/binder (sqlparser) & aggregation executor
│   ├── chronyx-server/    # Axum HTTP API, Bearer auth, embedded UI, background tasks
│   └── chronyx-cli/       # `chronyx` CLI (`server`, `cli`, `inspect`, `healthcheck`)
├── ui/                    # React + TypeScript + Vite Web GUI
├── deploy/                # Telegraf demo config
├── Dockerfile             # Multi-stage build (node:22-alpine -> rust:1.89-bookworm -> bookworm-slim)
└── docker-compose.yml
```

---

## Benchmark Snapshot (100k Points, Docker)

Head-to-head single-client Python benchmark (`50` sequential batches × `2,000` points, `100` series, local Docker containers):

| Metric | Chronyx (`chronyx:latest`) | InfluxDB 2 (`influxdb:2`) | InfluxDB 3 Core (`influxdb:3-core`) |
| :--- | :--- | :--- | :--- |
| **Write Throughput (100k pts)** | **588,219 pts/sec** (`0.170s`) | 357,353 pts/sec (`0.280s`) | 2,032 pts/sec (`49.216s`)* |
| **Write Batch Latency (2k pts)** | `p50 = 2.83 ms` · `p95 = 6.50 ms` | `p50 = 4.49 ms` · `p95 = 6.58 ms` | `p50 = 1000.05 ms` · `p95 = 1002.50 ms`* |
| **Q1: `1m` Window + Tag Filter** | `p50 = 6.87 ms` · `p95 = 10.08 ms` | **3.53 ms** (`p95 = 5.77 ms`) | `p50 = 11.05 ms` · `p95 = 12.97 ms` |
| **Q2: Full-Scan Aggregation** | `p50 = 23.09 ms` · `p95 = 24.04 ms` | **7.90 ms** (`p95 = 8.83 ms`) | `p50 = 25.34 ms` · `p95 = 39.19 ms` |

#### Chronyx WAL `fsync` Mode Comparison (Native Release Binary, 100k Points)

| WAL `fsync` Mode | Throughput | Total Time | Batch Latency (`p50` / `p95` / `max`) |
| :--- | :--- | :--- | :--- |
| **`periodic` (`100ms`, default)** | **416,872 pts/sec** | `0.240s` | `2.60 ms` / `6.84 ms` / `35.81 ms` |
| **`every-write` (strict)** | **251,523 pts/sec** | `0.398s` | `7.40 ms` / `10.73 ms` / `15.01 ms` |

> **Disclaimer**: These numbers reflect a small-scale (`100,000` points), single-threaded sequential HTTP benchmark using each image's default configuration in local Docker containers.
> - **InfluxDB 3 Core writes**: By default, `influxdb3 serve` holds write responses until its `1s` synchronous WAL flush interval completes (`~1,000 ms` per sequential batch). With concurrent writers, larger batches, `no_sync=true`, or a shorter `--wal-flush-interval`, InfluxDB 3 Core coalesces requests into a single flush and achieves much higher throughput.
> - **InfluxDB 3 Core queries**: DataFusion + Apache Arrow carries a ~`8–11 ms` fixed planning overhead on small 100k-point datasets, whereas its vectorized Parquet engine is designed to scale on multi-million-row analytical workloads.
> - **Durability**: Chronyx ran with its default `periodic` (`100ms`) WAL `fsync` mode rather than `every-write`.
>
> **Data Loss & Production Warning**: Chronyx (`v0.1.0`) is an early-stage, single-node database without built-in replication or high availability.
> - With the default `wal_fsync_mode = "periodic"` (`wal_fsync_interval_ms = 100`), up to ~100ms of acknowledged writes buffered in the OS page cache may be lost on a sudden power failure, kernel panic, or `SIGKILL`. Set `wal_fsync_mode = "every-write"` in `chronyx.toml` (or `CHRONYX_STORAGE_WAL_FSYNC_MODE=every-write`) if strict per-batch durability is required; `wal_fsync_mode = "none"` provides no crash-durability guarantees.
> - Do not store irreplaceable or mission-critical production data in Chronyx without independent backups.

---

## Comparison with Rivals

| Database | Language | Storage Engine | Query Language | Ingestion Protocol | Clustering (OSS) | Best Fit |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| **Chronyx** | Rust | Custom TSM + WAL + `RoaringBitmap` TSI | SQL (`time_bucket`) | InfluxDB Line Protocol | Single-node (v1) | Lightweight, zero-GC embedded/single-node metrics & telemetry |
| **InfluxDB v2** | Go | TSM + WAL + TSI | Flux / InfluxQL | Line Protocol | Single-node | Mature InfluxDB ecosystem & Flux scripting |
| **InfluxDB v3 Core** | Rust | Apache Parquet + Object/Local Store | SQL & InfluxQL (DataFusion) | Line Protocol | Single-node | Analytical SQL & Arrow/Parquet ecosystem |
| **TimescaleDB** | C (PostgreSQL ext.) | PostgreSQL Hypertables (chunked B-trees + columnar) | Full PostgreSQL SQL | SQL `INSERT` / `COPY` | Single-node (multi-node deprecated) | Relational + time-series joins & ACID transactions |
| **Prometheus** | Go | Custom TSDB (2h blocks, Gorilla XOR) | PromQL | Pull scraping + Remote Write | Single-node (HA via Thanos/Mimir) | Kubernetes/cloud-native pull-based monitoring & alerting |
| **VictoriaMetrics** | Go | Custom MergeTree (LSM-like columnar) | MetricsQL (PromQL-compatible) | Prom Remote Write, Line Protocol, Graphite, OpenTSDB | Single-node & Cluster OSS | High-cardinality metrics at scale with low RAM |

---

## Integrations

### Grafana

1. **Time-Series Panels (Infinity Data Source Plugin)**:
   - Install `yesoreyeram-infinity-datasource` in Grafana and add custom header `Authorization: Token <YOUR_API_TOKEN>`.
   - Configure a panel query as `POST` to `http://chronyx:8086/api/v2/query` with `Type: CSV` (or `JSON`) and raw JSON body:
     ```json
     {
       "bucket": "metrics",
       "format": "csv",
       "query": "SELECT time_bucket('1m', time) AS time, mean(usage_user) AS avg_cpu FROM cpu GROUP BY time"
     }
     ```
2. **Server Telemetry (Prometheus Data Source)**:
   - Scrape `http://chronyx:8086/metrics` with Prometheus and visualize in Grafana.

### Spring Boot

1. **Actuator + Micrometer (`micrometer-registry-influx`)**:
   ```yaml
   management:
     influx:
       metrics:
         export:
           enabled: true
           uri: http://localhost:8086
           api-version: v2
           org: chronyx
           bucket: metrics
           token: ${CHRONYX_TOKEN}
           step: 10s
   ```
2. **Custom Ingestion & SQL Queries (`RestClient`)**:
   ```java
   RestClient client = RestClient.builder()
       .baseUrl("http://localhost:8086")
       .defaultHeader("Authorization", "Token " + System.getenv("CHRONYX_TOKEN"))
       .build();

   // Write Line Protocol
   client.post()
       .uri("/api/v2/write?bucket=metrics&precision=ns")
       .contentType(MediaType.TEXT_PLAIN)
       .body("orders,region=eu-west amount=99.5,items=3i")
       .retrieve()
       .toBodilessEntity();

   // Query SQL
   var res = client.post()
       .uri("/api/v2/query")
       .contentType(MediaType.APPLICATION_JSON)
       .body(Map.of("bucket", "metrics", "query",
           "SELECT time_bucket('1m', time) AS bucket, sum(amount) AS total FROM orders GROUP BY bucket"))
       .retrieve()
       .body(Map.class);
   ```
3. **Docker Compose Example**:
   See [deploy/docker-compose.spring-boot.yml](./deploy/docker-compose.spring-boot.yml) to run Chronyx alongside a Spring Boot service (`CHRONYX_TOKEN=<your-token> docker compose -f deploy/docker-compose.spring-boot.yml up -d`).

---

## Specifications & Documentation

- [SPEC.md](./SPEC.md) — Core database, storage engine, and query specification
- [SPEC_GUI.md](./SPEC_GUI.md) — Web GUI specification
- [SPEC_DOCKER.md](./SPEC_DOCKER.md) — Docker & containerization specification
- [MRS.md](./MRS.md) — Merge Request breakdown
