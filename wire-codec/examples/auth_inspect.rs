//! Offline structural inspection of a command-1 authentication result.
//!
//! Takes either the decrypted result body or, with `--frame`, the complete
//! wire frame as captured, and prints its redacted [`AuthSummary`]: status,
//! builds and the tag list with lengths only. No network, keys, credentials,
//! tag values or order operations. Useful when a broker or client build that
//! has not been checked yet fails to authenticate.
//!
//!     cargo run -p broker-wire-codec --example auth_inspect -- [--frame] <auth-result.bin>
//!
//! [`AuthSummary`]: broker_wire_codec::auth::AuthSummary
use std::io::Read;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args_os().skip(1);
    let first = args
        .next()
        .ok_or("usage: auth_inspect [--frame] <auth-result.bin>")?;
    let framed = first == "--frame";
    let path = if framed {
        args.next().ok_or("missing frame file")?
    } else {
        first
    };
    if args.next().is_some() {
        return Err("expected one binary input file".into());
    }
    let mut bytes = Vec::new();
    let limit = broker_wire_codec::frame::MAX_PAYLOAD + broker_wire_codec::frame::HEADER_LEN;
    std::fs::File::open(path)?
        .take((limit + 1) as u64)
        .read_to_end(&mut bytes)?;
    if bytes.len() > limit {
        return Err("input exceeds maximum frame payload".into());
    }
    println!("{:#?}", inspect(&bytes, framed)?);
    Ok(())
}

fn inspect(
    bytes: &[u8],
    framed: bool,
) -> broker_wire_codec::Result<broker_wire_codec::auth::AuthSummary> {
    let decoded;
    let body = if framed {
        let mut parser = broker_wire_codec::FrameParser::default();
        let frames = parser.feed(bytes)?;
        parser.finish()?;
        if frames.len() != 1
            || frames[0].command != broker_wire_codec::frame::command::AUTH
            || frames[0].flags != broker_wire_codec::FINAL
        {
            return Err(broker_wire_codec::ProtocolError::new(
                "expected one complete, uncompressed command-1 frame",
            ));
        }
        decoded = broker_wire_codec::startup_decrypt_default(&frames[0].payload);
        decoded.as_slice()
    } else {
        bytes
    };
    Ok(broker_wire_codec::auth::parse_auth_result(body)?.summary())
}

#[cfg(test)]
mod tests {
    use super::*;
    use broker_wire_codec::{FINAL, Frame};

    #[test]
    fn encrypted_frame_and_decoded_body_have_the_same_redacted_summary() {
        let mut body = vec![0; 44];
        body[24..26].copy_from_slice(&5500i16.to_le_bytes());
        body.extend(broker_wire_codec::tlv::encode_tlvs(&[(
            28,
            b"synthetic-private-input".to_vec(),
        )]));
        let wire = Frame::new(
            1,
            2,
            FINAL,
            broker_wire_codec::startup_encrypt_default(&body),
        )
        .pack();
        let summary = inspect(&wire, true).unwrap();
        assert_eq!(summary, inspect(&body, false).unwrap());
        assert_eq!(summary.server_build, 5500);
        assert_eq!(summary.tags, vec![(28, b"synthetic-private-input".len())]);
        assert!(!format!("{summary:?}").contains("synthetic-private-input"));
    }

    #[test]
    fn unrelated_fragmented_or_multiple_frames_are_rejected() {
        for (command, flags) in [(0, FINAL), (1, 0), (1, FINAL | 1)] {
            assert!(inspect(&Frame::new(command, 2, flags, vec![0; 44]).pack(), true).is_err());
        }
        let mut wire = Frame::new(1, 2, FINAL, vec![0; 44]).pack();
        wire.extend(wire.clone());
        assert!(inspect(&wire, true).is_err());
        assert!(inspect(&[1, 0], true).is_err());
    }
}
