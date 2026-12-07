//! FIX session layer (FIXT.1.1 for FIX.5.0SP2, or legacy FIX.4.4).
//!
//! Handles the administrative messages and sequence numbers. The application
//! messages (orders) live in `order.rs`. No socket here — this builds/consumes
//! messages so it can be unit-tested and driven over any transport (TCP/TLS).

use crate::message::Message;

/// Latest (FIX 5.0 SP2 over FIXT.1.1) or legacy 4.4. Selects BeginString and,
/// for 5.0, the DefaultApplVerID sent in Logon.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FixVersion {
    /// FIX.4.4, sent with BeginString `FIX.4.4` and no DefaultApplVerID.
    Fix44,
    /// FIX 5.0 SP2 carried over FIXT.1.1 (BeginString `FIXT.1.1`).
    Fix50Sp2,
}

impl FixVersion {
    /// The BeginString (tag 8) for this version: `FIX.4.4` or `FIXT.1.1`.
    pub fn begin_string(&self) -> &'static str {
        match self {
            FixVersion::Fix44 => "FIX.4.4",
            FixVersion::Fix50Sp2 => "FIXT.1.1",
        }
    }
    /// ApplVerID for FIXT: "9" = FIX50SP2.
    pub fn default_appl_ver_id(&self) -> Option<&'static str> {
        match self {
            FixVersion::Fix50Sp2 => Some("9"),
            FixVersion::Fix44 => None,
        }
    }
}

/// FIX session state: identities, protocol version and sequence numbers.
///
/// Builds administrative messages (logon, heartbeat, test request, resend
/// request, logout) as complete wire bytes and stamps the standard header on
/// application messages. It performs no I/O. Credentials passed to
/// [`Session::logon`] are written into the returned bytes only, never stored.
#[derive(Debug, Clone)]
pub struct Session {
    /// Protocol version, which selects the BeginString.
    pub version: FixVersion,
    /// SenderCompID (tag 49).
    pub sender: String,
    /// TargetCompID (tag 56).
    pub target: String,
    /// MsgSeqNum (tag 34) of the next outgoing message.
    pub out_seq: u32,
    /// MsgSeqNum expected on the next incoming message.
    pub in_seq: u32,
    /// HeartBtInt (tag 108) in seconds, sent in the logon.
    pub heartbeat_secs: u32,
}

impl Session {
    /// Create a session with both sequence numbers at 1. Nothing is sent.
    pub fn new(version: FixVersion, sender: &str, target: &str, heartbeat_secs: u32) -> Self {
        Session {
            version,
            sender: sender.into(),
            target: target.into(),
            out_seq: 1,
            in_seq: 1,
            heartbeat_secs,
        }
    }

    fn sending_time() -> String {
        // UTC "YYYYMMDD-HH:MM:SS.sss" — callers in a no_std/embedded context can
        // override; std time kept simple here.
        use std::time::{SystemTime, UNIX_EPOCH};
        let d = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
        let secs = d.as_secs();
        let millis = d.subsec_millis();
        // minimal civil-time formatting (UTC)
        let days = secs / 86400;
        let tod = secs % 86400;
        let (h, mi, s) = (tod / 3600, (tod % 3600) / 60, tod % 60);
        let (y, mo, da) = civil_from_days(days as i64);
        format!(
            "{:04}{:02}{:02}-{:02}:{:02}:{:02}.{:03}",
            y, mo, da, h, mi, s, millis
        )
    }

    /// Stamp the standard header onto a message that already has 35=MsgType set,
    /// incrementing the outgoing sequence number.
    ///
    /// The header is SenderCompID (49), TargetCompID (56), MsgSeqNum (34) and
    /// SendingTime (52, UTC), placed straight after the MsgType.
    ///
    /// # Panics
    ///
    /// Panics if `body` has no fields (35 must be the first field), or if the
    /// system clock is set before the Unix epoch.
    pub fn stamp_header(&mut self, body: &mut Message) {
        // FIX header order: 35 already present; insert 49,56,34,52 right after it.
        let mt = body.fields.remove(0); // (35, type)
        let mut hdr = vec![
            mt,
            (49, self.sender.clone()),
            (56, self.target.clone()),
            (34, self.out_seq.to_string()),
            (52, Self::sending_time()),
        ];
        hdr.append(&mut body.fields);
        body.fields = hdr;
        self.out_seq += 1;
    }

    /// Stamp the header onto `body` (see [`Session::stamp_header`]) and encode it
    /// into complete wire bytes, with BodyLength and CheckSum computed.
    ///
    /// # Panics
    ///
    /// Panics under the same conditions as [`Session::stamp_header`].
    pub fn encode(&mut self, body: &mut Message) -> Vec<u8> {
        self.stamp_header(body);
        body.encode(self.version.begin_string())
    }

    /// Logon (35=A): EncryptMethod=0, HeartBtInt, ResetSeqNumFlag=Y, and for FIXT
    /// DefaultApplVerID. Optional username/password (553/554).
    ///
    /// Both sequence numbers are reset to 1 first, so the logon is always
    /// message 1. Returns the complete wire bytes.
    ///
    /// # Panics
    ///
    /// Panics only if the system clock is set before the Unix epoch.
    pub fn logon(&mut self, username: Option<&str>, password: Option<&str>) -> Vec<u8> {
        let mut m = Message::new();
        m.set(35, "A")
            .set(98, "0")
            .set(108, self.heartbeat_secs.to_string())
            .set(141, "Y");
        if let Some(v) = self.version.default_appl_ver_id() {
            m.set(1137, v);
        }
        if let Some(u) = username {
            m.set(553, u);
        }
        if let Some(p) = password {
            m.set(554, p);
        }
        // reset seq on logon
        self.out_seq = 1;
        self.in_seq = 1;
        self.encode(&mut m)
    }

    /// Heartbeat (35=0), echoing `test_req_id` (112) when answering a test request.
    /// Returns the wire bytes and advances the outgoing sequence number.
    pub fn heartbeat(&mut self, test_req_id: Option<&str>) -> Vec<u8> {
        let mut m = Message::new();
        m.set(35, "0");
        if let Some(id) = test_req_id {
            m.set(112, id);
        }
        self.encode(&mut m)
    }

    /// TestRequest (35=1) carrying `id` as TestReqID (112). Returns the wire bytes
    /// and advances the outgoing sequence number.
    pub fn test_request(&mut self, id: &str) -> Vec<u8> {
        let mut m = Message::new();
        m.set(35, "1").set(112, id);
        self.encode(&mut m)
    }

    /// ResendRequest (35=2) for sequence numbers `begin` (7) to `end` (16). Returns
    /// the wire bytes and advances the outgoing sequence number.
    pub fn resend_request(&mut self, begin: u32, end: u32) -> Vec<u8> {
        let mut m = Message::new();
        m.set(35, "2")
            .set(7, begin.to_string())
            .set(16, end.to_string());
        self.encode(&mut m)
    }

    /// Logout (35=5) with optional `text` (58). Returns the wire bytes and advances
    /// the outgoing sequence number.
    pub fn logout(&mut self, text: Option<&str>) -> Vec<u8> {
        let mut m = Message::new();
        m.set(35, "5");
        if let Some(t) = text {
            m.set(58, t);
        }
        self.encode(&mut m)
    }

    /// Process an inbound admin message; returns an optional reply to send.
    /// Advances in_seq. Responds to TestRequest(1) with Heartbeat echoing 112.
    ///
    /// `in_seq` is set to the received MsgSeqNum plus one; gaps are not
    /// detected or answered with a resend request. Returns `None` for any
    /// other message type and for bytes that do not decode.
    pub fn on_inbound(&mut self, raw: &[u8]) -> Option<Vec<u8>> {
        let m = Message::decode(raw).ok()?;
        if let Some(seq) = m.get(34).and_then(|s| s.parse::<u32>().ok()) {
            self.in_seq = seq + 1;
        }
        match m.msg_type() {
            Some("1") => {
                // TestRequest -> Heartbeat with same TestReqID
                let id = m.get(112).unwrap_or("").to_string();
                Some(self.heartbeat(Some(&id)))
            }
            _ => None,
        }
    }
}

// Howard Hinnant's civil_from_days (UTC date from days since 1970-01-01).
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = (if mp < 10 { mp + 3 } else { mp - 9 }) as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::message::Message;

    #[test]
    fn logon_fixt_has_default_applverid_and_reset() {
        let mut s = Session::new(FixVersion::Fix50Sp2, "CLIENT", "BROKER", 30);
        let raw = s.logon(Some("user"), Some("pass"));
        let m = Message::decode(&raw).unwrap();
        assert_eq!(m.get(8), Some("FIXT.1.1"));
        assert_eq!(m.msg_type(), Some("A"));
        assert_eq!(m.get(1137), Some("9")); // FIX50SP2
        assert_eq!(m.get(108), Some("30"));
        assert_eq!(m.get(141), Some("Y"));
        assert_eq!(m.get(49), Some("CLIENT"));
        assert_eq!(m.get(56), Some("BROKER"));
        assert_eq!(m.get(34), Some("1"));
        assert!(Message::verify_checksum(&raw));
    }

    #[test]
    fn fix44_logon_has_no_applverid() {
        let mut s = Session::new(FixVersion::Fix44, "C", "B", 30);
        let raw = s.logon(None, None);
        let m = Message::decode(&raw).unwrap();
        assert_eq!(m.get(8), Some("FIX.4.4"));
        assert_eq!(m.get(1137), None);
    }

    #[test]
    fn seqnum_increments() {
        let mut s = Session::new(FixVersion::Fix44, "C", "B", 30);
        let _ = s.logon(None, None); // resets to 1, sends seq 1, out_seq->2
        assert_eq!(s.out_seq, 2);
        let _ = s.heartbeat(None);
        assert_eq!(s.out_seq, 3);
    }

    #[test]
    fn test_request_triggers_heartbeat_reply() {
        let mut s = Session::new(FixVersion::Fix44, "C", "B", 30);
        // inbound TestRequest seq 5 with id "ABC"
        let mut tr = Message::new();
        tr.set(35, "1")
            .set(49, "B")
            .set(56, "C")
            .set(34, "5")
            .set(112, "ABC");
        let raw = tr.encode("FIX.4.4");
        let reply = s.on_inbound(&raw).expect("should reply");
        let rm = Message::decode(&reply).unwrap();
        assert_eq!(rm.msg_type(), Some("0"));
        assert_eq!(rm.get(112), Some("ABC"));
        assert_eq!(s.in_seq, 6);
    }
}
