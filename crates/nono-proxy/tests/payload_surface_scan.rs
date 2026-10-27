//! D-15 (BOUND-01's per-path payload claim tether): a discovery-based,
//! class-based source scan over five files of `crates/nono-proxy/src/`:
//! `reverse.rs`, `capture.rs`, `oauth2.rs`, `agent_key.rs` and `auth.rs`
//! ([`SCANNED_FILES`]). It finds every call site, outside `#[cfg(test)]`
//! regions, spelled as one of the [`CALL_PATTERNS`] class, which is exactly
//! this list:
//! - `serde_json::from_slice` / `from_str` / `from_reader`, and the same
//!   through the module path `serde_json::de::from_*`;
//! - `serde_json::to_vec` / `to_string` / `to_writer` (so also `to_vec_pretty`
//!   / `to_string_pretty`), and `serde_json::ser::to_*`;
//! - the streaming `Deserializer::from_*` and `Deserializer::new(`, with or
//!   without the `serde_json::` prefix (so also inside
//!   `Value::deserialize(&mut Deserializer::..)`);
//! - a turbofish `FromStr` parse into any path whose last segment is
//!   `Value` (`.parse::<Value>()`, `.parse::<serde_json::Value>()`,
//!   `.parse::<serde_json::value::Value>()`), `Value::from_str(` and the
//!   UFCS `<Value as FromStr>::from_str(`;
//! - a `use serde_json::..` import of one of those functions or of the `de`
//!   / `ser` modules, read as the WHOLE statement joined across lines up to
//!   its `;` (rustfmt's multi-line `use serde_json::{` group), where a glob
//!   (`serde_json::*`, `serde_json::de::*`, `serde_json::ser::*`) imports
//!   every function in the class (plan 126.1-95, R7-A-IN-01).
//!
//! Call spellings are matched on each code line with ALL whitespace
//! removed, so `.parse::< Value >()` and `serde_json :: from_slice` are the
//! same site as their rustfmt spellings (plan 126.1-95, R7-A-IN-02).
//!
//! OUTSIDE the class, each for a stated reason:
//! - `Display` / `.to_string()` / `format!("{value}")` on a `Value` (a
//!   re-serialization through `Display`): deciding that the receiver is a
//!   `Value` needs types, and `.to_string()` is on every other type too;
//! - a type-inferred `let v: Value = s.parse()?`: the target type is on the
//!   binding, not on the call, so only type inference connects them;
//! - a call through a renaming alias (`use serde_json as sj;`): every later
//!   `sj::from_slice` would need the file's whole alias table, which a
//!   line scan does not keep;
//! - any non-`serde_json` mechanism.
//!
//! The behaviour tests and code reading carry those.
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
//! body in the five scanned files. It structurally cannot catch a
//! hypothetical future body-touching mechanism that avoids `serde_json`
//! entirely (a raw byte splice, a different serialization library), a call
//! spelled through a renaming alias (`use serde_json as sj;`), or a site in
//! a file outside [`SCANNED_FILES`]. It proves what this crate's
//! payload-touching surface is TODAY, mechanically re-derived from real
//! source on every test run, never what it could ever become. `proj/
//! ADR-119-windows-technique-decision-log.md`'s reversal-trigger language
//! names "a non-JSON body-touching mechanism is added" as the condition
//! that reopens BOUND-01's wording.
//!
//! The scanner reads code only: comments are removed and string, raw
//! string and char literal contents are blanked before matching and before
//! brace counting (plan 126.1-64, R5-A-IN-03), so a quoted brace or a
//! pattern named in a doc comment neither shifts a `#[cfg(test)]` region
//! nor adds a site. The region rule ([`classify`]) is the one the shared
//! case table `crates/nono-cli/src/cfg_test_region_cases.txt` pins for
//! every classifier in the workspace (plans 126.1-82/83, R6-A-IN-01): a
//! gate (`cfg(test)`, `cfg(all(test, ..))`, on one line or several) removes
//! its target item or statement and nothing else; a region whose depth
//! rose on a line closes when the depth is back, so a one-line braced item
//! closes on its own line; a brace-less one closes at its `;` or `,` (an
//! item at its `;` only, so a `where` clause's `T: Clone,` does not end it). A
//! region may not reach an item start at its own target's indent (the
//! sibling-item invariant): if it does, the scan panics with "swallowed a
//! sibling item" instead of silently hiding production code. The table is
//! read at test time from `CARGO_MANIFEST_DIR/../nono-cli/src`; this crate
//! is published, and in a packaged copy (no sibling `nono-cli`) the table
//! test fails loudly with the path. Secondary guard (structural): the scan
//! supports the BOUND-01 wording; it is not a runtime enforcement.
//!
//! Tests:
//! 1. Positive — the five real files discover exactly [`KNOWN_SITES`].
//! 2. Perturbation proof (BLOCKING, D-15) — an in-memory synthetic source
//!    string containing a differently-named function calling
//!    `serde_json::from_slice`, fed through the SAME scanning function
//!    used by the positive test, is discovered and is provably not a
//!    name-match coincidence. Never touches a real file.
//! 3. Converse proof — a synthetic source containing only known call
//!    shapes under 5 differently-spelled function names scans to exactly 5.
//! 4. Discovery-failure guard — the scanner panics loudly on a source with
//!    zero `"fn "` occurrences.
//! 5. Region rule — a statement-level `#[cfg(test)]` hides only its own
//!    statement; item-level regions (mod, fn, thread_local!, a brace-less
//!    `use`/`const`, a one-line braced item) end at their own item; every
//!    case of the shared table passes; a planted swallow panics.
//! 6. Lexing — braces in string/char literals and comments do not shift
//!    regions; a pattern inside a comment or a string is not a site.
//! 7. Class — the `Deserializer::from_*` forms and a `use serde_json::`
//!    function import are discovered; so is every module-path and trait
//!    spelling of the list above (`payload_scan_module_path_spellings`), a
//!    multi-line or glob import (`payload_scan_multiline_use_group`,
//!    `payload_scan_glob_use`) and the spaced / deep-path / UFCS spellings
//!    (`payload_scan_spaced_spellings`), with no new site for what is outside
//!    the class (`payload_scan_negatives_unchanged`).
//! 8. Scope — the scanned file set is the five files, each read and
//!    non-vacuous.

use std::path::PathBuf;

/// `crates/nono-proxy` — the crate this integration test belongs to. Unlike
/// `crates/nono-cli/tests/receipt_content_free_scan.rs` (a `nono-cli` test
/// reading a `nono`-crate file, which must climb to the workspace root),
/// this test reads files in its OWN crate: `CARGO_MANIFEST_DIR` for a
/// `nono-proxy` integration test is already `crates/nono-proxy`.
fn manifest_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// The files this scan covers (R5-A-IN-03: oauth2.rs, agent_key.rs and
/// auth.rs hold or parse credential-bearing JSON too).
const SCANNED_FILES: &[&str] = &[
    "reverse.rs",
    "capture.rs",
    "oauth2.rs",
    "agent_key.rs",
    "auth.rs",
];

/// Reads `crates/nono-proxy/src/<name>` fresh on every test run — never
/// `include_str!`, which would compile the scanned text into the test
/// binary and defeat "discovers, never assumes".
fn read_source(name: &str) -> String {
    let path = manifest_dir().join("src").join(name);
    std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("failed to read {}: {e}", path.display()))
}

/// The `serde_json` call shapes this scan treats as "touches an HTTP
/// request/response body as JSON" — `(literal substring to match, short
/// call-kind label recorded on a hit)`. Matched against code only (see
/// [`code_only`]). See the module doc-comment's Honest scope limit for what
/// this deliberately does NOT cover.
const CALL_PATTERNS: &[(&str, &str)] = &[
    ("serde_json::from_slice", "from_slice"),
    ("serde_json::from_str", "from_str"),
    ("serde_json::from_reader", "from_reader"),
    ("serde_json::to_vec", "to_vec"),
    ("serde_json::to_string", "to_string"),
    // R4-A-WR-03 (plan 126.1-49): the exact-size zeroizing serializer
    // writes through `to_writer`, so the class includes it.
    ("serde_json::to_writer", "to_writer"),
    // Plan 126.1-64 (R5-A-IN-03): the streaming deserializer plan 126.1-63
    // introduced in `capture.rs::parse_json_zeroizing`. Matched without the
    // `serde_json::` prefix so an imported `Deserializer` is caught too.
    ("Deserializer::from_slice", "Deserializer::from_slice"),
    ("Deserializer::from_str", "Deserializer::from_str"),
    ("Deserializer::from_reader", "Deserializer::from_reader"),
    // Plan 126.1-83 (R6-A-IN-02): the module-path and trait spellings of
    // the same calls. A specific pattern comes before its generic fallback;
    // a match is counted once per start position (see
    // `payload_touching_sites`), so the fallback only names a spelling no
    // specific pattern covers.
    ("serde_json::de::from_slice", "from_slice"),
    ("serde_json::de::from_str", "from_str"),
    ("serde_json::de::from_reader", "from_reader"),
    ("serde_json::de::from_", "de::from_"),
    ("serde_json::ser::to_vec", "to_vec"),
    ("serde_json::ser::to_string", "to_string"),
    ("serde_json::ser::to_writer", "to_writer"),
    ("serde_json::ser::to_", "ser::to_"),
    ("Deserializer::new(", "Deserializer::new"),
    ("Deserializer::from_", "Deserializer::from_"),
    // `str::parse` into a `Value` (`FromStr`), turbofish-spelled.
    ("::<Value>()", "parse::<Value>"),
    ("::<serde_json::Value>()", "parse::<Value>"),
    ("Value::from_str(", "Value::from_str"),
    // Plan 126.1-95 (R7-A-IN-02): the UFCS spelling
    // `<Value as FromStr>::from_str(` / `<serde_json::Value as
    // std::str::FromStr>::from_str(`. A turbofish into any path whose last
    // segment is `Value` is matched by `value_turbofish_starts`.
    ("FromStr>::from_str(", "Value::from_str"),
];

/// Function names whose `use serde_json::..` import would let a call site
/// drop the `serde_json::` prefix and slip past [`CALL_PATTERNS`]. Such an
/// import is itself reported as a site (kind `use_import`).
const IMPORTABLE_FNS: &[&str] = &[
    "from_slice",
    "from_str",
    "from_reader",
    "to_vec",
    "to_string",
    "to_writer",
    // Plan 126.1-83: a `use serde_json::de;` / `use serde_json::ser;`
    // module import would let `de::from_slice(` drop the prefix too.
    "de",
    "ser",
];

/// Lexer state carried from one line to the next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Lex {
    Code,
    /// Inside a `"..."` (or `b"..."`) string literal.
    Str,
    /// Inside a raw string literal closed by `"` and this many `#`.
    RawStr(usize),
    /// Inside a block comment of this nesting depth.
    Block(usize),
}

fn is_ident_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// The code of `line`: comments removed, the contents of string, raw string
/// and char literals blanked (the quotes are kept). `state` carries
/// multi-line strings and block comments across lines.
fn code_only(line: &str, state: &mut Lex) -> String {
    let chars: Vec<char> = line.chars().collect();
    let mut out = String::with_capacity(line.len());
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let next = chars.get(i + 1).copied();
        match *state {
            Lex::Str => {
                if c == '\\' {
                    i += 2;
                    continue;
                }
                if c == '"' {
                    out.push('"');
                    *state = Lex::Code;
                }
                i += 1;
            }
            Lex::RawStr(hashes) => {
                if c == '"' && (1..=hashes).all(|k| chars.get(i + k) == Some(&'#')) {
                    out.push('"');
                    *state = Lex::Code;
                    i += 1 + hashes;
                } else {
                    i += 1;
                }
            }
            Lex::Block(d) => {
                if c == '/' && next == Some('*') {
                    *state = Lex::Block(d + 1);
                    i += 2;
                } else if c == '*' && next == Some('/') {
                    *state = if d <= 1 { Lex::Code } else { Lex::Block(d - 1) };
                    i += 2;
                } else {
                    i += 1;
                }
            }
            Lex::Code => {
                if c == '/' && next == Some('/') {
                    break;
                }
                if c == '/' && next == Some('*') {
                    *state = Lex::Block(1);
                    i += 2;
                    continue;
                }
                if c == '"' {
                    out.push('"');
                    *state = Lex::Str;
                    i += 1;
                    continue;
                }
                if c == 'r' {
                    let prev = i.checked_sub(1).map(|p| chars[p]);
                    let prev2 = i.checked_sub(2).map(|p| chars[p]);
                    let starts_token = match prev {
                        None => true,
                        Some('b') => !prev2.is_some_and(is_ident_char),
                        Some(p) => !is_ident_char(p),
                    };
                    if starts_token {
                        let mut j = i + 1;
                        while chars.get(j) == Some(&'#') {
                            j += 1;
                        }
                        if chars.get(j) == Some(&'"') {
                            out.push('"');
                            *state = Lex::RawStr(j - i - 1);
                            i = j + 1;
                            continue;
                        }
                    }
                }
                if c == '\'' {
                    // A char literal (`'x'`, `'\n'`, `'\u{..}'`) or a
                    // lifetime (`'a`). Only a literal is blanked.
                    if next == Some('\\') {
                        // Skip the escaped char, so `'\''` closes at its
                        // own quote.
                        let close = (i + 3..chars.len()).find(|&k| chars[k] == '\'');
                        if let Some(k) = close {
                            out.push_str("' '");
                            i = k + 1;
                            continue;
                        }
                    } else if chars.get(i + 2) == Some(&'\'') {
                        out.push_str("' '");
                        i += 3;
                        continue;
                    }
                }
                out.push(c);
                i += 1;
            }
        }
    }
    out
}

/// Extracts the identifier immediately following the first word-bounded
/// `fn ` token on `code`, stopping at the first character that is not
/// alphanumeric or `_`. This handles both `fn name(` and generic-bounded
/// signatures such as `pub async fn relay_response_with_capture<R:
/// AsyncRead + Unpin>(` (stops at `<`, not just at the next `(`).
fn extract_fn_name(code: &str) -> Option<String> {
    let mut from = 0;
    while let Some(rel) = code[from..].find("fn ") {
        let idx = from + rel;
        let bounded = code[..idx]
            .chars()
            .next_back()
            .is_none_or(|p| !is_ident_char(p));
        if bounded {
            let name: String = code[idx + 3..]
                .chars()
                .take_while(|c| is_ident_char(*c))
                .collect();
            if !name.is_empty() {
                return Some(name);
            }
        }
        from = idx + 3;
    }
    None
}

/// Whether `code` (trimmed) begins an item, after any visibility and
/// `async`/`unsafe`/`default` qualifiers. The sibling-item invariant in
/// [`classify`] uses it: an item start at a gated target's own indent,
/// inside its region, is a swallowed sibling.
fn is_item_start(code: &str) -> bool {
    let mut s = code.trim_start();
    loop {
        if let Some(rest) = s.strip_prefix("pub(") {
            match rest.find(')') {
                Some(close) => s = rest[close + 1..].trim_start(),
                None => return false,
            }
        } else if let Some(rest) = s
            .strip_prefix("pub ")
            .or_else(|| s.strip_prefix("async "))
            .or_else(|| s.strip_prefix("unsafe "))
            .or_else(|| s.strip_prefix("default "))
        {
            s = rest.trim_start();
        } else {
            break;
        }
    }
    [
        "mod ",
        "fn ",
        "impl ",
        "impl<",
        "struct ",
        "enum ",
        "union ",
        "extern ",
        "static ",
        "const ",
        "thread_local!",
        "use ",
        "type ",
        "trait ",
        "macro_rules!",
    ]
    .iter()
    .any(|k| s.starts_with(k))
}

/// Three-valued `cfg` truth in a NON-test build: `test` is false, every
/// other predicate is unknown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tri {
    True,
    False,
    Unknown,
}

/// Parses one `cfg` predicate from compacted (whitespace-free) `s`,
/// returning its truth and the rest; `None` when unparseable.
fn cfg_pred(s: &str) -> Option<(Tri, &str)> {
    let name_len = s.find(|c: char| !is_ident_char(c)).unwrap_or(s.len());
    let (name, rest) = s.split_at(name_len);
    if name.is_empty() {
        return None;
    }
    if let Some(mut rest) = rest.strip_prefix('(') {
        let mut ops = Vec::new();
        if let Some(r) = rest.strip_prefix(')') {
            rest = r;
        } else {
            loop {
                let (v, r) = cfg_pred(rest)?;
                ops.push(v);
                if let Some(r) = r.strip_prefix(',') {
                    if let Some(r) = r.strip_prefix(')') {
                        rest = r;
                        break;
                    }
                    rest = r;
                } else {
                    rest = r.strip_prefix(')')?;
                    break;
                }
            }
        }
        let v = match name {
            "all" if ops.contains(&Tri::False) => Tri::False,
            "all" if ops.iter().all(|o| *o == Tri::True) => Tri::True,
            "all" => Tri::Unknown,
            "any" if ops.contains(&Tri::True) => Tri::True,
            "any" if ops.iter().all(|o| *o == Tri::False) => Tri::False,
            "any" => Tri::Unknown,
            "not" => match ops.as_slice() {
                [Tri::True] => Tri::False,
                [Tri::False] => Tri::True,
                [Tri::Unknown] => Tri::Unknown,
                _ => return None,
            },
            _ => return None,
        };
        return Some((v, rest));
    }
    if let Some(rest) = rest.strip_prefix('=') {
        let rest = rest.strip_prefix('"')?;
        let close = rest.find('"')?;
        return Some((Tri::Unknown, &rest[close + 1..]));
    }
    let v = if name == "test" {
        Tri::False
    } else {
        Tri::Unknown
    };
    Some((v, rest))
}

/// Whether the attribute `attr` (code text, literal contents blanked)
/// removes its target from a non-test build: a `cfg` predicate that is
/// FALSE when `test` is false. `cfg(all(test, ..))` is a gate;
/// `cfg(any(test, ..))` and `cfg(not(test))` are production.
fn is_test_gate(attr: &str) -> bool {
    let compact: String = attr.chars().filter(|c| !c.is_whitespace()).collect();
    let Some(inner) = compact
        .strip_prefix("#[cfg(")
        .and_then(|s| s.strip_suffix(")]"))
    else {
        return false;
    };
    matches!(cfg_pred(inner), Some((Tri::False, "")))
}

/// Byte length of the attribute starting `s` (`#[` .. its matching `]`),
/// or `None` when it continues past the end of `s`.
fn attr_len(s: &str) -> Option<usize> {
    let mut depth = 0i32;
    for (i, c) in s.char_indices() {
        match c {
            '[' => depth += 1,
            ']' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i + 1);
                }
            }
            _ => {}
        }
    }
    None
}

/// An open `#[cfg(test)]` region.
#[derive(Clone, Copy, Debug)]
struct Region {
    /// First excluded line (the attribute run's first line).
    start: usize,
    /// The gated target's own line.
    item_line: usize,
    /// Brace depth at the attribute.
    depth: i32,
    /// Paren/bracket depth at the attribute.
    nest: i32,
    /// Indent of the gated target's line.
    indent: usize,
    /// The target's own block has opened.
    entered: bool,
    /// The target starts an item ([`is_item_start`]). Plan 126.1-95
    /// (R7-A-IN-03): an item's brace-less close is `;` only, never `,`, so a
    /// multi-line `where` clause (`    T: Clone,`) cannot end the region
    /// before the item's body opens.
    item: bool,
}

/// Every line of `source` as `(code, excluded)`: `code` is [`code_only`]'s
/// text, `excluded` is true inside a `#[cfg(test)]` region. The ONE region
/// state machine: [`payload_touching_sites`] and [`production_lines`] both
/// read it.
///
/// Region rule (plans 126.1-64 and 126.1-83; the rule the shared table
/// `crates/nono-cli/src/cfg_test_region_cases.txt` pins):
/// - a gate is an attribute whose `cfg` predicate is false in a non-test
///   build ([`is_test_gate`]), on one line or several;
/// - its target is the code after it on the same line, or on the next line
///   that is not blank, a comment or another attribute; an item OR a
///   statement (a gated statement is test-only code too). The attribute
///   lines belong to the region;
/// - braces and parens are counted over code with literal contents blanked
///   (R6-A-IN-01: `const OPEN: &str = "{";` opens nothing);
/// - a region whose depth ROSE at any point on a line has opened its block,
///   and closes when the depth is back at the attribute's; so a one-line
///   `fn hook() {}` opens and closes on its own line (R6-A-IN-01: the old
///   net-change rule left it open, and the next production fn was skipped
///   whole);
/// - a region that never opened a block closes at the first line ending in
///   `;` or `,` with braces and parens back at the attribute's depth
///   (`use`, `const X: T = ..;`, `mod m;`, a statement, a match arm). When
///   the target starts an item ([`is_item_start`]) only `;` closes it, never
///   `,` (plan 126.1-95, R7-A-IN-03: a multi-line `where` clause's
///   `    T: Clone,` closed a gated fn or impl before its body opened, and
///   the body was kept as production text);
/// - sibling-item invariant: a line inside an open region, at the target's
///   own indent and starting in plain code, that begins an item
///   ([`is_item_start`]) panics with "swallowed a sibling item".
///
/// # Panics
///
/// On the sibling invariant, on a region that runs out of its enclosing
/// scope, on a gate with no target, and if the source does not end in
/// plain code at brace and paren depth 0 with no region open (an
/// unterminated literal or comment, or unbalanced braces, would mean every
/// region decision is suspect).
fn classify(source: &str) -> Vec<(String, bool)> {
    let indent_of = |l: &str| l.len() - l.trim_start().len();
    let mut out: Vec<(String, bool)> = Vec::new();
    let mut lex = Lex::Code;
    let mut depth: i32 = 0;
    let mut nest: i32 = 0;
    let mut attr_buf: Option<String> = None;
    // (first line, depth, nest) of the current attribute run.
    let mut run: Option<(usize, i32, i32)> = None;
    // A gate whose target has not been seen yet.
    let mut pending: Option<(usize, i32, i32)> = None;
    let mut region: Option<Region> = None;

    for (idx, raw_line) in source.lines().enumerate() {
        let in_code = lex == Lex::Code;
        let code = code_only(raw_line, &mut lex);
        let trimmed = code.trim().to_string();
        out.push((code.clone(), false));

        let mut opened_here = false;
        if region.is_none() {
            let mut rest = match attr_buf.take() {
                Some(mut b) => {
                    b.push(' ');
                    b.push_str(&trimmed);
                    b
                }
                None => trimmed.clone(),
            };
            if rest.starts_with("#[") && run.is_none() {
                run = Some((idx, depth, nest));
            }
            while rest.starts_with("#[") {
                match attr_len(&rest) {
                    Some(n) => {
                        if is_test_gate(&rest[..n]) && pending.is_none() {
                            pending = run;
                        }
                        rest = rest[n..].trim_start().to_string();
                    }
                    None => {
                        attr_buf = Some(rest.clone());
                        break;
                    }
                }
            }
            if attr_buf.is_none() && !rest.is_empty() {
                if let Some((start, d, n)) = pending.take() {
                    assert!(
                        !rest.starts_with(['\x7d', ')', ']']),
                        "classify: the #[cfg(test)] at line {} has no target",
                        start + 1
                    );
                    region = Some(Region {
                        start,
                        item_line: idx,
                        depth: d,
                        nest: n,
                        indent: indent_of(raw_line),
                        entered: false,
                        item: is_item_start(&rest),
                    });
                    opened_here = true;
                }
                run = None;
            }
        }

        let mut max_depth = depth;
        for ch in code.chars() {
            match ch {
                '{' => {
                    depth += 1;
                    max_depth = max_depth.max(depth);
                }
                '}' => depth -= 1,
                '(' | '[' => nest += 1,
                ')' | ']' => nest -= 1,
                _ => {}
            }
        }

        if let Some(mut r) = region.take() {
            if !opened_here && in_code && indent_of(raw_line) == r.indent && is_item_start(&trimmed)
            {
                panic!(
                    "classify: the #[cfg(test)] region of line {} swallowed a sibling item at \
                     its own indent on line {}",
                    r.item_line + 1,
                    idx + 1
                );
            }
            let from = if opened_here { r.start } else { idx };
            for line in &mut out[from..=idx] {
                line.1 = true;
            }
            if max_depth > r.depth {
                r.entered = true;
            }
            let closes = (r.entered && depth <= r.depth)
                || (!r.entered
                    && depth == r.depth
                    && nest == r.nest
                    && (trimmed.ends_with(';') || (!r.item && trimmed.ends_with(','))));
            assert!(
                closes || depth >= r.depth,
                "classify: the #[cfg(test)] target at line {} ran out of its enclosing scope",
                r.item_line + 1
            );
            if !closes {
                region = Some(r);
            }
        }
    }

    assert!(
        lex == Lex::Code
            && depth == 0
            && nest == 0
            && region.is_none()
            && pending.is_none()
            && attr_buf.is_none(),
        "payload_touching_sites: source ended inside {lex:?} at brace depth {depth}, \
         paren depth {nest} (region open: {}, gate pending: {}) -- the lexer is out of step \
         with this source, so its #[cfg(test)] regions cannot be trusted",
        region.is_some(),
        pending.is_some()
    );
    out
}

/// The production text of `source` as the payload scan sees it: the code
/// ([`code_only`]) of every line outside a `#[cfg(test)]` region, from the
/// same state machine [`payload_touching_sites`] uses ([`classify`]).
fn production_lines(source: &str) -> String {
    let mut text = String::new();
    for (code, excluded) in classify(source) {
        if !excluded {
            text.push_str(&code);
            text.push('\n');
        }
    }
    text
}

/// `s` with every whitespace character removed.
fn collapse_ws(s: &str) -> String {
    s.chars().filter(|c| !c.is_whitespace()).collect()
}

/// Byte offsets, in whitespace-collapsed code, of every turbofish `::<P>()`
/// whose path `P`'s last segment is exactly `Value` (plan 126.1-95,
/// R7-A-IN-02): `::<Value>()`, `::<serde_json::Value>()`,
/// `::<serde_json::value::Value>()`. A segment rule, not a suffix rule, so
/// `::<HeaderValue>()` is not a site.
fn value_turbofish_starts(collapsed: &str) -> Vec<usize> {
    let mut out = Vec::new();
    for (at, _) in collapsed.match_indices("::<") {
        let rest = &collapsed[at + 3..];
        let path_len = rest
            .find(|c: char| !(is_ident_char(c) || c == ':'))
            .unwrap_or(rest.len());
        let path = &rest[..path_len];
        let last = path.rsplit("::").next().unwrap_or_default();
        if last == "Value" && rest[path_len..].starts_with(">()") {
            out.push(at);
        }
    }
    out
}

/// Byte offset in `code` of a word-bounded `use` that begins a
/// `use serde_json` path (any spacing, any visibility before it).
fn use_serde_json_start(code: &str) -> Option<usize> {
    for (at, _) in code.match_indices("use") {
        let before = code[..at].chars().next_back();
        if before.is_some_and(is_ident_char) {
            continue;
        }
        let rest = &code[at + 3..];
        if !rest.starts_with(char::is_whitespace) {
            continue;
        }
        let path = rest.trim_start();
        if let Some(after) = path.strip_prefix("serde_json") {
            if !after.chars().next().is_some_and(is_ident_char) {
                return Some(at);
            }
        }
    }
    None
}

/// Does the joined `use serde_json..` statement `stmt` (without its `;`)
/// import a function in the class (plan 126.1-95, R7-A-IN-01)? Either an
/// [`IMPORTABLE_FNS`] name, word-bounded, or a glob: a `*` anywhere in a
/// `use serde_json` statement (`serde_json::*`, `serde_json::de::*`,
/// `serde_json::ser::*`, a glob inside a group) imports every function the
/// class names. Conservative: a glob of a module that exports none of them
/// is still reported, which can only add a site, and an unknown site fails
/// the [`KNOWN_SITES`] comparison loudly.
fn imports_a_class_fn(stmt: &str) -> bool {
    stmt.contains('*')
        || IMPORTABLE_FNS.iter().any(|f| {
            stmt.match_indices(f).any(|(i, _)| {
                let before = stmt[..i].chars().next_back();
                let after = stmt[i + f.len()..].chars().next();
                !before.is_some_and(is_ident_char) && !after.is_some_and(is_ident_char)
            })
        })
}

/// Discovers every payload-touching call site in `source`, outside
/// `#[cfg(test)]` regions ([`classify`]), returning `(enclosing_fn_name,
/// 1-based line_no, call_kind)` triples. The enclosing `fn` is the most
/// recently seen `fn` on any line.
///
/// # Panics
///
/// Panics if `source` contains zero `"fn "` occurrences anywhere (the
/// discovery-failure floor `panics_loudly_when_fed_a_function_free_source`
/// proves), if a call pattern is matched before any enclosing `fn` has been
/// tracked, and on every [`classify`] panic.
fn payload_touching_sites(source: &str) -> Vec<(String, usize, &'static str)> {
    if !source.contains("fn ") {
        panic!(
            "payload_touching_sites: scanned source contains zero \"fn \" occurrences \
             -- discovery failure floor tripped, refusing to silently return an empty result"
        );
    }

    let mut sites = Vec::new();
    let mut current_fn: Option<String> = None;
    // Plan 126.1-95 (R7-A-IN-01): a `use serde_json..` statement being joined
    // across lines up to its `;`: (1-based start line, enclosing fn at the
    // start, joined code).
    let mut use_stmt: Option<(usize, Option<String>, String)> = None;

    for (idx, (code, inside_cfg_test)) in classify(source).into_iter().enumerate() {
        let line_no = idx + 1;

        if let Some(name) = extract_fn_name(&code) {
            current_fn = Some(name);
        }

        if !inside_cfg_test {
            // Plan 126.1-95 (R7-A-IN-02): calls are matched on the line with
            // ALL whitespace removed (the patterns hold none), so
            // `.parse::< Value >()` and `serde_json :: from_slice` are the same
            // site as their rustfmt spellings.
            let collapsed = collapse_ws(&code);
            let mut hits: Vec<(usize, &'static str)> = Vec::new();
            // One hit per start position: `serde_json::de::from_slice` is
            // found by its specific pattern, not again by the fallback.
            let mut starts: Vec<usize> = Vec::new();
            for (pattern, kind) in CALL_PATTERNS {
                for (at, _) in collapsed.match_indices(&collapse_ws(pattern)) {
                    if !starts.contains(&at) {
                        starts.push(at);
                        hits.push((line_no, kind));
                    }
                }
            }
            for at in value_turbofish_starts(&collapsed) {
                if !starts.contains(&at) {
                    starts.push(at);
                    hits.push((line_no, "parse::<Value>"));
                }
            }
            // R7-A-IN-01: the import rule reads the WHOLE `use` statement,
            // joined across lines, so rustfmt's multi-line group is seen.
            if use_stmt.is_none() {
                if let Some(at) = use_serde_json_start(&code) {
                    use_stmt = Some((line_no, current_fn.clone(), String::new()));
                    if let Some((_, _, text)) = use_stmt.as_mut() {
                        text.push_str(&code[at..]);
                    }
                }
            } else if let Some((_, _, text)) = use_stmt.as_mut() {
                text.push(' ');
                text.push_str(code.trim());
            }
            let finished = use_stmt
                .as_ref()
                .is_some_and(|(_, _, text)| text.contains(';'));
            if finished {
                if let Some((start, fn_at_start, text)) = use_stmt.take() {
                    let stmt = text.split(';').next().unwrap_or_default();
                    if imports_a_class_fn(stmt) {
                        sites.push((
                            fn_at_start.unwrap_or_else(|| "<module>".to_string()),
                            start,
                            "use_import",
                        ));
                    }
                }
            }
            for (at_line, kind) in hits {
                let fn_name = current_fn.clone().unwrap_or_else(|| {
                    panic!(
                        "payload_touching_sites: matched {kind} at line {at_line}                          with no enclosing `fn` tracked yet"
                    )
                });
                sites.push((fn_name, at_line, kind));
            }
        }
    }
    assert!(
        use_stmt.is_none(),
        "payload_touching_sites: a `use serde_json` statement opened at line {:?} never          reached its `;`",
        use_stmt.map(|(l, _, _)| l)
    );

    sites
}

/// The discovered-and-understood `(enclosing_fn_name, call_kind)` site
/// identities across [`SCANNED_FILES`], re-verified live against current
/// source in plan 126.1-64. This is comparison *data*, never the target the
/// scanner is told to look for (see the module doc-comment).
const KNOWN_SITES: &[(&str, &str)] = &[
    // `reverse.rs::relay_response_with_capture` -- re-serializes the
    // rewritten Phase 114 capture response (phantoms only after the
    // backstop). Its parse goes through `capture.rs::parse_json_zeroizing`.
    ("relay_response_with_capture", "to_vec"),
    // `reverse.rs::resolve_capture_request_body` -- resolves a minted
    // phantom back to its real captured token in the outbound request body.
    ("resolve_capture_request_body", "from_slice"),
    // `capture.rs::parse_json_zeroizing` -- the one parse of a
    // token-bearing response body (the capture relay and the OAuth2 /
    // jwt-bearer token response), through the streaming deserializer
    // (plan 126.1-63, R5-A-WR-01; in the class since plan 126.1-64).
    ("parse_json_zeroizing", "Deserializer::from_slice"),
    // `capture.rs::write_json` -- the one write behind
    // `json_to_vec_zeroizing`, the resolved request body's re-serialization
    // (R4-A-WR-03, plan 126.1-49).
    ("write_json", "to_writer"),
    // `capture.rs::jwt_shaped_phantom` -- a benign JWT-claim-payload
    // construction, NOT a request/response body rewrite. RESEARCH.md's
    // class-defining property explicitly excludes "a JWT claim payload"
    // from BOUND-01's per-path payload-touching scope; kept in this list
    // for scan accuracy rather than silently dropped.
    ("jwt_shaped_phantom", "to_vec"),
    // `agent_key.rs::parse_mint` -- the agent-key mint response, parsed
    // straight into a `Wire` whose key field deserializes into
    // `Zeroizing<String>` (A-WR-03). Not a relayed body: the proxy's own
    // request to the key service.
    ("parse_mint", "from_slice"),
];

/// Scans every file in [`SCANNED_FILES`] and returns the sorted
/// `(enclosing_fn_name, call_kind)` list -- shared by the positive test and
/// the perturbation proof so both exercise the exact same real-source scan.
fn discovered_real_sites() -> Vec<(String, &'static str)> {
    let mut discovered: Vec<(String, &'static str)> = SCANNED_FILES
        .iter()
        .flat_map(|f| payload_touching_sites(&read_source(f)))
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
        "scan found zero payload-touching sites across the scanned files \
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
\x7d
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
    // KNOWN_SITES.len() + 1.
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
    // containing exactly one known call shape -- proves the scanner
    // matches by call-pattern SHAPE, not by memorizing today's real
    // function names or text.
    let synthetic = "\
fn one_alpha(body: &[u8]) -> serde_json::Value {
    serde_json::from_slice(body).unwrap_or_default()
\x7d

fn two_beta(v: &serde_json::Value) -> Vec<u8> {
    serde_json::to_vec(v).unwrap_or_default()
\x7d

fn three_gamma(body: &[u8]) -> serde_json::Value {
    serde_json::from_slice(body).unwrap_or_default()
\x7d

fn four_delta(v: &serde_json::Value) -> Vec<u8> {
    serde_json::to_vec(v).unwrap_or_default()
\x7d

fn five_epsilon(claim: &str) -> Vec<u8> {
    let payload = serde_json::json!({ \"claim\": claim \x7d);
    serde_json::to_vec(&payload).unwrap_or_default()
\x7d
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

/// R5-A-IN-03: a statement-level `#[cfg(test)]` inside a production
/// function hides only its own statement. Both shapes that desynced the old
/// brace-depth rule are covered: the bare statement before more code at the
/// same depth (the `zeroize_json_strings` shape) and the bare statement
/// before a `\x7d else \x7b` line (the plan 126.1-63 `visit_map` shape). So
/// is a `#[cfg(test)]` on a match arm, whose target ends in `,`: its region
/// closes there and does not swallow the next arm. A site after each is
/// discovered.
#[test]
fn statement_level_cfg_test_hides_no_site() {
    let synthetic = "\
fn production_walk(v: &mut Value, body: &[u8]) {
    #[cfg(test)]
    HOOK.with(|c| c.set(c.get() + 1));
    let a: Value = serde_json::from_slice(body).unwrap_or_default();
    if a.is_null() {
        #[cfg(test)]
        bump();
    \x7d else {
        let b = serde_json::to_vec(&a).unwrap_or_default();
    \x7d
    let c = match a {
        #[cfg(test)]
        Value::Null => Vec::new(),
        other => serde_json::to_vec(&other).unwrap_or_default(),
    \x7d;
\x7d
";
    let sites = payload_touching_sites(synthetic);
    let kinds: Vec<(&str, &str)> = sites.iter().map(|(f, _, k)| (f.as_str(), *k)).collect();
    assert_eq!(
        kinds,
        vec![
            ("production_walk", "from_slice"),
            ("production_walk", "to_vec"),
            ("production_walk", "to_vec")
        ],
        "a statement-level #[cfg(test)] must hide nothing: {sites:?}"
    );
}

/// The item-level rule still excludes exactly the test item: a test
/// `mod`, a test `fn`, a `thread_local!` block, a one-line `use` and a
/// multi-line brace-less `const`, each followed by a production site that
/// must be found.
#[test]
fn item_level_cfg_test_regions_exclude_only_their_item() {
    let synthetic = "\
#[cfg(test)]
use serde_json::Value as TestValue;
fn after_use(b: &[u8]) -> Value {
    serde_json::from_slice(b).unwrap_or_default()
\x7d

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    fn t(b: &[u8]) {
        let _ = serde_json::from_slice::<Value>(b).unwrap();
    \x7d
\x7d
fn after_mod(v: &Value) -> Vec<u8> {
    serde_json::to_vec(v).unwrap_or_default()
\x7d

#[cfg(test)]
/// a doc comment between the attribute and the item
pub(crate) fn test_helper(b: &[u8]) -> Value {
    serde_json::from_str(std::str::from_utf8(b).unwrap()).unwrap()
\x7d
#[cfg(test)]
thread_local! {
    static HOOK: Cell<usize> = const { Cell::new(0) \x7d;
\x7d
#[cfg(test)]
const FIXTURES: [&str; 2] = [
    \"a\",
    \"b\",
];
fn after_const(v: &Value) -> String {
    serde_json::to_string(v).unwrap_or_default()
\x7d
";
    let sites = payload_touching_sites(synthetic);
    let kinds: Vec<(&str, &str)> = sites.iter().map(|(f, _, k)| (f.as_str(), *k)).collect();
    assert_eq!(
        kinds,
        vec![
            ("after_use", "from_slice"),
            ("after_mod", "to_vec"),
            ("after_const", "to_string")
        ],
        "{sites:?}"
    );
}

/// Braces inside string, raw string and char literals and inside comments
/// do not move the brace depth, and a call pattern quoted in a comment or a
/// string is not a site. Without literal blanking, the unbalanced `\x7b`
/// in the first function would keep the following test module's region
/// open past its end and hide the last production site.
#[test]
fn literals_and_comments_neither_shift_regions_nor_add_sites() {
    let synthetic = "\
fn quoting(b: &[u8]) -> usize {
    let open = \"{{{\";
    let raw = r#\"{ \"k\": \"{\" \"#;
    let ch = '{';
    // a comment naming serde_json::from_slice and an open brace {
    /* a block comment: serde_json::to_vec { */
    let s = \"serde_json::from_str is only text here\";
    open.len() + raw.len() + s.len() + ch.len_utf8() + b.len()
\x7d
#[cfg(test)]
mod tests {
    fn t(b: &[u8]) {
        let _ = serde_json::from_slice::<Value>(b);
    \x7d
\x7d
fn last_production(b: &[u8]) -> Value {
    serde_json::from_slice(b).unwrap_or_default()
\x7d
";
    let sites = payload_touching_sites(synthetic);
    let kinds: Vec<(&str, &str)> = sites.iter().map(|(f, _, k)| (f.as_str(), *k)).collect();
    assert_eq!(kinds, vec![("last_production", "from_slice")], "{sites:?}");
}

/// The streaming `Deserializer::from_*` forms are in the class (the plan
/// 126.1-63 site's shape), with or without the `serde_json::` prefix, and a
/// `use serde_json::` import of a class function is itself reported.
#[test]
fn deserializer_forms_and_function_imports_are_in_the_class() {
    let synthetic = "\
use serde_json::{from_slice, Value};
use serde_json::Deserializer;
fn streaming_a(b: &[u8]) {
    let mut de = serde_json::Deserializer::from_slice(b);
\x7d
fn streaming_b(s: &str) {
    let mut de = Deserializer::from_str(s);
\x7d
fn streaming_c(r: impl std::io::Read) {
    let mut de = serde_json::Deserializer::from_reader(r);
\x7d
fn plain_reader(r: impl std::io::Read) -> Value {
    serde_json::from_reader(r).unwrap_or_default()
\x7d
";
    let sites = payload_touching_sites(synthetic);
    let kinds: Vec<(&str, &str)> = sites.iter().map(|(f, _, k)| (f.as_str(), *k)).collect();
    assert_eq!(
        kinds,
        vec![
            ("<module>", "use_import"),
            ("streaming_a", "Deserializer::from_slice"),
            ("streaming_b", "Deserializer::from_str"),
            ("streaming_c", "Deserializer::from_reader"),
            ("plain_reader", "from_reader"),
        ],
        "{sites:?}"
    );
}

/// R6-A-IN-02: each module-path and trait spelling in the class is a site,
/// one fn per spelling, under the label of its unqualified twin. A fn that
/// only `Display`s a `Value` is not (outside the lexical class, stated in
/// the module doc).
#[test]
fn payload_scan_module_path_spellings() {
    let synthetic = "\
use serde_json::de;
fn de_slice(b: &[u8]) -> Value {
    serde_json::de::from_slice(b).unwrap_or_default()
\x7d
fn de_str(s: &str) -> Value {
    serde_json::de::from_str(s).unwrap_or_default()
\x7d
fn ser_vec(v: &Value) -> Vec<u8> {
    serde_json::ser::to_vec(&v).unwrap_or_default()
\x7d
fn ser_writer(w: &mut Vec<u8>, v: &Value) {
    serde_json::ser::to_writer(w, &v).unwrap_or_default()
\x7d
fn parse_turbofish(s: &str) -> Value {
    s.parse::<Value>().unwrap_or_default()
\x7d
fn parse_turbofish_qualified(s: &str) -> Value {
    s.parse::<serde_json::Value>().unwrap_or_default()
\x7d
fn from_str_trait(s: &str) -> Value {
    Value::from_str(s).unwrap_or_default()
\x7d
fn streaming_deserialize(b: &[u8]) -> Value {
    Value::deserialize(&mut serde_json::Deserializer::from_slice(b)).unwrap_or_default()
\x7d
fn streaming_new(r: serde_json::de::IoRead<std::io::Empty>) -> Value {
    Value::deserialize(&mut Deserializer::new(r)).unwrap_or_default()
\x7d
fn display_only(v: &Value) -> String {
    v.to_string()
\x7d
";
    let sites = payload_touching_sites(synthetic);
    let kinds: Vec<(&str, &str)> = sites.iter().map(|(f, _, k)| (f.as_str(), *k)).collect();
    assert_eq!(
        kinds,
        vec![
            ("<module>", "use_import"),
            ("de_slice", "from_slice"),
            ("de_str", "from_str"),
            ("ser_vec", "to_vec"),
            ("ser_writer", "to_writer"),
            ("parse_turbofish", "parse::<Value>"),
            ("parse_turbofish_qualified", "parse::<Value>"),
            ("from_str_trait", "Value::from_str"),
            ("streaming_deserialize", "Deserializer::from_slice"),
            ("streaming_new", "Deserializer::new"),
        ],
        "{sites:?}"
    );
}

/// The `(fn, kind)` pairs [`payload_touching_sites`] finds in `src`.
fn site_kinds(src: &str) -> Vec<(String, &'static str)> {
    payload_touching_sites(src)
        .into_iter()
        .map(|(f, _, k)| (f, k))
        .collect()
}

/// Plan 126.1-95 (R7-A-IN-01): rustfmt's multi-line `use` group is joined
/// before the import rule runs, so the bare call it enables is reported
/// through its import, at the statement's first line.
#[test]
fn payload_scan_multiline_use_group() {
    let synthetic = "\
use serde_json::{
    from_slice, Value,
\x7d;
fn f(b: &[u8]) { let _ = from_slice::<X>(b); \x7d
";
    let sites = payload_touching_sites(synthetic);
    assert_eq!(
        sites,
        vec![("<module>".to_string(), 1, "use_import")],
        "{sites:?}"
    );
}

/// Plan 126.1-95 (R7-A-IN-01): a glob of `serde_json`, `serde_json::de` or
/// `serde_json::ser` imports every class function, so it is reported.
#[test]
fn payload_scan_glob_use() {
    for glob in [
        "use serde_json::*;",
        "use serde_json::de::*;",
        "use serde_json::ser::*;",
        "use serde_json::{de::*, Value};",
    ] {
        let synthetic = format!(
            "{glob}\nfn bare(b: &[u8]) -> Value {{\n    from_slice(b).unwrap_or_default()\n}}\n"
        );
        assert_eq!(
            site_kinds(&synthetic),
            vec![("<module>".to_string(), "use_import")],
            "{glob}"
        );
    }
}

/// Plan 126.1-95 (R7-A-IN-02): calls are matched with whitespace removed,
/// a turbofish into any path whose last segment is `Value` is a parse, and
/// the UFCS `FromStr` spelling is a `Value::from_str`.
#[test]
fn payload_scan_spaced_spellings() {
    let synthetic = "\
fn spaced_turbofish(s: &str) -> Value {
    s.parse::< Value >().unwrap_or_default()
\x7d
fn deep_path_turbofish(s: &str) -> Value {
    s.parse::<serde_json::value::Value>().unwrap_or_default()
\x7d
fn ufcs_short(s: &str) -> Value {
    <Value as FromStr>::from_str(s).unwrap_or_default()
\x7d
fn ufcs_long(s: &str) -> Value {
    <serde_json::Value as std::str::FromStr>::from_str(s).unwrap_or_default()
\x7d
fn spaced_path(b: &[u8]) -> Value {
    serde_json :: from_slice(b).unwrap_or_default()
\x7d
";
    let kinds = site_kinds(synthetic);
    let expect: Vec<(String, &str)> = [
        ("spaced_turbofish", "parse::<Value>"),
        ("deep_path_turbofish", "parse::<Value>"),
        ("ufcs_short", "Value::from_str"),
        ("ufcs_long", "Value::from_str"),
        ("spaced_path", "from_slice"),
    ]
    .iter()
    .map(|(f, k)| ((*f).to_string(), *k))
    .collect();
    assert_eq!(kinds, expect);
}

/// Plan 126.1-95: the widened rules add no site for what was never in the
/// class: a `Value` import with no function, a `Display` of a `Value`, a
/// turbofish into a type that merely ends in `Value`, and spaced spellings
/// inside a comment or a string.
#[test]
fn payload_scan_negatives_unchanged() {
    let synthetic = "\
use serde_json::Value;
use serde_json::{
    Map, Value as V,
\x7d;
fn display_only(v: &Value) -> String {
    v.to_string()
\x7d
fn header(s: &str) -> http::HeaderValue {
    // serde_json :: from_slice(b) and .parse::< Value >()
    let _ = \"serde_json :: from_slice( <Value as FromStr>::from_str(\";
    s.parse::<HeaderValue>().unwrap()
\x7d
";
    let sites = payload_touching_sites(synthetic);
    assert!(sites.is_empty(), "{sites:?}");
}

/// The shared case table, read at test time (never `include_str!`: this
/// crate is published, and a packaged copy has no sibling `nono-cli`).
/// A missing file panics with its path (plan 126.1-81's
/// `compare_forms_parity` precedent), never a vacuous pass.
fn read_case_table_at(path: &std::path::Path) -> String {
    std::fs::read_to_string(path).unwrap_or_else(|e| {
        panic!(
            "{}: the shared cfg-test case table is missing ({e}); the payload scan's \
             region tests need the workspace checkout",
            path.display()
        )
    })
}

/// One case of the shared table: `(name, source, present, absent)`.
type RegionCase = (String, String, Vec<String>, Vec<String>);

/// Parses the shared table (format in its header).
fn parse_region_cases(text: &str) -> Vec<RegionCase> {
    assert!(!text.contains('\r'), "the case table must be LF-only");
    let mut cases: Vec<RegionCase> = Vec::new();
    let mut directives = false;
    for line in text.lines() {
        if let Some(name) = line.strip_prefix("=== case ") {
            cases.push((name.trim().to_string(), String::new(), vec![], vec![]));
            directives = false;
            continue;
        }
        let Some(case) = cases.last_mut() else {
            continue;
        };
        if let Some(d) = line.strip_prefix("--- ") {
            let (key, list) = d
                .split_once(':')
                .unwrap_or_else(|| panic!("case {}: malformed directive {line}", case.0));
            let syms: Vec<String> = list
                .split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect();
            match key {
                "present" => case.2 = syms,
                "absent" => case.3 = syms,
                other => panic!("case {}: unknown directive {other}", case.0),
            }
            directives = true;
        } else if !directives {
            case.1.push_str(line);
            case.1.push('\n');
        } else {
            assert!(
                line.trim().is_empty(),
                "case {}: stray line after the directives: {line}",
                case.0
            );
        }
    }
    for case in &cases {
        assert!(!case.1.trim().is_empty(), "case {} has no source", case.0);
    }
    cases
}

/// Plan 126.1-83 (R6-A-IN-01): the region rule, run over every case of the
/// shared table through [`production_lines`] (the same state machine the
/// site scan uses), keeps every present symbol and drops every absent one.
/// "No misclassification" semantics: several cases have no gated region.
#[test]
fn payload_scan_passes_case_table() {
    let path = manifest_dir()
        .join("..")
        .join("nono-cli")
        .join("src")
        .join("cfg_test_region_cases.txt");
    let cases = parse_region_cases(&read_case_table_at(&path));
    assert!(cases.len() >= 29, "only {} cases", cases.len());
    for (name, src, present, absent) in &cases {
        let prod = production_lines(src);
        for p in present {
            assert!(
                prod.contains(p.as_str()),
                "case {name}: present symbol {p} is missing from the production text:\n{prod}"
            );
        }
        for a in absent {
            assert!(
                !prod.contains(a.as_str()),
                "case {name}: absent symbol {a} is in the production text:\n{prod}"
            );
        }
    }
    println!("payload_scan_passes_case_table: {} cases", cases.len());
}

/// A missing case table fails loudly with its path.
#[test]
#[should_panic(expected = "the shared cfg-test case table is missing")]
fn payload_case_table_missing_fails_loudly() {
    let _ = read_case_table_at(std::path::Path::new(
        "no_such_dir/cfg_test_region_cases.txt",
    ));
}

/// R6-A-IN-01, the review's fixture: a one-line braced gated fn closes on
/// its own line, so the next production fn's site is found.
#[test]
fn payload_scan_one_line_braced_item() {
    let synthetic = "\
#[cfg(test)]
fn hook() {\x7d
fn after(b: &[u8]) -> Value {
    serde_json::from_slice(b).unwrap_or_default()
\x7d
";
    let sites = payload_touching_sites(synthetic);
    let kinds: Vec<(&str, &str)> = sites.iter().map(|(f, _, k)| (f.as_str(), *k)).collect();
    assert_eq!(kinds, vec![("after", "from_slice")], "{sites:?}");
}

/// The sibling-item invariant fires: a gated fn whose body closer is not at
/// its own indent runs past the next item at that indent.
#[test]
#[should_panic(expected = "swallowed a sibling item")]
fn payload_scan_sibling_invariant_fires() {
    let synthetic = "\
#[cfg(test)]
fn gated() {
fn sibling(b: &[u8]) -> Value { serde_json::from_slice(b).unwrap_or_default() \x7d
  \x7d
";
    let _ = payload_touching_sites(synthetic);
}

/// The `cfg` predicate rule: false-without-test is a gate.
#[test]
fn payload_is_test_gate_follows_cfg_truth() {
    for gate in [
        "#[cfg(test)]",
        "#[cfg( test )]",
        "#[cfg(all(test, target_os = \"\"))]",
        "#[cfg(any(all(test, unix), all(test, windows)))]",
    ] {
        assert!(is_test_gate(gate), "{gate} must be a gate");
    }
    for prod in [
        "#[cfg(not(test))]",
        "#[cfg(any(test, feature = \"\"))]",
        "#[cfg(target_os = \"\")]",
        "#[cfg(all(test)",
        "#[cfg_attr(test, allow(x))]",
    ] {
        assert!(!is_test_gate(prod), "{prod} must not be a gate");
    }
}

/// The scan covers the five files, and each is read and holds production
/// code (a missing or emptied file would otherwise scan as "no sites").
#[test]
fn scanned_file_set_is_the_five_credential_json_files() {
    let mut names: Vec<&str> = SCANNED_FILES.to_vec();
    names.sort_unstable();
    assert_eq!(
        names,
        vec![
            "agent_key.rs",
            "auth.rs",
            "capture.rs",
            "oauth2.rs",
            "reverse.rs"
        ]
    );
    for f in SCANNED_FILES {
        let src = read_source(f);
        assert!(
            src.lines().count() > 50 && src.contains("fn "),
            "{f}: nothing to scan"
        );
        // Each file lexes cleanly to depth 0 (the scanner asserts it).
        let _ = payload_touching_sites(&src);
    }
}
