use chronyx-core::{ChronyxError, FieldType, FieldValue, Result};
use std::io::{Read, Write};

#[inline]
fn zigzag_encode(v: i128) -> u128 {
    ((v << 1) ^ (v >> 127)) as u128
}

#[inline]
fn zigzag_decode(v: u128) -> i128 {
    ((v >> 1) as i128) ^ (-((v & 1) as i128))
}

fn write_varint_u128(buf: &mut Vec<u8>, mut v: u128) {
    while v >= 0x80 {
        buf.push(((v as u8) & 0x7f) | 0x80);
        v >>= 7;
    }
    buf.push(v as u8);
}

fn read_varint_u128(data: &[u8], pos: &mut usize) -> Result<u128> {
    let mut result: u128 = 0;
    let mut shift = 0;
    loop {
        if *pos >= data.len() {
            return Err(ChronyxError::Storage("unexpected EOF in varint".into()));
        }
        let b = data[*pos];
        *pos += 1;
        result |= ((b & 0x7f) as u128) << shift;
        if b & 0x80 == 0 {
            return Ok(result);
        }
        shift += 7;
        if shift >= 128 {
            return Err(ChronyxError::Storage("varint overflow".into()));
        }
    }
}

/// Delta-of-Delta + ZigZag + Varint encoding for nanosecond timestamps.
pub fn encode_timestamps(timestamps: &[i64]) -> Vec<u8> {
    let mut out = Vec::with_capacity(timestamps.len() * 2 + 8);
    write_varint_u128(&mut out, timestamps.len() as u128);
    if timestamps.is_empty() {
        return out;
    }
    write_varint_u128(&mut out, zigzag_encode(timestamps[0] as i128));
    if timestamps.len() == 1 {
        return out;
    }
    let mut prev_ts = timestamps[0] as i128;
    let mut prev_delta = (timestamps[1] as i128) - prev_ts;
    write_varint_u128(&mut out, zigzag_encode(prev_delta));
    prev_ts = timestamps[1] as i128;

    for &ts in &timestamps[2..] {
        let cur = ts as i128;
        let delta = cur - prev_ts;
        let dod = delta - prev_delta;
        write_varint_u128(&mut out, zigzag_encode(dod));
        prev_delta = delta;
        prev_ts = cur;
    }
    out
}

pub fn decode_timestamps(data: &[u8]) -> Result<Vec<i64>> {
    let mut pos = 0;
    let count = read_varint_u128(data, &mut pos)? as usize;
    let mut out = Vec::with_capacity(count);
    if count == 0 {
        return Ok(out);
    }
    let first = zigzag_decode(read_varint_u128(data, &mut pos)?) as i64;
    out.push(first);
    if count == 1 {
        return Ok(out);
    }
    let mut prev_ts = first as i128;
    let mut prev_delta = zigzag_decode(read_varint_u128(data, &mut pos)?);
    prev_ts += prev_delta;
    out.push(prev_ts as i64);

    for _ in 2..count {
        let dod = zigzag_decode(read_varint_u128(data, &mut pos)?);
        let delta = prev_delta + dod;
        prev_ts += delta;
        prev_delta = delta;
        out.push(prev_ts as i64);
    }
    Ok(out)
}

struct BitWriter {
    bytes: Vec<u8>,
    cur: u8,
    bits_used: u8,
}

impl BitWriter {
    fn new() -> Self {
        Self {
            bytes: Vec::new(),
            cur: 0,
            bits_used: 0,
        }
    }

    fn write_bit(&mut self, bit: bool) {
        if bit {
            self.cur |= 1 << (7 - self.bits_used);
        }
        self.bits_used += 1;
        if self.bits_used == 8 {
            self.bytes.push(self.cur);
            self.cur = 0;
            self.bits_used = 0;
        }
    }

    fn write_bits(&mut self, val: u64, count: u8) {
        for i in (0..count).rev() {
            self.write_bit(((val >> i) & 1) == 1);
        }
    }

    fn finish(mut self) -> Vec<u8> {
        if self.bits_used > 0 {
            self.bytes.push(self.cur);
        }
        self.bytes
    }
}

struct BitReader<'a> {
    bytes: &'a [u8],
    byte_pos: usize,
    bit_pos: u8,
}

impl<'a> BitReader<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self {
            bytes,
            byte_pos: 0,
            bit_pos: 0,
        }
    }

    fn read_bit(&mut self) -> Result<bool> {
        if self.byte_pos >= self.bytes.len() {
            return Err(ChronyxError::Storage("unexpected EOF in bit reader".into()));
        }
        let bit = ((self.bytes[self.byte_pos] >> (7 - self.bit_pos)) & 1) == 1;
        self.bit_pos += 1;
        if self.bit_pos == 8 {
            self.bit_pos = 0;
            self.byte_pos += 1;
        }
        Ok(bit)
    }

    fn read_bits(&mut self, count: u8) -> Result<u64> {
        let mut val = 0u64;
        for _ in 0..count {
            val = (val << 1) | (self.read_bit()? as u64);
        }
        Ok(val)
    }
}

/// Gorilla XOR compression for `f64` values.
pub fn encode_f64(values: &[f64]) -> Vec<u8> {
    let mut out = Vec::new();
    write_varint_u128(&mut out, values.len() as u128);
    if values.is_empty() {
        return out;
    }
    let mut bw = BitWriter::new();
    let mut prev = values[0].to_bits();
    bw.write_bits(prev, 64);

    let mut prev_leading: u8 = u8::MAX;
    let mut prev_trailing: u8 = 0;

    for &v in &values[1..] {
        let cur = v.to_bits();
        let xor = prev ^ cur;
        if xor == 0 {
            bw.write_bit(false);
        } else {
            bw.write_bit(true);
            let leading = (xor.leading_zeros() as u8).min(31);
            let trailing = xor.trailing_zeros() as u8;
            if prev_leading != u8::MAX
                && leading >= prev_leading
                && trailing >= prev_trailing
            {
                bw.write_bit(false);
                let sig_bits = 64 - prev_leading - prev_trailing;
                bw.write_bits(xor >> prev_trailing, sig_bits);
            } else {
                bw.write_bit(true);
                bw.write_bits(leading as u64, 5);
                let sig_bits = 64 - leading - trailing;
                bw.write_bits((sig_bits - 1) as u64, 6);
                bw.write_bits(xor >> trailing, sig_bits);
                prev_leading = leading;
                prev_trailing = trailing;
            }
        }
        prev = cur;
    }
    out.extend_from_slice(&bw.finish());
    out
}

pub fn decode_f64(data: &[u8]) -> Result<Vec<f64>> {
    let mut pos = 0;
    let count = read_varint_u128(data, &mut pos)? as usize;
    let mut out = Vec::with_capacity(count);
    if count == 0 {
        return Ok(out);
    }
    let mut br = BitReader::new(&data[pos..]);
    let mut prev = br.read_bits(64)?;
    out.push(f64::from_bits(prev));

    let mut prev_leading: u8 = 0;
    let mut prev_trailing: u8 = 0;

    for _ in 1..count {
        if !br.read_bit()? {
            out.push(f64::from_bits(prev));
        } else if !br.read_bit()? {
            let sig_bits = 64 - prev_leading - prev_trailing;
            let val = br.read_bits(sig_bits)? << prev_trailing;
            prev ^= val;
            out.push(f64::from_bits(prev));
        } else {
            let leading = br.read_bits(5)? as u8;
            let sig_bits = (br.read_bits(6)? as u8) + 1;
            let trailing = 64 - leading - sig_bits;
            let val = br.read_bits(sig_bits)? << trailing;
            prev ^= val;
            prev_leading = leading;
            prev_trailing = trailing;
            out.push(f64::from_bits(prev));
        }
    }
    Ok(out)
}

pub fn encode_values(field_type: FieldType, values: &[FieldValue]) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    match field_type {
        FieldType::Float => {
            let floats: Vec<f64> = values
                .iter()
                .map(|v| match v {
                    FieldValue::Float(f) => Ok(*f),
                    _ => Err(ChronyxError::Storage("type mismatch in float block".into())),
                })
                .collect::<Result<_>>()?;
            out = encode_f64(&floats);
        }
        FieldType::Integer => {
            write_varint_u128(&mut out, values.len() as u128);
            let mut prev: i128 = 0;
            for (i, v) in values.iter().enumerate() {
                let FieldValue::Integer(n) = v else {
                    return Err(ChronyxError::Storage("type mismatch in int block".into()));
                };
                let cur = *n as i128;
                let delta = if i == 0 { cur } else { cur - prev };
                write_varint_u128(&mut out, zigzag_encode(delta));
                prev = cur;
            }
        }
        FieldType::UInteger => {
            write_varint_u128(&mut out, values.len() as u128);
            let mut prev: i128 = 0;
            for (i, v) in values.iter().enumerate() {
                let FieldValue::UInteger(n) = v else {
                    return Err(ChronyxError::Storage("type mismatch in uint block".into()));
                };
                let cur = *n as i128;
                let delta = if i == 0 { cur } else { cur - prev };
                write_varint_u128(&mut out, zigzag_encode(delta));
                prev = cur;
            }
        }
        FieldType::Boolean => {
            write_varint_u128(&mut out, values.len() as u128);
            let mut bw = BitWriter::new();
            for v in values {
                let FieldValue::Boolean(b) = v else {
                    return Err(ChronyxError::Storage("type mismatch in bool block".into()));
                };
                bw.write_bit(*b);
            }
            out.extend_from_slice(&bw.finish());
        }
        FieldType::String => {
            let mut raw = Vec::new();
            write_varint_u128(&mut raw, values.len() as u128);
            for v in values {
                let FieldValue::String(s) = v else {
                    return Err(ChronyxError::Storage("type mismatch in string block".into()));
                };
                write_varint_u128(&mut raw, s.len() as u128);
                raw.extend_from_slice(s.as_bytes());
            }
            let mut encoder = zstd::stream::Encoder::new(&mut out, 3)?;
            encoder.write_all(&raw)?;
            encoder.finish()?;
        }
    }
    Ok(out)
}

pub fn decode_values(field_type: FieldType, data: &[u8]) -> Result<Vec<FieldValue>> {
    match field_type {
        FieldType::Float => Ok(decode_f64(data)?.into_iter().map(FieldValue::Float).collect()),
        FieldType::Integer => {
            let mut pos = 0;
            let count = read_varint_u128(data, &mut pos)? as usize;
            let mut out = Vec::with_capacity(count);
            let mut prev: i128 = 0;
            for i in 0..count {
                let delta = zigzag_decode(read_varint_u128(data, &mut pos)?);
                let cur = if i == 0 { delta } else { prev + delta };
                prev = cur;
                out.push(FieldValue::Integer(cur as i64));
            }
            Ok(out)
        }
        FieldType::UInteger => {
            let mut pos = 0;
            let count = read_varint_u128(data, &mut pos)? as usize;
            let mut out = Vec::with_capacity(count);
            let mut prev: i128 = 0;
            for i in 0..count {
                let delta = zigzag_decode(read_varint_u128(data, &mut pos)?);
                let cur = if i == 0 { delta } else { prev + delta };
                prev = cur;
                out.push(FieldValue::UInteger(cur as u64));
            }
            Ok(out)
        }
        FieldType::Boolean => {
            let mut pos = 0;
            let count = read_varint_u128(data, &mut pos)? as usize;
            let mut br = BitReader::new(&data[pos..]);
            let mut out = Vec::with_capacity(count);
            for _ in 0..count {
                out.push(FieldValue::Boolean(br.read_bit()?));
            }
            Ok(out)
        }
        FieldType::String => {
            let mut decoder = zstd::stream::Decoder::new(data)?;
            let mut raw = Vec::new();
            decoder.read_to_end(&mut raw)?;
            let mut pos = 0;
            let count = read_varint_u128(&raw, &mut pos)? as usize;
            let mut out = Vec::with_capacity(count);
            for _ in 0..count {
                let len = read_varint_u128(&raw, &mut pos)? as usize;
                if pos + len > raw.len() {
                    return Err(ChronyxError::Storage("truncated string in block".into()));
                }
                let s = String::from_utf8(raw[pos..pos + len].to_vec())
                    .map_err(|e| ChronyxError::Storage(e.to_string()))?;
                pos += len;
                out.push(FieldValue::String(s));
            }
            Ok(out)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_timestamp_codec_roundtrip() {
        let ts = vec![
            1_700_000_000_000_000_000,
            1_700_000_010_000_000_000,
            1_700_000_020_000_000_000,
            1_700_000_030_005_000_000,
        ];
        let enc = encode_timestamps(&ts);
        let dec = decode_timestamps(&enc).unwrap();
        assert_eq!(ts, dec);
    }

    #[test]
    fn test_f64_gorilla_roundtrip() {
        let vals = vec![12.5, 12.5, 12.75, 42.125, -0.001, 100.0];
        let enc = encode_f64(&vals);
        let dec = decode_f64(&enc).unwrap();
        assert_eq!(vals, dec);
    }

    #[test]
    fn test_all_field_codecs() {
        let ints = vec![FieldValue::Integer(-5), FieldValue::Integer(10), FieldValue::Integer(10)];
        let enc_i = encode_values(FieldType::Integer, &ints).unwrap();
        assert_eq!(decode_values(FieldType::Integer, &enc_i).unwrap(), ints);

        let bools = vec![FieldValue::Boolean(true), FieldValue::Boolean(false), FieldValue::Boolean(true)];
        let enc_b = encode_values(FieldType::Boolean, &bools).unwrap();
        assert_eq!(decode_values(FieldType::Boolean, &enc_b).unwrap(), bools);

        let strs = vec![FieldValue::String("ok".into()), FieldValue::String("err".into())];
        let enc_s = encode_values(FieldType::String, &strs).unwrap();
        assert_eq!(decode_values(FieldType::String, &enc_s).unwrap(), strs);
    }
}
