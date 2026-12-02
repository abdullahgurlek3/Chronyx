use crate::shard::{Shard, ShardInfo};
use crate::tsi::{MeasurementSchema, TimeSeriesIndex};
use crate::wal::WalEntry;
use chronyx_core::{
    current_time_ns, ApiToken, BucketConfig, ChronyxConfig, ChronyxError, FieldValue, Point,
    Result, SeriesId, SeriesKey, TimestampNs, TokenScope,
};
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DownsampleTask {
    pub id: String,
    pub name: String,
    pub source_bucket: String,
    pub target_bucket: String,
    pub query: String,
    pub interval_secs: u64,
    pub enabled: bool,
    pub last_run_ns: Option<i64>,
    pub last_status: Option<String>,
}

#[derive(Debug, Default)]
pub struct StorageMetrics {
    pub points_written: AtomicU64,
    pub batches_written: AtomicU64,
    pub queries_executed: AtomicU64,
    pub flushes_completed: AtomicU64,
    pub compactions_completed: AtomicU64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EngineStatsSnapshot {
    pub points_written: u64,
    pub batches_written: u64,
    pub queries_executed: u64,
    pub flushes_completed: u64,
    pub compactions_completed: u64,
    pub total_series: usize,
    pub total_shards: usize,
    pub total_disk_bytes: u64,
}

struct BucketState {
    config: BucketConfig,
    tsi: TimeSeriesIndex,
    shards: BTreeMap<i64, Shard>,
    dir: PathBuf,
}

impl BucketState {
    fn shard_duration_ns(&self) -> i64 {
        (self.config.shard_duration_hours.max(1) as i64) * 3_600_000_000_000
    }

    fn tsi_path(&self) -> PathBuf {
        self.dir.join("tsi.json")
    }
}

pub struct StorageEngine {
    pub config: ChronyxConfig,
    root_dir: PathBuf,
    buckets: RwLock<HashMap<String, BucketState>>,
    tokens: RwLock<Vec<ApiToken>>,
    tasks: RwLock<Vec<DownsampleTask>>,
    pub metrics: Arc<StorageMetrics>,
}

impl StorageEngine {
    pub fn open(config: ChronyxConfig) -> Result<Self> {
        let root_dir = PathBuf::from(&config.storage.data_dir);
        std::fs::create_dir_all(root_dir.join("meta"))?;
        std::fs::create_dir_all(root_dir.join("buckets"))?;

        let buckets_meta_path = root_dir.join("meta/buckets.json");
        let bucket_configs: Vec<BucketConfig> = if buckets_meta_path.exists() {
            let bytes = std::fs::read(&buckets_meta_path)?;
            serde_json::from_slice(&bytes).map_err(|e| ChronyxError::Serde(e.to_string()))?
        } else {
            Vec::new()
        };

        let mut buckets = HashMap::new();
        for bc in bucket_configs {
            let b_dir = root_dir.join("buckets").join(&bc.id);
            let tsi = TimeSeriesIndex::load_or_create(&b_dir.join("tsi.json"))?;
            let shard_dur_ns = (bc.shard_duration_hours.max(1) as i64) * 3_600_000_000_000;
            let shards_dir = b_dir.join("shards");
            let mut shards = BTreeMap::new();
            if shards_dir.exists() {
                for entry in std::fs::read_dir(&shards_dir)? {
                    let entry = entry?;
                    if entry.file_type()?.is_dir() {
                        if let Some(id) = entry
                            .file_name()
                            .to_str()
                            .and_then(|s| s.parse::<i64>().ok())
                        {
                            let shard = Shard::open(
                                id,
                                shard_dur_ns,
                                &entry.path(),
                                config.storage.wal_fsync_mode,
                            )?;
                            shards.insert(id, shard);
                        }
                    }
                }
            }
            buckets.insert(
                bc.name.clone(),
                BucketState {
                    config: bc,
                    tsi,
                    shards,
                    dir: b_dir,
                },
            );
        }

        let tokens_path = root_dir.join("meta/tokens.json");
        let tokens: Vec<ApiToken> = if tokens_path.exists() {
            let bytes = std::fs::read(&tokens_path)?;
            serde_json::from_slice(&bytes).map_err(|e| ChronyxError::Serde(e.to_string()))?
        } else {
            Vec::new()
        };

        let tasks_path = root_dir.join("meta/tasks.json");
        let tasks: Vec<DownsampleTask> = if tasks_path.exists() {
            let bytes = std::fs::read(&tasks_path)?;
            serde_json::from_slice(&bytes).map_err(|e| ChronyxError::Serde(e.to_string()))?
        } else {
            Vec::new()
        };

        let engine = Self {
            config,
            root_dir,
            buckets: RwLock::new(buckets),
            tokens: RwLock::new(tokens),
            tasks: RwLock::new(tasks),
            metrics: Arc::new(StorageMetrics::default()),
        };

        engine.bootstrap_from_env()?;
        Ok(engine)
    }

    fn bootstrap_from_env(&self) -> Result<()> {
        if let Ok(bucket_name) = std::env::var("CHRONYX_INIT_BUCKET") {
            if !bucket_name.is_empty() && self.get_bucket(&bucket_name).is_none() {
                let retention = std::env::var("CHRONYX_INIT_RETENTION_DAYS")
                    .ok()
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(self.config.storage.default_retention_days);
                self.create_bucket(&bucket_name, retention)?;
            }
        }
        if let Ok(admin_token) = std::env::var("CHRONYX_INIT_ADMIN_TOKEN") {
            if !admin_token.is_empty() && self.tokens.read().is_empty() {
                let mut tokens = self.tokens.write();
                tokens.push(ApiToken {
                    id: Uuid::new_v4().to_string(),
                    description: "Bootstrap admin token".to_string(),
                    token: admin_token,
                    scope: TokenScope::Admin,
                    bucket: None,
                    created_at_ns: current_time_ns(),
                });
                drop(tokens);
                self.save_tokens()?;
            }
        }
        Ok(())
    }

    fn save_buckets_meta(&self) -> Result<()> {
        let buckets = self.buckets.read();
        let list: Vec<BucketConfig> = buckets.values().map(|b| b.config.clone()).collect();
        let bytes = serde_json::to_vec_pretty(&list)
            .map_err(|e| ChronyxError::Serde(e.to_string()))?;
        let path = self.root_dir.join("meta/buckets.json");
        let tmp = path.with_extension("tmp");
        std::fs::write(&tmp, bytes)?;
        std::fs::rename(tmp, path)?;
        Ok(())
    }

    fn save_tokens(&self) -> Result<()> {
        let tokens = self.tokens.read();
        let bytes = serde_json::to_vec_pretty(&*tokens)
            .map_err(|e| ChronyxError::Serde(e.to_string()))?;
        let path = self.root_dir.join("meta/tokens.json");
        let tmp = path.with_extension("tmp");
        std::fs::write(&tmp, bytes)?;
        std::fs::rename(tmp, path)?;
        Ok(())
    }

    fn save_tasks(&self) -> Result<()> {
        let tasks = self.tasks.read();
        let bytes = serde_json::to_vec_pretty(&*tasks)
            .map_err(|e| ChronyxError::Serde(e.to_string()))?;
        let path = self.root_dir.join("meta/tasks.json");
        let tmp = path.with_extension("tmp");
        std::fs::write(&tmp, bytes)?;
        std::fs::rename(tmp, path)?;
        Ok(())
    }

    pub fn list_buckets(&self) -> Vec<BucketConfig> {
        self.buckets
            .read()
            .values()
            .map(|b| b.config.clone())
            .collect()
    }

    pub fn get_bucket(&self, name: &str) -> Option<BucketConfig> {
        self.buckets.read().get(name).map(|b| b.config.clone())
    }

    pub fn create_bucket(&self, name: &str, retention_days: u64) -> Result<BucketConfig> {
        {
            let mut buckets = self.buckets.write();
            if buckets.contains_key(name) {
                return Err(ChronyxError::BucketExists(name.to_string()));
            }
            let bc = BucketConfig {
                id: Uuid::new_v4().to_string(),
                name: name.to_string(),
                retention_days,
                shard_duration_hours: self.config.storage.shard_duration_hours,
                created_at_ns: current_time_ns(),
            };
            let b_dir = self.root_dir.join("buckets").join(&bc.id);
            std::fs::create_dir_all(b_dir.join("shards"))?;
            let state = BucketState {
                config: bc.clone(),
                tsi: TimeSeriesIndex::new(),
                shards: BTreeMap::new(),
                dir: b_dir,
            };
            buckets.insert(name.to_string(), state);
        }
        self.save_buckets_meta()?;
        Ok(self.get_bucket(name).unwrap())
    }

    pub fn update_bucket_retention(&self, name: &str, retention_days: u64) -> Result<BucketConfig> {
        {
            let mut buckets = self.buckets.write();
            let b = buckets
                .get_mut(name)
                .ok_or_else(|| ChronyxError::BucketNotFound(name.to_string()))?;
            b.config.retention_days = retention_days;
        }
        self.save_buckets_meta()?;
        Ok(self.get_bucket(name).unwrap())
    }

    pub fn delete_bucket(&self, name: &str) -> Result<()> {
        let dir = {
            let mut buckets = self.buckets.write();
            let b = buckets
                .remove(name)
                .ok_or_else(|| ChronyxError::BucketNotFound(name.to_string()))?;
            b.dir
        };
        if dir.exists() {
            let _ = std::fs::remove_dir_all(dir);
        }
        self.save_buckets_meta()?;
        Ok(())
    }

    pub fn write_points(&self, bucket_name: &str, points: &[Point]) -> Result<usize> {
        if points.is_empty() {
            return Ok(0);
        }
        let mut buckets = self.buckets.write();
        let bucket = buckets
            .get_mut(bucket_name)
            .ok_or_else(|| ChronyxError::BucketNotFound(bucket_name.to_string()))?;

        let shard_dur_ns = bucket.shard_duration_ns();
        let mut per_shard: BTreeMap<i64, Vec<WalEntry>> = BTreeMap::new();

        for pt in points {
            let sk = pt.series_key();
            let series_id = bucket.tsi.get_or_create_series(&sk);
            let shard_id = pt.timestamp.div_euclid(shard_dur_ns);
            let entries = per_shard.entry(shard_id).or_default();

            for (fname, fval) in &pt.fields {
                bucket
                    .tsi
                    .record_field(&pt.measurement, fname, fval.field_type());
                entries.push(WalEntry {
                    series_id,
                    field_name: fname.clone(),
                    timestamp: pt.timestamp,
                    value: fval.clone(),
                });
            }
        }

        for (shard_id, entries) in per_shard {
            if !bucket.shards.contains_key(&shard_id) {
                let s_dir = bucket.dir.join("shards").join(shard_id.to_string());
                let shard = Shard::open(
                    shard_id,
                    shard_dur_ns,
                    &s_dir,
                    self.config.storage.wal_fsync_mode,
                )?;
                bucket.shards.insert(shard_id, shard);
            }
            let shard = bucket.shards.get_mut(&shard_id).unwrap();
            shard.write_entries(&entries)?;
            // Flush if shard memtable grows large (>50,000 points)
            if shard.memtable_points() >= 50_000 {
                if shard.flush()? {
                    self.metrics.flushes_completed.fetch_add(1, Ordering::Relaxed);
                }
            }
        }

        bucket.tsi.save(&bucket.tsi_path())?;
        self.metrics
            .points_written
            .fetch_add(points.len() as u64, Ordering::Relaxed);
        self.metrics.batches_written.fetch_add(1, Ordering::Relaxed);
        Ok(points.len())
    }

    pub fn query_series(
        &self,
        bucket_name: &str,
        measurement: &str,
        tag_filters: &[(String, String)],
        field_names: &[String],
        start_ns: TimestampNs,
        end_ns: TimestampNs,
    ) -> Result<Vec<(SeriesKey, BTreeMap<String, Vec<(TimestampNs, FieldValue)>>)>> {
        let buckets = self.buckets.read();
        let bucket = buckets
            .get(bucket_name)
            .ok_or_else(|| ChronyxError::BucketNotFound(bucket_name.to_string()))?;

        let series_ids: Vec<SeriesId> = bucket.tsi.find_series(measurement, tag_filters);
        let mut results = Vec::with_capacity(series_ids.len());

        for sid in series_ids {
            let Some(sk) = bucket.tsi.get_series_key(sid) else {
                continue;
            };
            let mut field_map: BTreeMap<String, Vec<(TimestampNs, FieldValue)>> = BTreeMap::new();
            for fname in field_names {
                let mut combined = BTreeMap::new();
                for shard in bucket.shards.values() {
                    if shard.max_time < start_ns || shard.min_time > end_ns {
                        continue;
                    }
                    for (t, v) in shard.query_series_field(sid, fname, start_ns, end_ns)? {
                        combined.insert(t, v);
                    }
                }
                if !combined.is_empty() {
                    field_map.insert(fname.clone(), combined.into_iter().collect());
                }
            }
            if !field_map.is_empty() {
                results.push((sk.clone(), field_map));
            }
        }

        self.metrics.queries_executed.fetch_add(1, Ordering::Relaxed);
        Ok(results)
    }

    pub fn bucket_schema(&self, bucket_name: &str) -> Result<Vec<MeasurementSchema>> {
        let buckets = self.buckets.read();
        let bucket = buckets
            .get(bucket_name)
            .ok_or_else(|| ChronyxError::BucketNotFound(bucket_name.to_string()))?;
        Ok(bucket.tsi.schema())
    }

    pub fn bucket_shards(&self, bucket_name: &str) -> Result<Vec<ShardInfo>> {
        let buckets = self.buckets.read();
        let bucket = buckets
            .get(bucket_name)
            .ok_or_else(|| ChronyxError::BucketNotFound(bucket_name.to_string()))?;
        Ok(bucket.shards.values().map(|s| s.info()).collect())
    }

    pub fn flush_all(&self) -> Result<()> {
        let mut buckets = self.buckets.write();
        for bucket in buckets.values_mut() {
            for shard in bucket.shards.values_mut() {
                if shard.flush()? {
                    self.metrics.flushes_completed.fetch_add(1, Ordering::Relaxed);
                }
            }
            bucket.tsi.save(&bucket.tsi_path())?;
        }
        Ok(())
    }

    pub fn compact_all(&self) -> Result<()> {
        let mut buckets = self.buckets.write();
        for bucket in buckets.values_mut() {
            for shard in bucket.shards.values_mut() {
                if shard.compact()? {
                    self.metrics
                        .compactions_completed
                        .fetch_add(1, Ordering::Relaxed);
                }
            }
        }
        Ok(())
    }

    pub fn sync_all_wals(&self) -> Result<()> {
        let mut buckets = self.buckets.write();
        for bucket in buckets.values_mut() {
            for shard in bucket.shards.values_mut() {
                shard.sync_wal()?;
            }
        }
        Ok(())
    }

    pub fn reap_expired_shards(&self) -> Result<usize> {
        let now_ns = current_time_ns();
        let mut removed = 0usize;
        let mut buckets = self.buckets.write();
        for bucket in buckets.values_mut() {
            if bucket.config.retention_days == 0 {
                continue;
            }
            let retention_ns = (bucket.config.retention_days as i64) * 86_400_000_000_000;
            let cutoff = now_ns.saturating_sub(retention_ns);
            let expired_ids: Vec<i64> = bucket
                .shards
                .iter()
                .filter(|(_, s)| s.max_time < cutoff)
                .map(|(&id, _)| id)
                .collect();
            for id in expired_ids {
                if let Some(s) = bucket.shards.remove(&id) {
                    let _ = std::fs::remove_dir_all(&s.dir);
                    removed += 1;
                }
            }
        }
        Ok(removed)
    }

    // --- Tokens ---
    pub fn auth_enabled(&self) -> bool {
        !self.tokens.read().is_empty()
    }

    pub fn validate_token(&self, raw_token: &str) -> Option<ApiToken> {
        self.tokens
            .read()
            .iter()
            .find(|t| t.token == raw_token)
            .cloned()
    }

    pub fn list_tokens(&self) -> Vec<ApiToken> {
        self.tokens.read().clone()
    }

    pub fn create_token(
        &self,
        description: String,
        scope: TokenScope,
        bucket: Option<String>,
    ) -> Result<ApiToken> {
        let token = ApiToken {
            id: Uuid::new_v4().to_string(),
            description,
            token: format!("chrx_{}", Uuid::new_v4().simple()),
            scope,
            bucket,
            created_at_ns: current_time_ns(),
        };
        self.tokens.write().push(token.clone());
        self.save_tokens()?;
        Ok(token)
    }

    pub fn delete_token(&self, id: &str) -> Result<bool> {
        let mut tokens = self.tokens.write();
        let before = tokens.len();
        tokens.retain(|t| t.id != id);
        let removed = tokens.len() < before;
        drop(tokens);
        if removed {
            self.save_tokens()?;
        }
        Ok(removed)
    }

    // --- Tasks ---
    pub fn list_tasks(&self) -> Vec<DownsampleTask> {
        self.tasks.read().clone()
    }

    pub fn create_task(&self, mut task: DownsampleTask) -> Result<DownsampleTask> {
        if task.id.is_empty() {
            task.id = Uuid::new_v4().to_string();
        }
        self.tasks.write().push(task.clone());
        self.save_tasks()?;
        Ok(task)
    }

    pub fn delete_task(&self, id: &str) -> Result<bool> {
        let mut tasks = self.tasks.write();
        let before = tasks.len();
        tasks.retain(|t| t.id != id);
        let removed = tasks.len() < before;
        drop(tasks);
        if removed {
            self.save_tasks()?;
        }
        Ok(removed)
    }

    pub fn stats(&self) -> EngineStatsSnapshot {
        let buckets = self.buckets.read();
        let mut total_series = 0usize;
        let mut total_shards = 0usize;
        let mut total_disk_bytes = 0u64;
        for b in buckets.values() {
            total_series += b.tsi.series_count();
            total_shards += b.shards.len();
            for s in b.shards.values() {
                total_disk_bytes += s.info().disk_bytes;
            }
        }
        EngineStatsSnapshot {
            points_written: self.metrics.points_written.load(Ordering::Relaxed),
            batches_written: self.metrics.batches_written.load(Ordering::Relaxed),
            queries_executed: self.metrics.queries_executed.load(Ordering::Relaxed),
            flushes_completed: self.metrics.flushes_completed.load(Ordering::Relaxed),
            compactions_completed: self.metrics.compactions_completed.load(Ordering::Relaxed),
            total_series,
            total_shards,
            total_disk_bytes,
        }
    }

    pub fn root_dir(&self) -> &Path {
        &self.root_dir
    }
}
