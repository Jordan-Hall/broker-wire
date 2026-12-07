//! Integration tests for [`broker_wire_codec::LoginProfile`] parsing and validation.

use broker_wire_codec::LoginProfile;

fn profile(server: &str, environment: &str) -> serde_json::Value {
    serde_json::json!({
        "client_build":6182,"server_build":5830,"environment":environment,
        "account":{"login":u64::MAX,"mode":"demo","server":server,"read_only":true}
    })
}

#[test]
fn portable_profile_preserves_full_width_identity_and_read_only_policy() {
    let value = profile("SyntheticBroker-Demo", "synthetic");
    let parsed = LoginProfile::from_json(&value.to_string()).unwrap();
    parsed.validate_client_build(6182).unwrap();
    parsed
        .validate_account(u64::MAX, "SyntheticBroker-Demo")
        .unwrap();
    assert_eq!(parsed.account_mode(u64::MAX).unwrap(), "demo");
    assert!(parsed.read_only(u64::MAX).unwrap());
    assert_eq!(parsed.server(), "SyntheticBroker-Demo");
    assert_eq!(parsed.environment(), "synthetic");
    assert!(
        parsed
            .validate_account(u64::MAX - 1, "SyntheticBroker-Demo")
            .is_err()
    );
    assert!(!format!("{parsed:?}").contains("SyntheticBroker-Demo"));
    assert!(!format!("{parsed:?}").contains("synthetic"));
}

#[test]
fn portable_profile_keeps_metadata_and_utf16_server_bounds() {
    assert!(LoginProfile::from_json(&profile(&"A".repeat(127), "synthetic").to_string()).is_ok());
    assert!(LoginProfile::from_json(&profile(&"A".repeat(128), "synthetic").to_string()).is_err());
    assert!(LoginProfile::from_json(&profile(&"😀".repeat(64), "synthetic").to_string()).is_err());
    assert!(LoginProfile::from_json(&profile("SyntheticBroker-Demo", "").to_string()).is_err());
    assert!(
        LoginProfile::from_json(
            &profile("SyntheticBroker-Demo", &"A".repeat(16 * 1024 + 1)).to_string()
        )
        .is_err()
    );
}
