use crate::error::{ChronyxError, Result};
use crate::model::{FieldValue, Point, Precision};
use std::collections::BTreeMap;
use std::time::{SystemTime, UNIX_EPOCH};

pub fn current_time_ns() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as i64)
        .unwrap_or(0)
}

/// Parses InfluxDB Line Protocol payload into a vector of `Point`s.
pub fn parse_line_protocol(input: &str, precision: Precision) -> Result<Vec<Point>> {
    let now_ns = current_time_ns();
    let mut points = Vec::new();

    for (idx, raw_line) in input.lines().enumerate() {
        let line_num = idx + 1;
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        points.push(parse_single_line(line, line_num, precision, now_ns)?);
    }

    Ok(points)
}

fn parse_single_line(
    line: &str,
    line_num: usize,
    precision: Precision,
    default_ts_ns: i64,
) -> Result<Point> {
    // 1. Split measurement+tags from fields+timestamp at first unescaped space
    let (series_part, rest) = split_unescaped_space(line).ok_or_else(|| {
        ChronyxError::LineProtocol {
            line: line_num,
            message: "missing field set".to_string(),
        }
    })?;

    let (measurement, tags) = parse_series_part(series_part, line_num)?;

    // 2. Split fields from optional timestamp (outside quotes, unescaped space)
    let (fields_part, ts_part) = split_fields_and_timestamp(rest.trim_start());
    let fields = parse_fields_part(fields_part, line_num)?;
    if fields.is_empty() {
        return Err(ChronyxError::LineProtocol {
            line: line_num,
            message: "point must have at least one field".to_string(),
        });
    }

    let timestamp = match ts_part {
        Some(ts_str) if !ts_str.trim().is_empty() => {
            let raw_ts: i64 = ts_str.trim().parse().map_err(|_| ChronyxError::LineProtocol {
                line: line_num,
                message: format!("invalid timestamp: '{ts_str}'"),
            })?;
            precision.to_nanos(raw_ts)
        }
        _ => default_ts_ns,
    };

    Ok(Point {
        measurement,
        tags,
        fields,
        timestamp,
    })
}

fn split_unescaped_space(s: &str) -> Option<(&str, &str)> {
    let mut escaped = false;
    for (i, ch) in s.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if ch == '\\' {
            escaped = true;
            continue;
        }
        if ch == ' ' || ch == '\t' {
            return Some((&s[..i], &s[i + 1..]));
        }
    }
    None
}

fn split_fields_and_timestamp(s: &str) -> (&str, Option<&str>) {
    let mut in_quotes = false;
    let mut escaped = false;
    for (i, ch) in s.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if ch == '\\' {
            escaped = true;
            continue;
        }
        if ch == '"' {
            in_quotes = !in_quotes;
            continue;
        }
        if !in_quotes && (ch == ' ' || ch == '\t') {
            return (&s[..i], Some(&s[i + 1..]));
        }
    }
    (s, None)
}

fn split_unescaped_char(s: &str, delim: char) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut start = 0;
    let mut escaped = false;
    let mut in_quotes = false;

    for (i, ch) in s.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if ch == '\\' {
            escaped = true;
            continue;
        }
        if ch == '"' {
            in_quotes = !in_quotes;
            continue;
        }
        if !in_quotes && ch == delim {
            parts.push(&s[start..i]);
            start = i + ch.len_utf8();
        }
    }
    parts.push(&s[start..]);
    parts
}

fn unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            if let Some(next) = chars.next() {
                out.push(next);
            }
        } else {
            out.push(ch);
        }
    }
    out
}

fn parse_series_part(s: &str, line_num: usize) -> Result<(String, BTreeMap<String, String>)> {
    let parts = split_unescaped_char(s, ',');
    let measurement = unescape(parts[0]);
    if measurement.is_empty() {
        return Err(ChronyxError::LineProtocol {
            line: line_num,
            message: "empty measurement name".to_string(),
        });
    }

    let mut tags = BTreeMap::new();
    for tag_pair in &parts[1..] {
        if tag_pair.is_empty() {
            continue;
        }
        let eq_parts = split_unescaped_char(tag_pair, '=');
        if eq_parts.len() != 2 || eq_parts[0].is_empty() || eq_parts[1].is_empty() {
            return Err(ChronyxError::LineProtocol {
                line: line_num,
                message: format!("invalid tag key=value pair: '{tag_pair}'"),
            });
        }
        tags.insert(unescape(eq_parts[0]), unescape(eq_parts[1]));
    }
    Ok((measurement, tags))
}

fn parse_fields_part(s: &str, line_num: usize) -> Result<BTreeMap<String, FieldValue>> {
    let parts = split_unescaped_char(s, ',');
    let mut fields = BTreeMap::new();

    for pair in parts {
        if pair.is_empty() {
            continue;
        }
        let mut eq_idx = None;
        let mut escaped = false;
        for (i, ch) in pair.char_indices() {
            if escaped {
                escaped = false;
                continue;
            }
            if ch == '\\' {
                escaped = true;
                continue;
            }
            if ch == '=' {
                eq_idx = Some(i);
                break;
            }
        }
        let idx = eq_idx.ok_or_else(|| ChronyxError::LineProtocol {
            line: line_num,
            message: format!("missing '=' in field '{pair}'"),
        })?;

        let key = unescape(&pair[..idx]);
        let val_str = &pair[idx + 1..];
        if key.is_empty() || val_str.is_empty() {
            return Err(ChronyxError::LineProtocol {
                line: line_num,
                message: format!("empty field key or value in '{pair}'"),
            });
        }
        let val = parse_field_value(val_str, line_num)?;
        fields.insert(key, val);
    }

    Ok(fields)
}

fn parse_field_value(raw: &str, line_num: usize) -> Result<FieldValue> {
    if raw.starts_with('"') && raw.ends_with('"') && raw.len() >= 2 {
        return Ok(FieldValue::String(unescape(&raw[1..raw.len() - 1])));
    }
    if let Some(int_str) = raw.strip_suffix('i') {
        let v = int_str.parse::<i64>().map_err(|_| ChronyxError::LineProtocol {
            line: line_num,
            message: format!("invalid integer field: '{raw}'"),
        })?;
        return Ok(FieldValue::Integer(v));
    }
    if let Some(uint_str) = raw.strip_suffix('u') {
        let v = uint_str.parse::<u64>().map_err(|_| ChronyxError::LineProtocol {
            line: line_num,
            message: format!("invalid unsigned integer field: '{raw}'"),
        })?;
        return Ok(FieldValue::UInteger(v));
    }
    match raw {
        "t" | "T" | "true" | "True" | "TRUE" => return Ok(FieldValue::Boolean(true)),
        "f" | "F" | "false" | "False" | "FALSE" => return Ok(FieldValue::Boolean(false)),
        _ => {}
    }
    let v = raw.parse::<f64>().map_err(|_| ChronyxError::LineProtocol {
        line: line_num,
        message: format!("invalid float field: '{raw}'"),
    })?;
    Ok(FieldValue::Float(v))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_basic_line_protocol() {
        let input = r#"
# comment line
cpu,host=server01,region=us-east usage_user=42.5,cores=8i,active=true,msg="ok,done" 1733162400000000000
mem,host=server01 used_bytes=1024u 1733162400
"#;
        let pts = parse_line_protocol(input, Precision::Seconds).unwrap();
        assert_eq!(pts.len(), 2);
        assert_eq!(pts[0].measurement, "cpu");
        assert_eq!(pts[0].tags.get("host").unwrap(), "server01");
        assert_eq!(pts[0].fields.get("usage_user"), Some(&FieldValue::Float(42.5)));
        assert_eq!(pts[0].fields.get("cores"), Some(&FieldValue::Integer(8)));
        assert_eq!(pts[0].fields.get("active"), Some(&FieldValue::Boolean(true)));
        assert_eq!(
            pts[0].fields.get("msg"),
            Some(&FieldValue::String("ok,done".to_string()))
        );
        assert_eq!(pts[1].fields.get("used_bytes"), Some(&FieldValue::UInteger(1024)));
        assert_eq!(pts[1].timestamp, 1_733_162_400_000_000_000);
    }
}
