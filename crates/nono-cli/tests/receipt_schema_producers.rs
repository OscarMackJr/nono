//! D-05 / REQ-END-18: every `EnforcementReceipt` construction site must use
//! `RECEIPT_SCHEMA_VERSION`, unless it carries the `SCHEMA1-COMPAT-FIXTURE`
//! marker. The scan walks EVERY `.rs` file under `crates/` (it names no
//! producer function), so a new producer cannot stay on a literal schema
//! silently. `scan_source` is the one pure function used by the tree walk and
//! by the synthetic perturbation / converse tests.

use std::path::{Path, PathBuf};

/// The marker may sit this many lines before or after a construction site.
const WINDOW: usize = 20;
const MARKER: &str = "SCHEMA1-COMPAT-FIXTURE";

#[derive(Debug)]
struct Violation {
    line: usize,
}

fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

/// Byte offsets of every whole-word occurrence of `word` in `src`.
fn word_positions(src: &str, word: &str) -> Vec<usize> {
    let bytes = src.as_bytes();
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(rel) = src[from..].find(word) {
        let pos = from + rel;
        let end = pos + word.len();
        let before_ok = pos == 0 || !is_ident_byte(bytes[pos - 1]);
        let after_ok = end >= bytes.len() || !is_ident_byte(bytes[end]);
        if before_ok && after_ok {
            out.push(pos);
        }
        from = end;
    }
    out
}

/// Offset of the `{` that follows `end` after any run of whitespace (spaces,
/// tabs, newlines). `None` when something else follows.
fn open_brace_after(src: &str, end: usize) -> Option<usize> {
    let rest = &src[end..];
    let trimmed = rest.trim_start();
    if trimmed.starts_with('{') {
        Some(end + (rest.len() - trimmed.len()))
    } else {
        None
    }
}

/// Offset one past the `}` matching the `{` at `open`; end of source when
/// unbalanced (fail toward scanning more text, never less).
fn matching_close(src: &str, open: usize) -> usize {
    let mut depth = 0usize;
    for (i, b) in src.as_bytes().iter().enumerate().skip(open) {
        match b {
            b'{' => depth += 1,
            b'}' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return i + 1;
                }
            }
            _ => {}
        }
    }
    src.len()
}

/// Self type named by an `impl` header line (`impl X {`, `impl<T> X<T> {`,
/// `impl Tr for X {`).
fn impl_self_type(header: &str) -> &str {
    let after_for = header.rsplit_once(" for ").map_or(header, |(_, t)| t);
    let after_for = after_for.trim_start_matches("impl").trim_start();
    let after_generics = if after_for.starts_with('<') {
        after_for.split_once('>').map_or(after_for, |(_, t)| t)
    } else {
        after_for
    };
    after_generics
        .trim_start()
        .split(|c: char| c.is_whitespace() || c == '<' || c == '{')
        .next()
        .unwrap_or("")
}

/// Does a `Self` at `pos` stand for `EnforcementReceipt`? Approximation: the
/// nearest preceding `impl` header names it as the self type.
fn self_is_receipt(src: &str, pos: usize) -> bool {
    src[..pos]
        .lines()
        .rev()
        .map(str::trim_start)
        .find(|l| l.starts_with("impl ") || l.starts_with("impl<"))
        .is_some_and(|h| impl_self_type(h) == "EnforcementReceipt")
}

/// Returns (construction_sites_found, violations) for one source string.
///
/// A site is `EnforcementReceipt` (or `Self` inside an `impl EnforcementReceipt`)
/// followed, after any whitespace including newlines, by `{`, outside comments,
/// impl headers, `struct` declarations and `-> T {` fn bodies. The construction
/// body (up to the matching brace) must mention `RECEIPT_SCHEMA_VERSION`; the
/// marker opt-out is unchanged.
fn scan_source(src: &str) -> (usize, Vec<Violation>) {
    let lines: Vec<&str> = src.lines().collect();
    let mut candidates: Vec<(usize, usize)> = word_positions(src, "EnforcementReceipt")
        .into_iter()
        .map(|p| (p, "EnforcementReceipt".len()))
        .collect();
    candidates.extend(
        word_positions(src, "Self")
            .into_iter()
            .filter(|&p| self_is_receipt(src, p))
            .map(|p| (p, "Self".len())),
    );
    candidates.sort_unstable();
    let mut sites = 0;
    let mut violations = Vec::new();
    for (pos, word_len) in candidates {
        let Some(open) = open_brace_after(src, pos + word_len) else {
            continue;
        };
        let line_start = src[..pos].rfind('\n').map_or(0, |n| n + 1);
        let before = src[line_start..pos].trim_end();
        let t = src[line_start..].trim_start();
        if t.starts_with("//") || t.starts_with("pub struct") || t.starts_with("struct ") {
            continue;
        }
        // Construction only: exclude impl headers, type positions and
        // `-> ... EnforcementReceipt {` fn bodies.
        if before.contains("impl") || before.contains("->") || before.contains("struct") {
            continue;
        }
        sites += 1;
        let line = src[..pos].matches('\n').count();
        let lo = line.saturating_sub(WINDOW);
        let hi = (line + WINDOW + 1).min(lines.len());
        if lines[lo..hi].iter().any(|l| l.contains(MARKER)) {
            continue;
        }
        let close = matching_close(src, open);
        if !src[open..close].contains("RECEIPT_SCHEMA_VERSION") {
            violations.push(Violation { line: line + 1 });
        }
    }
    (sites, violations)
}

fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            if p.file_name().is_some_and(|n| n == "target") {
                continue;
            }
            walk(&p, out);
        } else if p.extension().is_some_and(|x| x == "rs") {
            out.push(p);
        }
    }
}

#[test]
fn every_receipt_construction_uses_the_schema_constant() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..");
    let mut files = Vec::new();
    walk(&root, &mut files);
    // This file's own synthetic sources are exempt.
    let me = PathBuf::from(file!());
    let mut total_sites = 0;
    let mut bad = Vec::new();
    for f in files {
        if f.file_name() == me.file_name() {
            continue;
        }
        let Ok(src) = std::fs::read_to_string(&f) else {
            continue;
        };
        let (n, v) = scan_source(&src);
        total_sites += n;
        for x in v {
            bad.push(format!("{}:{}", f.display(), x.line));
        }
    }
    assert!(
        total_sites >= 3,
        "discovery guard: scan found only {total_sites} construction sites; it has gone blind"
    );
    assert!(
        bad.is_empty(),
        "receipt producers on a literal schema: {bad:?}"
    );
}

#[test]
fn perturbation_literal_schema_is_flagged() {
    let src = "fn f() {\n    let r = nono::EnforcementReceipt {\n        schema_version: 1,\n        pid: 1,\n    };\n}\n";
    let (n, v) = scan_source(src);
    assert_eq!(n, 1);
    assert_eq!(v.len(), 1);
}

#[test]
fn converse_constant_schema_passes() {
    let src = "fn f() {\n    let r = nono::EnforcementReceipt {\n        schema_version: nono::RECEIPT_SCHEMA_VERSION,\n    };\n}\n";
    let (n, v) = scan_source(src);
    assert_eq!(n, 1);
    assert!(v.is_empty());
}

#[test]
fn compat_marker_exempts_a_literal_fixture() {
    let src =
        "// SCHEMA1-COMPAT-FIXTURE\nlet r = EnforcementReceipt {\n    schema_version: 1,\n};\n";
    let (n, v) = scan_source(src);
    assert_eq!(n, 1);
    assert!(v.is_empty());
}

#[test]
fn type_positions_are_not_construction_sites() {
    let src = "pub struct EnforcementReceipt {\n    a: u8,\n}\nfn g() -> nono::EnforcementReceipt {\n    todo()\n}\nimpl X for EnforcementReceipt {\n}\n";
    let (n, _) = scan_source(src);
    assert_eq!(n, 0);
}

/// B-IN-05: construction sites written across lines are still found, and the
/// constant must sit inside the construction body, not merely nearby.
#[test]
fn receipt_schema_producers_multiline_forms() {
    // `EnforcementReceipt` and `{` on different lines.
    let src = "fn f() {\n    let r = nono::EnforcementReceipt\n    {\n        schema_version: 1,\n    };\n}\n";
    let (n, v) = scan_source(src);
    assert_eq!((n, v.len()), (1, 1), "{src}");

    // `Self` and `{` on different lines, inside `impl EnforcementReceipt`.
    let src = "impl EnforcementReceipt {\n    fn n() -> Self {\n        Self\n        {\n            schema_version: 1,\n        }\n    }\n}\n";
    let (n, v) = scan_source(src);
    assert_eq!((n, v.len()), (1, 1), "{src}");

    // The same two forms with the constant present are clean.
    let src = "fn f() {\n    let r = nono::EnforcementReceipt\n    {\n        schema_version: nono::RECEIPT_SCHEMA_VERSION,\n    };\n}\n";
    let (n, v) = scan_source(src);
    assert_eq!((n, v.len()), (1, 0), "{src}");
    let src = "impl EnforcementReceipt {\n    fn n() -> Self {\n        Self\n        {\n            schema_version: RECEIPT_SCHEMA_VERSION,\n        }\n    }\n}\n";
    let (n, v) = scan_source(src);
    assert_eq!((n, v.len()), (1, 0), "{src}");

    // `Self {` in an impl of some other type is not a receipt site.
    let src = "impl Other {\n    fn n() -> Self {\n        Self {\n            schema_version: 1,\n        }\n    }\n}\n";
    let (n, _) = scan_source(src);
    assert_eq!(n, 0, "{src}");

    // A long construction body: the constant sits past the old 20-line window.
    let mut long = String::from("let r = EnforcementReceipt {\n");
    for i in 0..30 {
        long.push_str(&format!("    f{i}: {i},\n"));
    }
    long.push_str("    schema_version: RECEIPT_SCHEMA_VERSION,\n};\n");
    let (n, v) = scan_source(&long);
    assert_eq!(
        (n, v.len()),
        (1, 0),
        "a long body with the constant must pass"
    );

    // A literal schema with the constant used just AFTER the construction
    // (outside its body): the old window heuristic let this through.
    let src = "let r = EnforcementReceipt {\n    schema_version: 1,\n};\nlet v = RECEIPT_SCHEMA_VERSION;\n";
    let (n, v) = scan_source(src);
    assert_eq!(
        (n, v.len()),
        (1, 1),
        "the constant outside the body must not satisfy the scan"
    );
}
