pub mod codec;
pub mod engine;
pub mod shard;
pub mod tsi;
pub mod tsm;
pub mod wal;

pub use engine::{DownsampleTask, EngineStatsSnapshot, StorageEngine, StorageMetrics};
pub use shard::ShardInfo;
pub use tsi::MeasurementSchema;
pub use tsm::{TsmReader, TsmSummary};

#[cfg(test)]
mod tests {
    use super::*;
    use chronyx_core::{parse_line_protocol, ChronyxConfig, Precision};
    use tempfile::TempDir;

    #[test]
    fn test_engine_write_flush_compact_query() {
        let dir = TempDir::new().unwrap();
        let mut cfg = ChronyxConfig::default();
        cfg.storage.data_dir = dir.path().to_string_lossy().to_string();

        let engine = StorageEngine::open(cfg).unwrap();
        engine.create_bucket("metrics", 30).unwrap();

        let lp = r#"
cpu,host=web01,region=us-east usage=42.5,cores=4i 1700000000000000000
cpu,host=web01,region=us-east usage=55.0,cores=4i 1700000010000000000
cpu,host=web02,region=eu-west usage=10.0,cores=8i 1700000010000000000
"#;
        let pts = parse_line_protocol(lp, Precision::Nanoseconds).unwrap();
        engine.write_points("metrics", &pts).unwrap();
        engine.flush_all().unwrap();

        let res = engine
            .query_series(
                "metrics",
                "cpu",
                &[("host".to_string(), "web01".to_string())],
                &["usage".to_string()],
                1_699_999_999_000_000_000,
                1_700_000_020_000_000_000,
            )
            .unwrap();
        assert_eq!(res.len(), 1);
        let (sk, fields) = &res[0];
        assert_eq!(sk.measurement, "cpu");
        assert_eq!(fields.get("usage").unwrap().len(), 2);
    }
}
