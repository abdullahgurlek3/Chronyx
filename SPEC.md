# Chronyx — Time-Series Database Specification

**Chronyx** is an InfluxDB-inspired, high-throughput, embeddable and standalone time-series database (TSDB) designed for metrics, IoT telemetry, observability, and real-time analytics.

---

## 1. Goals & Non-Goals

### Goals
- **High-Throughput Ingestion**: Support sustained writes of hundreds of thousands of points per second per node with minimal write amplification.
- **InfluxDB Ecosystem Compatibility**: Native support for **InfluxDB Line Protocol** and compatible HTTP write/query endpoints so existing agents (Telegraf, Grafana, client SDKs) work out of the box.
- **Storage Efficiency**: Achieve 5x–15x compression on typical numeric telemetry using time-series-specific encodings (Delta-of-Delta, Gorilla XOR, Simple8b, Roaring Bitmaps).
- **Fast Time-Range & Tag Queries**: Sub-100ms p99 latency for recent time-window aggregations filtered by tag predicates.
- **Predictable Lifecycle Management**: O(1) retention enforcement via time-partitioned shards and automated downsampling.

### Non-Goals (v1)
- Distributed multi-node consensus / Raft clustering (v1 targets single-node vertical scale; storage and shard interfaces should remain cluster-ready).
- Arbitrary relational joins across measurements or ACID multi-row transactions.
- Full-text search on field string values.

---

## 2. Technology Stack & Workspace Layout

Chronyx is implemented in **Rust** (Edition 2021, MSRV `1.83+`) as a Cargo workspace:

```text
chronyx/
├── Cargo.toml
├── crates/
│   ├── chronyx-core/      # Data model, Line Protocol parser, config, errors
│   ├── chronyx-storage/   # Shards, WAL, MemTable, TSM codecs, TSI (RoaringBitmap), compaction
│   ├── chronyx-query/     # SQL parser/binder, logical optimizer, vectorized execution
│   ├── chronyx-server/    # Axum HTTP/2 API, auth middleware, embedded Web GUI, tasks
│   └── chronyx-cli/       # Binary entrypoint (`chronyx server|cli|inspect|healthcheck`)
└── ui/                    # React + TypeScript + Vite Web GUI
```

### Key Crates
- **Async & HTTP**: `tokio`, `axum`, `tower-http` (gzip/zstd decompression, tracing, CORS)
- **Storage & Compression**: `bytes`, `memmap2`, `crc32fast`, `zstd`, `roaring` (TSI bitmaps), `dashmap` / `parking_lot`
- **Query Engine**: `sqlparser` (SQL dialect parsing) + custom vectorized columnar executor
- **Embedded UI & Config**: `rust-embed`, `serde`, `toml`, `clap`, `tracing`

---

## 3. Data Model

Chronyx organizes data into logical **Buckets** (databases with an attached retention policy).

Each data point consists of:
1. **Measurement** (`string`): Logical metric namespace (e.g., `cpu`, `http_requests`).
2. **Tag Set** (`map<string, string>`): Indexed, sorted key-value metadata pairs (e.g., `host=web-01,region=eu-west`). Tags are always strings and are used for filtering and grouping.
3. **Field Set** (`map<string, FieldValue>`): Unindexed typed values recorded at the timestamp. Supported types:
   - `Float64` (IEEE 754)
   - `Int64` (signed 64-bit)
   - `UInt64` (unsigned 64-bit)
   - `Boolean`
   - `String` (UTF-8)
4. **Timestamp** (`Int64`): Nanosecond-precision UTC Unix epoch timestamp.

### Series Identity
A **Series** is uniquely identified by `(Measurement, SortedTagSet)`. Internally, each unique series is assigned a dense `SeriesID` (`uint64`). A **Series-Field** stream `(SeriesID, FieldName)` is the atomic unit of columnar storage.

---

## 4. Ingestion & Wire Protocol

### 4.1 InfluxDB Line Protocol
Chronyx accepts UTF-8 text payloads formatted as:
```text
<measurement>[,<tag_key>=<tag_val>...] <field_key>=<field_val>[,...] [<timestamp>]
```
Example:
```text
cpu,host=server01,region=us-east usage_user=42.5,usage_system=10.1,cores=8i 1733162400000000000
```
- If `<timestamp>` is omitted, the server assigns the current UTC timestamp at ingestion.
- Escaping rules follow InfluxDB Line Protocol (commas, spaces, equals signs in measurements/tags/fields; quotes in string fields).

### 4.2 HTTP API
- `POST /api/v2/write?bucket=<name>&precision=<ns|us|ms|s>`
  - Supports `Content-Encoding: gzip` and `zstd`.
  - Returns `204 No Content` on full success, `400 Bad Request` with line-level diagnostics on malformed input, or `413 Payload Too Large` above configurable batch limits.
- `POST /write?db=<name>&precision=<ns|u|ms|s>` (v1 compatibility alias).
- `GET /health` and `GET /metrics` (Prometheus-format internal telemetry).

---

## 5. Storage Engine Architecture

Chronyx uses a **Time-Structured Merge Tree (TSM)** coupled with a **Time-Series Inverted Index (TSI)**, partitioned into time-bounded **Shards**.

```text
Write Request
     │
     ▼
┌─────────────┐     ┌──────────────────┐
│  WAL (Disk) │◄────┤  Write Router    │
└─────────────┘     └────────┬─────────┘
                             │
              ┌──────────────┴──────────────┐
              ▼                             ▼
     ┌─────────────────┐           ┌─────────────────┐
     │ In-Memory Cache │           │  Series Index   │
     │   (MemTable)    │           │ (TSI + Bitmaps) │
     └────────┬────────┘           └─────────────────┘
              │ Flush (size/age)
              ▼
     ┌─────────────────┐
     │  TSM Files (L0) │──► Background Compaction ──► TSM Files (L1..Ln)
     └─────────────────┘
```

### 5.1 Time-Partitioned Shards
- Data is partitioned into shards by timestamp (e.g., 24-hour shards for 30-day retention, 1-hour shards for 24-hour retention).
- Each shard directory (`shards/<shard_id>/`) is self-contained with its own WAL, TSM files, and tombstones.
- **Retention**: Expired shards are deleted by unlinking the shard directory—no expensive row-by-row tombstones or vacuuming.

### 5.2 Write-Ahead Log (WAL)
- Append-only segmented log files (`wal/<seq>.wal`), max segment size e.g. 16 MB.
- Every entry is framed with `[magic | length | crc32 | payload]`.
- Configurable durability modes:
  - `every-write`: `fsync` per batch (strict durability).
  - `periodic`: `fsync` every N milliseconds (default: 100ms, balanced).
  - `none`: OS page cache only (max throughput).
- On startup, un-flushed WAL segments are replayed into the MemTable.

### 5.3 In-Memory Cache (MemTable)
- Stores active writes per `(SeriesID, FieldName)` sorted by timestamp.
- Duplicate timestamps for the same `(SeriesID, FieldName)` follow **last-write-wins** semantics.
- Trigger flush to an immutable Level-0 TSM file when:
  - Total MemTable memory exceeds `cache-max-memory` (e.g., 512 MB), or
  - `cache-snapshot-write-cold-duration` elapses without writes.

### 5.4 TSM File Format
Immutable columnar files (`<generation>-<seq>.tsm`) optimized for sequential reads and binary-searched index lookups:
1. **Header**: Magic bytes (`0x43485258` "CHRX") + format version.
2. **Data Blocks**: Compressed blocks of `(timestamps[], values[])` for a single `(SeriesID, FieldName)` chunk (target max 1,000 points per block).
3. **Index Section**: Sorted by `(SeriesID, FieldName, MinTime)` containing:
   - `MinTime`, `MaxTime`, `BlockOffset`, `BlockSize`, `FieldType`.
   - Allows skipping entire blocks outside the query's `[start, end]` range.
4. **Footer**: Offset to Index Section + file-level CRC32 checksum.

### 5.5 Compression Codecs
| Data Type | Encoding Pipeline |
| :--- | :--- |
| **Timestamps** | Delta-of-Delta → ZigZag → Simple8b (or RLE when uniform interval) |
| **Float64** | Gorilla XOR encoding |
| **Int64 / UInt64** | Delta → ZigZag → Simple8b / bit-packing |
| **Boolean** | Bit-packing (8 values per byte) |
| **String** | Dictionary encoding / Zstd block compression |

### 5.6 Time-Series Index (TSI)
- Resolves tag predicates to matching `SeriesID`s without scanning TSM files.
- Core structures:
  - `measurement -> RoaringBitmap<SeriesID>`
  - `(tag_key, tag_value) -> RoaringBitmap<SeriesID>`
  - `SeriesID -> (Measurement, TagSet)` reverse lookup table.
- Supports fast bitwise `AND`, `OR`, `AND NOT`, and regex matching over tag values.
- Persists index segments to disk with an in-memory LRU cache to bound RAM usage under high tag cardinality.

### 5.7 Compaction & Tombstones
- Background compaction workers merge overlapping TSM files across levels (L0 → L1 → L2):
  - Deduplicates identical timestamps (last-write-wins).
  - Re-packs fragmented blocks up to the target 1,000-point block size.
  - Applies `.tombstone` time-range deletions (`SeriesID, MinTime, MaxTime`).

---

## 6. Query Engine

### 6.1 Query Interfaces
- `POST /api/v2/query` (JSON / CSV / Arrow IPC response)
- `GET /query?db=<name>&q=<query>` (v1 compatibility)

### 6.2 Query Language
Chronyx supports a **SQL-based time-series dialect** (with optional InfluxQL compatibility layer):
```sql
SELECT
  time_bucket('5m', time) AS bucket,
  host,
  mean(usage_user) AS avg_cpu,
  max(usage_user) AS peak_cpu
FROM cpu
WHERE time >= now() - interval '1h'
  AND region = 'us-east'
GROUP BY bucket, host
ORDER BY bucket ASC;
```

### 6.3 Execution Pipeline
1. **Parser & Binder**: Parses SQL/InfluxQL into an AST and validates bucket/measurement/column types.
2. **Logical Optimizer**:
   - **Time-range pruning**: Extract `time >= T1 AND time < T2` to prune non-overlapping Shards and TSM blocks.
   - **Predicate pushdown**: Push tag filters into the TSI `RoaringBitmap` evaluator.
   - **Projection pushdown**: Decode only the requested `FieldName` blocks.
3. **Vectorized Execution**:
   - Stream decoded columnar chunks (e.g., 1,024-row batches) through filter, windowing (`time_bucket`), and aggregation operators.
4. **Built-in Functions**:
   - Aggregations: `count`, `sum`, `mean`/`avg`, `min`, `max`, `first`, `last`, `stddev`, `percentile(p)`
   - Selectors & Transformations: `derivative`, `non_negative_derivative`, `rate`, `moving_average`
   - Gap filling: `FILL(null | previous | linear | 0)`

---

## 7. Retention, Downsampling & Security

- **Retention Policies**: Configured per bucket (e.g., `7d`, `30d`, `infinite`). A background reaper checks shard end-times every minute and drops expired shards.
- **Downsampling / Continuous Tasks**: Scheduled rollup queries that aggregate high-resolution raw data (e.g., `10s`) into coarser buckets (e.g., `1m`, `1h`) stored in a long-term bucket.
- **Authentication & Authorization**:
  - Static or dynamically managed Bearer tokens scoped to `(bucket, read | write | admin)`.
  - Optional TLS termination for HTTP endpoints.

---

## 8. Configuration & CLI

### Configuration (`chronyx.toml`)
```toml
[server]
bind_address = "0.0.0.0:8086"
max_body_bytes = 26214400 # 25 MB

[storage]
data_dir = "./data"
wal_fsync_mode = "periodic"
wal_fsync_interval_ms = 100
cache_max_memory_mb = 512
shard_duration_hours = 24
default_retention_days = 30

[query]
max_concurrent_queries = 32
query_timeout_ms = 30000
```

### CLI Commands
- `chronyx server --config chronyx.toml` — Start the database daemon.
- `chronyx cli` — Interactive REPL for executing queries and managing buckets.
- `chronyx inspect <tsm-file>` — Dump TSM block headers, compression ratios, and series counts.

---

## 9. Implementation Roadmap

1. **Phase 1 — Core Foundation**: Line Protocol parser, in-memory MemTable, segmented WAL with crash recovery, basic HTTP `/write`.
2. **Phase 2 — TSM & Compression**: Columnar TSM writer/reader, Delta-of-Delta, Gorilla XOR, Simple8b, and background compaction.
3. **Phase 3 — TSI & Query Engine**: RoaringBitmap inverted index, SQL parser/planner, time-range & tag pruning, vectorized aggregations, HTTP `/query`.
4. **Phase 4 — Operations & Hardening**: Retention reaper, downsampling tasks, auth tokens, Prometheus `/metrics`, and ingestion/query benchmarks.

---

## 10. Related Specifications

- **Web GUI**: [SPEC_GUI.md](./SPEC_GUI.md) — Embedded React/TypeScript administration UI, Data Explorer, Line Protocol workbench, and telemetry dashboards.
- **Docker & Containers**: [SPEC_DOCKER.md](./SPEC_DOCKER.md) — Multi-stage `Dockerfile`, `CHRONYX_*` environment overrides, healthchecks, graceful shutdown, and `docker-compose.yml` topology.
