//! Minimal Protocol Buffers (proto3) codec — just what the Open API
//! messages need: varint (int/enum/bool), 64-bit (double), and length-delimited
//! (string/bytes/embedded message). Dependency-free so the crate stays
//! cross-platform and light.

/// Wire type 0: varint (integers, enums, booleans).
pub const WIRE_VARINT: u8 = 0;
/// Wire type 1: fixed 64-bit little-endian (doubles).
pub const WIRE_I64: u8 = 1;
/// Wire type 2: length-delimited (strings, bytes, embedded messages).
pub const WIRE_LEN: u8 = 2;

/// Appends proto3 fields to a growing buffer.
///
/// The field methods return `&mut Self` so calls can be chained. Fields are
/// written in call order; no default-value elision is performed. `Debug` prints
/// the buffered length only, because the buffer can hold credentials.
#[derive(Default)]
pub struct Writer {
    /// The bytes written so far.
    pub buf: Vec<u8>,
}

impl std::fmt::Debug for Writer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Writer")
            .field("len", &self.buf.len())
            .finish()
    }
}

impl Writer {
    /// Create an empty writer.
    pub fn new() -> Self {
        Writer { buf: Vec::new() }
    }

    fn key(&mut self, field: u32, wire: u8) {
        self.put_varint(((field as u64) << 3) | wire as u64);
    }

    /// Append a raw base-128 varint (no field key).
    pub fn put_varint(&mut self, mut v: u64) {
        loop {
            let mut b = (v & 0x7f) as u8;
            v >>= 7;
            if v != 0 {
                b |= 0x80;
            }
            self.buf.push(b);
            if v == 0 {
                break;
            }
        }
    }

    /// Append an unsigned integer, enum or boolean field.
    pub fn varint(&mut self, field: u32, v: u64) -> &mut Self {
        self.key(field, WIRE_VARINT);
        self.put_varint(v);
        self
    }

    /// Append a signed integer field, encoded as the two's-complement varint
    /// (not zigzag).
    pub fn int64(&mut self, field: u32, v: i64) -> &mut Self {
        self.varint(field, v as u64)
    }

    /// Append a `double` field as 8 little-endian bytes.
    pub fn double(&mut self, field: u32, v: f64) -> &mut Self {
        self.key(field, WIRE_I64);
        self.buf.extend_from_slice(&v.to_bits().to_le_bytes());
        self
    }

    /// Append a length-delimited bytes field.
    pub fn bytes(&mut self, field: u32, v: &[u8]) -> &mut Self {
        self.key(field, WIRE_LEN);
        self.put_varint(v.len() as u64);
        self.buf.extend_from_slice(v);
        self
    }

    /// Append a string field (UTF-8 bytes, length-delimited).
    pub fn string(&mut self, field: u32, v: &str) -> &mut Self {
        self.bytes(field, v.as_bytes())
    }

    /// Consume the writer and return the encoded bytes.
    pub fn finish(self) -> Vec<u8> {
        self.buf
    }
}

/// Decoded field value.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    /// A varint field (wire type 0).
    Varint(u64),
    /// A fixed 64-bit field (wire type 1), kept as the raw little-endian bits;
    /// see [`get_double`] to read it as an `f64`.
    I64(u64),
    /// A length-delimited field (wire type 2): string, bytes or embedded message.
    Bytes(Vec<u8>),
}

/// Parse a protobuf message into (field_number, Value) pairs. Unknown fields are
/// preserved. Good enough to read execution events / error responses.
///
/// Fields are returned in wire order, repeated fields appearing once per
/// occurrence.
///
/// # Errors
///
/// Returns a description when a varint is truncated or longer than 64 bits,
/// a fixed or length-delimited field is shorter than declared, or a wire type
/// other than varint, 64-bit or length-delimited is encountered.
pub fn parse(mut data: &[u8]) -> Result<Vec<(u32, Value)>, String> {
    let mut out = Vec::new();
    while !data.is_empty() {
        let (key, rest) = read_varint(data)?;
        data = rest;
        let field = (key >> 3) as u32;
        let wire = (key & 0x7) as u8;
        match wire {
            WIRE_VARINT => {
                let (v, rest) = read_varint(data)?;
                data = rest;
                out.push((field, Value::Varint(v)));
            }
            WIRE_I64 => {
                if data.len() < 8 {
                    return Err("short i64".into());
                }
                let mut b = [0u8; 8];
                b.copy_from_slice(&data[..8]);
                data = &data[8..];
                out.push((field, Value::I64(u64::from_le_bytes(b))));
            }
            WIRE_LEN => {
                let (len, rest) = read_varint(data)?;
                let len = len as usize;
                if rest.len() < len {
                    return Err("short len".into());
                }
                out.push((field, Value::Bytes(rest[..len].to_vec())));
                data = &rest[len..];
            }
            other => return Err(format!("unsupported wire type {other}")),
        }
    }
    Ok(out)
}

/// The first varint value for `field`, or `None` when absent or not a varint.
pub fn get_varint(fields: &[(u32, Value)], field: u32) -> Option<u64> {
    fields
        .iter()
        .find(|(f, _)| *f == field)
        .and_then(|(_, v)| match v {
            Value::Varint(x) => Some(*x),
            _ => None,
        })
}

/// The first fixed 64-bit value for `field` read as an `f64`, or `None` when
/// absent or not a 64-bit field.
pub fn get_double(fields: &[(u32, Value)], field: u32) -> Option<f64> {
    fields
        .iter()
        .find(|(f, _)| *f == field)
        .and_then(|(_, v)| match v {
            Value::I64(x) => Some(f64::from_bits(*x)),
            _ => None,
        })
}

/// The first length-delimited value for `field`, or `None` when absent or not
/// length-delimited.
pub fn get_bytes(fields: &[(u32, Value)], field: u32) -> Option<&[u8]> {
    fields
        .iter()
        .find(|(f, _)| *f == field)
        .and_then(|(_, v)| match v {
            Value::Bytes(b) => Some(b.as_slice()),
            _ => None,
        })
}

fn read_varint(data: &[u8]) -> Result<(u64, &[u8]), String> {
    let mut v = 0u64;
    let mut shift = 0;
    for (i, &b) in data.iter().enumerate() {
        v |= ((b & 0x7f) as u64) << shift;
        if b & 0x80 == 0 {
            return Ok((v, &data[i + 1..]));
        }
        shift += 7;
        if shift >= 64 {
            return Err("varint too long".into());
        }
    }
    Err("truncated varint".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn varint_roundtrip() {
        let mut w = Writer::new();
        w.varint(1, 2106).int64(2, 123456789).string(3, "hi");
        let enc = w.finish();
        let fields = parse(&enc).unwrap();
        assert_eq!(get_varint(&fields, 1), Some(2106));
        assert_eq!(get_varint(&fields, 2), Some(123456789));
        assert_eq!(get_bytes(&fields, 3), Some(&b"hi"[..]));
    }

    #[test]
    fn double_roundtrip() {
        let mut w = Writer::new();
        w.double(7, 75000.5);
        let fields = parse(&w.finish()).unwrap();
        assert_eq!(get_double(&fields, 7), Some(75000.5));
    }

    #[test]
    fn known_protobuf_encoding() {
        // field 1 varint 150 => key 0x08, value 0x96 0x01
        let mut w = Writer::new();
        w.varint(1, 150);
        assert_eq!(w.finish(), vec![0x08, 0x96, 0x01]);
    }
}
