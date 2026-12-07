//! Native tick-history responses, with counted containers and trailing hours.
use crate::{
    bitpack::BitReader,
    error::{ProtocolError, Result},
    history::{ByteReader, Descriptor, Row, read_column_group_for_ticks},
    records::Record,
};

/// One answer carries two or three whole days, newest first, one container
/// each. A busy XAUUSD day is ~480,000 ticks (a demo server, November 2026)
/// and an answer held three such days, so the old one-million limit refused
/// every gold day. Six 8-byte columns of four million rows fit the expansion.
pub const MAX_TICKS: usize = 4_000_000;
const MAX_EXPANSION: usize = 256 * 1024 * 1024;

/// Cache identity fields of a tick container, read from its header.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TickCache {
    /// Day value from the container header (`u16` at offset 66), as sent.
    pub date: u16,
    /// Time word from the header (`i32` at offset 87), as sent.
    pub time: i32,
    /// Declared size in bytes of the container's data after the header,
    /// excluding any hourly index.
    pub size: i32,
    /// Container flags: `flags & 2` means one column group per hour, `flags & 4`
    /// a single column group, and neither means bit-packed ticks.
    pub flags: u16,
    /// Checksum word from the header (`u32` at offset 103), as sent.
    pub crc: u32,
}
/// One day's ticks, with any columns that did not fit the row table.
#[derive(Debug, Clone)]
pub struct TickContainer {
    /// The container's cache identity fields.
    pub cache: TickCache,
    /// The decoded ticks, in stream order.
    pub ticks: Vec<Row>,
    /// Columns that were not projected onto `ticks`, or that carried bytes
    /// beyond the row data.
    pub extensions: Vec<TickExtension>,
}
/// A column retained from a column group because it is not part of `ticks`.
#[derive(Debug, Clone)]
pub struct TickExtension {
    /// Hour index (0..=23) of the group it came from; `None` for a container
    /// with a single group.
    pub hour: Option<u8>,
    /// The retained column.
    pub column: Descriptor,
}
/// A decoded tick-history response.
#[derive(Debug, Clone)]
pub struct TickHistory {
    /// Symbol name, which every container header repeats.
    pub symbol: String,
    /// True when the response status says more data is available.
    pub more: bool,
    /// The counted containers, newest day first.
    pub containers: Vec<TickContainer>,
    /// Up to two further containers that follow the counted ones.
    pub trailing: Vec<TickContainer>,
}

struct Budget {
    ticks: usize,
    bytes: usize,
}

fn group(
    reader: &mut ByteReader<'_>,
    budget: &mut Budget,
    hour: Option<u8>,
    extensions: &mut Vec<TickExtension>,
) -> Result<Vec<Row>> {
    let (group, inflated_bytes) = read_column_group_for_ticks(reader, budget.ticks, budget.bytes)?;
    budget.ticks -= group.rows.len();
    budget.bytes -= inflated_bytes;
    extensions.extend(
        group
            .descriptors
            .into_iter()
            .filter(|d| !d.projected || !d.unused_tail.is_empty())
            .map(|column| TickExtension { hour, column }),
    );
    Ok(group.rows)
}

fn container(
    reader: &mut ByteReader<'_>,
    symbol: &str,
    budget: &mut Budget,
) -> Result<TickContainer> {
    let bytes = reader.take(115)?;
    let h = Record::new(bytes, 115)?;
    let header_size = u16::from_le_bytes(bytes[..2].try_into().unwrap());
    let flags = u16::from_le_bytes(bytes[93..95].try_into().unwrap());
    if h.text(2, 64) != symbol || !matches!(header_size, 115 | 499) {
        return Err(ProtocolError::new(
            "tick history container identity/size mismatch",
        ));
    }
    let count = h.i32(82);
    let size = h.i32(70);
    if count < 0 || count as usize > budget.ticks || size < 0 {
        return Err(ProtocolError::new("tick history container bounds exceeded"));
    }
    let cache = TickCache {
        date: u16::from_le_bytes(bytes[66..68].try_into().unwrap()),
        time: h.i32(87),
        size,
        flags,
        crc: h.i32(103) as u32,
    };
    let digits = u16::from_le_bytes(bytes[91..93].try_into().unwrap());
    let body_start = reader.position;
    let mut extensions = Vec::new();
    // A day the broker holds no ticks for (a weekend, or a day the client
    // claimed to hold that does not exist) comes as an empty 499-byte header.
    let empty = count == 0 && size == 0;
    // Bytes between the header and the data: the hourly index, which a
    // 499-byte header carries whether or not it has hours.
    let index = if (empty && header_size == 499) || (!empty && flags & 2 != 0) {
        384
    } else {
        0
    };
    let ticks = if empty {
        reader.take(index)?;
        Vec::new()
    } else if flags & 2 != 0 {
        let mut indices = [0u8; 24 * 16];
        indices.copy_from_slice(reader.take(24 * 16)?);
        let mut ticks = Vec::with_capacity(count as usize);
        for (hour, index) in indices.as_chunks::<16>().0.iter().enumerate() {
            if u32::from_le_bytes(index[4..8].try_into().unwrap()) != 0 {
                ticks.extend(group(reader, budget, Some(hour as u8), &mut extensions)?);
            }
        }
        ticks
    } else if flags & 4 != 0 {
        group(reader, budget, None, &mut extensions)?
    } else {
        if flags & 1 != 0 || digits > 12 {
            return Err(ProtocolError::new(
                "unsupported packed tick compression/precision",
            ));
        }
        let data = reader.take(size as usize)?;
        let mut bits = BitReader::with_limit(
            data,
            h.i32(78)
                .try_into()
                .map_err(|_| ProtocolError::new("negative tick bit count"))?,
            bytes[86] as usize,
        )?;
        let scale = 10f64.powi(digits as i32);
        let mut ticks = Vec::with_capacity(count as usize);
        for _ in 0..count {
            if bits.packed(64, true)? != 5 {
                return Err(ProtocolError::new("unsupported packed tick tag"));
            }
            let time_ms = bits.packed(64, true)?;
            let bid = bits.signed_magnitude(64)? as f64 / scale;
            let ask = bits.signed_magnitude(64)? as f64 / scale;
            let last = bits.signed_magnitude(64)? as f64 / scale;
            let whole = bits.packed(64, false)? as u64;
            let auxiliary_64 = bits.packed(64, false)?;
            bits.packed(32, false)?;
            bits.signed_magnitude(8)?;
            let fraction = bits.packed(64, false)? as u64;
            ticks.push(Row {
                time_ms: Some(time_ms),
                bid: Some(bid),
                ask: Some(ask),
                last: Some(last),
                volume: Some(whole.wrapping_mul(100_000_000).wrapping_add(fraction) as i128),
                auxiliary_64: Some(auxiliary_64),
            });
        }
        budget.ticks -= ticks.len();
        ticks
    };
    let consumed = reader.position - body_start - index;
    if consumed != size as usize {
        return Err(ProtocolError::new("tick container data size mismatch"));
    }
    if ticks.len() != count as usize {
        return Err(ProtocolError::new("tick history count mismatch"));
    }
    Ok(TickContainer {
        cache,
        ticks,
        extensions,
    })
}

/// Decode a tick-history response.
///
/// # Errors
///
/// Returns an error if the data is truncated or has trailing bytes, the status is
/// not 0 or 14 or is not followed by the byte 14, a container's symbol or header size does not match, a count or
/// size is negative or beyond the limits ([`MAX_TICKS`] ticks and 256 MiB
/// inflated across the response), a container uses unsupported packing, or a
/// container's decoded size or tick count differs from its header.
pub fn decode_tick_history(bytes: &[u8]) -> Result<TickHistory> {
    let mut reader = ByteReader::new(bytes);
    let status = i32::from_le_bytes(reader.take(4)?.try_into().unwrap());
    if !matches!(status, 0 | 14) || reader.take(1)? != [14] {
        return Err(ProtocolError::new(format!(
            "unsupported tick history status {status}"
        )));
    }
    let symbol = Record::new(reader.take(64)?, 64)?.text(0, 64);
    reader.take(16)?;
    let count = i32::from_le_bytes(reader.take(4)?.try_into().unwrap());
    if !(0..=4096).contains(&count) {
        return Err(ProtocolError::new("tick history container count exceeded"));
    }
    let mut budget = Budget {
        ticks: MAX_TICKS,
        bytes: MAX_EXPANSION,
    };
    let mut containers = Vec::with_capacity(count as usize);
    for _ in 0..count {
        containers.push(container(&mut reader, &symbol, &mut budget)?);
    }
    let mut trailing = Vec::new();
    for _ in 0..2 {
        if reader.position < bytes.len() {
            trailing.push(container(&mut reader, &symbol, &mut budget)?);
        }
    }
    if reader.position != bytes.len() {
        return Err(ProtocolError::new("trailing tick history bytes"));
    }
    Ok(TickHistory {
        symbol,
        more: status == 14,
        containers,
        trailing,
    })
}

/// Prices carried forward when a sparse tick omits an unchanged field.
/// Volume stays in the protocol's integer units; no lot conversion is implied.
#[derive(Debug, Clone, PartialEq)]
pub struct HistoricalTick {
    /// Timestamp in milliseconds, as carried by the time column.
    pub time_ms: i64,
    /// Bid price, carried forward from the last tick that set it.
    pub bid: f64,
    /// Ask price, carried forward from the last tick that set it.
    pub ask: f64,
    /// Last-trade price, carried forward from the last tick that set it.
    pub last: f64,
    /// Volume in protocol integer units, carried forward likewise.
    pub volume_units: u64,
    /// The tick's flag word (the row's auxiliary column).
    pub flags: u64,
}

/// Turn decoded rows into full ticks, carrying prices and volume forward.
///
/// A bid, ask or last value that is zero is treated as unchanged unless the
/// tick's flag bit for it is set (2 bid, 4 ask, 8 last, 16 volume); a missing
/// value is also unchanged.
///
/// # Errors
///
/// Returns an error if a row lacks its flags or timestamp, a price is not
/// finite, or the timestamp, flags or volume do not fit their output type.
pub fn materialize_ticks<'a>(
    rows: impl IntoIterator<Item = &'a Row>,
) -> Result<Vec<HistoricalTick>> {
    let iter = rows.into_iter();
    let (lower, _) = iter.size_hint();
    let mut prices = [0.0; 3];
    let mut volume = 0;
    let mut output = Vec::with_capacity(lower);
    for row in iter {
        let flags: u64 = row
            .auxiliary_64
            .ok_or_else(|| ProtocolError::new("tick flags absent"))?
            .try_into()
            .map_err(|_| ProtocolError::new("tick flags overflow"))?;
        for (i, value) in [row.bid, row.ask, row.last].into_iter().enumerate() {
            if let Some(value) = value {
                if !value.is_finite() {
                    return Err(ProtocolError::new("non-finite historical price"));
                }
                if value != 0.0 || flags & (2 << i) != 0 {
                    prices[i] = value;
                }
            }
        }
        if let Some(value) = row.volume
            && (value != 0 || flags & 16 != 0)
        {
            volume = value
                .try_into()
                .map_err(|_| ProtocolError::new("tick volume overflow"))?;
        }
        output.push(HistoricalTick {
            time_ms: row
                .time_ms
                .ok_or_else(|| ProtocolError::new("tick timestamp absent"))?
                .try_into()
                .map_err(|_| ProtocolError::new("tick timestamp overflow"))?,
            bid: prices[0],
            ask: prices[1],
            last: prices[2],
            volume_units: volume,
            flags,
        });
    }
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::history::{ColumnValues, make_column_group};
    fn packet() -> Vec<u8> {
        let group = make_column_group(
            &[
                (1, ColumnValues::I64(vec![1000, 5])),
                (2, ColumnValues::F64(vec![1.2, 0.0])),
                (4, ColumnValues::F64(vec![1.3, 1.4])),
                (64, ColumnValues::U64(vec![6, 4])),
            ],
            2,
            false,
            0,
        );
        let mut bytes = vec![0; 89];
        bytes[4] = 14;
        bytes[5..7].copy_from_slice(&('X' as u16).to_le_bytes());
        bytes[85..89].copy_from_slice(&1i32.to_le_bytes());
        let mut header = [0; 115];
        header[..2].copy_from_slice(&115u16.to_le_bytes());
        header[2..4].copy_from_slice(&('X' as u16).to_le_bytes());
        header[70..74].copy_from_slice(&(group.len() as i32).to_le_bytes());
        header[82..86].copy_from_slice(&2i32.to_le_bytes());
        header[93] = 4;
        bytes.extend(header);
        bytes.extend(group);
        bytes
    }
    #[test]
    fn sparse_prices_keep_unchanged_values_and_duplicate_timestamps() {
        let mut response = decode_tick_history(&packet()).unwrap();
        response.containers[0].ticks[1].time_ms = Some(1000);
        let rows = materialize_ticks(&response.containers[0].ticks).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[1].bid, 1.2);
        assert_eq!(rows[1].ask, 1.4);
        assert_eq!(rows[1].time_ms, 1000);
        response.containers[0].ticks[1].auxiliary_64 = Some(6);
        assert_eq!(
            materialize_ticks(&response.containers[0].ticks).unwrap()[1].bid,
            0.0
        );
    }
    #[test]
    fn an_empty_day_is_an_empty_container_and_the_next_one_still_reads() {
        // The broker marks a day it holds no ticks for (a weekend) with an
        // empty 499-byte header: no data, a zero hourly index.
        let mut bytes = packet();
        let first = bytes.split_off(89);
        bytes[85..89].copy_from_slice(&2i32.to_le_bytes());
        let mut empty = [0u8; 499];
        empty[..2].copy_from_slice(&499u16.to_le_bytes());
        empty[2..4].copy_from_slice(&('X' as u16).to_le_bytes());
        empty[66..68].copy_from_slice(&29016u16.to_le_bytes());
        empty[91..93].copy_from_slice(&2u16.to_le_bytes());
        bytes.extend(empty);
        bytes.extend(first);
        let response = decode_tick_history(&bytes).unwrap();
        assert_eq!(response.containers.len(), 2);
        assert!(response.containers[0].ticks.is_empty());
        assert_eq!(response.containers[0].cache.date, 29016);
        assert_eq!(response.containers[1].ticks.len(), 2);
    }
    #[test]
    fn truncated_and_wrong_identity_containers_fail() {
        let bytes = packet();
        for end in 0..bytes.len() {
            assert!(decode_tick_history(&bytes[..end]).is_err(), "{end}");
        }
        let mut bad = bytes.clone();
        bad[91] = b'Y';
        assert!(decode_tick_history(&bad).is_err());
        let mut bad = bytes;
        bad[171] = 3;
        assert!(decode_tick_history(&bad).is_err());
    }
}
