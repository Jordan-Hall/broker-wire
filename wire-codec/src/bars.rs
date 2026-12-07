//! Native M1 history containers. Public timeframes are aggregated by callers.
use crate::{
    bitpack::BitReader,
    error::{ProtocolError, Result},
    reader::Reader,
    records::Record,
};

/// One M1 bar.
#[derive(Debug, Clone, PartialEq)]
pub struct Bar {
    /// Bar open time in seconds, on the broker server clock as sent.
    pub time: i64,
    /// Opening price.
    pub open: f64,
    /// Highest price.
    pub high: f64,
    /// Lowest price.
    pub low: f64,
    /// Closing price.
    pub close: f64,
    /// Number of ticks in the bar.
    pub tick_volume: u64,
    /// Real (exchange) volume as sent; zero when the container does not carry
    /// it.
    pub real_volume: u64,
    /// Spread as sent; zero when the container does not carry it.
    pub spread: i32,
}

/// The bars decoded for one symbol.
#[derive(Debug, Clone, PartialEq)]
pub struct BarHistory {
    /// Symbol name from the response.
    pub symbol: String,
    /// The bars in ascending time order, one per timestamp.
    pub bars: Vec<Bar>,
}

fn container(r: &mut Reader<'_>, symbol: &str, max_bars: usize) -> Result<Vec<Bar>> {
    let bytes = r.take(129)?;
    let h = Record::new(bytes, 129)?;
    if i16::from_le_bytes(bytes[..2].try_into().unwrap()) != 129 || h.text(2, 64) != symbol {
        return Err(ProtocolError::new(
            "bar header does not match request symbol",
        ));
    }
    let size = h.i32(72);
    let bits = h.i32(80);
    let count = h.i32(84);
    let digits = i16::from_le_bytes(bytes[93..95].try_into().unwrap());
    let flags = u16::from_le_bytes(bytes[95..97].try_into().unwrap());
    if size < 0
        || bits < 0
        || !(0..=1_000_000).contains(&count)
        || count as usize > max_bars
        || !(0..=12).contains(&digits)
    {
        return Err(ProtocolError::new("invalid bar header bounds"));
    }
    if flags != 0 {
        return Err(ProtocolError::new(format!(
            "unsupported inner bar flags {flags}"
        )));
    }
    let mut b = BitReader::with_limit(r.take(size as usize)?, bits as usize, bytes[88] as usize)?;
    let limit = h.i32(97) as u32 as i128;
    let scale = 10f64.powi(digits as i32);
    let mut bars = Vec::with_capacity(count as usize);
    let (mut time, mut open, mut close) = (0i128, 0i128, 0i128);
    let (mut anchor_flags, mut spread_on, mut real_on) = (0u64, false, false);
    let mut anchored = false;
    while bars.len() < count as usize {
        let tag = b.packed(64, true)?;
        if tag == 2 {
            if !anchored {
                return Err(ProtocolError::new("bar skip before anchor"));
            }
            time += 60 * b.packed(64, true)?;
            continue;
        }
        let run = match tag {
            0 => {
                anchor_flags = b.packed(64, false)? as u64;
                if anchor_flags & 4 != 0 {
                    return Err(ProtocolError::new("unsupported bar anchor flag 4"));
                }
                spread_on |= anchor_flags & 1 != 0;
                real_on |= anchor_flags & 2 != 0;
                time = b.packed(64, true)?;
                open = b.signed_magnitude(64)? as i32 as i128;
                anchored = true;
                1
            }
            1 if anchored => b.packed(64, true)?,
            _ => return Err(ProtocolError::new("invalid bar tag or missing anchor")),
        };
        // Stock CFDs with a gap inside a trading session send an empty run
        // before the skip that covers it. Every container of such replies
        // decodes to exactly its declared bar count and bit length this way.
        if run == 0 && tag == 1 {
            continue;
        }
        if run <= 0 || run as usize > count as usize - bars.len() {
            return Err(ProtocolError::new("bar run exceeds declared count"));
        }
        for _ in 0..run {
            if tag == 1 {
                time += 60;
                open += limit * b.signed_magnitude(64)? + close;
            }
            let multiplier = if tag == 0 { 1 } else { limit };
            let high = (multiplier * b.packed(32, true)?) as i32 as i128;
            let low = (multiplier * b.packed(32, true)?) as i32 as i128;
            close =
                (multiplier * b.signed_magnitude(if tag == 0 { 32 } else { 64 })?) as i32 as i128;
            let tick_volume = b.packed(64, false)? as u64;
            let spread = if (tag == 0 && anchor_flags & 1 != 0) || (tag == 1 && spread_on) {
                b.signed_magnitude(32)? as i32
            } else {
                0
            };
            let real_volume = if (tag == 0 && anchor_flags & 2 != 0) || (tag == 1 && real_on) {
                b.packed(64, false)? as u64
            } else {
                0
            };
            let extra_flags = anchor_flags >> 3;
            if extra_flags != 0 {
                let mut rem = extra_flags;
                while rem != 0 {
                    b.packed(64, false)?;
                    rem &= rem - 1;
                }
            }
            bars.push(Bar {
                time: time
                    .try_into()
                    .map_err(|_| ProtocolError::new("bar timestamp overflow"))?,
                open: open as f64 / scale,
                high: (open + high) as f64 / scale,
                low: (open - low) as f64 / scale,
                close: (open + close) as f64 / scale,
                tick_volume,
                real_volume,
                spread,
            });
        }
    }
    Ok(bars)
}

/// Decode a bar-history response into one [`BarHistory`] per symbol record.
///
/// Containers of a record are merged and sorted by time; when two bars share a
/// timestamp the later one wins.
///
/// # Errors
///
/// Returns an error if the data is truncated, a record has an unsupported
/// subtype/status or mode, a container's symbol does not match its record, a
/// header count or size is out of bounds, a container uses unsupported inner
/// flags, or the bit-packed data is malformed or disagrees with the declared
/// bar count.
pub fn decode_bar_history(bytes: &[u8]) -> Result<Vec<BarHistory>> {
    decode_bar_history_bounded(bytes, usize::MAX)
}

/// Like [`decode_bar_history`], but fails if the response holds more than
/// `max_bars` bars in total.
pub(crate) fn decode_bar_history_bounded(bytes: &[u8], max_bars: usize) -> Result<Vec<BarHistory>> {
    let mut r = Reader::new(bytes);
    let mut results = Vec::new();
    let mut remaining_bars = max_bars;
    while !r.remaining.is_empty() {
        let subtype = r.byte()?;
        let symbol = Record::new(r.take(64)?, 64)?.text(0, 64);
        let status = r.i32()?;
        let containers = match (subtype, status) {
            (9, 0) => r.u16()? as usize,
            (14, 1) => 0,
            (14, 0) => {
                r.u16()?;
                if r.u16()? != 0 {
                    return Err(ProtocolError::new("unsupported bar history mode"));
                }
                1
            }
            _ => {
                return Err(ProtocolError::new(format!(
                    "bar history subtype {subtype} status {status}"
                )));
            }
        };
        let mut bars: Vec<Bar> = Vec::new();
        let mut sorted_unique = true;
        for _ in 0..containers {
            let decoded = container(&mut r, &symbol, remaining_bars)?;
            remaining_bars -= decoded.len();
            if bars.is_empty() {
                if decoded.windows(2).any(|w| w[0].time >= w[1].time) {
                    sorted_unique = false;
                }
                bars = decoded;
            } else {
                if sorted_unique
                    && let Some(first) = decoded.first()
                    && (bars.last().unwrap().time >= first.time
                        || decoded.windows(2).any(|w| w[0].time >= w[1].time))
                {
                    sorted_unique = false;
                }
                bars.extend(decoded);
            }
        }
        if !sorted_unique {
            // Preserve exact last-write-wins semantics on duplicate timestamps.
            bars.sort_by_key(|b| b.time);
            let mut write = 0usize;
            for read in 0..bars.len() {
                if write > 0 && bars[write - 1].time == bars[read].time {
                    bars[write - 1] = bars[read].clone();
                } else {
                    if write != read {
                        bars.swap(write, read);
                    }
                    write += 1;
                }
            }
            bars.truncate(write);
        }
        results.push(BarHistory { symbol, bars });
    }
    Ok(results)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bitpack::BitWriter;

    fn signed(w: &mut BitWriter, value: i128) {
        let magnitude = value.unsigned_abs();
        let length = (128 - magnitude.leading_zeros()).div_ceil(2) as usize * 2;
        let mut units = length / 2;
        while units >= 3 {
            w.bits(3, 2).unwrap();
            units -= 3;
        }
        w.bits(units as u128, 2).unwrap();
        w.bits(u128::from(value < 0), 1).unwrap();
        w.bits(magnitude, length).unwrap();
    }

    fn fixture() -> Vec<u8> {
        fixture_with_gap(false)
    }

    /// Two bars; with `gap`, an empty run and a one-minute skip sit between them.
    fn fixture_with_gap(gap: bool) -> Vec<u8> {
        let mut w = BitWriter::new();
        for value in [0, 1, 600] {
            w.packed(value, 64).unwrap();
        }
        signed(&mut w, 10000);
        for value in [20, 10] {
            w.packed(value, 32).unwrap();
        }
        signed(&mut w, -3);
        w.packed(9, 64).unwrap();
        signed(&mut w, 2);
        if gap {
            for value in [1, 0, 2, 1] {
                w.packed(value, 64).unwrap();
            }
        }
        w.packed(1, 64).unwrap();
        w.packed(1, 64).unwrap();
        signed(&mut w, 5);
        for value in [12, 8] {
            w.packed(value, 32).unwrap();
        }
        signed(&mut w, -2);
        w.packed(11, 64).unwrap();
        signed(&mut w, 3);
        let mut name = [0; 64];
        name[..2].copy_from_slice(&('X' as u16).to_le_bytes());
        let mut header = [0; 129];
        header[..2].copy_from_slice(&129i16.to_le_bytes());
        header[2..66].copy_from_slice(&name);
        header[72..76].copy_from_slice(&(w.data.len() as i32).to_le_bytes());
        header[80..84].copy_from_slice(&(w.position as i32).to_le_bytes());
        header[84..88].copy_from_slice(&2i32.to_le_bytes());
        header[88] = 2;
        header[93..95].copy_from_slice(&2i16.to_le_bytes());
        header[97] = 1;
        let mut bytes = vec![9];
        bytes.extend(name);
        bytes.extend(0i32.to_le_bytes());
        bytes.extend(1u16.to_le_bytes());
        bytes.extend(header);
        bytes.extend(w.data);
        bytes
    }

    #[test]
    fn negative_close_deltas_and_sticky_spread_are_preserved() {
        let rows = decode_bar_history(&fixture()).unwrap().remove(0).bars;
        assert_eq!(
            rows[0],
            Bar {
                time: 600,
                open: 100.0,
                high: 100.2,
                low: 99.9,
                close: 99.97,
                tick_volume: 9,
                real_volume: 0,
                spread: 2
            }
        );
        assert_eq!(
            rows[1],
            Bar {
                time: 660,
                open: 100.02,
                high: 100.14,
                low: 99.94,
                close: 100.0,
                tick_volume: 11,
                real_volume: 0,
                spread: 3
            }
        );
    }

    #[test]
    fn browser_history_bounds_declared_counts_and_request_identity() {
        let bytes = fixture();
        let value: serde_json::Value =
            serde_json::from_str(&crate::browser_history::history_json(&bytes, "X").unwrap())
                .unwrap();
        assert_eq!(value["candles"][0]["server_seconds"], "600");
        assert_eq!(value["candles"][1]["tick_volume"], "11");
        assert_eq!(value["candles"][1]["close"], 100.0);
        assert_eq!(value["closure"], "not-established");
        assert!(crate::browser_history::history_json(&bytes, "OTHER").is_err());
        assert!(decode_bar_history_bounded(&bytes, 1).is_err());
        let mut excessive = bytes;
        excessive[71 + 84..71 + 88].copy_from_slice(&50_001i32.to_le_bytes());
        assert!(crate::browser_history::history_json(&excessive, "X").is_err());
    }

    #[test]
    fn an_empty_run_before_a_session_gap_is_not_a_bar() {
        let rows = decode_bar_history(&fixture_with_gap(true))
            .unwrap()
            .remove(0)
            .bars;
        assert_eq!(rows.len(), 2);
        assert_eq!((rows[0].time, rows[1].time), (600, 720));
        assert_eq!(
            (rows[1].open, rows[1].close, rows[1].tick_volume),
            (100.02, 100.0, 11)
        );
    }

    #[test]
    fn truncated_history_and_unknown_inner_compression_are_errors() {
        let bytes = fixture();
        for end in 1..bytes.len() {
            assert!(
                decode_bar_history(&bytes[..end]).is_err(),
                "accepted truncation at {end}"
            );
        }
        let mut bytes = bytes;
        bytes[71 + 95] = 1;
        assert!(
            decode_bar_history(&bytes)
                .unwrap_err()
                .to_string()
                .contains("inner bar flags")
        );
    }
}
