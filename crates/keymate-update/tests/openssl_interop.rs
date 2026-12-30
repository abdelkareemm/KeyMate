//! The CI signs `latest.json` with `openssl pkeyutl -sign -rawin`; this proves the app's verifier accepts exactly that.
//! The fixture was signed with a throwaway test key (public half below), never the real update key.

use keymate_update::manifest::{parse_verified, select_asset};

const TEST_PUBKEY_B64: &str = "0RKFIp5xrPMTCZ0wyQJfCOKQ/mtRRgH3eC6cxSWJdpU=";

fn key() -> [u8; 32] {
    keymate_update::b64::decode(TEST_PUBKEY_B64)
        .unwrap()
        .try_into()
        .unwrap()
}

#[test]
fn openssl_signature_verifies() {
    let json = include_bytes!("fixtures/latest.json");
    let sig = include_str!("fixtures/latest.json.sig");
    let m = parse_verified(json, sig, &key()).unwrap();
    assert_eq!(m.build, 7);
    assert!(select_asset(&m, "windows", "x64", "portable").is_some());
}

#[test]
fn the_real_key_rejects_the_test_fixture() {
    let json = include_bytes!("fixtures/latest.json");
    let sig = include_str!("fixtures/latest.json.sig");
    assert!(parse_verified(json, sig, &keymate_update::public_key()).is_err());
}

#[test]
fn tampered_openssl_manifest_is_rejected() {
    let sig = include_str!("fixtures/latest.json.sig");
    let mut json = include_bytes!("fixtures/latest.json").to_vec();
    json[20] ^= 1;
    assert!(parse_verified(&json, sig, &key()).is_err());
}
