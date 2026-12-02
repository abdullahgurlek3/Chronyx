use chronyx_core::{ChronyxError, FieldType, Result, SeriesId, SeriesKey};
use roaring::RoaringBitmap;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct TsiSnapshot {
    next_id: u64,
    series: Vec<(SeriesId, SeriesKey)>,
    measurement_fields: BTreeMap<String, BTreeMap<String, FieldType>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MeasurementSchema {
    pub name: String,
    pub tag_keys: Vec<String>,
    pub field_keys: BTreeMap<String, FieldType>,
}

/// Time-Series Inverted Index backed by `RoaringBitmap`.
pub struct TimeSeriesIndex {
    next_id: u64,
    key_to_id: HashMap<String, SeriesId>,
    id_to_key: HashMap<SeriesId, SeriesKey>,
    measurement_bitmaps: HashMap<String, RoaringBitmap>,
    tag_bitmaps: HashMap<(String, String), RoaringBitmap>,
    measurement_fields: BTreeMap<String, BTreeMap<String, FieldType>>,
}

impl TimeSeriesIndex {
    pub fn new() -> Self {
        Self {
            next_id: 1,
            key_to_id: HashMap::new(),
            id_to_key: HashMap::new(),
            measurement_bitmaps: HashMap::new(),
            tag_bitmaps: HashMap::new(),
            measurement_fields: BTreeMap::new(),
        }
    }

    pub fn load_or_create(path: &Path) -> Result<Self> {
        if !path.exists() {
            return Ok(Self::new());
        }
        let bytes = std::fs::read(path)?;
        let snap: TsiSnapshot =
            serde_json::from_slice(&bytes).map_err(|e| ChronyxError::Serde(e.to_string()))?;
        let mut idx = Self::new();
        idx.next_id = snap.next_id.max(1);
        idx.measurement_fields = snap.measurement_fields;
        for (id, key) in snap.series {
            idx.insert_existing(id, key);
        }
        Ok(idx)
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        let snap = TsiSnapshot {
            next_id: self.next_id,
            series: self
                .id_to_key
                .iter()
                .map(|(&id, k)| (id, k.clone()))
                .collect(),
            measurement_fields: self.measurement_fields.clone(),
        };
        let bytes =
            serde_json::to_vec(&snap).map_err(|e| ChronyxError::Serde(e.to_string()))?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let tmp = path.with_extension("tmp");
        std::fs::write(&tmp, bytes)?;
        std::fs::rename(tmp, path)?;
        Ok(())
    }

    fn insert_existing(&mut self, id: SeriesId, key: SeriesKey) {
        let canonical = key.canonical();
        self.key_to_id.insert(canonical, id);
        if let Ok(u32_id) = u32::try_from(id) {
            self.measurement_bitmaps
                .entry(key.measurement.clone())
                .or_default()
                .insert(u32_id);
            for (tk, tv) in &key.tags {
                self.tag_bitmaps
                    .entry((tk.clone(), tv.clone()))
                    .or_default()
                    .insert(u32_id);
            }
        }
        self.id_to_key.insert(id, key);
    }

    pub fn get_or_create_series(&mut self, key: &SeriesKey) -> SeriesId {
        let canonical = key.canonical();
        if let Some(&id) = self.key_to_id.get(&canonical) {
            return id;
        }
        let id = self.next_id;
        self.next_id += 1;
        self.insert_existing(id, key.clone());
        id
    }

    pub fn record_field(&mut self, measurement: &str, field_name: &str, field_type: FieldType) {
        self.measurement_fields
            .entry(measurement.to_string())
            .or_default()
            .insert(field_name.to_string(), field_type);
    }

    pub fn get_series_key(&self, id: SeriesId) -> Option<&SeriesKey> {
        self.id_to_key.get(&id)
    }

    /// Resolves a measurement + tag equality predicates (`AND`) into matching `SeriesId`s.
    pub fn find_series(
        &self,
        measurement: &str,
        tag_filters: &[(String, String)],
    ) -> Vec<SeriesId> {
        let Some(mut bitmap) = self.measurement_bitmaps.get(measurement).cloned() else {
            return Vec::new();
        };
        for (k, v) in tag_filters {
            if let Some(tag_bm) = self.tag_bitmaps.get(&(k.clone(), v.clone())) {
                bitmap &= tag_bm;
            } else {
                return Vec::new();
            }
        }
        bitmap.iter().map(|id| id as u64).collect()
    }

    pub fn series_count(&self) -> usize {
        self.id_to_key.len()
    }

    pub fn schema(&self) -> Vec<MeasurementSchema> {
        let mut out = Vec::new();
        for (m, bm) in &self.measurement_bitmaps {
            let mut tag_keys = BTreeSet::new();
            for id in bm.iter() {
                if let Some(sk) = self.id_to_key.get(&(id as u64)) {
                    for k in sk.tags.keys() {
                        tag_keys.insert(k.clone());
                    }
                }
            }
            let field_keys = self
                .measurement_fields
                .get(m)
                .cloned()
                .unwrap_or_default();
            out.push(MeasurementSchema {
                name: m.clone(),
                tag_keys: tag_keys.into_iter().collect(),
                field_keys,
            });
        }
        out
    }
}

impl Default for TimeSeriesIndex {
    fn default() -> Self {
        Self::new()
    }
}
