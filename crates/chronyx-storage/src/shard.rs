use crate::tsm::{write_tsm_file, TsmReader};
use crate::wal::{replay_wal, WalEntry, WalWriter};
use chronyx_core::{FieldValue, Result, SeriesId, TimestampNs, WalFsyncMode};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ShardInfo {
    pub shard_id: i64,
    pub min_time: TimestampNs,
    pub max_time: TimestampNs,
    pub tsm_file_count: usize,
    pub disk_bytes: u64,
    pub memtable_points: usize,
}

pub struct Shard {
    pub shard_id: i64,
    pub min_time: TimestampNs,
    pub max_time: TimestampNs,
    pub dir: PathBuf,
    memtable: BTreeMap<(SeriesId, String), BTreeMap<TimestampNs, FieldValue>>,
    memtable_points: usize,
    wal: WalWriter,
    tsm_files: Vec<PathBuf>,
    next_tsm_seq: u64,
}

impl Shard {
    pub fn open(
        shard_id: i64,
        shard_duration_ns: i64,
        dir: &Path,
        fsync_mode: WalFsyncMode,
    ) -> Result<Self> {
        std::fs::create_dir_all(dir)?;
        let wal_dir = dir.join("wal");
        let tsm_dir = dir.join("tsm");
        std::fs::create_dir_all(&tsm_dir)?;

        let mut tsm_files = Vec::new();
        let mut max_tsm_seq = 0u64;
        for entry in std::fs::read_dir(&tsm_dir)? {
            let entry = entry?;
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) == Some("tsm") {
                if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
                    if let Ok(seq) = stem.parse::<u64>() {
                        max_tsm_seq = max_tsm_seq.max(seq);
                    }
                }
                tsm_files.push(path);
            }
        }
        tsm_files.sort();

        // Replay WAL into MemTable
        let replayed = replay_wal(&wal_dir)?;
        let mut memtable: BTreeMap<(SeriesId, String), BTreeMap<TimestampNs, FieldValue>> =
            BTreeMap::new();
        let mut memtable_points = 0usize;
        for entry in replayed {
            let stream = memtable
                .entry((entry.series_id, entry.field_name))
                .or_default();
            if stream.insert(entry.timestamp, entry.value).is_none() {
                memtable_points += 1;
            }
        }

        let wal = WalWriter::open(&wal_dir, fsync_mode)?;
        let min_time = shard_id.saturating_mul(shard_duration_ns);
        let max_time = min_time.saturating_add(shard_duration_ns).saturating_sub(1);

        Ok(Self {
            shard_id,
            min_time,
            max_time,
            dir: dir.to_path_buf(),
            memtable,
            memtable_points,
            wal,
            tsm_files,
            next_tsm_seq: max_tsm_seq + 1,
        })
    }

    pub fn write_entries(&mut self, entries: &[WalEntry]) -> Result<()> {
        if entries.is_empty() {
            return Ok(());
        }
        self.wal.append_batch(entries)?;
        for e in entries {
            let stream = self
                .memtable
                .entry((e.series_id, e.field_name.clone()))
                .or_default();
            if stream.insert(e.timestamp, e.value.clone()).is_none() {
                self.memtable_points += 1;
            }
        }
        Ok(())
    }

    pub fn sync_wal(&mut self) -> Result<()> {
        self.wal.sync()
    }

    pub fn memtable_points(&self) -> usize {
        self.memtable_points
    }

    pub fn flush(&mut self) -> Result<bool> {
        if self.memtable.is_empty() {
            return Ok(false);
        }
        let tsm_path = self
            .dir
            .join("tsm")
            .join(format!("{:08}.tsm", self.next_tsm_seq));
        self.next_tsm_seq += 1;

        let streams: BTreeMap<(SeriesId, String), Vec<(TimestampNs, FieldValue)>> = self
            .memtable
            .iter()
            .map(|(k, map)| (k.clone(), map.iter().map(|(&t, v)| (t, v.clone())).collect()))
            .collect();

        write_tsm_file(&tsm_path, &streams)?;
        self.tsm_files.push(tsm_path);
        self.memtable.clear();
        self.memtable_points = 0;
        self.wal.truncate_old_segments()?;
        Ok(true)
    }

    pub fn compact(&mut self) -> Result<bool> {
        if self.tsm_files.len() <= 1 {
            return Ok(false);
        }
        let mut merged: BTreeMap<(SeriesId, String), BTreeMap<TimestampNs, FieldValue>> =
            BTreeMap::new();
        for path in &self.tsm_files {
            let mut reader = TsmReader::open(path)?;
            for (k, pts) in reader.read_all()? {
                let target = merged.entry(k).or_default();
                for (t, v) in pts {
                    target.insert(t, v);
                }
            }
        }

        let new_path = self
            .dir
            .join("tsm")
            .join(format!("{:08}.tsm", self.next_tsm_seq));
        self.next_tsm_seq += 1;

        let streams: BTreeMap<(SeriesId, String), Vec<(TimestampNs, FieldValue)>> = merged
            .into_iter()
            .map(|(k, m)| (k, m.into_iter().collect()))
            .collect();
        write_tsm_file(&new_path, &streams)?;

        for old in self.tsm_files.drain(..) {
            let _ = std::fs::remove_file(old);
        }
        self.tsm_files.push(new_path);
        Ok(true)
    }

    pub fn query_series_field(
        &self,
        series_id: SeriesId,
        field_name: &str,
        start_ns: TimestampNs,
        end_ns: TimestampNs,
    ) -> Result<Vec<(TimestampNs, FieldValue)>> {
        if self.max_time < start_ns || self.min_time > end_ns {
            return Ok(Vec::new());
        }

        let mut merged: BTreeMap<TimestampNs, FieldValue> = BTreeMap::new();
        for path in &self.tsm_files {
            let mut reader = TsmReader::open(path)?;
            for (t, v) in reader.read_series_field(series_id, field_name, start_ns, end_ns)? {
                merged.insert(t, v);
            }
        }
        if let Some(mem) = self.memtable.get(&(series_id, field_name.to_string())) {
            for (&t, v) in mem.range(start_ns..=end_ns) {
                merged.insert(t, v.clone());
            }
        }
        Ok(merged.into_iter().collect())
    }

    pub fn info(&self) -> ShardInfo {
        let mut disk_bytes = 0u64;
        for path in &self.tsm_files {
            if let Ok(m) = std::fs::metadata(path) {
                disk_bytes += m.len();
            }
        }
        ShardInfo {
            shard_id: self.shard_id,
            min_time: self.min_time,
            max_time: self.max_time,
            tsm_file_count: self.tsm_files.len(),
            disk_bytes,
            memtable_points: self.memtable_points,
        }
    }
}
