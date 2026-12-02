# Chronyx — Web GUI Specification

This document specifies the **Chronyx Web GUI**, a built-in, single-page administration and time-series exploration interface served directly by the Chronyx server.

---

## 1. Architecture & Delivery

- **Stack**: TypeScript + React (Vite), Tailwind CSS, and a high-performance canvas-based time-series charting library (`uPlot` or `Apache ECharts`) capable of rendering 100k+ points smoothly.
- **Serving Model**:
  - **Production (Embedded)**: Built static assets (`ui/dist/`) are embedded into the `chronyx-server` Rust binary via `rust-embed` and served at `http://<host>:8086/` (with SPA `index.html` fallback for client-side routes, while `/api/v2/*`, `/write`, `/query`, `/health`, and `/metrics` route to Axum handlers).
  - **Development (Standalone)**: Vite dev server (`localhost:5173`) proxies `/api/*`, `/write`, `/query`, `/health`, and `/metrics` to the backend at `localhost:8086`.
- **Theming**: Dark mode by default with a light mode toggle, persisted in `localStorage`.

---

## 2. Authentication & Session Flow

- On load, the GUI checks `GET /api/v2/auth/status` (or `GET /health`).
- If authentication is enabled, unauthenticated users see a **Sign In** view accepting a Bearer API token.
- The token is stored in `localStorage` (or session cookie) and attached via `Authorization: Token <token>` on all API requests.
- Navigation items dynamically hide/disable admin-only actions (e.g., token creation, bucket deletion) if the active token lacks `admin` scope.

---

## 3. Core Views & Functional Requirements

### 3.1 Home / Overview Dashboard
- **Cluster/Node Status Card**: Version, uptime, storage path, and health status.
- **Live Key Metrics**:
  - Ingestion throughput (`points/sec`, `bytes/sec`)
  - Active series cardinality
  - Total disk usage (WAL + TSM + TSI) and active shard count
- **Quick Start**: Copy-ready `curl` and Line Protocol snippets pre-filled with the selected bucket and endpoint.

### 3.2 Data Explorer (Query & Visualization)
- **Schema Sidebar**:
  - Expandable tree: `Bucket → Measurement → Tags (key/values) & Fields (name: type)`.
  - Clicking a measurement/tag/field inserts it into the query editor.
- **Query Editor**:
  - SQL (and optional InfluxQL toggle) editor with syntax highlighting, keyword/schema autocomplete, and `Cmd/Ctrl + Enter` execution shortcut.
  - Query history drawer (last 50 queries stored locally).
- **Time Controls**:
  - Presets (`5m`, `15m`, `1h`, `6h`, `24h`, `7d`, `30d`), custom UTC/Local date-time range picker, and auto-refresh selector (`Off`, `5s`, `15s`, `1m`).
- **Visualizations**:
  - **Time-Series Chart**: Multi-series line/area chart with synchronized crosshair tooltip, zoom-to-range (drag on chart updates time picker), and legend series toggling.
  - **Single Stat / Gauge**: Latest or aggregated value with configurable threshold coloring.
  - **Data Table**: Paginated/virtualized tabular view with column sorting and **Export CSV / JSON** buttons.
- **Client-Side Guardrails**: Automatic LTTB (Largest-Triangle-Three-Buckets) downsampling or warning banner if a query returns >50,000 raw points to prevent browser OOM.

### 3.3 Write Data (Ingestion Workbench)
- **Line Protocol Editor**: Multi-line text area with syntax validation and line-number error highlighting from `POST /api/v2/write`.
- **File Upload**: Drag-and-drop `.lp`, `.txt`, or `.gz` files with progress indicator.
- **Options**: Target bucket selector and timestamp precision selector (`ns`, `us`, `ms`, `s`).

### 3.4 Buckets & Shard Inspector
- **Bucket List**: Name, retention policy (`7d`, `30d`, `infinite`), series count, and disk size.
- **Create / Edit / Delete**: Modal forms for creating buckets or updating retention policies.
- **Shard Drill-Down**: Table of shards per bucket showing `Shard ID`, `Time Range [Start, End]`, `Status (Hot/Cold)`, `TSM File Count`, and `Size on Disk`.

### 3.5 Downsampling & Tasks
- **Task List**: Name, schedule/interval, source bucket, target bucket, last run status, and next run time.
- **Task Builder**: Form + SQL query preview for creating continuous rollup queries (e.g., `10s → 1m`).
- **Run Logs**: View recent execution durations, rows written, and error messages.

### 3.6 Tokens & Security
- **Token Management**: Create scoped tokens (`Read`, `Write`, `Admin`) per bucket or globally; copy token once on creation; revoke/delete tokens.

### 3.7 System Telemetry
- Dedicated dashboard plotting Chronyx's internal `/metrics`:
  - Write latency & batch sizes
  - Query latency (p50, p95, p99)
  - MemTable memory utilization & flush frequency
  - Compaction queue depth & WAL `fsync` duration

---

## 4. Backend API Additions Required for GUI

To support the GUI cleanly, the Chronyx HTTP server exposes:
- `GET /api/v2/buckets` / `POST /api/v2/buckets` / `PATCH /api/v2/buckets/:id` / `DELETE /api/v2/buckets/:id`
- `GET /api/v2/buckets/:id/schema` (measurements, tag keys/values, field keys/types)
- `GET /api/v2/buckets/:id/shards` (shard metadata and disk usage)
- `GET /api/v2/tasks` / `POST /api/v2/tasks` / `PATCH /api/v2/tasks/:id` / `DELETE /api/v2/tasks/:id`
- `GET /api/v2/tokens` / `POST /api/v2/tokens` / `DELETE /api/v2/tokens/:id`
