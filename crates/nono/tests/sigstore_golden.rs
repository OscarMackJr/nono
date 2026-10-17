//! Sigstore golden-fixture verification (phase 122, NETH-07).
//!
//! D-20(a) characterization: green on the pre-bump stack by design; the same
//! assertions must hold after the sigstore bump. Fixtures were minted on the
//! sigstore 0.8 stack; see `tests/fixtures/sigstore-golden/SOURCE`.
//!
//! These tests only use public `nono::trust` APIs and never touch the network.

#![allow(clippy::unwrap_used)]

use nono::trust::{
    bytes_digest, extract_bundle_digest, extract_predicate_type, load_bundle_from_str,
    load_trusted_root_from_str, verify_bundle, verify_bundle_keyed, verify_bundle_with_digest,
    verify_keyed_signature, Bundle, DerPublicKey, VerificationPolicy, NONO_PREDICATE_TYPE,
};
use std::path::{Path, PathBuf};

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/sigstore-golden")
        .join(name)
}

fn read(name: &str) -> Vec<u8> {
    std::fs::read(fixture(name)).unwrap()
}

fn read_str(name: &str) -> String {
    std::fs::read_to_string(fixture(name)).unwrap()
}

fn keyed_bundle() -> Bundle {
    load_bundle_from_str(
        &read_str("keyed.bundle.json"),
        &fixture("keyed.bundle.json"),
    )
    .unwrap()
}

fn keyless_bundle() -> Bundle {
    load_bundle_from_str(
        &read_str("keyless.sigstore.json"),
        &fixture("keyless.sigstore.json"),
    )
    .unwrap()
}

fn keyless_policy() -> VerificationPolicy {
    VerificationPolicy::any_identity().require_issuer("https://github.com/login/oauth")
}

#[test]
fn keyed_golden_bundle_verifies_with_spki() {
    let bundle = keyed_bundle();
    let artifact = read("keyed.artifact");
    let spki = read("keyed.spki.der");
    let path = fixture("keyed.bundle.json");

    verify_keyed_signature(&bundle, &spki, &path).unwrap();

    // Digest and predicate come out of the committed bundle unchanged.
    let digest = extract_bundle_digest(&bundle, &path).unwrap();
    assert_eq!(digest, bytes_digest(&artifact));
    assert_eq!(
        extract_predicate_type(&bundle, &path).unwrap(),
        NONO_PREDICATE_TYPE
    );
}

/// Characterization of `verify_bundle_keyed`: a keyed bundle has no tlog
/// entries, so the sigstore 0.8 full-verification path rejects it (fail closed).
/// Production keyed bundles are therefore verified through
/// `verify_keyed_signature`; this pins that behavior with evidence so plan 13
/// can decide the fate of `verify_bundle_keyed`.
#[test]
fn keyed_golden_bundle_rejected_by_verify_bundle_keyed_fail_closed() {
    let bundle = keyed_bundle();
    let artifact = read("keyed.artifact");
    let key = DerPublicKey::from(read("keyed.spki.der"));
    let root = load_trusted_root_from_str(&read_str("public-good.json")).unwrap();

    let err = verify_bundle_keyed(
        &artifact,
        &bundle,
        &key,
        &root,
        &fixture("keyed.bundle.json"),
    )
    .unwrap_err();
    assert!(
        format!("{err}").contains("inclusion proof"),
        "unexpected rejection reason: {err}"
    );
}

#[test]
fn keyed_golden_negative_controls_fail() {
    let artifact = read("keyed.artifact");
    let spki = read("keyed.spki.der");
    let path = fixture("keyed.bundle.json");

    // Flip one byte inside the DSSE signature of the bundle.
    let mut value: serde_json::Value =
        serde_json::from_str(&read_str("keyed.bundle.json")).unwrap();
    let sig = value["dsseEnvelope"]["signatures"][0]["sig"]
        .as_str()
        .unwrap()
        .to_string();
    let mut sig_bytes = nono::trust::base64::base64_decode(&sig).unwrap();
    let mid = sig_bytes.len() / 2;
    sig_bytes[mid] ^= 0x01;
    value["dsseEnvelope"]["signatures"][0]["sig"] =
        serde_json::Value::String(nono::trust::base64::base64_encode(&sig_bytes));
    let tampered = load_bundle_from_str(&value.to_string(), &path).unwrap();
    assert!(verify_keyed_signature(&tampered, &spki, &path).is_err());

    // Flip one byte of the artifact: its digest no longer matches the bundle subject.
    let mut bad_artifact = artifact;
    bad_artifact[0] ^= 0x01;
    let bundle_digest = extract_bundle_digest(&keyed_bundle(), &path).unwrap();
    assert_ne!(bundle_digest, bytes_digest(&bad_artifact));
}

#[test]
fn keyless_golden_bundle_verifies_against_public_good_root() {
    let bundle = keyless_bundle();
    let artifact = read("keyless.artifact");
    let root = load_trusted_root_from_str(&read_str("public-good.json")).unwrap();
    let path = fixture("keyless.sigstore.json");

    verify_bundle(&artifact, &bundle, &root, &keyless_policy(), &path).unwrap();

    // Same result through the pre-computed digest entry point.
    let digest = bytes_digest(&artifact);
    verify_bundle_with_digest(&digest, &bundle, &root, &keyless_policy(), &path).unwrap();
}

#[test]
fn keyless_golden_negative_controls_fail() {
    let bundle = keyless_bundle();
    let artifact = read("keyless.artifact");
    let root = load_trusted_root_from_str(&read_str("public-good.json")).unwrap();
    let path = fixture("keyless.sigstore.json");

    // Flipped byte in the artifact.
    let mut bad = artifact.clone();
    bad[0] ^= 0x01;
    assert!(verify_bundle(&bad, &bundle, &root, &keyless_policy(), &path).is_err());

    // Flipped byte in the bundle message signature.
    let mut value: serde_json::Value =
        serde_json::from_str(&read_str("keyless.sigstore.json")).unwrap();
    let sig = value["messageSignature"]["signature"]
        .as_str()
        .unwrap()
        .to_string();
    let mut sig_bytes = nono::trust::base64::base64_decode(&sig).unwrap();
    let mid = sig_bytes.len() / 2;
    sig_bytes[mid] ^= 0x01;
    value["messageSignature"]["signature"] =
        serde_json::Value::String(nono::trust::base64::base64_encode(&sig_bytes));
    let tampered = load_bundle_from_str(&value.to_string(), &path).unwrap();
    assert!(verify_bundle(&artifact, &tampered, &root, &keyless_policy(), &path).is_err());

    // Wrong issuer pin must fail closed.
    let wrong = VerificationPolicy::any_identity().require_issuer("https://issuer.invalid");
    assert!(verify_bundle(&artifact, &bundle, &root, &wrong, &path).is_err());
}
