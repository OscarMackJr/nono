//! REQ-END-19: a serialized `AgentSessionRecord` validates against the
//! vendored copy of Liam's `agent-record.schema.json`, and every one of the
//! 11 required fields is actually enforced (perturbation per field).

use nono::{AgentId, AgentSessionRecord, KeyId, PurposeId, ServiceId, AGENT_RECORD_SCHEMA_VERSION};

const SCHEMA: &str = include_str!("fixtures/agent-record.schema.json");

const FIELDS: [&str; 11] = [
    "schema_version",
    "session_id",
    "agent_id",
    "purpose",
    "key_id",
    "key_expires_at_unix",
    "injected_on",
    "direct_gateway",
    "profile_version",
    "proxy_port",
    "written_at_unix",
];

fn sample_json() -> serde_json::Value {
    let rec = AgentSessionRecord {
        schema_version: AGENT_RECORD_SCHEMA_VERSION,
        session_id: "20261022-000000-1".to_string(),
        agent_id: AgentId::Liam,
        purpose: PurposeId::ComplianceReview,
        key_id: KeyId::parse("0190a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5b").expect("canonical key id"),
        key_expires_at_unix: 1_800_000_000,
        injected_on: vec![ServiceId::Gateway, ServiceId::Hometown, ServiceId::Olive],
        direct_gateway: true,
        profile_version: 1,
        proxy_port: 54321,
        written_at_unix: 1_799_999_000,
    };
    serde_json::to_value(&rec).expect("record serializes")
}

fn validator() -> jsonschema::Validator {
    let schema: serde_json::Value = serde_json::from_str(SCHEMA).expect("schema is valid JSON");
    jsonschema::validator_for(&schema).expect("schema compiles")
}

#[test]
fn serialized_agent_record_validates_against_vendored_schema() {
    let v = validator();
    let instance = sample_json();
    let errors: Vec<String> = v.iter_errors(&instance).map(|e| e.to_string()).collect();
    assert!(errors.is_empty(), "schema rejected our record: {errors:?}");
}

#[test]
fn serialized_agent_record_has_exactly_the_eleven_fields() {
    let instance = sample_json();
    let obj = instance.as_object().expect("object");
    assert_eq!(obj.len(), 11);
    for f in FIELDS {
        assert!(obj.contains_key(f), "missing {f}");
    }
}

#[test]
fn removing_any_required_field_fails_validation() {
    let v = validator();
    for f in FIELDS {
        let mut instance = sample_json();
        instance.as_object_mut().expect("object").remove(f);
        assert!(
            !v.is_valid(&instance),
            "schema did not enforce required field {f}"
        );
    }
}
