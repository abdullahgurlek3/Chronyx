use crate::codec::{decode_timestamps, decode_values, encode_timestamps, encode_values};
use chronyx_core::{ChronyxError, FieldType, FieldValue, Result, SeriesId, TimestampNs};
use crc32fast::Hasher;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::fs::File;
use std::io::{BufWriter, Read, Seek, SeekFrom, Write};
use std::path::Path;

const TSM_MAGIC: [u8; 4] = *b"CHRX";
const TSM_VERSION: u8 = 1;
const MAX_BLOCK_POINTS: usize = 1000;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TsmIndexEntry {
    pub series_id: SeriesId,
    pub field_name: String,
    pub field_type: FieldType,
    pub min_time: TimestampNs,
    pub max_time: TimestampNs,
    pub count: u32,
    pub offset: u64,
    pub size: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TsmSummary {
    pub path: String,
    pub file_size_bytes: u64,
    pub block_count: usize,
    pub series_count: usize,
    pub total_points: u64,
    pub min_time: Option<TimestampNs>,
    pub max_time: Option<TimestampNs>,
}

/// Writes sorted `(SeriesId, field_name) -> Vec<(TimestampNs, FieldValue)>` into an immutable TSM file.
pub fn write_tsm_file(
    path: &Path,
    streams: &BTreeMap<(SeriesId, String), Vec<(TimestampNs, FieldValue)>>,
) -> Result<()> {
    let file = File::create(path)?;
    let mut writer = BufWriter::new(file);

    writer.write_all(&TSM_MAGIC)?;
    writer.write_all(&[TSM_VERSION])?;

    let mut offset: u64 = 5;
    let mut index = Vec::new();

    for ((series_id, field_name), points) in streams {
        if points.is_empty() {
            continue;
        }
        let field_type = points[0].1.field_type();
        for chunk in points.chunks(MAX_BLOCK_POINTS) {
            let timestamps: Vec<i64> = chunk.iter().map(|(t, _)| *t).collect();
            let values: Vec<FieldValue> = chunk.iter().map(|(_, v)| v.clone()).collect();

            let enc_ts = encode_timestamps(&timestamps);
            let enc_vals = encode_values(field_type, &values)?;

            let ts_len = enc_ts.len() as u32;
            let val_len = enc_vals.len() as u32;

            writer.write_all(&ts_len.to_le_bytes())?;
            writer.write_all(&enc_ts)?;
            writer.write_all(&val_len.to_le_bytes())?;
            writer.write_all(&enc_vals)?;

            let block_size = 4 + enc_ts.len() + 4 + enc_vals.len();
            index.push(TsmIndexEntry {
                series_id: *series_id,
                field_name: field_name.clone(),
                field_type,
                min_time: timestamps[0],
                max_time: *timestamps.last().unwrap(),
                count: chunk.len() as u32,
                offset,
                size: block_size as u32,
            });
            offset += block_size as u64;
        }
    }

    let index_offset = offset;
    let index_bytes =
        serde_json::to_vec(&index).map_err(|e| ChronyxError::Serde(e.to_string()))?;
    let index_len = index_bytes.len() as u32;

    writer.write_all(&index_bytes)?;
    writer.write_all(&index_len.to_le_bytes())?;
    writer.write_all(&index_offset.to_le_bytes())?;

    let mut hasher = Hasher::new();
    hasher.update(&index_bytes);
    let crc = hasher.finalize();
    writer.write_all(&crc.to_le_bytes())?;
    writer.flush()?;
    writer.get_ref().sync_all()?;
    Ok(())
}

pub struct TsmReader {
    file: File,
    pub index: Vec<TsmIndexEntry>,
    pub file_size: u64,
}

impl TsmReader {
    pub fn open(path: &Path) -> Result<Self> {
        let mut file = File::open(path)?;
        let file_size = file.metadata()?.len();
        if file_size < 21 {
            return Err(ChronyxError::Storage("TSM file too small".into()));
        }

        let mut magic = [0u8; 5];
        file.read_exact(&mut magic)?;
        if magic[0..4] != TSM_MAGIC || magic[4] != TSM_VERSION {
            return Err(ChronyxError::Storage("invalid TSM header".into()));
        }

        // Footer: [index_len: u32][index_offset: u64][crc32: u32] = 16 bytes
        file.seek(SeekFrom::End(-16))?;
        let mut footer = [0u8; 16];
        file.read_exact(&mut footer)?;
        let index_len = u32::from_le_bytes(footer[0..4].try_into().unwrap()) as usize;
        let index_offset = u64::from_le_bytes(footer[4..12].try_into().unwrap());
        let expected_crc = u32::from_le_bytes(footer[12..16].try_into().unwrap());

        file.seek(SeekFrom::Start(index_offset))?;
        let mut index_bytes = vec![0u8; index_len];
        file.read_exact(&mut index_bytes)?;

        let mut hasher = Hasher::new();
        hasher.update(&index_bytes);
        if hasher.finalize() != expected_crc {
            return Err(ChronyxError::Storage("TSM index CRC mismatch".into()));
        }

        let index: Vec<TsmIndexEntry> = serde_json::from_slice(&index_bytes)
            .map_err(|e| ChronyxError::Serde(e.to_string()))?;

        Ok(Self {
            file,
            index,
            file_size,
        })
    }

    pub fn read_series_field(
        &mut self,
        series_id: SeriesId,
        field_name: &str,
        start_ns: TimestampNs,
        end_ns: TimestampNs,
    ) -> Result<Vec<(TimestampNs, FieldValue)>> {
        let mut out = Vec::new();
        let matching: Vec<TsmIndexEntry> = self
            .index
            .iter()
            .filter(|e| {
                e.series_id == series_id
                    && e.field_name == field_name
                    && e.max_time >= start_ns
                    && e.min_time <= end_ns
            })
            .cloned()
            .collect();

        for entry in matching {
            self.file.seek(SeekFrom::Start(entry.offset))?;
            let mut buf = vec![0u8; entry.size as usize];
            self.file.read_exact(&mut buf)?;

            let ts_len = u32::from_le_bytes(buf[0..4].try_into().unwrap()) as usize;
            let ts_slice = &buf[4..4 + ts_len];
            let val_len_pos = 4 + ts_len;
            let val_len =
                u32::from_le_bytes(buf[val_len_pos..val_len_pos + 4].try_into().unwrap()) as usize;
            let val_slice = &buf[val_len_pos + 4..val_len_pos + 4 + val_len];

            let timestamps = decode_timestamps(ts_slice)?;
            let values = decode_values(entry.field_type, val_slice)?;

            for (ts, val) in timestamps.into_iter().zip(values.into_iter()) {
                if ts >= start_ns && ts <= end_ns {
                    out.push((ts, val));
                }
            }
        }
        Ok(out)
    }

    pub fn read_all(&mut self) -> Result<BTreeMap<(SeriesId, String), Vec<(TimestampNs, FieldValue)>>> {
        let mut out: BTreeMap<(SeriesId, String), Vec<(TimestampNs, FieldValue)>> = BTreeMap::new();
        let entries = self.index.clone();
        for entry in entries {
            let pts = self.read_series_field(
                entry.series_id,
                &entry.field_name,
                i64::MIN,
                i64::MAX,
            )?;
            out.entry((entry.series_id, entry.field_name))
                .or_default()
                .extend(pts);
        }
        Ok(out)
    }

    pub fn summary(&self, path: &Path) -> TsmSummary {
        let mut series = HashSet::new();
        let mut total_points = 0u64;
        let mut min_time: Option<TimestampNs> = None;
        let mut max_time: Option<TimestampNs> = None;

        for e in &self.index {
            series.insert(e.series_id);
            total_points += e.count as u64;
            min_time = Some(min_time.map_or(e.min_time, |m| m.min(e.min_time)));
            max_time = Some(max_time.map_or(e.max_time, |m| m.max(e.max_time)));
        }

        TsmSummary {
            path: path.display().to_string(),
            file_size_bytes: self.file_size,
            block_count: self.index.len(),
            series_count: series.len(),
            total_points,
            min_time,
            max_time,
        }
    }
}
