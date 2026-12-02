use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;

pub type SeriesId = u64;
pub type TimestampNs = i64;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[repr(u8)]
pub enum FieldType {
    Float = 1,
    Integer = 2,
    UInteger = 3,
    Boolean = 4,
    String = 5,
}

impl FieldType {
    pub fn from_u8(v: u8) -> Option<Self> {
        match v {
            1 => Some(Self::Float),
            2 => Some(Self::Integer),
            3 => Some(Self::UInteger),
            4 => Some(Self::Boolean),
            5 => Some(Self::String),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum FieldValue {
    Float(f64),
    Integer(i64),
    UInteger(u64),
    Boolean(bool),
    String(String),
}

impl FieldValue {
    pub fn field_type(&self) -> FieldType {
        match self {
            Self::Float(_) => FieldType::Float,
            Self::Integer(_) => FieldType::Integer,
            Self::UInteger(_) => FieldType::UInteger,
            Self::Boolean(_) => FieldType::Boolean,
            Self::String(_) => FieldType::String,
        }
    }

    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Self::Float(v) => Some(*v),
            Self::Integer(v) => Some(*v as f64),
            Self::UInteger(v) => Some(*v as f64),
            Self::Boolean(v) => Some(if *v { 1.0 } else { 0.0 }),
            Self::String(_) => None,
        }
    }
}

impl fmt::Display for FieldValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Float(v) => write!(f, "{v}"),
            Self::Integer(v) => write!(f, "{v}"),
            Self::UInteger(v) => write!(f, "{v}"),
            Self::Boolean(v) => write!(f, "{v}"),
            Self::String(v) => write!(f, "{v}"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Precision {
    #[default]
    Nanoseconds,
    Microseconds,
    Milliseconds,
    Seconds,
}

impl Precision {
    pub fn from_str_opt(s: &str) -> Option<Self> {
        match s {
            "ns" => Some(Self::Nanoseconds),
            "us" | "u" => Some(Self::Microseconds),
            "ms" => Some(Self::Milliseconds),
            "s" => Some(Self::Seconds),
            _ => None,
        }
    }

    pub fn to_nanos(self, ts: i64) -> i64 {
        match self {
            Self::Nanoseconds => ts,
            Self::Microseconds => ts.saturating_mul(1_000),
            Self::Milliseconds => ts.saturating_mul(1_000_000),
            Self::Seconds => ts.saturating_mul(1_000_000_000),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct SeriesKey {
    pub measurement: String,
    pub tags: BTreeMap<String, String>,
}

impl SeriesKey {
    pub fn new(measurement: impl Into<String>, tags: BTreeMap<String, String>) -> Self {
        Self {
            measurement: measurement.into(),
            tags,
        }
    }

    /// Canonical key string: `measurement,tag1=val1,tag2=val2`
    pub fn canonical(&self) -> String {
        if self.tags.is_empty() {
            return self.measurement.clone();
        }
        let mut out = self.measurement.clone();
        for (k, v) in &self.tags {
            out.push(',');
            out.push_str(k);
            out.push('=');
            out.push_str(v);
        }
        out
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Point {
    pub measurement: String,
    pub tags: BTreeMap<String, String>,
    pub fields: BTreeMap<String, FieldValue>,
    pub timestamp: TimestampNs,
}

impl Point {
    pub fn series_key(&self) -> SeriesKey {
        SeriesKey {
            measurement: self.measurement.clone(),
            tags: self.tags.clone(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BucketConfig {
    pub id: String,
    pub name: String,
    /// Retention in days; `0` means infinite retention.
    pub retention_days: u64,
    pub shard_duration_hours: u64,
    pub created_at_ns: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TokenScope {
    Read,
    Write,
    Admin,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApiToken {
    pub id: String,
    pub description: String,
    pub token: String,
    pub scope: TokenScope,
    /// Optional bucket restriction (`None` = all buckets).
    pub bucket: Option<String>,
    pub created_at_ns: i64,
}
