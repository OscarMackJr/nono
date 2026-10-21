//! The deny data model: literal deny paths plus glob-root rules (WPATH-01, D-22).
//!
//! This file is deliberately lean (std, `nono` and `globset` only, no `crate::`
//! imports) so the `nono-agentd` binary can `#[path]`-include it.
//!
//! A glob deny entry is a launch-time safety assertion (D-11): the matches
//! that exist at launch become literal deny paths, and the entry's literal
//! non-wildcard prefix is recorded as a distinct [`GlobDenyRoot`] so later
//! checks can reason about files created after expansion. The root is never
//! pushed into the literal path list (that would make the whole prefix
//! directory look denied).

use globset::{GlobBuilder, GlobMatcher};
use nono::{NonoError, Result};
use std::path::{Component, Path, PathBuf};

/// A glob deny rule: the original (expanded, absolute) pattern and the
/// canonical literal prefix directory it is rooted at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GlobDenyRoot {
    /// The absolute pattern, after `~`/`$HOME`/`$TMPDIR` expansion.
    pub pattern: String,
    /// Canonical form of the pattern's literal prefix directory.
    pub root: PathBuf,
}

/// Literal deny paths plus glob-root rules.
#[derive(Debug, Clone, Default)]
pub struct DenySet {
    paths: Vec<PathBuf>,
    glob_roots: Vec<GlobDenyRoot>,
}

impl DenySet {
    /// Literal deny paths (the view serialized to sandbox state and `why`).
    #[must_use]
    pub fn paths(&self) -> &[PathBuf] {
        &self.paths
    }

    /// Mutable access to the literal deny path list.
    pub fn paths_mut(&mut self) -> &mut Vec<PathBuf> {
        &mut self.paths
    }

    #[allow(dead_code)] // consumed by plan 126-03 (overlap assertion / apply_deny_overrides)
    /// Glob-root rules.
    #[must_use]
    pub fn glob_roots(&self) -> &[GlobDenyRoot] {
        &self.glob_roots
    }

    /// Record a glob-root rule (never added to the literal paths).
    pub fn push_glob_root(&mut self, root: GlobDenyRoot) {
        if !self.glob_roots.contains(&root) {
            self.glob_roots.push(root);
        }
    }

    #[allow(dead_code)] // consumed by plan 126-03 (overlap assertion / apply_deny_overrides)
    /// True when there are neither literal paths nor glob roots.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.paths.is_empty() && self.glob_roots.is_empty()
    }

    /// Consume the set, returning only the literal path view.
    #[must_use]
    pub fn into_paths(self) -> Vec<PathBuf> {
        self.paths
    }

    #[allow(dead_code)] // consumed by plan 126-03 (overlap assertion / apply_deny_overrides)
    /// Keep only the literal paths for which `keep` returns true.
    pub fn retain_paths<F: FnMut(&PathBuf) -> bool>(&mut self, keep: F) {
        self.paths.retain(keep);
    }

    #[allow(dead_code)] // consumed by plan 126-03 (overlap assertion / apply_deny_overrides)
    /// Keep only the glob roots for which `keep` returns true.
    pub fn retain_glob_roots<F: FnMut(&GlobDenyRoot) -> bool>(&mut self, keep: F) {
        self.glob_roots.retain(keep);
    }
}

/// True when `c` is a path separator for glob purposes.
fn is_sep(c: char, windows: bool) -> bool {
    c == '/' || (windows && c == '\\')
}

/// Split an absolute pattern into `(literal prefix including its trailing
/// separator, remainder)` at the last separator before the first `*`.
///
/// Returns `None` when there is no `*` or no separator precedes it.
#[must_use]
pub fn split_literal_prefix(pattern: &str, windows: bool) -> Option<(&str, &str)> {
    let star = pattern.find('*')?;
    let idx = pattern[..star]
        .char_indices()
        .rev()
        .find(|(_, c)| is_sep(*c, windows))
        .map(|(i, _)| i)?;
    // Separators are single-byte ASCII.
    Some((&pattern[..=idx], &pattern[idx + 1..]))
}

/// Compile the wildcard remainder of a glob deny pattern.
///
/// Only `*` and `**` are wildcards. `*` never crosses a separator. On Windows
/// matching is case-insensitive and `\` is normalized to `/`.
///
/// # Errors
/// Returns an error if the pattern uses `? [ ] { }` or fails to compile.
pub fn compile_remainder(remainder: &str, windows: bool) -> Result<GlobMatcher> {
    if remainder.contains(['?', '[', ']', '{', '}']) {
        return Err(NonoError::ConfigParse(format!(
            "glob deny pattern {remainder:?}: only '*' and '**' are supported wildcards"
        )));
    }
    let normalized = if windows {
        remainder.replace('\\', "/")
    } else {
        remainder.to_string()
    };
    let glob = GlobBuilder::new(&normalized)
        .literal_separator(true)
        .case_insensitive(windows)
        .backslash_escape(false)
        .build()
        .map_err(|e| NonoError::ConfigParse(format!("glob deny pattern {remainder:?}: {e}")))?;
    Ok(glob.compile_matcher())
}

/// Number of normal (non prefix, non root) components in `path`.
fn normal_component_count(path: &Path) -> usize {
    path.components()
        .filter(|c| matches!(c, Component::Normal(_)))
        .count()
}

/// The `/`-joined normal components of `candidate` after skipping the first
/// `skip` of them, or `None` if the result would be empty or non-UTF-8.
#[must_use]
pub fn relative_after(candidate: &Path, skip: usize) -> Option<String> {
    let mut parts = Vec::new();
    for comp in candidate
        .components()
        .filter(|c| matches!(c, Component::Normal(_)))
        .skip(skip)
    {
        parts.push(comp.as_os_str().to_str()?.to_string());
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("/"))
    }
}

impl GlobDenyRoot {
    #[allow(dead_code)] // consumed by plan 126-03 (overlap assertion / apply_deny_overrides)
    /// Whether `candidate` is covered by this glob rule.
    ///
    /// Uses the same matcher and separator/case normalization as the launch
    /// expansion walk. The candidate may be spelled under either the
    /// canonical root or the pattern's original literal prefix.
    #[must_use]
    pub fn matches(&self, candidate: &Path) -> bool {
        self.matches_with(candidate, cfg!(target_os = "windows"))
    }

    /// [`Self::matches`] with an explicit platform flag (testable anywhere).
    #[must_use]
    pub fn matches_with(&self, candidate: &Path, windows: bool) -> bool {
        let Some((prefix, remainder)) = split_literal_prefix(&self.pattern, windows) else {
            return false;
        };
        let Ok(matcher) = compile_remainder(remainder, windows) else {
            return false;
        };
        let original = if cfg!(target_os = "windows") {
            PathBuf::from(prefix.replace('/', "\\"))
        } else {
            PathBuf::from(prefix)
        };
        for base in [self.root.as_path(), original.as_path()] {
            if nono::paths_start_with(candidate, base) {
                if let Some(rel) = relative_after(candidate, normal_component_count(base)) {
                    if matcher.is_match(&rel) {
                        return true;
                    }
                }
            }
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn root(pattern: &str, root: &str) -> GlobDenyRoot {
        GlobDenyRoot {
            pattern: pattern.to_string(),
            root: PathBuf::from(root),
        }
    }

    #[test]
    fn split_prefix_at_last_separator_before_star() {
        assert_eq!(
            split_literal_prefix("/a/b/*.key", false),
            Some(("/a/b/", "*.key"))
        );
        assert_eq!(
            split_literal_prefix("/a/b/c*/d", false),
            Some(("/a/b/", "c*/d"))
        );
        assert_eq!(split_literal_prefix("/a/b", false), None);
        assert_eq!(split_literal_prefix("*.key", false), None);
        assert_eq!(
            split_literal_prefix(r"C:\a\b*", true),
            Some((r"C:\a\", "b*"))
        );
        // Backslash is not a separator off Windows.
        assert_eq!(split_literal_prefix(r"C:\a\b*", false), None);
    }

    #[test]
    fn matcher_star_does_not_cross_separator_and_globstar_does() {
        let single = compile_remainder("*.key", false).expect("compile");
        assert!(single.is_match("a.key"));
        assert!(!single.is_match("sub/a.key"));
        let deep = compile_remainder("**/*.key", false).expect("compile");
        assert!(deep.is_match("sub/deeper/a.key"));
    }

    #[test]
    fn matcher_windows_is_case_insensitive_and_normalizes_backslash() {
        let m = compile_remainder(r"Sub\*.KEY", true).expect("compile");
        assert!(m.is_match("sub/a.key"));
        let m = compile_remainder("*.KEY", false).expect("compile");
        assert!(!m.is_match("a.key"));
    }

    #[test]
    fn matcher_rejects_unsupported_metacharacters() {
        for bad in ["a?b", "a[b]", "a{b,c}"] {
            assert!(compile_remainder(bad, false).is_err(), "{bad}");
        }
    }

    #[test]
    fn root_matches_files_under_root_only() {
        let r = root("/srv/secrets/*.key", "/srv/secrets");
        assert!(r.matches_with(Path::new("/srv/secrets/a.key"), false));
        assert!(!r.matches_with(Path::new("/srv/secrets/a.txt"), false));
        assert!(!r.matches_with(Path::new("/srv/secrets/sub/a.key"), false));
        assert!(!r.matches_with(Path::new("/srv/secrets"), false));
        assert!(!r.matches_with(Path::new("/srv/other/a.key"), false));
    }

    #[test]
    fn root_matches_via_original_prefix_spelling() {
        // Canonical root differs from the original (symlinked) prefix.
        let r = root("/var/secrets/*.key", "/private/var/secrets");
        assert!(r.matches_with(Path::new("/var/secrets/a.key"), false));
        assert!(r.matches_with(Path::new("/private/var/secrets/a.key"), false));
    }

    #[test]
    fn denyset_keeps_roots_out_of_paths() {
        let mut set = DenySet::default();
        assert!(set.is_empty());
        set.push_glob_root(root("/a/*.k", "/a"));
        set.push_glob_root(root("/a/*.k", "/a"));
        assert_eq!(set.glob_roots().len(), 1);
        assert!(set.paths().is_empty());
        assert!(!set.is_empty());
        set.paths_mut().push(PathBuf::from("/a/x.k"));
        set.retain_paths(|p| p != Path::new("/a/x.k"));
        set.retain_glob_roots(|_| false);
        assert!(set.is_empty());
    }
}
