use crate::error::{ChronyxError, Result};
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum WalFsyncMode {
    EveryWrite,
    #[default]
    Periodic,
    None,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ServerConfig {
    pub bind_address: String,
    pub max_body_bytes: usize,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            bind_address: "0.0.0.0:8086".to_string(),
            max_body_bytes: 25 * 1024 * 1024,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct StorageConfig {
    pub data_dir: String,
    pub wal_fsync_mode: WalFsyncMode,
    pub wal_fsync_interval_ms: u64,
    pub cache_max_memory_mb: usize,
    pub shard_duration_hours: u64,
    pub default_retention_days: u64,
}

impl Default for StorageConfig {
    fn default() -> Self {
        Self {
            data_dir: "./data".to_string(),
            wal_fsync_mode: WalFsyncMode::Periodic,
            wal_fsync_interval_ms: 100,
            cache_max_memory_mb: 512,
            shard_duration_hours: 24,
            default_retention_days: 30,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct QueryConfig {
    pub max_concurrent_queries: usize,
    pub query_timeout_ms: u64,
}

impl Default for QueryConfig {
    fn default() -> Self {
        Self {
            max_concurrent_queries: 32,
            query_timeout_ms: 30_000,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct ChronyxConfig {
    pub server: ServerConfig,
    pub storage: StorageConfig,
    pub query: QueryConfig,
}

impl ChronyxConfig {
    pub fn load(path: Option<&Path>) -> Result<Self> {
        let mut cfg = if let Some(p) = path {
            if p.exists() {
                let raw = std::fs::read_to_string(p)?;
                toml::from_str::<ChronyxConfig>(&raw)
                    .map_err(|e| ChronyxError::Serde(e.to_string()))?
            } else {
                Self::default()
            }
        } else {
            Self::default()
        };

        cfg.apply_env_overrides();
        Ok(cfg)
    }

    pub fn apply_env_overrides(&mut self) {
        if let Ok(v) = std::env::var("CHRONYX_SERVER_BIND_ADDRESS") {
            self.server.bind_address = v;
        }
        if let Ok(v) = std::env::var("CHRONYX_SERVER_MAX_BODY_BYTES") {
            if let Ok(n) = v.parse() {
                self.server.max_body_bytes = n;
            }
        }
        if let Ok(v) = std::env::var("CHRONYX_STORAGE_DATA_DIR") {
            self.storage.data_dir = v;
        }
        if let Ok(v) = std::env::var("CHRONYX_STORAGE_WAL_FSYNC_MODE") {
            self.storage.wal_fsync_mode = match v.as_str() {
                "every-write" => WalFsyncMode::EveryWrite,
                "none" => WalFsyncMode::None,
                _ => WalFsyncMode::Periodic,
            };
        }
        if let Ok(v) = std::env::var("CHRONYX_STORAGE_WAL_FSYNC_INTERVAL_MS") {
            if let Ok(n) = v.parse() {
                self.storage.wal_fsync_interval_ms = n;
            }
        }
        if let Ok(v) = std::env::var("CHRONYX_STORAGE_CACHE_MAX_MEMORY_MB") {
            if let Ok(n) = v.parse() {
                self.storage.cache_max_memory_mb = n;
            }
        }
        if let Ok(v) = std::env::var("CHRONYX_STORAGE_SHARD_DURATION_HOURS") {
            if let Ok(n) = v.parse() {
                self.storage.shard_duration_hours = n;
            }
        }
        if let Ok(v) = std::env::var("CHRONYX_STORAGE_DEFAULT_RETENTION_DAYS") {
            if let Ok(n) = v.parse() {
                self.storage.default_retention_days = n;
            }
        }
        if let Ok(v) = std::env::var("CHRONYX_QUERY_MAX_CONCURRENT_QUERIES") {
            if let Ok(n) = v.parse() {
                self.query.max_concurrent_queries = n;
            }
        }
        if let Ok(v) = std::env::var("CHRONYX_QUERY_QUERY_TIMEOUT_MS") {
            if let Ok(n) = v.parse() {
                self.query.query_timeout_ms = n;
            }
        }
    }
}
