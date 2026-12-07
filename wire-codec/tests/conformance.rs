//! Self-contained wire-protocol conformance tests.
//!
//! Every test uses purely synthetic inputs constructed in Rust — no external
//! fixtures, no host metadata, no real account data, and no network I/O.

use std::collections::BTreeMap;

use broker_wire_codec::bitpack::{BitReader, BitWriter};
use broker_wire_codec::cipher::{SessionCipher, startup_decrypt, startup_encrypt};
use broker_wire_codec::compression::{
    MAX_MESSAGE, decompress_payload, deflate, inflate_inner, lzo1x_decompress, lzo1x_store,
    make_compressed_payload,
};
use broker_wire_codec::crypto::{
    challenge_response, hardware_id, password_hash, utf16le_sanitized,
};
use broker_wire_codec::depth::{DepthEntry, DepthRecord, decode_depth_record, encode_depth_record};
use broker_wire_codec::frame::{COMPRESSED, FINAL, Frame, FrameParser};

#[path = "common/hexutil.rs"]
mod hexutil;

use broker_wire_codec::history::{
    ByteReader, ColumnValues, make_column_group, make_trailing_hour_segment, read_column_group,
    read_trailing_hour_segment,
};
use broker_wire_codec::keys::{
    decoded_tag27, derive_session_key_from_digest, derive_trade_key_from_digest,
    session_key_padded_input,
};
use broker_wire_codec::login::{login_value_wrapper, make_sync_request};
use broker_wire_codec::md5::{md5, md5_padding};
use broker_wire_codec::quotes::{QuoteInput, SNAPSHOT_ORDER, decode_quotes, encode_quote};
use broker_wire_codec::reassembly::Reassembler;
use broker_wire_codec::requests::{
    make_password_change, make_tick_history_request, make_trade_history_request,
    request_descriptor_499,
};
use broker_wire_codec::subscription::{
    bar_month_request, date_token, make_depth_subscription_payload, make_subscription_payload,
};
use broker_wire_codec::tlv::parse_tlvs;
use broker_wire_codec::trade::{
    MarketTradeFields, TradeRecord, Value, build_trade_record, make_signed_trade_payload,
    pack_trade_record, parse_trade_record, parse_trade_update_35, trade_record_login,
    trade_record_size, utf16_field,
};

#[test]
fn credential_hash_truncation_and_hardware_id() {
    let login = 12345678u64;
    let pw = "ExamplePassword";
    let challenge: [u8; 16] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15];
    let digest = password_hash(login, pw);
    assert_eq!(hexutil::encode(&digest), "fb4823de3770686792d6b73aec3396f9");
    assert_eq!(
        hexutil::encode(&challenge_response(login, pw, &challenge)),
        "6adecffd4d9459a1de1621b4323809c3"
    );
    assert_eq!(md5_padding(&challenge).len(), 64);

    // 16 UTF-16 code-unit cap and split-surrogate replacement.
    assert_eq!(
        password_hash(login, "abcdefghijklmnopTAIL"),
        password_hash(login, "abcdefghijklmnop")
    );
    let split = utf16le_sanitized("123456789012345\u{1F642}", Some(16));
    assert_eq!(split.len(), 32);
    assert_eq!(&split[30..32], &[0xfd, 0xff]);

    // Deterministic hardware ID with byte-0 checksum invariant.
    let hw = hardware_id(login);
    assert_eq!(hexutil::encode(&hw), "cf7445431d288e5e9c813a2af6c8ea79");
    let checksum: u32 = hw[1..].iter().map(|&b| b as u32).sum();
    assert_eq!(hw[0], (checksum & 0xff) as u8);
}

#[test]
fn startup_and_session_ciphers_including_in_place() {
    let key = broker_wire_codec::cipher::STARTUP_KEY;
    let plain: Vec<u8> = (0..=255u8).collect();
    let ct = startup_encrypt(&plain, &key).unwrap();
    assert_eq!(startup_decrypt(&ct, &key).unwrap(), plain);
    assert_eq!(startup_encrypt(&[], &key).unwrap(), Vec::<u8>::new());

    // Multi-frame session cipher continuity and in-place equivalence.
    for key_len in [16usize, 29] {
        let skey: Vec<u8> = (0..key_len as u8)
            .map(|i| i.wrapping_mul(11) ^ 0x5a)
            .collect();
        let mut enc_alloc = SessionCipher::new(&skey).unwrap();
        let mut enc_inplace = SessionCipher::new(&skey).unwrap();
        let mut dec_inplace = SessionCipher::new(&skey).unwrap();
        for seq in 1..=5u16 {
            let chunk: Vec<u8> = (0..(seq as usize * 37))
                .map(|i| (i * 13 + seq as usize) as u8)
                .collect();
            let ct_alloc = enc_alloc.encrypt(&chunk);
            let mut ct_in = chunk.clone();
            enc_inplace.encrypt_in_place(&mut ct_in);
            assert_eq!(ct_in, ct_alloc);
            dec_inplace.decrypt_in_place(&mut ct_in);
            assert_eq!(ct_in, chunk);
        }
        assert_eq!(enc_alloc.position, enc_inplace.position);
        assert_eq!(enc_alloc.previous_plain, enc_inplace.previous_plain);
    }
}

#[test]
fn key_derivations_and_login_wrapper_thresholds() {
    let digest = password_hash(12345678, "ExamplePassword");
    assert_eq!(session_key_padded_input(&[0x00]).len(), 16);
    assert_eq!(
        hexutil::encode(&derive_session_key_from_digest(&digest, &[0x00]).unwrap()),
        "15643cc783ab813e27e8dd486ea7dfc5"
    );
    let tag27: Vec<u8> = (0x20..0x40u8).collect();
    assert_eq!(decoded_tag27(&digest, &tag27).len(), 32);
    assert_eq!(
        hexutil::encode(&derive_trade_key_from_digest(&digest, &tag27)),
        "ee47d3d1b093ebb78e800fd4cf6b817f50d498a2cb874b3d7e74451d18122050"
    );

    // Server build thresholds: <4852, 4852..5408, >=5409.
    let challenge = [7u8; 16];
    let v_old = login_value_wrapper(100, 5500, 4199, &challenge, 11, 22);
    let v_mid = login_value_wrapper(100, 5500, 4852, &challenge, 11, 22);
    let v_new = login_value_wrapper(100, 5500, 5830, &challenge, 11, 22);
    assert_eq!(v_old.login_id, v_mid.login_id);
    assert_ne!(v_old.extended_login_id, v_mid.extended_login_id);
    assert_ne!(v_mid.login_id, v_new.login_id);
    assert_ne!(v_mid.extended_login_id, v_new.extended_login_id);
}

#[test]
fn sync_request_legacy_and_modern_tags() {
    let legacy = make_sync_request(12345678, 4199, 4199, 1_700_000_000, 111, 222, None);
    let legacy_tags: Vec<u8> = parse_tlvs(&legacy)
        .unwrap()
        .into_iter()
        .map(|(t, _)| t)
        .collect();
    assert_eq!(
        legacy_tags,
        vec![34, 39, 108, 139, 22, 24, 7, 40, 103, 17, 88]
    );

    let env = "file=broker-wire\tversion=5500\tos_ver=linux\t";
    let modern = make_sync_request(12345678, 5500, 5500, 1_700_000_000, 111, 222, Some(env));
    let tlvs = parse_tlvs(&modern).unwrap();
    let modern_tags: Vec<u8> = tlvs.iter().map(|(t, _)| *t).collect();
    assert_eq!(
        modern_tags,
        vec![34, 39, 108, 139, 22, 24, 132, 127, 7, 40, 103, 17, 88, 134]
    );
    let env_tag = &tlvs.iter().find(|(t, _)| *t == 127).unwrap().1;
    let mut expected_env: Vec<u8> = env.encode_utf16().flat_map(u16::to_le_bytes).collect();
    expected_env.extend_from_slice(&[0, 0]);
    assert_eq!(env_tag, &expected_env);
}

#[test]
fn lzo1x_matches_rle_overlapping_and_non_overlapping() {
    // Literal store across all length encoding thresholds.
    for len in [0usize, 1, 17, 18, 238, 239, 500, 4096] {
        let data: Vec<u8> = (0..len).map(|i| (i.wrapping_mul(29) + 3) as u8).collect();
        let env = make_compressed_payload(&data).unwrap();
        assert_eq!(decompress_payload(&env, MAX_MESSAGE).unwrap(), data);
    }

    // Hand-crafted LZO1X stream exercising:
    // 1) initial literal "ABCD" (token 17+4=21)
    // 2) RLE match distance=1, length=6 (token 32|(6-2)=36, word (0<<2)|0 = 0) -> "DDDDDD"
    // 3) overlapping match distance=3, length=9 (token 32|(9-2)=39, word (2<<2)|0 = 8) -> repeats "DDD"
    // 4) non-overlapping match distance=19, length=4 (token 32|(4-2)=34, word (18<<2)|0 = 72) -> "ABCD"
    // 5) end marker 11 00 00
    let mut stream = Vec::new();
    stream.push(17 + 4);
    stream.extend_from_slice(b"ABCD");
    // distance 1, length 6
    stream.push(32 + 4);
    stream.extend_from_slice(&0u16.to_le_bytes());
    // overlapping: push literal "XYZ" via following? Instead use token=0 (state=0) literal 3:
    // After distance=1 match with following=0, state=0.
    // Emit literal "XYZ" (size=3 => wait: state==0 literal is n+3, so token 1 -> 4 bytes "WXYZ").
    stream.push(1);
    stream.extend_from_slice(b"WXYZ");
    // Now out = "ABCDDDDDDWXYZ" (len 14), state = 4.
    // Overlapping match distance=3 ("XYZ"), length=8: token 32|(8-2)=38, operand=(2<<2)|0=8.
    stream.push(32 + 6);
    stream.extend_from_slice(&(2u16 << 2).to_le_bytes());
    // Now out = "ABCDDDDDDWXYZXYZXYZXY" (len 22), state = 0.
    // Non-overlapping match distance=22 ("ABCD"), length=4: token 32|(4-2)=34, operand=(21<<2)|0=84.
    stream.push(32 + 2);
    stream.extend_from_slice(&(21u16 << 2).to_le_bytes());
    stream.extend_from_slice(&[0x11, 0x00, 0x00]);

    let decoded = lzo1x_decompress(&stream, 26, MAX_MESSAGE).unwrap();
    assert_eq!(&decoded, b"ABCDDDDDDDWXYZXYZXYZXYABCD");
    assert_eq!(
        lzo1x_decompress(&lzo1x_store(&decoded), 26, MAX_MESSAGE).unwrap(),
        decoded
    );
}

#[test]
fn deflate_zlib_and_raw_budget() {
    let payload = b"synthetic-bar-column-data-0123456789".repeat(32);
    for (raw, expected_name) in [(false, "zlib"), (true, "raw_deflate")] {
        let compressed = deflate(&payload, raw);
        let (out, name) = inflate_inner(&compressed, payload.len()).unwrap();
        assert_eq!(out, payload);
        assert_eq!(name, expected_name);
        assert!(inflate_inner(&compressed, payload.len() - 1).is_err());
    }
}

#[test]
fn bitpack_all_offsets_and_widths() {
    // Exercise unaligned bit offsets 0..8 and bit widths 0..=64 (including tail edge).
    for pad in 0..8usize {
        for width in [0usize, 1, 2, 7, 8, 15, 16, 31, 32, 48, 57, 63, 64] {
            let mask = if width == 64 {
                u64::MAX
            } else if width == 0 {
                0
            } else {
                (1u64 << width) - 1
            };
            let val = 0xdead_beef_cafe_babeu64 & mask;
            let mut w = BitWriter::new();
            w.bits(0, pad).unwrap();
            w.bits(val as u128, width).unwrap();
            w.bits(0b101, 3).unwrap();
            let mut r = BitReader::new(&w.data);
            assert_eq!(r.bits(pad).unwrap(), 0);
            assert_eq!(r.bits(width).unwrap(), val, "pad={pad} width={width}");
            assert_eq!(r.bits(3).unwrap(), 0b101);
        }
    }

    // Signed & unsigned packed integers across prefix widths k=1..=4.
    for k in 1..=4usize {
        for width in [8usize, 16, 32, 64] {
            let samples = [
                0i128,
                1,
                -1,
                42,
                -42,
                (1i128 << (width - 1)) - 1,
                -(1i128 << (width - 1)),
            ];
            let mut w = BitWriter::new();
            w.k = k;
            for &v in &samples {
                w.packed(v, width).unwrap();
            }
            let mut r = BitReader::new(&w.data);
            r.k = k;
            for &v in &samples {
                assert_eq!(r.packed(width, true).unwrap(), v, "k={k} width={width}");
            }
        }
    }
}

#[test]
fn quotes_depth_history_and_requests() {
    // Live tick (cmd 50) + snapshot (cmd 51) including 27-before-26 & dual 62/63.
    let live_in = QuoteInput {
        symbol_id: 1001,
        seconds: 1_700_000_000,
        mask: 0b1_0100_1111,
        values: BTreeMap::from([
            (0, 123450),
            (1, 123460),
            (2, 123455),
            (3, 2),
            (6, 987),
            (8, 123),
        ]),
        additional_masks: BTreeMap::new(),
    };
    let live = decode_quotes(&encode_quote(&live_in, 50).unwrap(), 50).unwrap();
    assert_eq!(live.len(), 1);
    assert_eq!(live[0].time_ms, Some(1_700_000_000_987));
    assert_eq!(live[0].volume_units, Some(200_000_123));

    assert_eq!(SNAPSHOT_ORDER.len(), 41);
    let snap_in = QuoteInput {
        symbol_id: 42,
        seconds: 1_700_000_123,
        mask: (1u64 << 0) | (1u64 << 3) | (1u64 << 26) | (1u64 << 27) | (1u64 << 63),
        values: BTreeMap::from([(0, 100), (3, 105), (27, 7), (26, 8), (63, 99)]),
        additional_masks: BTreeMap::from([(63, 55)]),
    };
    let snap = decode_quotes(&encode_quote(&snap_in, 51).unwrap(), 51).unwrap();
    assert_eq!(
        snap[0].fields.iter().map(|(b, _)| *b).collect::<Vec<_>>(),
        vec![0, 3, 27, 26]
    );
    assert_eq!(snap[0].additional_masks, Some(vec![(63, 55)]));

    // Market depth (cmd 52) signed-magnitude volume deltas.
    let depth = DepthRecord {
        symbol_id: 7,
        opaque_header_a: 1_700_000_000,
        opaque_header_b: 0,
        entries: vec![
            DepthEntry {
                mask: 0,
                entry_type: 1,
                price_integer: 250000,
                volume_delta: 25,
                auxiliary: 0,
            },
            DepthEntry {
                mask: 0,
                entry_type: 2,
                price_integer: 249990,
                volume_delta: -12,
                auxiliary: 0,
            },
        ],
    };
    let encoded_depth = encode_depth_record(&depth).unwrap();
    assert_eq!(decode_depth_record(&encoded_depth).unwrap().0, depth);

    // Tick column group + trailing hour segment.
    let group_bytes = make_column_group(
        &[
            (1, ColumnValues::I64(vec![1_700_000_000_000, 15, 25])),
            (2, ColumnValues::F64(vec![1.1000, 1.1001, 1.1002])),
            (4, ColumnValues::F64(vec![1.1002, 1.1003, 1.1004])),
            (16, ColumnValues::U64(vec![100, 200, 300])),
            (64, ColumnValues::U64(vec![6, 6, 6])),
        ],
        3,
        false,
        0,
    );
    let mut r = ByteReader::new(&group_bytes);
    let parsed_group = read_column_group(&mut r).unwrap();
    assert_eq!(r.position, group_bytes.len());
    assert_eq!(parsed_group.rows[2].time_ms, Some(1_700_000_000_040));
    assert_eq!(parsed_group.rows[2].bid, Some(1.1002));
    assert_eq!(parsed_group.rows[2].volume, Some(300));

    let trailing_bytes =
        make_trailing_hour_segment(&BTreeMap::from([(14u8, group_bytes)])).unwrap();
    let mut tr = ByteReader::new(&trailing_bytes);
    let trailing = read_trailing_hour_segment(&mut tr).unwrap();
    assert_eq!(tr.position, trailing_bytes.len());
    assert_eq!(trailing.hours.len(), 1);
    assert_eq!(trailing.hours[0].0, 14);

    // Request builders.
    assert_eq!(make_trade_history_request(33, 100, 200).len(), 21);
    assert_eq!(make_password_change(12345678, "NewSecret", true).len(), 18);
    assert_eq!(
        request_descriptor_499("EURUSD", date_token(2026, 9, 16).unwrap()).len(),
        499
    );
    assert_eq!(
        make_tick_history_request("EURUSD", 2026, 9, 16, 0)
            .unwrap()
            .len(),
        574
    );
    assert_eq!(bar_month_request("EURUSD", 2026, 9, 16).unwrap().len(), 69);
    assert_eq!(make_subscription_payload(&[1, 2, 3]).len(), 17);
    assert_eq!(make_depth_subscription_payload(&[1, 2]).len(), 12);
}

#[test]
fn trade_record_full_pipeline_and_direct_builder_parity() {
    assert_eq!(trade_record_size(), 800);
    let fields = MarketTradeFields {
        request_id: 42,
        trade_type: 200,
        login: 12345678,
        symbol: "EURUSD".into(),
        volume_units: 10_000_000,
        digits: 5,
        order_type: 0,
        fill_policy: 1,
        expiration_type: 0,
        price: 1.12345,
        stop_loss: 1.12000,
        take_profit: 1.13000,
        deviation: 10,
        expert_id: 777,
        comment: "synthetic".into(),
        order_ticket: 111,
        position_ticket: 222,
        opposite_position_ticket: 333,
        stop_limit_price: 1.12500,
        expiration_time: 1_900_000_000,
        placed_type: 1,
    };

    // Verify fast direct offset builder matches generic TradeRecord field-by-field.
    let fast = build_trade_record(&fields).unwrap();
    let mut generic = TradeRecord::zeroed();
    generic
        .set("request_id", Value::I32(fields.request_id))
        .unwrap();
    generic
        .set("trade_type", Value::I32(fields.trade_type))
        .unwrap();
    generic.set("login", Value::U64(fields.login)).unwrap();
    generic
        .set("symbol", Value::Bytes(utf16_field(&fields.symbol, 64)))
        .unwrap();
    generic
        .set("volume_units", Value::U64(fields.volume_units))
        .unwrap();
    generic.set("digits", Value::I32(fields.digits)).unwrap();
    generic
        .set("order_type", Value::I32(fields.order_type))
        .unwrap();
    generic
        .set("fill_policy", Value::I32(fields.fill_policy))
        .unwrap();
    generic
        .set("expiration_type", Value::I32(fields.expiration_type))
        .unwrap();
    generic.set("price", Value::F64(fields.price)).unwrap();
    generic
        .set("stop_loss", Value::F64(fields.stop_loss))
        .unwrap();
    generic
        .set("take_profit", Value::F64(fields.take_profit))
        .unwrap();
    generic
        .set("deviation", Value::U64(fields.deviation))
        .unwrap();
    generic
        .set("expert_id", Value::I64(fields.expert_id))
        .unwrap();
    generic
        .set("comment", Value::Bytes(utf16_field(&fields.comment, 64)))
        .unwrap();
    generic
        .set("order_ticket", Value::I64(fields.order_ticket))
        .unwrap();
    generic
        .set("position_ticket", Value::I64(fields.position_ticket))
        .unwrap();
    generic
        .set(
            "opposite_position_ticket",
            Value::I64(fields.opposite_position_ticket),
        )
        .unwrap();
    generic
        .set("stop_limit_price", Value::F64(fields.stop_limit_price))
        .unwrap();
    generic
        .set("expiration_time", Value::I64(fields.expiration_time))
        .unwrap();
    generic
        .set("placed_type", Value::I32(fields.placed_type))
        .unwrap();
    let expected = pack_trade_record(&generic).unwrap();
    assert_eq!(fast, expected);
    assert_eq!(trade_record_login(&fast).unwrap(), 12345678);
    assert_eq!(parse_trade_record(&fast).unwrap(), generic);

    // Full pipeline: sign -> compress -> encrypt -> frame -> parse -> decrypt -> decompress -> reassemble.
    let trade_key = [0x42u8; 32];
    let signed = make_signed_trade_payload(&fast, &trade_key).unwrap();
    assert_eq!(signed.len(), 838);
    let compressed = make_compressed_payload(&signed).unwrap();

    let session_key = md5(b"synthetic-session-key");
    let mut tx = SessionCipher::new(&session_key).unwrap();
    let mut rx = SessionCipher::new(&session_key).unwrap();
    let frame = Frame::new(108, 7, COMPRESSED | FINAL, tx.encrypt(&compressed));
    let wire = frame.pack();

    let mut parser = FrameParser::default();
    let mut frames = parser.feed(&wire).unwrap();
    parser.finish().unwrap();
    assert_eq!(frames.len(), 1);
    let mut got = frames.remove(0);
    rx.decrypt_in_place(&mut got.payload);
    let plain = decompress_payload(&got.payload, MAX_MESSAGE).unwrap();
    let mut reassembler = Reassembler::default();
    let msg = reassembler.push_owned(&got, plain).unwrap().unwrap();
    assert_eq!(msg.payload, signed);

    // Command-55 subtype-35 trade update layout.
    let mut update = vec![0u8; 5 + 1212];
    update[0] = 35;
    update[1..5].copy_from_slice(&1i32.to_le_bytes());
    update[157..957].copy_from_slice(&fast);
    let parsed_update = parse_trade_update_35(&update).unwrap();
    assert_eq!(parsed_update.stride, 1212);
    assert_eq!(parsed_update.records[0].request, fast);
}
