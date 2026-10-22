//! REQ-END-24: the vendored `data/vocabulary.yaml` `purposes` list and
//! `nono::PurposeId::ALL` must be the same set, in both directions.
//!
//! The yaml is read fresh from disk on every run (no `include_str!`), the
//! comparison is one pure function shared by the real test and the synthetic
//! perturbation tests, and a yaml with no `purposes` key panics rather than
//! silently comparing against an empty list (a scan that passes when it finds
//! nothing is blind by construction).
//!
//! The file is vendored byte-identical from the program vocabulary; the sha256
//! pin makes a silent edit or re-vendor an explicit, reviewed change.

use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::path::PathBuf;

/// sha256 of the vendored `data/vocabulary.yaml` (vendored unchanged).
const VOCABULARY_SHA256: &str = "f3412d6844b50209d0cb2d564af919ee2ac43304b3afb69a919bc65bb6ccb116";

fn vocabulary_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("data")
        .join("vocabulary.yaml")
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

/// Parse the `purposes` list out of a vocabulary yaml body. Other keys are
/// tolerated. Panics if `purposes` cannot be located.
fn yaml_purposes(body: &str) -> Vec<String> {
    let value: serde_yaml_ng::Value =
        serde_yaml_ng::from_str(body).expect("vocabulary yaml must parse");
    let seq = value
        .get("purposes")
        .and_then(serde_yaml_ng::Value::as_sequence)
        .expect("could not locate purposes list in vocabulary yaml");
    assert!(!seq.is_empty(), "could not locate purposes: list is empty");
    seq.iter()
        .map(|v| {
            v.as_str()
                .expect("each purpose must be a string")
                .to_string()
        })
        .collect()
}

/// Compare the code enum to a purposes list in both directions. Returns a
/// description of every difference (empty = equal).
fn purpose_drift(code: &[&str], yaml: &[String]) -> Vec<String> {
    let code_set: BTreeSet<&str> = code.iter().copied().collect();
    let yaml_set: BTreeSet<&str> = yaml.iter().map(String::as_str).collect();
    let mut diffs = Vec::new();
    for p in code_set.difference(&yaml_set) {
        diffs.push(format!("in PurposeId::ALL but not in yaml: {p}"));
    }
    for p in yaml_set.difference(&code_set) {
        diffs.push(format!("in yaml but not in PurposeId::ALL: {p}"));
    }
    if code.len() != code_set.len() {
        diffs.push("PurposeId::ALL contains duplicates".to_string());
    }
    if yaml.len() != yaml_set.len() {
        diffs.push("yaml purposes contains duplicates".to_string());
    }
    diffs
}

fn code_purposes() -> Vec<&'static str> {
    nono::PurposeId::ALL.iter().map(|p| p.as_str()).collect()
}

#[test]
fn vocabulary_purposes_match_purpose_id_all() {
    let body = std::fs::read_to_string(vocabulary_path()).expect("read vocabulary.yaml");
    let yaml = yaml_purposes(&body);
    let diffs = purpose_drift(&code_purposes(), &yaml);
    assert!(diffs.is_empty(), "REQ-END-24 vocabulary drift: {diffs:?}");
}

#[test]
fn vocabulary_file_sha256_is_pinned() {
    let bytes = std::fs::read(vocabulary_path()).expect("read vocabulary.yaml");
    assert_eq!(
        sha256_hex(&bytes),
        VOCABULARY_SHA256,
        "vendored vocabulary.yaml changed; re-vendor unchanged and update the pin deliberately"
    );
}

#[test]
fn vocabulary_perturbation_extra_yaml_purpose_fails() {
    let body = "purposes:\n  - servicing\n  - origination\n  - collections\n  - analytics\n  - marketing\n  - compliance-review\n  - internal-support\n  - brand-new\n";
    let diffs = purpose_drift(&code_purposes(), &yaml_purposes(body));
    assert_eq!(diffs.len(), 1, "{diffs:?}");
    assert!(diffs[0].contains("brand-new"));
}

#[test]
fn vocabulary_perturbation_missing_yaml_purpose_fails() {
    let body = "purposes:\n  - servicing\n  - origination\n";
    let diffs = purpose_drift(&code_purposes(), &yaml_purposes(body));
    assert!(!diffs.is_empty());
    assert!(diffs.iter().any(|d| d.contains("collections")));
}

#[test]
fn vocabulary_perturbation_wrong_sha_body_fails() {
    let tampered = b"purposes:\n  - servicing\n";
    assert_ne!(sha256_hex(tampered), VOCABULARY_SHA256);
}

#[test]
fn vocabulary_converse_equal_set_in_any_order_passes() {
    let mut names = code_purposes();
    names.reverse();
    let body = format!(
        "version: 0.4\nother: [x]\npurposes:\n{}\n",
        names
            .iter()
            .map(|n| format!("  - {n}"))
            .collect::<Vec<_>>()
            .join("\n")
    );
    assert!(purpose_drift(&code_purposes(), &yaml_purposes(&body)).is_empty());
}

#[test]
fn vocabulary_perturbation_duplicate_yaml_purpose_fails() {
    let mut names: Vec<String> = code_purposes().iter().map(|s| s.to_string()).collect();
    names.push("servicing".to_string());
    let diffs = purpose_drift(&code_purposes(), &names);
    assert!(diffs.iter().any(|d| d.contains("duplicates")), "{diffs:?}");
}

#[test]
#[should_panic(expected = "could not locate purposes")]
fn vocabulary_yaml_without_purposes_key_panics() {
    let _ = yaml_purposes("version: 0.4\ndata_classes:\n  - public\n");
}
