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
    let fold = |c: char| {
        if case_insensitive {
            c.to_ascii_lowercase()
        } else {
            c
        }
    };
    let pat: Vec<char> = pattern.chars().map(fold).collect();
    let txt: Vec<char> = name.chars().map(fold).collect();

    let (mut p, mut t) = (0usize, 0usize);
    // Position of the most recent '*' in the pattern and the text index it is
    // currently assumed to cover up to.
    let mut star: Option<(usize, usize)> = None;

    while t < txt.len() {
        if p < pat.len() && pat[p] == '*' {
            star = Some((p, t));
            p += 1;
        } else if p < pat.len() && pat[p] == txt[t] {
            p += 1;
            t += 1;
        } else if let Some((star_p, star_t)) = star {
            // Backtrack: let the last '*' absorb one more character.
            let next_t = star_t.saturating_add(1);
            star = Some((star_p, next_t));
            p = star_p.saturating_add(1);
            t = next_t;
        } else {
            return false;
        }
    }
    while p < pat.len() && pat[p] == '*' {
        p += 1;
    }
    p == pat.len()
}

/// Validate an environment variable glob pattern.
///
/// Rejects empty patterns and patterns containing `=`, NUL or whitespace.
/// The error message names the offending pattern.
pub fn validate_env_var_glob(pattern: &str) -> std::result::Result<(), String> {
    let rule = if pattern.is_empty() {
        Some("pattern must not be empty")
    } else if pattern.contains('=') {
        Some("pattern must not contain '='")
    } else if pattern.contains('\0') {
        Some("pattern must not contain NUL")
    } else if pattern.chars().any(char::is_whitespace) {
        Some("pattern must not contain whitespace")
    } else {
        None
    };
    match rule {
        Some(rule) => Err(format!(
            "invalid environment variable pattern '{pattern}': {rule}"
        )),
        None => Ok(()),
    }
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
