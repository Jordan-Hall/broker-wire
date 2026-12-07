//! FIX message encoding/decoding (wire format, version-agnostic).
//!
//! A FIX message is SOH (0x01) delimited `tag=value` fields. The framing fields
//! are computed per spec:
//!   8=BeginString  (first)
//!   9=BodyLength   (count of bytes AFTER 9's SOH up to and incl. the SOH before tag 10)
//!   35=MsgType     (first field of the body)
//!   ...body...
//!   10=CheckSum    (sum of ALL bytes up to and incl. the SOH before tag 10, mod 256, 3 digits)
//!
//! This module is used by both FIX 4.4 and FIXT.1.1/FIX.5.0SP2 — only the
//! BeginString and the application-layer tags differ, not the framing.

/// The FIX field delimiter, byte `0x01`.
pub const SOH: u8 = 0x01;

/// An ordered list of (tag, value) fields. Order matters in FIX (esp. header and
/// repeating groups), so we preserve insertion order rather than using a map.
///
/// `Debug` masks the values of the password-bearing tags (96 RawData, 554
/// Password, 925 NewPassword) so logon messages can be logged safely.
#[derive(Clone, Default, PartialEq)]
pub struct Message {
    /// The `(tag, value)` pairs in wire order. Repeating groups appear as
    /// repeated tags.
    pub fields: Vec<(u32, String)>,
}

/// Tags whose values are never printed by `Debug`.
const REDACTED_TAGS: [u32; 3] = [96, 554, 925];

impl std::fmt::Debug for Message {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let shown: Vec<(u32, &str)> = self
            .fields
            .iter()
            .map(|(tag, value)| {
                let value = if REDACTED_TAGS.contains(tag) {
                    "<redacted>"
                } else {
                    value.as_str()
                };
                (*tag, value)
            })
            .collect();
        f.debug_struct("Message").field("fields", &shown).finish()
    }
}

impl Message {
    /// Create a message with no fields.
    pub fn new() -> Self {
        Message { fields: Vec::new() }
    }

    /// Append a field and return `self` for chaining. Tags are not deduplicated:
    /// setting a tag twice yields two fields, which is how repeating groups are built.
    pub fn set(&mut self, tag: u32, value: impl Into<String>) -> &mut Self {
        self.fields.push((tag, value.into()));
        self
    }

    /// The value of the first field with `tag`, if any.
    pub fn get(&self, tag: u32) -> Option<&str> {
        self.fields
            .iter()
            .find(|(t, _)| *t == tag)
            .map(|(_, v)| v.as_str())
    }

    /// The `35=MsgType` value, if present.
    pub fn msg_type(&self) -> Option<&str> {
        self.get(35)
    }

    /// Encode body fields (everything the caller set, which must start at 35=MsgType
    /// and exclude 8/9/10) into a complete FIX message with BeginString, BodyLength
    /// and CheckSum computed. `begin_string` e.g. "FIXT.1.1" or "FIX.4.4".
    pub fn encode(&self, begin_string: &str) -> Vec<u8> {
        // body = all set fields, SOH-terminated
        let mut body = Vec::new();
        for (tag, val) in &self.fields {
            body.extend_from_slice(format!("{}={}", tag, val).as_bytes());
            body.push(SOH);
        }
        let body_len = body.len();

        let mut out = Vec::new();
        out.extend_from_slice(format!("8={}", begin_string).as_bytes());
        out.push(SOH);
        out.extend_from_slice(format!("9={}", body_len).as_bytes());
        out.push(SOH);
        out.extend_from_slice(&body);

        // checksum over everything so far (8=...SOH 9=...SOH body), mod 256
        let sum: u32 = out.iter().map(|&b| b as u32).sum();
        let cks = sum % 256;
        out.extend_from_slice(format!("10={:03}", cks).as_bytes());
        out.push(SOH);
        out
    }

    /// Parse a raw FIX message (with SOH delimiters) into fields. Does not verify
    /// the checksum; use [`Message::verify_checksum`] for that. Framing fields
    /// (8, 9, 10) are returned like any other field.
    ///
    /// # Errors
    ///
    /// Returns a description when a field is not valid UTF-8, has no `=`, or
    /// has a tag that is not a number.
    pub fn decode(raw: &[u8]) -> Result<Message, String> {
        let mut msg = Message::new();
        for part in raw.split(|&b| b == SOH) {
            if part.is_empty() {
                continue;
            }
            let s = std::str::from_utf8(part).map_err(|e| e.to_string())?;
            let (t, v) = s
                .split_once('=')
                .ok_or_else(|| format!("bad field {s:?}"))?;
            let tag: u32 = t.parse().map_err(|_| format!("bad tag {t:?}"))?;
            msg.set(tag, v);
        }
        Ok(msg)
    }

    /// Verify the 10=CheckSum field against the computed checksum of a raw message.
    ///
    /// Returns `false` when there is no `10=` field or its value does not
    /// parse or match.
    pub fn verify_checksum(raw: &[u8]) -> bool {
        // find "10=" field start (after the last SOH before it)
        let needle = b"10=";
        // the checksum field is the final field: ...SOH 10=NNN SOH
        if let Some(pos) = find_last_subslice(raw, needle) {
            // bytes before the "1" of "10=" are summed (up to and including the SOH before it)
            let summed = &raw[..pos];
            let sum: u32 = summed.iter().map(|&b| b as u32).sum::<u32>() % 256;
            let claimed = &raw[pos + 3..];
            let claimed_str: String = claimed
                .iter()
                .take_while(|&&b| b != SOH)
                .map(|&b| b as char)
                .collect();
            return claimed_str
                .parse::<u32>()
                .map(|c| c == sum)
                .unwrap_or(false);
        }
        false
    }
}

fn find_last_subslice(hay: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || hay.len() < needle.len() {
        return None;
    }
    (0..=hay.len() - needle.len())
        .rev()
        .find(|&i| &hay[i..i + needle.len()] == needle)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn soh_to_pipe(b: &[u8]) -> String {
        b.iter()
            .map(|&c| if c == SOH { '|' } else { c as char })
            .collect()
    }

    #[test]
    fn bodylength_and_checksum_are_correct() {
        // Classic FIX 4.2 logon example (QuickFIX docs). BodyLength=65, CheckSum=062.
        // 8=FIX.4.2|9=65|35=A|49=SERVER|56=CLIENT|34=177|52=20090107-18:15:16|98=0|108=30|10=062|
        let mut m = Message::new();
        m.set(35, "A")
            .set(49, "SERVER")
            .set(56, "CLIENT")
            .set(34, "177")
            .set(52, "20090107-18:15:16")
            .set(98, "0")
            .set(108, "30");
        let enc = m.encode("FIX.4.2");
        let s = soh_to_pipe(&enc);
        assert!(s.contains("9=65|"), "bodylength wrong: {s}");
        assert!(s.ends_with("10=062|"), "checksum wrong: {s}");
        assert!(Message::verify_checksum(&enc));
    }

    #[test]
    fn roundtrip_decode() {
        let mut m = Message::new();
        m.set(35, "D")
            .set(11, "ORD-1")
            .set(55, "BTCUSD")
            .set(54, "1")
            .set(38, "0.01");
        let enc = m.encode("FIXT.1.1");
        let dec = Message::decode(&enc).unwrap();
        assert_eq!(dec.get(8), Some("FIXT.1.1"));
        assert_eq!(dec.msg_type(), Some("D"));
        assert_eq!(dec.get(55), Some("BTCUSD"));
        assert_eq!(dec.get(38), Some("0.01"));
        assert!(Message::verify_checksum(&enc));
    }

    #[test]
    fn detects_bad_checksum() {
        let mut m = Message::new();
        m.set(35, "0");
        let mut enc = m.encode("FIX.4.4");
        // corrupt a body byte
        let i = enc.iter().position(|&b| b == b'0').unwrap();
        enc[i] = b'9';
        assert!(!Message::verify_checksum(&enc));
    }
}
