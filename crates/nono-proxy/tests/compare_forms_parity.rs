//! R6-A-IN-03: the proxy and CLI constant-time structural guards forbid the
//! same short-circuiting compare forms, in the same order, on EVERY platform.
//!
//! The proxy list is `const FORBIDDEN` in `short_circuit_compare_forms`
//! (`src/credential.rs`); the CLI list is `const SHORT_CIRCUIT_FORMS` in
//! `crates/nono-cli/src/exec_strategy_windows/agent_session.rs`. The CLI
//! module is compiled only on Windows, so the old equality test there
//! (`forbidden_forms_equal_across_crates`) never ran on Linux or macOS. This
//! test lives in the cross-platform proxy crate and reads both files as text
//! from `CARGO_MANIFEST_DIR` at test time.
//!
//! It reads with `std::fs::read_to_string`, not `include_str!`, so a
//! packaged proxy crate without the sibling CLI source FAILS this one test
//! loudly (a panic naming the missing path) instead of failing to compile.
//! It never passes vacuously: a missing file, a missing or duplicated
//! declaration, an unterminated list, an empty list or a line that is not one
//! plain string each panic.
//!
//! Each list is parsed one plain string per line, between its declaration
//! line and the next `];`.

use std::path::{Path, PathBuf};

/// The sixteen forms both lists must hold (R5-A-IN-03 twelve, with the
/// `.iter().position(` entry replaced by the bare `.position(`, plus the
/// R6-A-IN-03 UFCS `::cmp(` / `::partial_cmp(`, `.ends_with(` and
/// `.contains(`).
const EXPECTED_FORMS: [&str; 16] = [
    "==",
    "!=",
    ".eq(",
    ".ne(",
    ".cmp(",
    ".partial_cmp(",
    ".all(",
    ".zip(",
    "::eq(",
    ".starts_with(",
    "matches!(",
    "::cmp(",
    "::partial_cmp(",
    ".ends_with(",
    ".contains(",
    ".position(",
];

const PROXY_DECL: &str = "const FORBIDDEN: &[&str] = &[";
const CLI_DECL: &str = "const SHORT_CIRCUIT_FORMS: &[&str] = &[";

fn read(path: &Path) -> String {
    match std::fs::read_to_string(path) {
        Ok(s) => s,
        Err(e) => panic!(
            "compare_forms_parity: cannot read {} ({e}); this test needs the \
             proxy and CLI sources side by side in the workspace",
            path.display()
        ),
    }
}

/// The strings between the single `decl` line and the next `];`, one plain
/// string literal per line (a trailing comma allowed, no escapes).
fn parse_list(src: &str, decl: &str, file: &str) -> Vec<String> {
    let hits = src.matches(decl).count();
    assert_eq!(
        hits, 1,
        "{file}: expected exactly one `{decl}` declaration, found {hits}"
    );
    let start = match src.find(decl) {
        Some(i) => i + decl.len(),
        None => panic!("{file}: `{decl}` not found"),
    };
    let len = match src[start..].find("];") {
        Some(l) => l,
        None => panic!("{file}: `{decl}` list has no closing `];`"),
    };
    let list: Vec<String> = src[start..start + len]
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(|l| {
            let item = l.strip_suffix(',').unwrap_or(l);
            assert!(
                item.len() >= 2
                    && item.starts_with('"')
                    && item.ends_with('"')
                    && !item[1..item.len() - 1].contains('"')
                    && !item.contains('\\'),
                "{file}: not one plain string per line: {l:?}"
            );
            item[1..item.len() - 1].to_string()
        })
        .collect();
    assert!(
        !list.is_empty(),
        "{file}: non-vacuity: `{decl}` list is empty"
    );
    list
}

#[test]
fn compare_forms_parity() {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let proxy_path = manifest.join("src").join("credential.rs");
    let cli_path = manifest
        .join("..")
        .join("nono-cli")
        .join("src")
        .join("exec_strategy_windows")
        .join("agent_session.rs");

    let proxy = parse_list(&read(&proxy_path), PROXY_DECL, "credential.rs");
    let cli = parse_list(&read(&cli_path), CLI_DECL, "agent_session.rs");

    assert_eq!(
        proxy, cli,
        "proxy (credential.rs FORBIDDEN) and CLI (agent_session.rs \
         SHORT_CIRCUIT_FORMS) forbidden-form lists differ"
    );

    for (name, list) in [("proxy", &proxy), ("CLI", &cli)] {
        for form in EXPECTED_FORMS {
            assert!(
                list.iter().any(|f| f == form),
                "{name} list is missing the form {form:?}: {list:?}"
            );
        }
        assert_eq!(
            list.len(),
            EXPECTED_FORMS.len(),
            "{name} list does not hold exactly the 16 forms: {list:?}"
        );
    }
}
