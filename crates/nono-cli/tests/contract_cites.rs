//! Regression gate for numeric code citations in
//! `proj/AGENT-KEY-SESSION-CONTRACT.md` (plan 126.1-94; R7-C-IN-05,
//! R6-C-IN-04).
//!
//! The contract cites code by SYMBOL only (a `fn`, const, type, test or
//! fixture name, with its file). A numeric cite such as `launch.rs:298` or a
//! bare backticked `` `:1346-1363` `` goes stale with every edit to the code,
//! and every review round since round 2 re-found stale ones. This test reads
//! the contract fresh on every run and fails on either shape, printing each
//! offending line.
//!
//! Hand-written scanner, no `regex` (not a dev-dependency of this crate).
//! Fenced code blocks are scanned too: cites hide there as well.

use std::path::PathBuf;

/// File extensions whose `<file>.<ext>:<digits>` form is a numeric cite.
const CITE_EXTENSIONS: &[&str] = &["rs", "ps1", "txt", "toml", "json", "mdx"];

/// The workspace root (`crates/nono-cli/../..`).
fn workspace_root() -> PathBuf {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    manifest
        .parent()
        .and_then(|p| p.parent())
        .unwrap_or_else(|| {
            panic!(
                "CARGO_MANIFEST_DIR {} has no grandparent (expected crates/nono-cli under a workspace root)",
                manifest.display()
            )
        })
        .to_path_buf()
}

fn is_token_char(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_' || c == b'-'
}

/// Shape 1: a token ending in one of `CITE_EXTENSIONS`, then `:` and one or
/// more digits (for example `launch.rs:298`, `receipt_sink.rs:2655-2676`).
fn has_file_line_cite(line: &str) -> bool {
    let bytes = line.as_bytes();
    for (colon, &b) in bytes.iter().enumerate() {
        if b != b':' {
            continue;
        }
        let Some(&next) = bytes.get(colon + 1) else {
            continue;
        };
        if !next.is_ascii_digit() {
            continue;
        }
        // Byte slices, not `str` slices: the contract holds non-ASCII text and
        // a `str` split could land inside a multi-byte character.
        let before = &bytes[..colon];
        for ext in CITE_EXTENSIONS {
            let suffix_len = ext.len() + 1;
            if before.len() <= suffix_len {
                continue;
            }
            let (stem, suffix) = before.split_at(before.len() - suffix_len);
            if suffix.first() == Some(&b'.')
                && suffix[1..].eq_ignore_ascii_case(ext.as_bytes())
                && stem.last().copied().is_some_and(is_token_char)
            {
                return true;
            }
        }
    }
    false
}

/// Shape 2: a backtick, `:`, digits, optionally `-digits`, then a backtick
/// (for example `` `:1346-1363` ``).
fn has_bare_line_cite(line: &str) -> bool {
    let bytes = line.as_bytes();
    let mut i = 0;
    while i + 2 < bytes.len() {
        if bytes[i] == b'`' && bytes[i + 1] == b':' {
            let mut j = i + 2;
            let digits_start = j;
            while j < bytes.len() && bytes[j].is_ascii_digit() {
                j += 1;
            }
            if j > digits_start {
                if j < bytes.len() && bytes[j] == b'-' {
                    let range_start = j + 1;
                    let mut k = range_start;
                    while k < bytes.len() && bytes[k].is_ascii_digit() {
                        k += 1;
                    }
                    if k > range_start {
                        j = k;
                    }
                }
                if j < bytes.len() && bytes[j] == b'`' {
                    return true;
                }
            }
        }
        i += 1;
    }
    false
}

fn is_numeric_cite(line: &str) -> bool {
    has_file_line_cite(line) || has_bare_line_cite(line)
}

/// Every offending line as `(1-based line number, text)`.
fn numeric_cites(text: &str) -> Vec<(usize, String)> {
    text.lines()
        .enumerate()
        .filter(|(_, l)| is_numeric_cite(l))
        .map(|(i, l)| (i + 1, l.to_string()))
        .collect()
}

#[test]
#[ignore = "un-ignored by Task 3"]
fn contract_has_no_numeric_code_cites() {
    let path = workspace_root()
        .join("proj")
        .join("AGENT-KEY-SESSION-CONTRACT.md");
    let text = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("cannot read the contract at {}: {e}", path.display()));
    assert!(
        text.lines().count() > 100,
        "the contract at {} is implausibly short; refusing a vacuous pass",
        path.display()
    );
    let hits = numeric_cites(&text);
    if !hits.is_empty() {
        let mut msg = String::from(
            "the contract cites code by line number; cite by symbol instead (`fn`, const, type, test or fixture name, with its file):\n",
        );
        for (n, l) in hits.iter().take(50) {
            msg.push_str(&format!("line {n}: {l}\n"));
        }
        msg.push_str(&format!("total numeric cites: {}\n", hits.len()));
        panic!("{msg}");
    }
}

#[test]
fn cite_patterns_probe() {
    let flagged = [
        "the guard at launch.rs:298 refuses",
        "see `:1346-1363` above",
        "see `:42`",
        "receipt_sink.rs:2655-2676 writes the row",
        "row sink_setup_block.txt:9 sets the owner",
        "the case cfg_test_region_cases.txt:50-55",
        "```\nsetup.ps1:12\n```",
        "Cargo.toml:3 and policy.json:7 and x.mdx:1",
    ];
    for probe in flagged {
        assert!(
            probe.lines().any(is_numeric_cite),
            "probe should be flagged: {probe:?}"
        );
    }
    let clean = [
        "the run started at 09:35 in prose",
        "the SID S-1-5-32-545 is Users",
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
        "the mask 0x1200a9 grants read",
        "(A;OICI;FA;;;SY)",
        "a URL with a port https://x:443/ is fine",
        "`prepare_agent_launch` (`agent_session.rs`)",
        "`receipt_sink.rs::write_row` is a path, not a line",
        "the `:` separator and `:abc` are not cites",
    ];
    for probe in clean {
        assert!(!is_numeric_cite(probe), "probe should be clean: {probe:?}");
    }
}
