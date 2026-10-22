//! D-05 / REQ-END-18: every `EnforcementReceipt` construction site must use
//! `RECEIPT_SCHEMA_VERSION`, unless it carries the `SCHEMA1-COMPAT-FIXTURE`
//! marker. The scan walks EVERY `.rs` file under `crates/` (it names no
//! producer function), so a new producer cannot stay on a literal schema
//! silently. `scan_source` is the one pure function used by the tree walk and
//! by the synthetic perturbation / converse tests.

use std::path::{Path, PathBuf};

const WINDOW: usize = 20;
const MARKER: &str = "SCHEMA1-COMPAT-FIXTURE";

#[derive(Debug)]
struct Violation {
    line: usize,
}

/// Returns (construction_sites_found, violations) for one source string.
fn scan_source(src: &str) -> (usize, Vec<Violation>) {
    let lines: Vec<&str> = src.lines().collect();
    let mut sites = 0;
    let mut violations = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        let t = line.trim_start();
        if t.starts_with("//") || t.starts_with("pub struct") || t.starts_with("struct ") {
            continue;
        }
        let Some(pos) = line.find("EnforcementReceipt {") else {
            continue;
        };
        let before = &line[..pos];
        // Construction only: `= EnforcementReceipt {`, `nono::EnforcementReceipt {`
        // as an expression start, or a bare tail expression. Exclude impl
        // headers, type positions and `-> ... EnforcementReceipt {` fn bodies.
        let b = before.trim_end();
        if b.contains("impl") || b.contains("->") || b.contains("struct") {
            continue;
        }
        sites += 1;
        // Marker may sit in the 20 lines before or after the site.
        let lo = i.saturating_sub(WINDOW);
        let hi = (i + WINDOW + 1).min(lines.len());
        if lines[lo..hi].iter().any(|l| l.contains(MARKER)) {
            continue;
        }
        let end = (i + WINDOW + 1).min(lines.len());
        if !lines[i..end]
            .iter()
            .any(|l| l.contains("RECEIPT_SCHEMA_VERSION"))
        {
            violations.push(Violation { line: i + 1 });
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
