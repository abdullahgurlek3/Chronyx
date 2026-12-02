use chronyx_core::{ChronyxError, FieldValue, Result, SeriesId, TimestampNs, WalFsyncMode};
use crc32fast::Hasher;
use serde::{Deserialize, Serialize};
use std::fs::{File, OpenOptions};
use std::io::{BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};

const WAL_MAGIC: [u8; 4] = *b"CWAL";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WalEntry {
    pub series_id: SeriesId,
    pub field_name: String,
    pub timestamp: TimestampNs,
    pub value: FieldValue,
}

pub struct WalWriter {
    dir: PathBuf,
    current_seq: u64,
    writer: BufWriter<File>,
    current_bytes: u64,
    max_segment_bytes: u64,
    fsync_mode: WalFsyncMode,
}

impl WalWriter {
    pub fn open(dir: &Path, fsync_mode: WalFsyncMode) -> Result<Self> {
        std::fs::create_dir_all(dir)?;
        let mut max_seq = 0u64;
        for entry in std::fs::read_dir(dir)? {
            let entry = entry?;
            let name = entry.file_name();
            if let Some(s) = name.to_str().and_then(|n| n.strip_suffix(".wal")) {
                if let Ok(seq) = s.parse::<u64>() {
                    max_seq = max_seq.max(seq);
                }
            }
        }
        let seq = max_seq + 1;
        let path = dir.join(format!("{seq:08}.wal"));
        let file = OpenOptions::new().create(true).append(true).open(&path)?;
        Ok(Self {
            dir: dir.to_path_buf(),
            current_seq: seq,
            writer: BufWriter::new(file),
            current_bytes: 0,
            max_segment_bytes: 16 * 1024 * 1024,
            fsync_mode,
        })
    }

    pub fn append_batch(&mut self, entries: &[WalEntry]) -> Result<()> {
        if entries.is_empty() {
            return Ok(());
        }
        let payload =
            serde_json::to_vec(entries).map_err(|e| ChronyxError::Serde(e.to_string()))?;
        let mut hasher = Hasher::new();
        hasher.update(&payload);
        let crc = hasher.finalize();

        let len = payload.len() as u32;
        self.writer.write_all(&WAL_MAGIC)?;
        self.writer.write_all(&len.to_le_bytes())?;
        self.writer.write_all(&crc.to_le_bytes())?;
        self.writer.write_all(&payload)?;
        self.writer.flush()?;

        self.current_bytes += 12 + payload.len() as u64;
        if self.fsync_mode == WalFsyncMode::EveryWrite {
            self.writer.get_ref().sync_data()?;
        }

        if self.current_bytes >= self.max_segment_bytes {
            self.rotate()?;
        }
        Ok(())
    }

    pub fn sync(&mut self) -> Result<()> {
        self.writer.flush()?;
        if self.fsync_mode != WalFsyncMode::None {
            self.writer.get_ref().sync_data()?;
        }
        Ok(())
    }

    pub fn rotate(&mut self) -> Result<()> {
        self.sync()?;
        self.current_seq += 1;
        let path = self.dir.join(format!("{:08}.wal", self.current_seq));
        let file = OpenOptions::new().create(true).append(true).open(&path)?;
        self.writer = BufWriter::new(file);
        self.current_bytes = 0;
        Ok(())
    }

    /// Removes all WAL segments older than the current active segment after a MemTable flush.
    pub fn truncate_old_segments(&mut self) -> Result<()> {
        self.rotate()?;
        for entry in std::fs::read_dir(&self.dir)? {
            let entry = entry?;
            let name = entry.file_name();
            if let Some(s) = name.to_str().and_then(|n| n.strip_suffix(".wal")) {
                if let Ok(seq) = s.parse::<u64>() {
                    if seq < self.current_seq {
                        let _ = std::fs::remove_file(entry.path());
                    }
                }
            }
        }
        Ok(())
    }
}

pub fn replay_wal(dir: &Path) -> Result<Vec<WalEntry>> {
    if !dir.exists() {
        return Ok(Vec::new());
    }
    let mut files: Vec<(u64, PathBuf)> = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        if let Some(s) = name.to_str().and_then(|n| n.strip_suffix(".wal")) {
            if let Ok(seq) = s.parse::<u64>() {
                files.push((seq, entry.path()));
            }
        }
    }
    files.sort_by_key(|(seq, _)| *seq);

    let mut all = Vec::new();
    for (_, path) in files {
        let file = File::open(&path)?;
        let mut reader = BufReader::new(file);
        loop {
            let mut header = [0u8; 12];
            match reader.read_exact(&mut header) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
                Err(e) => return Err(e.into()),
            }
            if header[0..4] != WAL_MAGIC {
                return Err(ChronyxError::Storage("corrupt WAL magic".into()));
            }
            let len = u32::from_le_bytes(header[4..8].try_into().unwrap()) as usize;
            let expected_crc = u32::from_le_bytes(header[8..12].try_into().unwrap());
            let mut payload = vec![0u8; len];
            if reader.read_exact(&mut payload).is_err() {
                // Truncated tail record on crash; stop safely
                break;
            }
            let mut hasher = Hasher::new();
            hasher.update(&payload);
            if hasher.finalize() != expected_crc {
                return Err(ChronyxError::Storage("WAL CRC32 mismatch".into()));
            }
            let entries: Vec<WalEntry> = serde_json::from_slice(&payload)
                .map_err(|e| ChronyxError::Serde(e.to_string()))?;
            all.extend(entries);
        }
    }
    Ok(all)
}
