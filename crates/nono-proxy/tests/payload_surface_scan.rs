//! D-15 (BOUND-01's per-path payload claim tether): a discovery-based,
//! class-based source scan over `crates/nono-proxy/src/reverse.rs` and
//! `crates/nono-proxy/src/capture.rs` for every call site that parses or
//! re-serializes an HTTP request/response body as JSON via
//! `serde_json::from_slice` / `serde_json::from_str` / `serde_json::to_vec`
//! / `serde_json::to_string` / `serde_json::to_writer`, outside
//! `#[cfg(test)]` modules.
//!
//! **This is a class-based scan, never a by-name allow-list.** The scanner
//! (`payload_touching_sites`) discovers matches by the literal call-pattern
//! class alone; it never checks an enclosing function's name against a
//! target list. A differently-named function calling the same pattern is
//! caught exactly as readily as a renamed existing one — this is the
//! standing house rule after two separate incidents (Phase 115's DRAIN-06,
//! Phase 117's three gap-closure rounds) where a by-name scan was blind by
//! construction on a second matching path. [`KNOWN_SITES`] is *comparison
//! data* the positive test checks the discovered set against, never the
//! set the scanner is told to look for.
//!
//! **Honest scope limit, stated plainly rather than implied to be
//! broader:** this scan proves the absence of exactly ONE mechanism — a
//! `serde_json` parse-mutate-reserialize touching an HTTP request/response
//! body. It structurally cannot catch a hypothetical future body-touching
//! mechanism that avoids `serde_json` entirely (a raw byte splice, a
//! different serialization library). It proves what this crate's
//! payload-touching surface is TODAY, mechanically re-derived from real
//! source on every test run, never what it could ever become. `proj/
//! ADR-119-windows-technique-decision-log.md`'s reversal-trigger language
//! names "a non-JSON body-touching mechanism is added" as the condition
//! that reopens BOUND-01's wording.
//!
//! Four `#[test]` functions:
//! 1. Positive — the CURRENT `reverse.rs` + `capture.rs` shape discovers
//!    exactly today's known-good site set ([`KNOWN_SITES`]).
//! 2. Perturbation proof (BLOCKING, D-15) — an in-memory synthetic source
//!    string containing a differently-named function calling
//!    `serde_json::from_slice`, fed through the SAME scanning function
//!    used by the positive test, is discovered and is provably not a
//!    name-match coincidence. Never touches a real file — the perturbation
//!    only ever exists as a Rust string literal, so "revert" is free.
//! 3. Converse proof — a synthetic source containing only today's known
//!    call shapes under 5 differently-spelled function names is scanned to
//!    exactly 5 sites, guarding against a vacuously-strict (or
//!    vacuously-loose) scanner.
//! 4. Discovery-failure guard — the scanner panics loudly (never silently
//!    returns an empty `Vec`) if fed a string containing zero `"fn "`
//!    occurrences.

use std::path::PathBuf;

/// `crates/nono-proxy` — the crate this integration test belongs to. Unlike
/// `crates/nono-cli/tests/receipt_content_free_scan.rs` (a `nono-cli` test
/// reading a `nono`-crate file, which must climb to the workspace root),
/// this test reads files in its OWN crate: `CARGO_MANIFEST_DIR` for a
/// `nono-proxy` integration test is already `crates/nono-proxy`.
fn manifest_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// Reads `crates/nono-proxy/src/reverse.rs` fresh on every test run — never
/// `include_str!`, which would compile the scanned text into the test
/// binary and defeat "discovers, never assumes".
fn read_reverse_source() -> String {
    let path = manifest_dir().join("src").join("reverse.rs");
    std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("failed to read {}: {e}", path.display()))
}

/// Reads `crates/nono-proxy/src/capture.rs` fresh on every test run — same
/// discipline as [`read_reverse_source`].
fn read_capture_source() -> String {
    let path = manifest_dir().join("src").join("capture.rs");
    std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("failed to read {}: {e}", path.display()))
}

/// The five `serde_json` call shapes this scan treats as "touches an HTTP
/// request/response body as JSON" — `(literal substring to match, short
/// call-kind label recorded on a hit)`. See the module doc-comment's
/// Honest scope limit for what this deliberately does NOT cover.
const CALL_PATTERNS: &[(&str, &str)] = &[
    ("serde_json::from_slice", "from_slice"),
    ("serde_json::from_str", "from_str"),
    ("serde_json::to_vec", "to_vec"),
    ("serde_json::to_string", "to_string"),
    // R4-A-WR-03 (plan 126.1-49): the exact-size zeroizing serializer
    // writes through `to_writer`, so the class includes it.
    ("serde_json::to_writer", "to_writer"),
];

/// Extracts the identifier immediately following the first `fn ` token on
/// `line`, stopping at the first character that is not alphanumeric or
/// `_`. This correctly handles both `fn name(` and generic-bounded
/// signatures such as `pub async fn relay_response_with_capture<R:
/// AsyncRead + Unpin>(` (stops at `<`, not just at the next `(`).
fn extract_fn_name(line: &str) -> Option<String> {
    let idx = line.find("fn ")?;
    let after = &line[idx + 3..];
    let name: String = after
        .chars()
        .take_while(|c| c.is_alphanumeric() || *c == '_')
        .collect();
    if name.is_empty() {
        None
    } else {
        Some(name)
    }
}

/// Discovers every payload-touching call site in `source`, outside
/// `#[cfg(test)]` modules, returning `(enclosing_fn_name, 1-based line_no,
/// call_kind)` triples.
///
/// Mechanism: walks `source.lines()` with a 1-based line counter, tracking
/// (a) the most recently seen enclosing `fn` name via [`extract_fn_name`],
/// and (b) whether the current line falls inside a `#[cfg(test)]` region,
/// via brace-depth bookkeeping: the region is recorded as starting at the
/// brace depth in effect when a `#[cfg(test)]` line is seen, and is
/// considered closed once depth has first gone strictly above that
/// recorded depth (i.e. the region's own block has actually opened) and
/// then returned back down to it. The "gone strictly above first" guard
/// matters because the `#[cfg(test)]` / `#[allow(...)]` attribute lines
/// themselves carry no braces — without it, the region would look closed
/// on the very line it began, before its `mod ... {` ever opens.
///
/// Depth bookkeeping deliberately skips whole-line `//`/`///`/`//!`
/// comments: this crate's doc comments quote JSON snippets (e.g. a literal
/// `{"access_token": ...` truncated mid-object, describing a secret-hygiene
/// invariant) whose braces are not balanced within the comment line itself
/// and would otherwise desync the depth counter for the rest of the file.
/// A `debug_assert!` at the end confirms depth returns to 0 by EOF, so a
/// future unbalanced-brace case introduced by a trailing (not whole-line)
/// comment fails loudly in a debug test run rather than silently
/// mis-scoping `#[cfg(test)]` exclusion.
///
/// # Panics
///
/// Panics if `source` contains zero `"fn "` occurrences anywhere — a
/// source string with no functions at all cannot be real Rust worth
/// scanning, and a scanner that silently returned `vec![]` for it would be
/// indistinguishable from "found nothing to report" (this is the
/// discovery-failure floor `panics_loudly_when_fed_a_function_free_source`
/// exists to prove). Also panics if a payload-touching call pattern is
/// matched before any enclosing `fn` has been tracked — every real call
/// site in this crate lives inside a function body, so this floor should
/// never trip on real source.
fn payload_touching_sites(source: &str) -> Vec<(String, usize, &'static str)> {
    if !source.contains("fn ") {
        panic!(
            "payload_touching_sites: scanned source contains zero \"fn \" occurrences \
             -- discovery failure floor tripped, refusing to silently return an empty result"
        );
    }

    let mut sites = Vec::new();
    let mut current_fn: Option<String> = None;
    let mut depth: i32 = 0;
    // (start_depth, has_entered_the_block) for the #[cfg(test)] region
    // currently being tracked, if any.
    let mut cfg_test_region: Option<(i32, bool)> = None;

    for (idx, raw_line) in source.lines().enumerate() {
        let line_no = idx + 1;
        let trimmed = raw_line.trim();

        if cfg_test_region.is_none() && trimmed.starts_with("#[cfg(test)]") {
            cfg_test_region = Some((depth, false));
        }
        let inside_cfg_test = cfg_test_region.is_some();

        if let Some(name) = extract_fn_name(raw_line) {
            current_fn = Some(name);
        }

        if !inside_cfg_test {
            for (pattern, kind) in CALL_PATTERNS {
                if raw_line.contains(pattern) {
                    let fn_name = current_fn.clone().unwrap_or_else(|| {
                        panic!(
                            "payload_touching_sites: matched {pattern} at line {line_no} \
                             with no enclosing `fn` tracked yet"
                        )
                    });
                    sites.push((fn_name, line_no, *kind));
                }
            }
        }

        let line_for_depth: &str = if trimmed.starts_with("//") {
            ""
        } else {
            raw_line
        };
        for ch in line_for_depth.chars() {
            match ch {
                '{' => depth += 1,
                '}' => depth -= 1,
                _ => {}
            }
        }

        if let Some((start, mut entered)) = cfg_test_region {
            if depth > start {
                entered = true;
            }
            if entered && depth <= start {
                cfg_test_region = None;
            } else {
                cfg_test_region = Some((start, entered));
            }
        }
    }

    debug_assert!(
        depth == 0,
        "payload_touching_sites: brace depth did not return to 0 by end of source ({depth}) \
         -- the comment-stripping heuristic may be missing an unbalanced-brace case in this \
         file; re-verify by hand before trusting #[cfg(test)] exclusion"
    );

    sites
}

/// The discovered-and-understood `(enclosing_fn_name, call_kind)` site
/// identities as of this phase, re-verified live against current source
/// 2026-09-07. This is comparison *data*, never the target the scanner is
/// told to look for (see the module doc-comment).
const KNOWN_SITES: &[(&str, &str)] = &[
    // `crates/nono-proxy/src/reverse.rs::relay_response_with_capture` --
    // reads and rewrites Phase 114 capture-declared response fields. Since
    // plan 126.1-63 (R5-A-WR-01) it parses through
    // `capture.rs::parse_json_zeroizing`, whose
    // `serde_json::Deserializer::from_slice` is NOT one of this scan's
    // CALL_PATTERNS today (plan 126.1-64 widens the class to it); only the
    // response re-serialization remains a site here.
    ("relay_response_with_capture", "to_vec"),
    // `crates/nono-proxy/src/reverse.rs::resolve_capture_request_body` --
    // resolves a minted phantom back to its real captured token in the
    // outbound request body.
    ("resolve_capture_request_body", "from_slice"),
    // `crates/nono-proxy/src/capture.rs::write_json` -- the one write
    // behind `json_to_vec_zeroizing`, the resolved request body's
    // re-serialization (R4-A-WR-03, plan 126.1-49: moved out of
    // `resolve_capture_request_body` into an exact-size zeroizing buffer).
    ("write_json", "to_writer"),
    // `crates/nono-proxy/src/capture.rs::jwt_shaped_phantom` -- a benign
    // JWT-claim-payload construction, NOT a request/response body rewrite.
    // RESEARCH.md's class-defining property explicitly excludes "a JWT
    // claim payload" from BOUND-01's per-path payload-touching scope; kept
    // in this list for scan accuracy (the scanner discovers it honestly by
    // the literal call pattern) rather than silently dropped.
    ("jwt_shaped_phantom", "to_vec"),
];

/// Scans the real, current `reverse.rs` + `capture.rs` and returns the
/// sorted, de-duplicated `(enclosing_fn_name, call_kind)` union -- shared by
/// the positive test and the perturbation proof so both exercise the exact
/// same real-source scan.
fn discovered_real_sites() -> Vec<(String, &'static str)> {
    let reverse_source = read_reverse_source();
    let capture_source = read_capture_source();
    let mut discovered: Vec<(String, &'static str)> = payload_touching_sites(&reverse_source)
        .into_iter()
        .chain(payload_touching_sites(&capture_source))
        .map(|(fn_name, _line_no, kind)| (fn_name, kind))
        .collect();
    discovered.sort();
    discovered
}

#[test]
fn real_reverse_and_capture_sources_match_the_known_payload_touching_site_set() {
    let discovered = discovered_real_sites();
    assert!(
        !discovered.is_empty(),
        "scan found zero payload-touching sites across reverse.rs + capture.rs \
         -- discovery failure, not a real pass"
    );

    let mut known: Vec<(String, &'static str)> = KNOWN_SITES
        .iter()
        .map(|(fn_name, kind)| ((*fn_name).to_string(), *kind))
        .collect();
    known.sort();

    assert_eq!(
        discovered, known,
        "discovered payload-touching call sites no longer match the documented known-good \
         set -- either a NEW site appeared (BOUND-01's per-path payload claim on \
         docs/cli/internals/security-boundary.mdx may now be stale) or a known site \
         disappeared (update KNOWN_SITES and the docs page together)"
    );
}

#[test]
fn perturbation_proof_flags_a_synthetic_new_body_touching_function() {
    // A brand-new, differently-named function calling a payload-touching
    // pattern -- declared only as an in-memory string literal, never
    // written to a real file. "Revert" is free: nothing on disk changed.
    let synthetic = "\
fn totally_new_body_handler(body: &[u8]) -> Vec<u8> {
    let value: serde_json::Value = serde_json::from_slice(body).unwrap_or_default();
    value.to_string().into_bytes()
}
";
    let synthetic_sites = payload_touching_sites(synthetic);
    assert_eq!(
        synthetic_sites.len(),
        1,
        "perturbation fixture must contain exactly one payload-touching call, got \
         {synthetic_sites:?}"
    );
    let (new_fn_name, _line_no, new_kind) = &synthetic_sites[0];
    assert_eq!(new_fn_name, "totally_new_body_handler");
    assert_eq!(*new_kind, "from_slice");
    assert!(
        !KNOWN_SITES
            .iter()
            .any(|(known_fn, known_kind)| *known_fn == new_fn_name.as_str()
                && *known_kind == *new_kind),
        "perturbation proof failed: the synthetic (function, call-kind) pair must not already \
         appear in KNOWN_SITES, or this proves nothing about detection-by-property rather than \
         name-match coincidence"
    );

    // The same scanning function used by the positive test, applied to the
    // real sources plus this one synthetic addition, must total exactly
    // KNOWN_SITES.len() + 1 -- the literal "introduce a synthetic new
    // payload-touching call site, confirm RED" proof D-15 requires.
    let real_sites = discovered_real_sites();
    let combined_len = real_sites.len() + synthetic_sites.len();
    assert_eq!(
        combined_len,
        KNOWN_SITES.len() + 1,
        "perturbation proof: real known-good sites ({}) + the one synthetic new site must equal \
         KNOWN_SITES.len() + 1 ({}), proving the scanner goes RED the moment a new \
         payload-touching call site is introduced, without ever editing a real file",
        real_sites.len(),
        KNOWN_SITES.len() + 1
    );
}

#[test]
fn converse_proof_a_known_good_shaped_synthetic_source_scans_to_exactly_five_sites() {
    // Five differently-spelled-but-structurally-identical functions, each
    // containing exactly one of today's known call shapes (2 from_slice +
    // 3 to_vec, mirroring KNOWN_SITES's own shape) -- proves the scanner
    // matches by call-pattern SHAPE, not by memorizing today's real
    // function names or text.
    let synthetic = "\
fn one_alpha(body: &[u8]) -> serde_json::Value {
    serde_json::from_slice(body).unwrap_or_default()
}

fn two_beta(v: &serde_json::Value) -> Vec<u8> {
    serde_json::to_vec(v).unwrap_or_default()
}

fn three_gamma(body: &[u8]) -> serde_json::Value {
    serde_json::from_slice(body).unwrap_or_default()
}

fn four_delta(v: &serde_json::Value) -> Vec<u8> {
    serde_json::to_vec(v).unwrap_or_default()
}

fn five_epsilon(claim: &str) -> Vec<u8> {
    let payload = serde_json::json!({ \"claim\": claim });
    serde_json::to_vec(&payload).unwrap_or_default()
}
";
    let sites = payload_touching_sites(synthetic);
    assert_eq!(
        sites.len(),
        5,
        "converse proof: expected exactly 5 differently-named-but-structurally-identical call \
         sites, got {sites:?}"
    );
    let unexpected: Vec<_> = sites
        .iter()
        .filter(|(_, _, kind)| !matches!(*kind, "from_slice" | "to_vec"))
        .collect();
    assert!(
        unexpected.is_empty(),
        "converse proof: scanner flagged a call kind outside the fed-in shapes: {unexpected:?}"
    );
}

#[test]
#[should_panic(expected = "zero \"fn \" occurrences")]
fn panics_loudly_when_fed_a_function_free_source() {
    let synthetic = "// just a comment, no functions at all\n// still nothing here\n";
    let _ = payload_touching_sites(synthetic);
}
