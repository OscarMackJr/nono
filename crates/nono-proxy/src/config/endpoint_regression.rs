//! Consolidated endpoint-policy regression corpus.
//!
//! One table of rows (rule set, method, raw request target, hand-derived
//! literal verdict) is run in a loop against BOTH `CompiledEndpointRules::
//! is_allowed` and `CompiledEndpointPolicy::evaluate`, with an agreement
//! assertion, so a new row covers both evaluators by construction.
//!
//! Every verdict below is a literal derived by hand; nothing here computes an
//! expected value with a helper. Rows that expect an ambiguity denial are built
//! so the allow rule WOULD match the normalized form of the target, so removing
//! the ambiguity control flips the row from deny to allow.

use super::*;

/// Why a row is denied.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DenyBy {
    /// Refused by the ambiguity control (`endpoint_policy.ambiguous_path`).
    Ambiguous,
    /// Refused because no allow rule matched (`endpoint_policy.default`).
    NoMatch,
}

struct Row {
    name: &'static str,
    rules: &'static [(&'static str, &'static str)],
    method: &'static str,
    target: &'static str,
    allow: bool,
    deny_by: Option<DenyBy>,
}

const V1: &[(&str, &str)] = &[("GET", "/v1/**")];
const V1_STAR: &[(&str, &str)] = &[("GET", "/v1/*")];
const ANY: &[(&str, &str)] = &[("GET", "/**")];
const TWO: &[(&str, &str)] = &[("GET", "/v1/**"), ("POST", "/v2/**")];
const WILD_METHOD: &[(&str, &str)] = &[("*", "/v1/**")];

const AMBIGUOUS_LABEL: &str = "endpoint_policy.ambiguous_path";

fn deny(
    name: &'static str,
    rules: &'static [(&'static str, &'static str)],
    target: &'static str,
    by: DenyBy,
) -> Row {
    Row {
        name,
        rules,
        method: "GET",
        target,
        allow: false,
        deny_by: Some(by),
    }
}

fn permit(
    name: &'static str,
    rules: &'static [(&'static str, &'static str)],
    target: &'static str,
) -> Row {
    Row {
        name,
        rules,
        method: "GET",
        target,
        allow: true,
        deny_by: None,
    }
}

fn corpus() -> Vec<Row> {
    use DenyBy::{Ambiguous, NoMatch};
    vec![
        // Encoded / separator atoms after `/v1/`: one decode away from a
        // different resource on the origin. Normalized form `/v1/<atom>/x`
        // or `/v1/x` would match `GET /v1/**`.
        deny("atom_pct2e_lower", V1, "/v1/%2e/x", Ambiguous),
        deny("atom_pct2e_upper", V1, "/v1/%2E/x", Ambiguous),
        deny("atom_dot_pct2e", V1, "/v1/.%2e/x", Ambiguous),
        deny("atom_pct2f_lower", V1, "/v1/a%2fb/x", Ambiguous),
        deny("atom_pct2f_upper", V1, "/v1/a%2Fb/x", Ambiguous),
        deny("atom_backslash", V1, "/v1/a\\b/x", Ambiguous),
        deny("atom_pct5c", V1, "/v1/a%5cb/x", Ambiguous),
        deny("atom_semicolon", V1, "/v1/a;b/x", Ambiguous),
        deny("atom_pct3b", V1, "/v1/a%3bb/x", Ambiguous),
        deny("atom_pct00_nul", V1, "/v1/a%00b/x", Ambiguous),
        deny("atom_pct0a_newline", V1, "/v1/a%0ab/x", Ambiguous),
        deny("atom_pct7f_del", V1, "/v1/a%7fb/x", Ambiguous),
        deny("atom_pct23_hash", V1, "/v1/a%23b/x", Ambiguous),
        deny("atom_pct25_residual_percent", V1, "/v1/a%25b/x", Ambiguous),
        deny("atom_double_encoded_dot", V1, "/v1/%252e/x", Ambiguous),
        // Benign atoms.
        permit("atom_invalid_utf8_pctff", V1, "/v1/%FF/x"),
        permit("atom_three_dots_is_a_plain_segment", V1, "/v1/.../x"),
        permit("atom_encoded_letter_decodes_in_place", V1, "/v1/%70x/y"),
        // Dot segments that stay inside the root.
        permit("dotdot_inside_root", V1, "/v1/a/../b"),
        permit("single_dot_segment", V1, "/v1/./x"),
        permit("dotdot_pair_inside_root", V1, "/v1/a/b/../../x"),
        deny("dotdot_leaves_matched_prefix", V1, "/v1/../v2/x", NoMatch),
        // Above-root `..`: the matcher clamps, an origin with a base path
        // would not, so it is denied. Rule `/**` matches the clamped form.
        deny("above_root_after_segment", ANY, "/x/../../v1/y", Ambiguous),
        deny("above_root_leading", ANY, "/../v1/y", Ambiguous),
        deny("above_root_bare_dotdot", ANY, "/..", Ambiguous),
        deny("above_root_after_prefix_pop", ANY, "/v1/../../x", Ambiguous),
        // Empty path segments.
        permit("empty_segment_alone", V1, "/v1//x"),
        permit("trailing_slash", V1, "/v1/x/"),
        deny("empty_segment_with_dotdot", ANY, "/v1//../x", Ambiguous),
        // Fragment in the request target: the forwarder truncates at `#`.
        deny(
            "rejects_fragment_in_request_target",
            V1,
            "/v1/secrets#/../public/x",
            Ambiguous,
        ),
        deny(
            "rejects_fragment_after_query",
            V1,
            "/v1/x?a=1#frag",
            Ambiguous,
        ),
        // Query is exempt.
        permit("query_with_encoded_dot_is_exempt", V1, "/v1/x?k=%2e"),
        permit("query_with_dotdot_is_exempt", V1, "/v1/x?k=/../"),
        // `*` stops at `/`.
        permit("star_matches_one_segment", V1_STAR, "/v1/a"),
        deny("star_does_not_cross_slash", V1_STAR, "/v1/a/b", NoMatch),
        // Method handling.
        Row {
            name: "method_match_is_case_insensitive",
            rules: V1,
            method: "get",
            target: "/v1/x",
            allow: true,
            deny_by: None,
        },
        Row {
            name: "method_mismatch_denied",
            rules: V1,
            method: "POST",
            target: "/v1/x",
            allow: false,
            deny_by: Some(NoMatch),
        },
        Row {
            name: "wildcard_method_matches_delete",
            rules: WILD_METHOD,
            method: "DELETE",
            target: "/v1/x",
            allow: true,
            deny_by: None,
        },
        Row {
            name: "second_rule_other_method_path_mismatch",
            rules: TWO,
            method: "POST",
            target: "/v1/x",
            allow: false,
            deny_by: Some(NoMatch),
        },
        Row {
            name: "second_rule_matches",
            rules: TWO,
            method: "POST",
            target: "/v2/x",
            allow: true,
            deny_by: None,
        },
        // Ambiguity applies regardless of method.
        Row {
            name: "ambiguity_denied_for_wildcard_method",
            rules: WILD_METHOD,
            method: "PUT",
            target: "/v1/%2e/x",
            allow: false,
            deny_by: Some(Ambiguous),
        },
    ]
}

fn to_rules(rules: &[(&str, &str)]) -> Vec<EndpointRule> {
    rules
        .iter()
        .map(|(m, p)| EndpointRule {
            method: (*m).to_string(),
            path: (*p).to_string(),
        })
        .collect()
}

fn label_of(outcome: &EndpointPolicyOutcome<'_>) -> String {
    match outcome {
        EndpointPolicyOutcome::Allow { rule_label }
        | EndpointPolicyOutcome::Deny { rule_label, .. }
        | EndpointPolicyOutcome::Approve { rule_label, .. } => rule_label.clone(),
    }
}

fn is_allow(outcome: &EndpointPolicyOutcome<'_>) -> bool {
    matches!(outcome, EndpointPolicyOutcome::Allow { .. })
}

#[test]
fn corpus_is_large_enough_to_be_a_corpus() {
    assert!(corpus().len() >= 30, "corpus shrank to {}", corpus().len());
}

#[test]
fn corpus_matches_literal_verdicts_on_is_allowed() {
    for row in corpus() {
        let compiled = CompiledEndpointRules::compile(&to_rules(row.rules)).unwrap();
        assert_eq!(
            compiled.is_allowed(row.method, row.target),
            row.allow,
            "is_allowed verdict mismatch for row {} ({} {})",
            row.name,
            row.method,
            row.target
        );
    }
}

#[test]
fn corpus_matches_literal_verdicts_on_evaluate() {
    for row in corpus() {
        let compiled = CompiledEndpointPolicy::compile(None, &to_rules(row.rules)).unwrap();
        let outcome = compiled.evaluate(row.method, row.target);
        assert_eq!(
            is_allow(&outcome),
            row.allow,
            "evaluate verdict mismatch for row {} ({} {}): {:?}",
            row.name,
            row.method,
            row.target,
            outcome
        );
        match row.deny_by {
            Some(DenyBy::Ambiguous) => assert_eq!(
                label_of(&outcome),
                AMBIGUOUS_LABEL,
                "row {} must be refused by the ambiguity control",
                row.name
            ),
            Some(DenyBy::NoMatch) => assert_eq!(
                label_of(&outcome),
                "endpoint_policy.default",
                "row {} must be refused by no-match, not by the ambiguity control",
                row.name
            ),
            None => assert!(
                label_of(&outcome).starts_with("endpoint_policy.allow["),
                "row {} must be allowed by an allow rule, got {}",
                row.name,
                label_of(&outcome)
            ),
        }
    }
}

#[test]
fn corpus_evaluators_agree_on_every_row() {
    for row in corpus() {
        let rules = to_rules(row.rules);
        let legacy = CompiledEndpointRules::compile(&rules)
            .unwrap()
            .is_allowed(row.method, row.target);
        let policy = CompiledEndpointPolicy::compile(None, &rules).unwrap();
        let policy_allows = is_allow(&policy.evaluate(row.method, row.target));
        assert_eq!(
            legacy, policy_allows,
            "evaluators disagree on row {} ({} {})",
            row.name, row.method, row.target
        );
    }
}

#[test]
fn empty_rule_set_is_a_documented_allow_all_bypass_on_both_evaluators() {
    // With no rules the policy requires no L7 visibility, so even a path that
    // would be ambiguous is allowed. This is the documented backward-compatible
    // behaviour, pinned here so a change to it is deliberate.
    let target = "/a/..;x/%2e%2e/b";
    let legacy = CompiledEndpointRules::compile(&[]).unwrap();
    assert!(legacy.is_allowed("GET", target));
    let policy = CompiledEndpointPolicy::compile(None, &[]).unwrap();
    let outcome = policy.evaluate("GET", target);
    assert!(is_allow(&outcome), "{outcome:?}");
    assert_eq!(label_of(&outcome), "endpoint_policy.default");
}

// ---------------------------------------------------------------------------
// Explicit-policy shapes (evaluate only)
// ---------------------------------------------------------------------------

fn prule(method: &str, path: &str) -> EndpointPolicyRule {
    EndpointPolicyRule {
        method: method.to_string(),
        path: path.to_string(),
        backend: None,
        reason: None,
        timeout_secs: None,
    }
}

fn default_of(decision: EndpointPolicyDecision) -> EndpointPolicyDefault {
    EndpointPolicyDefault {
        decision,
        backend: None,
        timeout_secs: None,
    }
}

#[test]
fn explicit_deny_takes_precedence_over_allow() {
    let cfg = EndpointPolicyConfig {
        default: default_of(EndpointPolicyDecision::Deny),
        deny: vec![prule("GET", "/v1/secrets/**")],
        approve: vec![],
        allow: vec![prule("GET", "/v1/**")],
    };
    let p = CompiledEndpointPolicy::compile(Some(&cfg), &[]).unwrap();
    let denied = p.evaluate("GET", "/v1/secrets/x");
    assert!(
        matches!(denied, EndpointPolicyOutcome::Deny { .. }),
        "{denied:?}"
    );
    assert_eq!(
        label_of(&denied),
        "endpoint_policy.deny[GET /v1/secrets/**]"
    );
    let allowed = p.evaluate("GET", "/v1/public/x");
    assert!(is_allow(&allowed), "{allowed:?}");
    assert_eq!(label_of(&allowed), "endpoint_policy.allow[GET /v1/**]");
}

#[test]
fn explicit_deny_sees_through_dot_segments() {
    let cfg = EndpointPolicyConfig {
        default: default_of(EndpointPolicyDecision::Deny),
        deny: vec![prule("GET", "/v1/secrets/**")],
        approve: vec![],
        allow: vec![prule("GET", "/v1/**")],
    };
    let p = CompiledEndpointPolicy::compile(Some(&cfg), &[]).unwrap();
    let out = p.evaluate("GET", "/v1/public/../secrets/x");
    assert_eq!(label_of(&out), "endpoint_policy.deny[GET /v1/secrets/**]");
}

#[test]
fn explicit_ambiguity_denial_fires_with_allow_list() {
    let cfg = EndpointPolicyConfig {
        default: default_of(EndpointPolicyDecision::Allow),
        deny: vec![],
        approve: vec![],
        allow: vec![prule("GET", "/v1/**")],
    };
    let p = CompiledEndpointPolicy::compile(Some(&cfg), &[]).unwrap();
    let out = p.evaluate("GET", "/v1/%2e/x");
    assert!(matches!(out, EndpointPolicyOutcome::Deny { .. }), "{out:?}");
    assert_eq!(label_of(&out), AMBIGUOUS_LABEL);
    // A clean path outside the allow list falls through to default Allow.
    let other = p.evaluate("GET", "/other");
    assert!(is_allow(&other), "{other:?}");
    assert_eq!(label_of(&other), "endpoint_policy.default");
}

#[test]
fn explicit_ambiguity_denial_fires_with_deny_list_only() {
    let cfg = EndpointPolicyConfig {
        default: default_of(EndpointPolicyDecision::Allow),
        deny: vec![prule("GET", "/v1/secrets")],
        approve: vec![],
        allow: vec![],
    };
    let p = CompiledEndpointPolicy::compile(Some(&cfg), &[]).unwrap();
    // Normalized form is `/v1/secrets`; the raw encoded dot-segment is refused.
    let out = p.evaluate("GET", "/v1/%2e%2e/v1/secrets");
    assert_eq!(label_of(&out), AMBIGUOUS_LABEL);
}

#[test]
fn explicit_default_deny_with_empty_lists_denies_everything() {
    let cfg = EndpointPolicyConfig {
        default: default_of(EndpointPolicyDecision::Deny),
        deny: vec![],
        approve: vec![],
        allow: vec![],
    };
    let p = CompiledEndpointPolicy::compile(Some(&cfg), &[]).unwrap();
    let out = p.evaluate("GET", "/x");
    assert!(matches!(out, EndpointPolicyOutcome::Deny { .. }), "{out:?}");
    assert_eq!(label_of(&out), "endpoint_policy.default");
}

#[test]
fn explicit_default_approve_requires_l7_so_ambiguity_is_denied() {
    let cfg = EndpointPolicyConfig {
        default: default_of(EndpointPolicyDecision::Approve),
        deny: vec![],
        approve: vec![],
        allow: vec![],
    };
    let p = CompiledEndpointPolicy::compile(Some(&cfg), &[]).unwrap();
    let clean = p.evaluate("GET", "/anything");
    assert!(
        matches!(clean, EndpointPolicyOutcome::Approve { .. }),
        "{clean:?}"
    );
    assert_eq!(label_of(&clean), "endpoint_policy.default");
    let amb = p.evaluate("GET", "/a/%2e%2e/b");
    assert!(matches!(amb, EndpointPolicyOutcome::Deny { .. }), "{amb:?}");
    assert_eq!(label_of(&amb), AMBIGUOUS_LABEL);
}

#[test]
fn explicit_approve_rule_precedes_allow_rule() {
    let cfg = EndpointPolicyConfig {
        default: default_of(EndpointPolicyDecision::Deny),
        deny: vec![],
        approve: vec![prule("POST", "/v1/**")],
        allow: vec![prule("POST", "/v1/**")],
    };
    let p = CompiledEndpointPolicy::compile(Some(&cfg), &[]).unwrap();
    let out = p.evaluate("POST", "/v1/x");
    assert!(
        matches!(out, EndpointPolicyOutcome::Approve { .. }),
        "{out:?}"
    );
    assert_eq!(label_of(&out), "endpoint_policy.approve[POST /v1/**]");
}

#[test]
fn explicit_default_allow_with_no_rules_is_the_allow_all_bypass() {
    let cfg = EndpointPolicyConfig {
        default: default_of(EndpointPolicyDecision::Allow),
        deny: vec![],
        approve: vec![],
        allow: vec![],
    };
    let p = CompiledEndpointPolicy::compile(Some(&cfg), &[]).unwrap();
    assert!(p.allows_all_without_l7());
    let out = p.evaluate("GET", "/a/..;x/%2e%2e/b");
    assert!(is_allow(&out), "{out:?}");
    assert_eq!(label_of(&out), "endpoint_policy.default");
}

// ---------------------------------------------------------------------------
// Forward-path equality gate: literal wire paths
// ---------------------------------------------------------------------------

struct GateRow {
    name: &'static str,
    route_upstream: &'static str,
    request_path: &'static str,
    /// Literal wire path (plus optional query). When `from_url` is true this
    /// is exactly what the URL parser yields for `route_upstream` + request.
    wire_path: &'static str,
    from_url: bool,
    expect: bool,
}

fn gate_rows() -> Vec<GateRow> {
    vec![
        GateRow {
            name: "equal_paths",
            route_upstream: "http://h",
            request_path: "/v1/x",
            wire_path: "/v1/x",
            from_url: true,
            expect: true,
        },
        GateRow {
            name: "equal_paths_with_query",
            route_upstream: "http://h",
            request_path: "/v1/x?k=1",
            wire_path: "/v1/x?k=1",
            from_url: true,
            expect: true,
        },
        GateRow {
            name: "route_base_path_stripped",
            route_upstream: "http://h/api",
            request_path: "/v1/x",
            wire_path: "/api/v1/x",
            from_url: true,
            expect: true,
        },
        GateRow {
            name: "single_dot_resolved_by_both",
            route_upstream: "http://h",
            request_path: "/a/./b",
            wire_path: "/a/b",
            from_url: true,
            expect: true,
        },
        GateRow {
            name: "trailing_slash_normalizes_equal",
            route_upstream: "http://h",
            request_path: "/v1/x/",
            wire_path: "/v1/x/",
            from_url: true,
            expect: true,
        },
        GateRow {
            name: "encoded_dot_resolved_by_both",
            route_upstream: "http://h",
            request_path: "/v1/%2e/x",
            wire_path: "/v1/x",
            from_url: true,
            expect: true,
        },
        GateRow {
            name: "rejects_fragment_truncation",
            route_upstream: "http://h",
            request_path: "/v1/secrets#/../public/x",
            wire_path: "/v1/secrets",
            from_url: true,
            expect: false,
        },
        GateRow {
            name: "rejects_empty_segment_dotdot",
            route_upstream: "http://h",
            request_path: "/v1/secrets//../public/x",
            wire_path: "/v1/secrets/public/x",
            from_url: true,
            expect: false,
        },
        GateRow {
            name: "rejects_backslash_rewrite",
            route_upstream: "http://h",
            request_path: "/v1/public\\..\\secrets",
            wire_path: "/v1/secrets",
            from_url: true,
            expect: false,
        },
        GateRow {
            name: "rejects_tab_removal",
            route_upstream: "http://h",
            request_path: "/v1/a\tb",
            wire_path: "/v1/ab",
            from_url: true,
            expect: false,
        },
        GateRow {
            name: "rejects_trailing_slash_on_different_segment",
            route_upstream: "http://h",
            request_path: "/v1/x/",
            wire_path: "/v1/y/",
            from_url: false,
            expect: false,
        },
        GateRow {
            name: "rejects_wire_outside_base_boundary",
            route_upstream: "http://h/api",
            request_path: "/y",
            wire_path: "/apix/y",
            from_url: false,
            expect: false,
        },
        GateRow {
            name: "rejects_wire_without_base",
            route_upstream: "http://h/api",
            request_path: "/y",
            wire_path: "/y",
            from_url: false,
            expect: false,
        },
        GateRow {
            name: "rejects_unparseable_route_upstream",
            route_upstream: "not a url",
            request_path: "/y",
            wire_path: "/y",
            from_url: false,
            expect: false,
        },
    ]
}

#[test]
fn gate_rows_match_literal_verdicts() {
    for row in gate_rows() {
        assert_eq!(
            forward_path_matches_policy(row.route_upstream, row.request_path, row.wire_path),
            row.expect,
            "gate verdict mismatch for row {}",
            row.name
        );
    }
}

/// The literal wire paths must be what the real `url` crate produces, so the
/// table cannot drift from the forwarder's parser. Mirrors the ~6 lines of
/// `parse_upstream_url` (path, then `?query` when present).
#[test]
fn gate_wire_literals_equal_url_crate_output() {
    let mut checked = 0usize;
    for row in gate_rows().into_iter().filter(|r| r.from_url) {
        let full = format!("{}{}", row.route_upstream, row.request_path);
        let parsed = url::Url::parse(&full).unwrap();
        let path = parsed.path().to_string();
        let wire = match parsed.query() {
            Some(q) => format!("{path}?{q}"),
            None => path,
        };
        assert_eq!(
            wire, row.wire_path,
            "wire literal drifted for row {}",
            row.name
        );
        checked += 1;
    }
    assert!(checked >= 8, "only {checked} url-derived gate rows");
}
