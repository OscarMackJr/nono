//! Host-independent Seatbelt profile helpers.
//!
//! This module deliberately carries no `target_os` attribute so that the
//! rule-ordering and regex-escaping logic can be unit tested on every host,
//! not only on macOS. The macOS backend (`macos.rs`) is the only non-test
//! consumer.

use crate::capability::FsCapability;
use crate::error::{NonoError, Result};
use std::path::Path;

/// Returns `true` when a platform rule is a Seatbelt network rule, i.e. an
/// `(allow ...)` or `(deny ...)` form whose operation starts with `network`.
///
/// Anything that does not parse as that shape (malformed text, file rules,
/// the empty string) is classified as a non-network rule so it keeps its
/// pre-existing position in the generated profile.
pub(crate) fn is_network_platform_rule(rule: &str) -> bool {
    let Some(rest) = rule.trim_start().strip_prefix('(') else {
        return false;
    };
    let rest = rest.trim_start();
    let rest = if let Some(r) = rest.strip_prefix("allow") {
        r
    } else if let Some(r) = rest.strip_prefix("deny") {
        r
    } else {
        return false;
    };
    // The verb must be followed by whitespace, then the operation token.
    if !rest.starts_with(char::is_whitespace) {
        return false;
    }
    rest.trim_start().starts_with("network")
}

/// Split platform rules into `(non_network, network)`, preserving input order
/// within each class.
pub(crate) fn partition_platform_rules(rules: &[String]) -> (Vec<&String>, Vec<&String>) {
    rules
        .iter()
        .partition(|rule| !is_network_platform_rule(rule))
}

/// Returns `true` when `cap` counts as explicit user intent to access the
/// keychain database at `db`.
///
/// Mirrored by `nono-cli` `policy::keychain_exception_cap_matches`; both
/// sites share one table of test cases.
pub(crate) fn fs_cap_counts_as_explicit_keychain_access(cap: &FsCapability, db: &Path) -> bool {
    // Group/System capabilities are never explicit user intent (#1539).
    if !cap.source.is_user_intent() {
        return false;
    }
    if cap.is_file {
        return cap.resolved == db || cap.original == db;
    }
    // Directory grant covering the DB: component-wise, never string prefix.
    db.starts_with(&cap.resolved) || db.starts_with(&cap.original)
}

/// Escape a filesystem path for use inside a Seatbelt `(regex #"...")` literal.
///
/// Escaping rules (Scheme string layer, then regex layer):
///
/// | Input | Source | Scheme reads | Regex sees |
/// |-------|--------|--------------|------------|
/// | `.` `+` `*` `?` `(` `)` `{` `}` `\|` `^` `$` | `[c]` | `[c]` | literal `c` |
/// | `[` `]` | `\\c` | `\c` | literal `c` |
/// | `\`  | `\\\\` | `\\`  | literal `\` |
/// | `"`  | `\"`   | `"`   | literal `"` |
/// | other | verbatim | verbatim | as written |
///
/// The character-class form (`[.]`) is unambiguous across both raw and
/// cooked Scheme string readers. For the chars that cannot appear literally
/// inside `[ ]` (`[`, `]`, `\`), we fall back to Scheme-level backslash
/// escaping.
///
/// Control characters (newline, carriage return, NUL, ...) are rejected
/// outright: stripping them could silently retarget a rule.
pub(crate) fn regex_escape_path_for_seatbelt(path: &str) -> Result<String> {
    for c in path.chars() {
        if c.is_control() {
            return Err(NonoError::SandboxInit(format!(
                "path contains control character 0x{:02X}: {}",
                c as u32, path
            )));
        }
    }
    let mut result = String::with_capacity(path.len() * 2);
    for c in path.chars() {
        match c {
            '.' | '+' | '*' | '?' | '(' | ')' | '{' | '}' | '|' | '^' | '$' => {
                result.push('[');
                result.push(c);
                result.push(']');
            }
            // `[`, `]`: can't appear in a character class literal. Emit
            // `\\<char>` (3 source chars); Scheme reduces to `\<char>`
            // which is a regex-literal match.
            '[' | ']' => {
                result.push('\\');
                result.push('\\');
                result.push(c);
            }
            // `\`: needs double escaping -- emit `\\\\` (4 source chars).
            '\\' => result.push_str("\\\\\\\\"),
            // `"`: Scheme string escape only; regex engine sees the
            // bare quote as a literal character.
            '"' => result.push_str("\\\""),
            _ => result.push(c),
        }
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn is_network_platform_rule_classifies() {
        assert!(is_network_platform_rule(
            "(deny network-outbound (subpath \"/x\"))"
        ));
        assert!(is_network_platform_rule(
            "(allow network-outbound (path \"/x\"))"
        ));
        assert!(is_network_platform_rule("(deny network*)"));
        assert!(is_network_platform_rule(
            "(allow network-bind (local tcp \"*:1\"))"
        ));
        assert!(is_network_platform_rule("  (deny network-outbound)"));

        assert!(!is_network_platform_rule(
            "(deny file-write* (subpath \"/x\"))"
        ));
        assert!(!is_network_platform_rule(
            "(allow file-read-metadata (literal \"/x\"))"
        ));
        assert!(!is_network_platform_rule(
            "(deny file-write-unlink (subpath \"/x\"))"
        ));
        assert!(!is_network_platform_rule(""));
        assert!(!is_network_platform_rule(
            "   (allow file-read-data (subpath \"/network\"))"
        ));
        assert!(!is_network_platform_rule("(allow system-socket)"));
        assert!(!is_network_platform_rule("(denynetwork*)"));
    }

    #[test]
    fn partition_preserves_relative_order_within_each_class() {
        let rules: Vec<String> = [
            "(deny file-write* (subpath \"/a\"))",
            "(deny network-outbound (subpath \"/b\"))",
            "(allow file-read-metadata (literal \"/c\"))",
            "(allow network-outbound (path \"/d\"))",
            "(deny file-read-data (subpath \"/e\"))",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let (file, net) = partition_platform_rules(&rules);
        assert_eq!(
            file.iter().map(|s| s.as_str()).collect::<Vec<_>>(),
            vec![
                "(deny file-write* (subpath \"/a\"))",
                "(allow file-read-metadata (literal \"/c\"))",
                "(deny file-read-data (subpath \"/e\"))",
            ]
        );
        assert_eq!(
            net.iter().map(|s| s.as_str()).collect::<Vec<_>>(),
            vec![
                "(deny network-outbound (subpath \"/b\"))",
                "(allow network-outbound (path \"/d\"))",
            ]
        );
        assert_eq!(file.len() + net.len(), rules.len());
    }

    #[test]
    fn partition_of_empty_input_is_empty() {
        let rules: Vec<String> = Vec::new();
        let (file, net) = partition_platform_rules(&rules);
        assert!(file.is_empty() && net.is_empty());
    }

    #[test]
    fn malformed_rules_keep_the_file_rule_position() {
        for rule in [
            "network",
            "(",
            "allow network",
            "((deny network*))",
            "#comment",
        ] {
            assert!(
                !is_network_platform_rule(rule),
                "malformed text must stay a non-network rule: {rule:?}"
            );
        }
    }

    #[test]
    fn generate_profile_marker_order_is_pinned() {
        let src = include_str!("macos.rs");
        let markers = [
            "// SEATBELT-ORDER: non-network platform rules",
            "// SEATBELT-ORDER: network section",
            "// SEATBELT-ORDER: network platform rules",
        ];
        let mut last = 0usize;
        for marker in markers {
            assert_eq!(
                src.matches(marker).count(),
                1,
                "marker must appear exactly once: {marker}"
            );
            let pos = src.find(marker).expect("marker present");
            assert!(pos > last, "marker out of order: {marker}");
            last = pos;
        }
    }

    fn kc_cap(
        path: &str,
        is_file: bool,
        source: crate::capability::CapabilitySource,
    ) -> FsCapability {
        FsCapability {
            original: std::path::PathBuf::from(path),
            resolved: std::path::PathBuf::from(path),
            access: crate::capability::AccessMode::Read,
            is_file,
            source,
        }
    }

    // Shared table: the identical cases are asserted in `nono-cli`
    // `policy::tests::keychain_exception_predicate_agrees_with_lib`.
    const KC_DB: &str = "/Users/x/Library/Keychains/login.keychain-db";

    fn kc_table() -> Vec<(FsCapability, bool, &'static str)> {
        use crate::capability::CapabilitySource as S;
        vec![
            (kc_cap(KC_DB, true, S::User), true, "user exact file"),
            (kc_cap(KC_DB, true, S::Profile), true, "profile exact file"),
            (
                kc_cap(KC_DB, true, S::Group("claude_code_macos".into())),
                false,
                "group exact file",
            ),
            (
                kc_cap("/Users/x/Library/Keychains", false, S::User),
                true,
                "user directory ancestor",
            ),
            (
                kc_cap("/Users/x/Library/Keychains", false, S::Group("g".into())),
                false,
                "group directory ancestor",
            ),
            (
                kc_cap("/Users/x/Library/Keychains", false, S::System),
                false,
                "system dir",
            ),
            (
                kc_cap("/Users/x/Library/KeychainsEvil", false, S::User),
                false,
                "sibling with shared string prefix",
            ),
            (
                kc_cap(
                    "/Users/x/Library/Keychains/other.keychain-db",
                    true,
                    S::User,
                ),
                false,
                "different file",
            ),
        ]
    }

    #[test]
    fn keychain_predicate_user_exact_file_counts() {
        let db = Path::new(KC_DB);
        let table = kc_table();
        assert!(fs_cap_counts_as_explicit_keychain_access(&table[0].0, db));
        assert!(fs_cap_counts_as_explicit_keychain_access(&table[1].0, db));
    }

    #[test]
    fn keychain_predicate_group_source_never_counts() {
        let db = Path::new(KC_DB);
        let table = kc_table();
        // positive control: the user-source twin counts
        assert!(fs_cap_counts_as_explicit_keychain_access(&table[0].0, db));
        assert!(!fs_cap_counts_as_explicit_keychain_access(&table[2].0, db));
        assert!(!fs_cap_counts_as_explicit_keychain_access(&table[4].0, db));
        assert!(!fs_cap_counts_as_explicit_keychain_access(&table[5].0, db));
    }

    #[test]
    fn keychain_predicate_directory_cover_counts_by_component() {
        let db = Path::new(KC_DB);
        let table = kc_table();
        assert!(fs_cap_counts_as_explicit_keychain_access(&table[3].0, db));
        assert!(!fs_cap_counts_as_explicit_keychain_access(&table[6].0, db));
    }

    /// A directory grant whose text is a string prefix of the DB path but not a
    /// path ancestor must not count (perturbation gap: the shared table only
    /// held the reverse-direction sibling, which a string `starts_with` also
    /// rejects).
    #[test]
    fn keychain_predicate_string_prefix_directory_is_not_an_ancestor() {
        let db = Path::new(KC_DB);
        let cap = kc_cap(
            "/Users/x/Library/Keychain",
            false,
            crate::capability::CapabilitySource::User,
        );
        assert!(db
            .to_string_lossy()
            .starts_with("/Users/x/Library/Keychain"));
        assert!(!fs_cap_counts_as_explicit_keychain_access(&cap, db));
    }

    #[test]
    fn keychain_predicate_table_matches_expectations() {
        let db = Path::new(KC_DB);
        for (cap, expected, name) in kc_table() {
            assert_eq!(
                fs_cap_counts_as_explicit_keychain_access(&cap, db),
                expected,
                "case: {name}"
            );
        }
    }

    /// Shared escaper corpus (mirrored in `nono-cli` `policy::tests`).
    const CORPUS: &[&str] = &[
        "/tmp/a\"b",
        "/tmp/a\\b",
        "/tmp/a(b)",
        "/tmp/a#b",
        "/tmp/a[b]",
        "/tmp/a.b",
        "/tmp/a*b",
        "/tmp/with space/x",
        "/tmp/ends\")",
        "\"",
        "\\\"",
    ];

    fn has_unescaped_quote(s: &str) -> bool {
        let chars: Vec<char> = s.chars().collect();
        for (i, c) in chars.iter().enumerate() {
            if *c == '"' {
                let mut backslashes = 0usize;
                let mut j = i;
                while j > 0 && chars[j - 1] == '\\' {
                    backslashes += 1;
                    j -= 1;
                }
                if backslashes & 1 == 0 {
                    return true;
                }
            }
        }
        false
    }

    #[test]
    fn escaper_corpus_never_emits_unescaped_quote() {
        for input in CORPUS {
            let out = regex_escape_path_for_seatbelt(input).expect("corpus input escapes");
            assert!(
                !has_unescaped_quote(&out),
                "unescaped quote in output {out:?} for input {input:?}"
            );
        }
    }

    #[test]
    fn escaper_corpus_quote_breakout_is_closed() {
        let out = regex_escape_path_for_seatbelt("/x\")) (allow default").expect("escapes");
        assert!(out.contains("\\\""), "quote must be escaped: {out}");
        assert!(!has_unescaped_quote(&out));
    }

    #[test]
    fn escaper_corpus_rejects_control_characters() {
        for (input, name) in [
            ("/tmp/a\nb", "0x0A"),
            ("/tmp/a\rb", "0x0D"),
            ("/tmp/a\0b", "0x00"),
        ] {
            let err = regex_escape_path_for_seatbelt(input).expect_err("control char rejected");
            assert!(
                err.to_string().contains(name),
                "error must name the character: {err}"
            );
        }
    }

    #[test]
    fn escaper_corpus_metacharacters_are_neutralised() {
        assert_eq!(
            regex_escape_path_for_seatbelt("/tmp/foo.bar").expect("escapes"),
            "/tmp/foo[.]bar"
        );
        assert_eq!(
            regex_escape_path_for_seatbelt("/tmp/a b").expect("escapes"),
            "/tmp/a b"
        );
    }
}
