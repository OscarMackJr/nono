//! Daemon-side policy-group deny resolver (Phase 126 D-20, RESEARCH F-2).
//!
//! `nono-agentd` is a separate binary that cannot reach `crate::policy`, so the
//! deny-within-allow check on the `nono agent launch` path needs its own way to
//! turn the embedded policy into a deny list. This file resolves, for a named
//! engine profile, every literal deny path that the CLI's group resolver would
//! produce for the same profile on Windows.
//!
//! Fail closed (CLAUDE.md "Silent fallbacks"): every unresolvable input is an
//! `Err`, never an empty deny list. A glob entry is also an `Err`: the built-in
//! policy has none, and the daemon has no bounded-walk expander, so silently
//! dropping one would be a fail-open.
//!
//! Lean by design (std, `serde_json`, `nono` and the shared `deny_model`
//! metacharacter predicates only) so the same file is
//! `#[path]`-included into the `nono` test binary, where
//! `policy::tests::daemon_deny_resolver_matches_policy_resolver_for_every_builtin_profile`
//! proves it equal to the CLI resolver for every built-in profile.

use nono::{NonoError, Result};
use serde_json::Value;
use std::path::{Path, PathBuf};

/// Maximum `extends` chain depth (cycle guard).
const MAX_EXTENDS_DEPTH: usize = 16;

fn err(msg: String) -> NonoError {
    NonoError::ConfigParse(format!("daemon deny resolution: {msg}"))
}

/// Resolve the user's home directory the way the CLI does on Windows:
/// `HOME` when absolute, else `USERPROFILE`, else `HOMEDRIVE`+`HOMEPATH`.
/// The value must be absolute.
fn validated_home() -> Result<String> {
    let home_env = std::env::var("HOME")
        .ok()
        .filter(|h| Path::new(h).is_absolute());
    let (value, var) = if let Some(h) = home_env {
        (h, "HOME")
    } else if let Ok(up) = std::env::var("USERPROFILE") {
        (up, "USERPROFILE")
    } else if let (Ok(drive), Ok(path)) = (std::env::var("HOMEDRIVE"), std::env::var("HOMEPATH")) {
        (format!("{drive}{path}"), "HOMEDRIVE/HOMEPATH")
    } else {
        return Err(NonoError::EnvVarValidation {
            var: "HOME/USERPROFILE/HOMEDRIVE/HOMEPATH".to_string(),
            reason: "not set".to_string(),
        });
    };
    if !Path::new(&value).is_absolute() {
        return Err(NonoError::EnvVarValidation {
            var: var.to_string(),
            reason: format!("must be an absolute path, got: {value}"),
        });
    }
    Ok(value)
}

/// `TMPDIR` when set (must be absolute), else `/tmp` (CLI parity).
fn validated_tmpdir() -> Result<String> {
    match std::env::var("TMPDIR") {
        Ok(t) if !Path::new(&t).is_absolute() => Err(NonoError::EnvVarValidation {
            var: "TMPDIR".to_string(),
            reason: format!("must be an absolute path, got: {t}"),
        }),
        Ok(t) => Ok(t),
        Err(_) => Ok("/tmp".to_string()),
    }
}

/// Expand `~`, `$HOME` and `$TMPDIR` (CLI parity with `policy::expand_path`).
fn expand_path(path_str: &str) -> Result<PathBuf> {
    let expanded = if let Some(rest) = path_str.strip_prefix("~/") {
        format!("{}/{}", validated_home()?, rest)
    } else if path_str == "~" || path_str == "$HOME" {
        validated_home()?
    } else if let Some(rest) = path_str.strip_prefix("$HOME/") {
        format!("{}/{}", validated_home()?, rest)
    } else if path_str == "$TMPDIR" {
        validated_tmpdir()?
    } else if let Some(rest) = path_str.strip_prefix("$TMPDIR/") {
        format!("{}/{}", validated_tmpdir()?, rest)
    } else {
        path_str.to_string()
    };
    Ok(PathBuf::from(expanded))
}

/// Canonicalize the deepest existing ancestor and re-append the missing tail
/// (CLI parity with `policy::resolve_parent_symlinks`).
fn resolve_parent_symlinks(path: &Path) -> Option<PathBuf> {
    let mut suffix = Vec::new();
    let mut cur = path;
    while !cur.exists() {
        suffix.push(cur.file_name()?.to_os_string());
        cur = cur.parent()?;
    }
    let mut resolved = cur.canonicalize().ok()?;
    for part in suffix.iter().rev() {
        resolved.push(part);
    }
    (resolved != path).then_some(resolved)
}

/// Push one deny entry and its kernel-resolved forms (CLI parity with
/// `policy::add_deny_access_rules`).
fn push_deny_entry(entry: &str, out: &mut Vec<PathBuf>) -> Result<()> {
    // R2 IN-04: the same metacharacter set and verbatim-prefix handling as
    // the CLI gate (`deny_model`), so a `\\?\` deny entry is not mistaken for a
    // glob and `}` is not missed.
    if crate::deny_model::body_has_glob_meta(entry) {
        return Err(err(format!(
            "deny entry {entry:?} is a glob pattern; the daemon cannot expand globs \
             (refusing rather than dropping the rule)"
        )));
    }
    let path = expand_path(entry)?;
    if let Some(rule) = nono::windows_path_syntax_violation(&path.to_string_lossy()) {
        if rule != nono::WindowsPathViolation::ShortName {
            return Err(err(format!(
                "deny entry {entry:?} expands to {}: {rule}",
                path.display()
            )));
        }
    }
    out.push(path.clone());
    match path.canonicalize() {
        Ok(canonical) => {
            if canonical != path {
                out.push(canonical);
            }
        }
        Err(_) => {
            if let Some(resolved) = resolve_parent_symlinks(&path) {
                out.push(resolved);
            }
        }
    }
    Ok(())
}

fn string_list(value: Option<&Value>, what: &str) -> Result<Vec<String>> {
    match value {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::Array(items)) => items
            .iter()
            .map(|v| {
                v.as_str()
                    .map(str::to_string)
                    .ok_or_else(|| err(format!("{what} contains a non-string entry")))
            })
            .collect(),
        Some(_) => Err(err(format!("{what} is not an array"))),
    }
}

/// Collect the profile and every ancestor along `extends`, base first.
fn profile_chain<'a>(profiles: &'a Value, name: &str) -> Result<Vec<&'a Value>> {
    let mut chain: Vec<&Value> = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    let mut current = name.to_string();
    loop {
        if seen.contains(&current) || seen.len() >= MAX_EXTENDS_DEPTH {
            return Err(err(format!(
                "profile {name:?}: extends cycle or chain too deep"
            )));
        }
        let profile = profiles
            .get(&current)
            .ok_or_else(|| err(format!("unknown profile {current:?}")))?;
        seen.push(current.clone());
        chain.push(profile);
        let next = match profile.get("extends") {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) => Some(s.clone()),
            Some(Value::Array(a)) if a.len() <= 1 => match a.first() {
                None => None,
                Some(Value::String(s)) => Some(s.clone()),
                Some(_) => return Err(err("extends entry is not a string".to_string())),
            },
            Some(_) => {
                return Err(err(format!(
                    "profile {current:?}: unsupported extends shape (refusing)"
                )))
            }
        };
        match next {
            Some(n) => current = n,
            None => break,
        }
    }
    chain.reverse();
    Ok(chain)
}

/// Resolve every deny path for `profile_name` on Windows.
///
/// Sources, in order: `profiles.default.security.groups`, then each profile on
/// the `extends` chain (`security.groups`, `filesystem.deny`,
/// `policy.add_deny_access`). Groups whose `platform` is neither absent nor
/// `"windows"` are skipped. `policy.exclude_groups` and
/// `policy.bypass_protection` are deliberately NOT honoured: ignoring them can
/// only add denies, which is the fail-secure direction.
///
/// # Errors
/// Any malformed or unresolvable input, unknown profile or group, or a glob
/// entry.
pub(crate) fn resolve_group_denies(policy: &Value, profile_name: &str) -> Result<Vec<PathBuf>> {
    resolve_group_denies_for_platform(policy, profile_name, "windows")
}

fn resolve_group_denies_for_platform(
    policy: &Value,
    profile_name: &str,
    platform: &str,
) -> Result<Vec<PathBuf>> {
    let profiles = policy
        .get("profiles")
        .ok_or_else(|| err("embedded policy has no `profiles`".to_string()))?;
    let groups = policy
        .get("groups")
        .ok_or_else(|| err("embedded policy has no `groups`".to_string()))?;

    let default_profile = profiles
        .get("default")
        .ok_or_else(|| err("embedded policy has no `default` profile".to_string()))?;
    let mut group_names = string_list(
        default_profile
            .get("security")
            .and_then(|s| s.get("groups")),
        "profiles.default.security.groups",
    )?;
    let mut direct_entries: Vec<String> = Vec::new();

    for profile in profile_chain(profiles, profile_name)? {
        group_names.extend(string_list(
            profile.get("security").and_then(|s| s.get("groups")),
            "security.groups",
        )?);
        direct_entries.extend(string_list(
            profile.get("filesystem").and_then(|f| f.get("deny")),
            "filesystem.deny",
        )?);
        direct_entries.extend(string_list(
            profile.get("policy").and_then(|p| p.get("add_deny_access")),
            "policy.add_deny_access",
        )?);
    }

    let mut out: Vec<PathBuf> = Vec::new();
    for name in &group_names {
        let group = groups
            .get(name)
            .ok_or_else(|| err(format!("unknown policy group {name:?}")))?;
        match group.get("platform") {
            None | Some(Value::Null) => {}
            Some(Value::String(p)) if p == platform => {}
            Some(Value::String(_)) => continue,
            Some(_) => return Err(err(format!("group {name:?}: platform is not a string"))),
        }
        let access = string_list(
            group.get("deny").and_then(|d| d.get("access")),
            "group deny.access",
        )?;
        for entry in &access {
            push_deny_entry(entry, &mut out)?;
        }
    }
    for entry in &direct_entries {
        push_deny_entry(entry, &mut out)?;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn policy() -> Value {
        json!({
            "groups": {
                "g_all": { "deny": { "access": ["C:\\nono-test-deny\\a"] } },
                "g_win": { "platform": "windows", "deny": { "access": ["C:\\nono-test-deny\\w"] } },
                "g_mac": { "platform": "macos", "deny": { "access": ["C:\\nono-test-deny\\m"] } },
                "g_child": { "deny": { "access": ["C:\\nono-test-deny\\c"] } },
                "g_glob": { "deny": { "access": ["C:\\nono-test-deny\\*.pem"] } }
            },
            "profiles": {
                "default": { "security": { "groups": ["g_all", "g_win", "g_mac"] } },
                "child": {
                    "extends": "default",
                    "security": { "groups": ["g_child"] },
                    "filesystem": { "deny": ["C:\\nono-test-deny\\fs"] },
                    "policy": { "add_deny_access": ["C:\\nono-test-deny\\ada"] }
                },
                "globby": { "extends": "default", "security": { "groups": ["g_glob"] } },
                "loop_a": { "extends": "loop_b" },
                "loop_b": { "extends": "loop_a" },
                "badgroup": { "extends": "default", "security": { "groups": ["nope"] } }
            }
        })
    }

    fn names(paths: &[PathBuf]) -> Vec<String> {
        paths
            .iter()
            .map(|p| p.to_string_lossy().replace('/', "\\"))
            .collect()
    }

    #[test]
    fn merges_default_groups_child_groups_and_profile_level_denies() {
        let got = names(
            &resolve_group_denies_for_platform(&policy(), "child", "windows")
                .expect("child resolves"),
        );
        for want in [
            r"C:\nono-test-deny\a",
            r"C:\nono-test-deny\w",
            r"C:\nono-test-deny\c",
            r"C:\nono-test-deny\fs",
            r"C:\nono-test-deny\ada",
        ] {
            assert!(got.iter().any(|g| g == want), "missing {want}: {got:?}");
        }
        assert!(
            !got.iter().any(|g| g.ends_with(r"\m")),
            "macos-only group must be skipped: {got:?}"
        );
    }

    #[test]
    fn glob_entry_is_an_error_not_a_dropped_rule() {
        let e = resolve_group_denies_for_platform(&policy(), "globby", "windows");
        assert!(e.is_err(), "glob entry must refuse");
    }

    /// R2 IN-04: the daemon's glob test agrees with the CLI deny gate: a
    /// `\\?\` verbatim prefix is not a wildcard, and every one of
    /// `* ? [ ] { }` (including `}`) in the body is a glob.
    #[test]
    fn glob_detection_agrees_with_cli_deny_gate() {
        let verbatim = r"\\?\C:\nono-test-deny\verbatim";
        let mut out = Vec::new();
        push_deny_entry(verbatim, &mut out).expect("verbatim prefix is not a glob");
        assert!(!out.is_empty());
        for body in ["*.pem", "a?b", "a[b]", "a{b", "a}b"] {
            let entry = format!(r"C:\nono-test-deny\{body}");
            let mut out = Vec::new();
            let e = push_deny_entry(&entry, &mut out).expect_err("glob entry refuses");
            assert!(e.to_string().contains("glob pattern"), "{entry}: {e}");
            // The CLI gate classifies the same entry as glob syntax too.
            assert!(crate::deny_model::body_has_glob_meta(&entry), "{entry}");
        }
        assert!(!crate::deny_model::body_has_glob_meta(verbatim));
    }

    #[test]
    fn unknown_profile_group_and_cycle_are_errors() {
        assert!(resolve_group_denies_for_platform(&policy(), "missing", "windows").is_err());
        assert!(resolve_group_denies_for_platform(&policy(), "badgroup", "windows").is_err());
        assert!(resolve_group_denies_for_platform(&policy(), "loop_a", "windows").is_err());
    }

    #[test]
    fn missing_policy_sections_are_errors() {
        assert!(resolve_group_denies_for_platform(&json!({}), "default", "windows").is_err());
        assert!(
            resolve_group_denies_for_platform(&json!({"profiles": {}}), "default", "windows")
                .is_err()
        );
    }

    #[test]
    fn embedded_policy_has_no_glob_deny_entries() {
        let embedded: Value =
            serde_json::from_str(include_str!(concat!(env!("OUT_DIR"), "/policy.json")))
                .expect("embedded policy parses");
        let profiles = embedded["profiles"].as_object().expect("profiles object");
        for (name, _) in profiles {
            // Resolution may fail only on environment (e.g. HOME unset); a glob
            // is reported with the "glob pattern" text and must never appear.
            if let Err(e) = resolve_group_denies_for_platform(&embedded, name, "windows") {
                assert!(
                    !e.to_string().contains("glob pattern"),
                    "profile {name}: {e}"
                );
            }
        }
    }
}
