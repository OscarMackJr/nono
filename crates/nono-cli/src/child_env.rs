//! Child working-directory environment finalizer (Phase 126 D-15, #1564).
//!
//! A git-bash/MSYS parent leaks its own `PWD` and the hidden per-drive
//! `=X:` variables into a sandboxed child, so tools see a directory other
//! than the one nono granted. [`finalize_child_cwd_env`] makes the child's
//! environment agree with the granted working directory.
//!
//! This file is std-only (no crate-internal imports) so the daemon binary can
//! `#[path]`-include it.

use std::collections::HashSet;
use std::path::Path;

/// Strip a leading `\\?\` verbatim prefix (disk form only) from a path string.
pub(crate) fn strip_verbatim(path: &str) -> &str {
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

/// Encode `env_pairs` as a `CreateProcessW` UTF-16 environment block.
///
/// Keys are de-duplicated case-insensitively (the LAST occurrence wins, which
/// is how overrides appended after the inherited environment take effect) and
/// the block is sorted case-insensitively by key, as Windows requires. The
/// block is `KEY=VALUE` entries each terminated by a NUL, followed by a final NUL.
///
/// This is the single block encoder for every Windows launch path
/// (`exec_strategy_windows` and `nono-agentd`).
pub(crate) fn encode_environment_block(env_pairs: &[(String, String)]) -> Vec<u16> {
    let mut deduped = Vec::with_capacity(env_pairs.len());
    let mut seen_keys = HashSet::with_capacity(env_pairs.len());
    for (key, value) in env_pairs.iter().rev() {
        let folded = key.to_ascii_lowercase();
        if seen_keys.insert(folded) {
            deduped.push((key.clone(), value.clone()));
        }
    }
    deduped.reverse();

    let mut sorted = deduped;
    sorted.sort_by(|left, right| {
        left.0
            .to_ascii_lowercase()
            .cmp(&right.0.to_ascii_lowercase())
    });

    let mut block = Vec::new();
    for (key, value) in sorted {
        let pair = format!("{key}={value}");
        block.extend(pair.encode_utf16());
        block.push(0);
    }
    block.push(0);
    block
}

#[cfg(test)]
mod tests {
    use super::{encode_environment_block, finalize_child_cwd_env};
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

    fn decode_block(block: &[u16]) -> Vec<String> {
        block
            .split(|u| *u == 0)
            .filter(|chunk| !chunk.is_empty())
            .map(String::from_utf16_lossy)
            .collect()
    }

    #[test]
    fn block_is_double_nul_terminated() {
        let block = encode_environment_block(&pairs(&[("A", "1")]));
        assert_eq!(&block[block.len() - 2..], &[0, 0]);
        assert_eq!(decode_block(&block), vec!["A=1".to_string()]);
        assert_eq!(encode_environment_block(&[]), vec![0u16]);
    }

    #[test]
    fn block_sorts_case_insensitively_and_dedupes_last_wins() {
        let block = encode_environment_block(&pairs(&[
            ("b", "1"),
            ("A", "2"),
            ("B", "3"),
            ("=C:", r"C:\w"),
        ]));
        assert_eq!(
            decode_block(&block),
            vec![
                r"=C:=C:\w".to_string(),
                "A=2".to_string(),
                "B=3".to_string()
            ]
        );
    }

    #[test]
    fn block_after_finalize_carries_rewritten_cwd_vars() {
        let mut env = pairs(&[("PWD", "/c/other"), ("=D:", r"D:\x"), ("Path", "p")]);
        finalize_child_cwd_env(&mut env, Path::new(r"C:\work"));
        let lines = decode_block(&encode_environment_block(&env));
        assert!(lines.contains(&r"PWD=C:\work".to_string()), "{lines:?}");
        assert!(lines.contains(&r"=C:=C:\work".to_string()), "{lines:?}");
        assert!(lines.iter().all(|l| !l.starts_with("=D:")), "{lines:?}");
    }
}
