//! Child working-directory environment finalizer (Phase 126 D-15, #1564).
//!
//! A git-bash/MSYS parent leaks its own `PWD` and the hidden per-drive
//! `=X:` variables into a sandboxed child, so tools see a directory other
//! than the one nono granted. [`finalize_child_cwd_env`] makes the child's
//! environment agree with the granted working directory.
//!
//! This file is std-only (no crate-internal imports) so the daemon binary can
//! `#[path]`-include it.

use std::path::Path;

/// Strip a leading `\\?\` verbatim prefix (disk form only) from a path string.
fn strip_verbatim(path: &str) -> &str {
    match path.strip_prefix(r"\\?\") {
        // `\\?\UNC\srv\share` stays as-is: it is not a plain disk path.
        Some(rest) if !rest.starts_with("UNC\\") => rest,
        _ => path,
    }
}

/// Return the upper-cased drive letter of a plain `X:` disk path.
fn drive_letter(path: &str) -> Option<char> {
    let mut chars = path.chars();
    let letter = chars.next()?;
    if letter.is_ascii_alphabetic() && chars.next() == Some(':') {
        Some(letter.to_ascii_uppercase())
    } else {
        None
    }
}

/// Make the child environment agree with the granted working directory.
///
/// - `PWD` is rewritten to `workdir` only when already present
///   (case-insensitive key match); it is never added.
/// - Every hidden `=X:` per-drive cwd variable is removed.
/// - Only the workdir drive's `=X:` entry is set, to `workdir`. UNC
///   workdirs get no `=X:` entry.
///
/// Idempotent. Native tools that read neither variable are unaffected.
pub(crate) fn finalize_child_cwd_env(env_pairs: &mut Vec<(String, String)>, workdir: &Path) {
    let lossy = workdir.to_string_lossy();
    let workdir_str = strip_verbatim(&lossy).to_string();

    env_pairs.retain(|(key, _)| {
        let mut chars = key.chars();
        !(chars.next() == Some('=')
            && chars.next().is_some_and(|c| c.is_ascii_alphabetic())
            && chars.next() == Some(':')
            && chars.next().is_none())
    });

    for (key, value) in env_pairs.iter_mut() {
        if key.eq_ignore_ascii_case("PWD") {
            value.clone_from(&workdir_str);
        }
    }

    if let Some(letter) = drive_letter(&workdir_str) {
        env_pairs.push((format!("={letter}:"), workdir_str));
    }
}

#[cfg(test)]
mod tests {
    use super::finalize_child_cwd_env;
    use std::path::Path;

    fn pairs(items: &[(&str, &str)]) -> Vec<(String, String)> {
        items
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect()
    }

    fn get<'a>(env: &'a [(String, String)], key: &str) -> Option<&'a str> {
        env.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
    }

    #[test]
    fn rewrites_pwd_strips_drive_vars_sets_workdir_drive() {
        let mut env = pairs(&[
            ("PWD", "/c/other"),
            ("=C:", "C:\\parent"),
            ("=D:", "D:\\x"),
            ("Path", ".."),
        ]);
        finalize_child_cwd_env(&mut env, Path::new(r"C:\work\proj"));
        assert_eq!(get(&env, "PWD"), Some(r"C:\work\proj"));
        assert_eq!(get(&env, "=C:"), Some(r"C:\work\proj"));
        assert_eq!(get(&env, "=D:"), None);
        assert_eq!(get(&env, "Path"), Some(".."));
    }

    #[test]
    fn pwd_key_match_is_case_insensitive() {
        for key in ["pwd", "Pwd", "PWD"] {
            let mut env = pairs(&[(key, "/c/other")]);
            finalize_child_cwd_env(&mut env, Path::new(r"C:\w"));
            assert_eq!(get(&env, key), Some(r"C:\w"), "key {key}");
        }
    }

    #[test]
    fn pwd_absent_is_not_added() {
        let mut env = pairs(&[("Path", "x")]);
        finalize_child_cwd_env(&mut env, Path::new(r"C:\w"));
        assert!(env.iter().all(|(k, _)| !k.eq_ignore_ascii_case("PWD")));
    }

    #[test]
    fn drive_letter_is_normalised_to_upper_case() {
        let mut env = pairs(&[("=d:", "stale")]);
        finalize_child_cwd_env(&mut env, Path::new(r"d:\w"));
        assert_eq!(get(&env, "=D:"), Some(r"d:\w"));
        assert_eq!(get(&env, "=d:"), None);
    }

    #[test]
    fn unc_workdir_adds_no_drive_entry_and_strips_existing() {
        let mut env = pairs(&[("=C:", "C:\\p"), ("PWD", "/x")]);
        finalize_child_cwd_env(&mut env, Path::new(r"\\srv\share\x"));
        assert!(env.iter().all(|(k, _)| !k.starts_with('=')));
        assert_eq!(get(&env, "PWD"), Some(r"\\srv\share\x"));
    }

    #[test]
    fn verbatim_prefix_is_stripped_to_disk_path() {
        let mut env = pairs(&[("PWD", "/x")]);
        finalize_child_cwd_env(&mut env, Path::new(r"\\?\C:\work"));
        assert_eq!(get(&env, "PWD"), Some(r"C:\work"));
        assert_eq!(get(&env, "=C:"), Some(r"C:\work"));
    }

    #[test]
    fn is_idempotent() {
        let mut env = pairs(&[("PWD", "/c/o"), ("=D:", "D:\\x"), ("A", "b")]);
        finalize_child_cwd_env(&mut env, Path::new(r"C:\work"));
        let once = env.clone();
        finalize_child_cwd_env(&mut env, Path::new(r"C:\work"));
        assert_eq!(env, once);
    }
}
