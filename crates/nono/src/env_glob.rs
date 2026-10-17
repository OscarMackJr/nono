//! Shared environment-variable name glob matcher.
//!
//! Env allow/deny lists (CLI) and scrub redaction (core) both consume this
//! module so their matching semantics cannot drift. `*` matches any run of
//! characters (including none) at any position; there is no other
//! metacharacter.

/// Return true when `name` matches the glob `pattern`.
///
/// `*` may appear at any position and several times. When `case_insensitive`
/// is true, ASCII case is folded on both sides (non-ASCII characters compare
/// exactly). The matcher is iterative and runs in O(pattern * name) worst case
/// with no recursion.
#[must_use]
pub fn env_var_glob_matches(pattern: &str, name: &str, case_insensitive: bool) -> bool {
    let _ = (pattern, name, case_insensitive);
    false
}

/// Validate an environment variable glob pattern.
///
/// Rejects empty patterns and patterns containing `=`, NUL or whitespace.
/// The error message names the offending pattern.
pub fn validate_env_var_glob(pattern: &str) -> std::result::Result<(), String> {
    let _ = pattern;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trailing_leading_and_exact() {
        assert!(env_var_glob_matches("AWS_*", "AWS_KEY", false));
        assert!(env_var_glob_matches("*_TOKEN", "GH_TOKEN", false));
        assert!(env_var_glob_matches("*", "X", false));
        assert!(env_var_glob_matches("GH_TOKEN", "GH_TOKEN", false));
        assert!(!env_var_glob_matches("GH_TOKEN", "GH_TOKENS", false));
        assert!(!env_var_glob_matches("AWS_*", "XAWS_KEY", false));
    }

    #[test]
    fn multiple_wildcards_respect_order() {
        assert!(env_var_glob_matches("A*B*C", "AxxBxxC", false));
        assert!(!env_var_glob_matches("A*B*C", "AxxCxxB", false));
        assert!(env_var_glob_matches("A**B", "AB", false));
    }

    #[test]
    fn case_insensitive_only_when_requested() {
        assert!(env_var_glob_matches("GH_TOKEN", "gh_token", true));
        assert!(!env_var_glob_matches("GH_TOKEN", "gh_token", false));
        assert!(env_var_glob_matches("gh_*", "GH_TOKEN", true));
    }

    #[test]
    fn non_ascii_does_not_panic() {
        assert!(env_var_glob_matches("é*", "éclair", false));
        assert!(!env_var_glob_matches("é*", "eclair", true));
        assert!(env_var_glob_matches("*ß*", "straße", true));
    }

    #[test]
    fn many_wildcards_long_name_terminates() {
        let name = "a".repeat(10_000);
        let pattern = format!("{}b", "a*".repeat(50));
        assert!(!env_var_glob_matches(&pattern, &name, false));
        let ok = format!("{}a", "a*".repeat(50));
        assert!(env_var_glob_matches(&ok, &name, false));
    }

    #[test]
    fn validate_accepts_wellformed() {
        assert!(validate_env_var_glob("A**B").is_ok());
        assert!(validate_env_var_glob("AWS_*").is_ok());
    }

    #[test]
    fn validate_rejects_malformed_naming_pattern() {
        for bad in ["", "A B", "A=B", "A\0B", "A\tB"] {
            let err = validate_env_var_glob(bad);
            assert!(err.is_err(), "pattern {bad:?} must be rejected");
            if let Err(msg) = err {
                assert!(msg.contains(&format!("'{bad}'")), "message: {msg}");
            }
        }
    }
}
