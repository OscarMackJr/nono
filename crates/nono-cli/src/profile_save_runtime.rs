use crate::command_display::format_command_line;
use crate::diagnostic::{ErrorObservation, PolicyExplanation};
use crate::terminal_prompt;
use crate::theme;
use crate::{profile, protected_paths, query_ext};
use colored::Colorize;
use nono::{AccessMode, CapabilitySet, NonoError, Result};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy)]
pub(crate) enum SaveAction {
    Created,
    Updated,
}

pub(crate) struct PreparedProfileSave {
    pub(crate) action: SaveAction,
    pub(crate) profile_name: String,
    pub(crate) profile_path: PathBuf,
    pub(crate) profile: profile::Profile,
}

#[derive(Clone, Copy)]
struct PatchGrant {
    access: AccessMode,
    is_file: bool,
    bypass_protection: bool,
}

/// Env var that suppresses the "save denied paths as user profile?" prompt
/// entirely. Set by integration tests and CI runs that have an openable
/// `/dev/tty` (so `terminal_prompts_available` would otherwise return true)
/// but no human to answer. Mirrors the `NONO_NO_MIGRATE` escape hatch on
/// the migration prompt.
///
/// Replayed from upstream nono v0.44.0 commit `f1243c75 chore(ci): improve ci
/// stability and profile test coverage` (Plan 34-09 manual-replay subset).
const ENV_NO_SAVE_PROMPT: &str = "NONO_NO_SAVE_PROMPT";

pub(crate) fn terminal_prompts_available() -> bool {
    if matches!(
        std::env::var(ENV_NO_SAVE_PROMPT).ok().as_deref(),
        Some("1" | "true" | "yes")
    ) {
        return false;
    }
    // A guarded console is required to ask at all; without one nothing is offered (D-02).
    terminal_prompt::consent_prompt_available()
}

pub(crate) fn offer_save_run_profile(
    policy_explanations: &[PolicyExplanation],
    error_observation: &ErrorObservation,
    caps: &CapabilitySet,
    command: &[String],
    compared_profile: Option<&str>,
) -> Result<()> {
    if compared_profile.is_none() || !terminal_prompts_available() {
        return Ok(());
    }

    // Phase 40 Plan 40-05 (D-20 manual replay of upstream 9b07bf7):
    // load the compared profile's `filesystem.suppress_save_prompt` list
    // so candidate denials matching those paths are filtered out of the
    // save-profile patch before the prompt sees them.
    //
    // Failure to load the compared profile here is non-fatal — the
    // prompt still proceeds with an empty suppression filter (the field
    // is purely a UX gate; missing suppression list = no suppression,
    // which is the conservative default).
    let suppress_save_prompt = compared_profile
        .and_then(|name| profile::load_profile(name).ok())
        .map(|profile| profile.filesystem.suppress_save_prompt.clone())
        .unwrap_or_default();
    let ignored_denial_paths: Vec<PathBuf> = suppress_save_prompt
        .iter()
        .map(|raw| canonicalize_suppress_entry(raw))
        .collect();

    let Some(patch) = build_run_profile_patch(
        policy_explanations,
        error_observation,
        caps,
        &ignored_denial_paths,
    )?
    else {
        return Ok(());
    };

    let cmd_name = command_name(command)?;
    let has_overrides = patch_has_policy_overrides(&patch);

    prompt_println("");
    print_patch_preview(&patch);

    if let Some(existing_profile) = compared_profile
        .filter(|name| profile::is_valid_profile_name(name) && profile::is_user_override(name))
    {
        let confirmed = if has_overrides {
            confirm_typed_word(
                &format!(
                    "Update existing user profile '{}' with these paths, including policy overrides? Type 'override' to confirm: ",
                    existing_profile
                ),
                "override",
            )?
        } else {
            confirm(&format!(
                "Update existing user profile '{}' with denied paths? [y/N] ",
                existing_profile
            ))?
        };

        if confirmed {
            let prepared = prepare_profile_save_from_patch(
                &patch,
                &cmd_name,
                existing_profile,
                compared_profile,
            )?;
            write_profile(&prepared)?;
            print_profile_save(&prepared, command);
        }
        return Ok(());
    }

    let suggested = suggested_profile_name(compared_profile);
    let Some(profile_name) = prompt_profile_name(suggested.as_deref())? else {
        return Ok(());
    };

    if has_overrides
        && !confirm_typed_word(
            "Save profile with the policy overrides shown above? Type 'override' to confirm: ",
            "override",
        )?
    {
        return Ok(());
    }

    let prepared =
        prepare_profile_save_from_patch(&patch, &cmd_name, &profile_name, compared_profile)?;
    write_profile(&prepared)?;
    print_profile_save(&prepared, command);

    Ok(())
}

/// Prompt for a new profile name, re-prompting on invalid or shadowed names
/// until the user enters a valid name or presses Enter to skip.
///
/// Returns `Ok(None)` when the user skips.
fn prompt_profile_name(suggested: Option<&str>) -> Result<Option<String>> {
    let mut first = true;
    loop {
        let prompt = if first {
            if let Some(suggested_name) = suggested {
                format!(
                    "Save denied paths as user profile? Enter a name (suggested: {}, or press Enter to skip): ",
                    suggested_name
                )
            } else {
                "Save denied paths as user profile? Enter a name (or press Enter to skip): "
                    .to_string()
            }
        } else {
            "Enter a name (or press Enter to skip): ".to_string()
        };
        if first {
            first = false;
        }

        let input = terminal_prompt::read_text_line(&prompt)?;
        let candidate = input.trim();

        if candidate.is_empty() {
            return Ok(None);
        }

        if !profile::is_valid_profile_name(candidate) {
            prompt_println(&format!(
                "{}",
                "Invalid profile name. Use only letters, numbers, and hyphens.".red()
            ));
            continue;
        }

        if would_shadow_existing_profile(candidate) {
            prompt_println(&format!(
                "{}",
                format!(
                    "Cannot save '{}' as a user profile because it would shadow an existing built-in or pack profile of the same name. Choose a different name.",
                    candidate
                )
                .red()
            ));
            continue;
        }

        return Ok(Some(candidate.to_string()));
    }
}

pub(crate) fn command_name(command: &[String]) -> Result<String> {
    command
        .first()
        .and_then(|command| std::path::Path::new(command).file_name())
        .and_then(|name| name.to_str())
        .map(ToOwned::to_owned)
        .ok_or_else(|| NonoError::LearnError("Cannot derive profile name from command".to_string()))
}

/// Explicit-yes confirmation: only `y`/`yes` grants; empty input, Enter and anything else
/// deny. There is deliberately no default-yes form (D-24).
pub(crate) fn confirm(prompt: &str) -> Result<bool> {
    confirm_with(prompt, terminal_prompt::read_consent_line)
}

/// Confirm an irreversible/security-sensitive action by requiring the user to
/// type an exact word (case-insensitive). A single `y` is not accepted.
pub(crate) fn confirm_typed_word(prompt: &str, expected: &str) -> Result<bool> {
    confirm_typed_word_with(prompt, expected, terminal_prompt::read_consent_line)
}

fn confirm_with(prompt: &str, read: impl FnOnce(&str) -> nono::Result<String>) -> Result<bool> {
    let input = read(prompt.trim_end())?;
    Ok(terminal_prompt::is_affirmative_response(&input))
}

fn confirm_typed_word_with(
    prompt: &str,
    expected: &str,
    read: impl FnOnce(&str) -> nono::Result<String>,
) -> Result<bool> {
    let input = read(prompt.trim_end())?;
    Ok(input.trim().eq_ignore_ascii_case(expected))
}

pub(crate) fn suggested_profile_name(compared_profile: Option<&str>) -> Option<String> {
    let candidate = compared_profile
        .filter(|name| profile::is_valid_profile_name(name) && !profile::is_user_override(name))
        .map(|name| format!("{}-local", name))?;
    if would_shadow_existing_profile(&candidate) {
        return None;
    }
    Some(candidate)
}

/// Return true when writing `$XDG_CONFIG_HOME/nono/profiles/<name>.json` would shadow
/// a built-in or installed pack profile of the same name. User files are loaded
/// in preference to built-ins and pack-store profiles, so saving under an
/// existing profile's name silently reroutes all future `--profile <name>`
/// invocations to the user file and intercepts any `"extends": "<name>"` chains.
///
/// Promoted to `pub(crate)` in Phase 36.5 (D-36.5-D1) so `cmd_promote`'s
/// `reserved_profile_source` wrapper can reuse the same check without
/// duplicating the policy lookup. Returns `true` on policy load failure
/// (fail-closed per CLAUDE.md § Configuration load failures must be fatal).
pub(crate) fn would_shadow_existing_profile(profile_name: &str) -> bool {
    // If a user file already exists at this name, the user has already chosen
    // to override it — writing there is an explicit update, not a new shadow.
    if profile::is_user_override(profile_name) {
        return false;
    }
    // Only block names that match embedded built-ins. Pack profiles are
    // referenced by their full `org/name` key (e.g. `always-further/hermes`),
    // which is an invalid profile name, so a short user profile name like
    // `hermes` cannot shadow a pack profile.
    crate::policy::load_embedded_policy()
        .map(|policy| policy.profiles.contains_key(profile_name))
        .unwrap_or(true)
}

pub(crate) fn write_profile(prepared: &PreparedProfileSave) -> Result<()> {
    let profiles_dir = prepared.profile_path.parent().ok_or_else(|| {
        NonoError::LearnError("Failed to determine profiles directory".to_string())
    })?;
    std::fs::create_dir_all(profiles_dir).map_err(|e| {
        NonoError::LearnError(format!(
            "Failed to create profiles directory {}: {}",
            profiles_dir.display(),
            e
        ))
    })?;

    let profile_json = serde_json::to_string_pretty(&prepared.profile)
        .map_err(|e| NonoError::LearnError(format!("Failed to serialize profile: {}", e)))?;
    atomic_write(
        &prepared.profile_path,
        format!("{profile_json}\n").as_bytes(),
    )
}

/// Write `contents` to `path` atomically: write to a sibling temp file, fsync,
/// then rename. On crash or disk-full mid-write, the original file at `path`
/// is left intact rather than truncated.
fn atomic_write(path: &Path, contents: &[u8]) -> Result<()> {
    let dir = path.parent().ok_or_else(|| {
        NonoError::LearnError(format!(
            "Failed to determine parent directory of {}",
            path.display()
        ))
    })?;
    let file_name = path
        .file_name()
        .ok_or_else(|| NonoError::LearnError(format!("Invalid profile path {}", path.display())))?;

    // Use a sibling temp file so the final rename is same-filesystem and
    // therefore atomic on POSIX.
    let mut tmp_name = std::ffi::OsString::from(".");
    tmp_name.push(file_name);
    tmp_name.push(format!(".tmp.{}", std::process::id()));
    let tmp_path = dir.join(&tmp_name);

    let write_err = |stage: &str, e: std::io::Error| {
        NonoError::LearnError(format!(
            "Failed to {} profile {}: {}",
            stage,
            path.display(),
            e
        ))
    };

    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(&tmp_path)
        .map_err(|e| write_err("open temp file for", e))?;
    if let Err(e) = file.write_all(contents) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(write_err("write", e));
    }
    if let Err(e) = file.sync_all() {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(write_err("sync", e));
    }
    drop(file);

    if let Err(e) = std::fs::rename(&tmp_path, path) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(write_err("rename into place", e));
    }
    Ok(())
}

pub(crate) fn print_profile_save(prepared: &PreparedProfileSave, command: &[String]) {
    let status = match prepared.action {
        SaveAction::Created => "Profile saved:",
        SaveAction::Updated => "Profile updated:",
    };

    prompt_println(&format!(
        "\n{} {}",
        status.green(),
        prepared.profile_path.display()
    ));

    let override_count = prepared.profile.policy.bypass_protection.len();
    if override_count > 0 {
        prompt_println(&format!(
            "{}",
            format!(
                "  ({} path{} with policy.bypass_protection — review the profile before sharing)",
                override_count,
                if override_count == 1 { "" } else { "s" }
            )
            .yellow()
        ));
    }

    prompt_println(&format!(
        "Run with: {} {} -- {}",
        "nono run --profile".bold(),
        prepared.profile_name,
        format_command_line(command)
    ));
}

/// Print a preview of what paths will be written to the profile.
///
/// Highlights `bypass_protection` entries with a visible warning since those
/// bypass nono's built-in sensitive-path protection.
pub(crate) fn print_patch_preview(patch: &profile::Profile) {
    let sections: &[(&str, &[String])] = &[
        ("read+write dirs", &patch.filesystem.allow),
        ("read dirs", &patch.filesystem.read),
        ("write dirs", &patch.filesystem.write),
        ("read+write files", &patch.filesystem.allow_file),
        ("read files", &patch.filesystem.read_file),
        ("write files", &patch.filesystem.write_file),
    ];

    let has_entries = sections.iter().any(|(_, paths)| !paths.is_empty());
    if !has_entries && patch.policy.bypass_protection.is_empty() {
        return;
    }

    let t = theme::current();
    prompt_println(&format!(
        "{}",
        theme::fg("[nono] Paths to be saved as grants:", t.brand).bold()
    ));
    for (label, paths) in sections {
        for path in *paths {
            let is_override = patch.policy.bypass_protection.contains(path);
            if is_override {
                prompt_println(&format!(
                    "  {}  {} ({})",
                    "⚠".red(),
                    theme::fg(path, t.text).bold(),
                    label
                ));
            } else {
                prompt_println(&format!(
                    "  {}  ({})",
                    theme::fg(path, t.text).bold(),
                    label
                ));
            }
        }
    }

    if !patch.policy.bypass_protection.is_empty() {
        prompt_println(&format!(
            "{}",
            "\n[nono] ⚠  The marked paths are normally blocked by security policy.".red()
        ));
        prompt_println(&format!(
            "{}",
            "[nono]    Saving them adds policy.bypass_protection, which weakens sandbox protection."
                .red()
        ));
    }
}

/// Return true if the patch includes any `policy.bypass_protection` entries.
pub(crate) fn patch_has_policy_overrides(patch: &profile::Profile) -> bool {
    !patch.policy.bypass_protection.is_empty()
}

fn prompt_println(message: &str) {
    terminal_prompt::write_best_effort_line(message);
}

pub(crate) fn prepare_profile_save_from_patch(
    patch: &profile::Profile,
    cmd_name: &str,
    profile_name: &str,
    compared_profile: Option<&str>,
) -> Result<PreparedProfileSave> {
    let profile_path = profile::resolve_user_profile_path(profile_name)?;

    if profile_path.exists() {
        let mut existing = profile::load_raw_profile_from_path(&profile_path)?;
        merge_profile_patch(&mut existing, patch);

        return Ok(PreparedProfileSave {
            action: SaveAction::Updated,
            profile_name: profile_name.to_string(),
            profile_path,
            profile: existing,
        });
    }

    let profile_path = profile::get_user_profile_path(profile_name)?;
    let mut new_profile = patch.clone();
    let extends = compared_profile
        .filter(|name| {
            (profile::is_valid_profile_name(name) || profile::is_registry_ref(name))
                && *name != profile_name
        })
        .map(|name| vec![name.to_string()]);
    let has_base = extends.is_some();
    new_profile.extends = extends;
    new_profile.meta = profile::ProfileMeta {
        name: profile_name.to_string(),
        version: "1.0.0".to_string(),
        description: Some(if has_base {
            format!("Runtime-discovered path additions for {}", cmd_name)
        } else {
            format!("Runtime-discovered path profile for {}", cmd_name)
        }),
        author: None,
    };

    Ok(PreparedProfileSave {
        action: SaveAction::Created,
        profile_name: profile_name.to_string(),
        profile_path,
        profile: new_profile,
    })
}

fn build_run_profile_patch(
    policy_explanations: &[PolicyExplanation],
    error_observation: &ErrorObservation,
    caps: &CapabilitySet,
    ignored_denial_paths: &[PathBuf],
) -> Result<Option<profile::Profile>> {
    let mut grants: BTreeMap<PathBuf, PatchGrant> = BTreeMap::new();
    // Fail closed: if the protected roots cannot be resolved, no patch is built.
    let protected_roots = protected_paths::ProtectedRoots::from_defaults()?;

    for explanation in policy_explanations {
        note_protected_refusal(&add_patch_grant(
            &mut grants,
            &explanation.path,
            explanation.access,
            &explanation.reason,
            ignored_denial_paths,
            protected_roots.as_paths(),
        ));
    }

    for hint in &error_observation.path_hints {
        match query_ext::query_path(&hint.path, hint.access, caps, &[]) {
            Ok(query_ext::QueryResult::Denied { reason, .. })
                if matches!(
                    reason.as_str(),
                    "sensitive_path" | "insufficient_access" | "path_not_granted"
                ) =>
            {
                note_protected_refusal(&add_patch_grant(
                    &mut grants,
                    &hint.path,
                    hint.access,
                    &reason,
                    ignored_denial_paths,
                    protected_roots.as_paths(),
                ));
            }
            _ => {}
        }
    }

    if grants.is_empty() {
        return Ok(None);
    }

    let home = crate::config::validated_home()?;
    let home_path = Path::new(&home);
    let mut allow = BTreeSet::new();
    let mut read = BTreeSet::new();
    let mut write = BTreeSet::new();
    let mut allow_file = BTreeSet::new();
    let mut read_file = BTreeSet::new();
    let mut write_file = BTreeSet::new();
    let mut bypass_protection = BTreeSet::new();

    for (path, grant) in grants {
        let shortened = shorten_path_for_profile(&path, home_path);
        if grant.bypass_protection {
            bypass_protection.insert(shortened.clone());
        }

        match (grant.access, grant.is_file) {
            (AccessMode::Read, false) => {
                read.insert(shortened);
            }
            (AccessMode::Write, false) => {
                write.insert(shortened);
            }
            (AccessMode::ReadWrite, false) => {
                allow.insert(shortened);
            }
            (AccessMode::Read, true) => {
                read_file.insert(shortened);
            }
            (AccessMode::Write, true) => {
                write_file.insert(shortened);
            }
            (AccessMode::ReadWrite, true) => {
                allow_file.insert(shortened);
            }
        }
    }

    let mut patch = profile::Profile::default();
    patch.filesystem.allow = allow.into_iter().collect();
    patch.filesystem.read = read.into_iter().collect();
    patch.filesystem.write = write.into_iter().collect();
    patch.filesystem.allow_file = allow_file.into_iter().collect();
    patch.filesystem.read_file = read_file.into_iter().collect();
    patch.filesystem.write_file = write_file.into_iter().collect();
    patch.policy.bypass_protection = bypass_protection.into_iter().collect();

    Ok(Some(patch))
}

/// Tell the user a grant was refused because it overlaps protected nono state.
/// The path is printed with `{:?}` so control characters are escaped.
fn note_protected_refusal(outcome: &PatchGrantOutcome) {
    match outcome {
        PatchGrantOutcome::Refused { reason, target } => prompt_println(&format!(
            "[nono] Not saving a grant for {:?}: {}.",
            target,
            reason.describe()
        )),
        PatchGrantOutcome::Added | PatchGrantOutcome::Ignored => {}
    }
}

/// Result of offering one denied path to the profile-save patch.
#[derive(Debug, PartialEq, Eq)]
enum PatchGrantOutcome {
    /// The grant was recorded (or merged into an existing grant).
    Added,
    /// The user's compared profile suppresses saving this path.
    Ignored,
    /// The one grant choke point refused the target (protected nono state, a
    /// sensitive-root directory, or an unresolvable path). The reason decides
    /// the message (R4); the canonical target is what was classified.
    Refused {
        reason: query_ext::RefusalReason,
        target: PathBuf,
    },
}

fn add_patch_grant(
    grants: &mut BTreeMap<PathBuf, PatchGrant>,
    path: &Path,
    access: AccessMode,
    reason: &str,
    ignored_denial_paths: &[PathBuf],
    protected_roots: &[PathBuf],
) -> PatchGrantOutcome {
    // D-16/R1: ONE decision. The canonical target that is classified here is
    // the exact value recorded below, never the raw agent-supplied spelling.
    let decision = query_ext::decide_grant(path, access);
    let target = decision.target().to_path_buf();

    // Phase 40 Plan 40-05 (D-20 manual replay of upstream 9b07bf7):
    // skip denied paths that the user's compared profile lists under
    // `filesystem.suppress_save_prompt` (or its `ignore` serde alias).
    // Match both the raw path and the suggested target so prefix-style
    // suppression entries (e.g. `/etc`) cover sub-paths (`/etc/foo`).
    if matches_ignored_denial(path, ignored_denial_paths)
        || matches_ignored_denial(&target, ignored_denial_paths)
    {
        return PatchGrantOutcome::Ignored;
    }

    let is_file = match decision {
        query_ext::GrantDecision::Grant { is_file, .. } => is_file,
        query_ext::GrantDecision::Refused { reason, target } => {
            return PatchGrantOutcome::Refused { reason, target };
        }
    };

    // #1941: a saved grant outlives the session, so a target inside protected
    // nono state (or a directory containing it) is refused outright. The
    // choke point already applied the production protected roots; the roots
    // the caller loaded are re-checked here as defense in depth.
    if protected_paths::profile_save_target_overlaps_protected_root(
        &target,
        is_file,
        protected_roots,
    ) {
        return PatchGrantOutcome::Refused {
            reason: query_ext::RefusalReason::ProtectedState,
            target,
        };
    }

    match grants.get_mut(&target) {
        Some(existing) => {
            existing.access = merge_access(existing.access, access);
            existing.is_file |= is_file;
            existing.bypass_protection |= reason == "sensitive_path";
        }
        None => {
            grants.insert(
                target,
                PatchGrant {
                    access,
                    is_file,
                    bypass_protection: reason == "sensitive_path",
                },
            );
        }
    }
    PatchGrantOutcome::Added
}

/// Returns true if `path` matches any entry in `ignored_denial_paths` —
/// either as an exact canonical-path match OR a `Path::starts_with`
/// component-wise prefix match. Mirrors upstream 9b07bf7's
/// `matches_ignored_denial` semantics.
///
/// Uses `nono::try_canonicalize` to resolve symlinks at the comparison
/// boundary (CLAUDE.md § Path Security: canonicalize at enforcement
/// boundary). Component-wise `Path::starts_with` (not string
/// `starts_with`) prevents the classic `/home` vs `/homeevil` footgun.
fn matches_ignored_denial(path: &Path, ignored_denial_paths: &[PathBuf]) -> bool {
    if ignored_denial_paths.is_empty() {
        return false;
    }
    let canonical = nono::try_canonicalize(path);
    ignored_denial_paths
        .iter()
        .any(|ignored| canonical == *ignored || canonical.starts_with(ignored))
}

/// Expand a `suppress_save_prompt` entry (as authored in JSON) into a
/// canonicalized `PathBuf` for comparison against runtime denial paths.
///
/// Handles the `~/...` shorthand emitted by `shorten_path_for_profile`
/// (the inverse direction) and then defers to `nono::try_canonicalize`
/// so symlinks resolve at the comparison boundary. Best-effort: a
/// non-existent path yields its (expanded) literal form — this is the
/// correct fail-safe for a UX suppression list (no canonical resolution
/// means no prefix collapse, which is the conservative shape).
/// Canonicalize a single `suppress_save_prompt` entry from a profile.
///
/// Expands `~/` prefixes using the validated home directory, then applies
/// best-effort `try_canonicalize` to resolve symlinks. Used both internally
/// and by `execution_runtime` when pre-computing the denied-path suppression
/// list for `DiagnosticFormatter::with_suppressed_paths`.
pub fn canonicalize_suppress_path(raw: &str) -> PathBuf {
    canonicalize_suppress_entry(raw)
}

fn canonicalize_suppress_entry(raw: &str) -> PathBuf {
    let expanded = if let Some(rest) = raw.strip_prefix("~/") {
        match crate::config::validated_home() {
            Ok(home) => Path::new(&home).join(rest),
            Err(_) => PathBuf::from(raw),
        }
    } else if raw == "~" {
        match crate::config::validated_home() {
            Ok(home) => PathBuf::from(home),
            Err(_) => PathBuf::from(raw),
        }
    } else {
        PathBuf::from(raw)
    };
    nono::try_canonicalize(&expanded)
}

fn merge_access(existing: AccessMode, requested: AccessMode) -> AccessMode {
    if existing == requested {
        existing
    } else {
        AccessMode::ReadWrite
    }
}

pub(crate) fn merge_profile_patch(profile: &mut profile::Profile, patch: &profile::Profile) {
    profile.filesystem.allow =
        profile::dedup_append(&profile.filesystem.allow, &patch.filesystem.allow);
    profile.filesystem.read =
        profile::dedup_append(&profile.filesystem.read, &patch.filesystem.read);
    profile.filesystem.write =
        profile::dedup_append(&profile.filesystem.write, &patch.filesystem.write);
    profile.filesystem.allow_file =
        profile::dedup_append(&profile.filesystem.allow_file, &patch.filesystem.allow_file);
    profile.filesystem.read_file =
        profile::dedup_append(&profile.filesystem.read_file, &patch.filesystem.read_file);
    profile.filesystem.write_file =
        profile::dedup_append(&profile.filesystem.write_file, &patch.filesystem.write_file);
    profile.policy.bypass_protection = profile::dedup_append(
        &profile.policy.bypass_protection,
        &patch.policy.bypass_protection,
    );
}

pub(crate) fn shorten_path_for_profile(path: &Path, home_path: &Path) -> String {
    if path.starts_with(home_path) {
        match path.strip_prefix(home_path) {
            Ok(relative) => format!("~/{}", relative.display()),
            Err(_) => path.display().to_string(),
        }
    } else {
        path.display().to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_env::{lock_env, EnvVarGuard};
    use tempfile::TempDir;

    fn reader(answer: &'static str) -> impl FnOnce(&str) -> nono::Result<String> {
        move |_| Ok(answer.to_string())
    }

    #[test]
    fn confirm_empty_input_is_denied() {
        for denied in ["", "\n", "maybe\n"] {
            let r = confirm_with("Update? [y/N] ", reader(denied)).expect("read ok");
            assert!(!r, "{denied:?} must deny");
        }
        for granted in ["y\n", "YES\n"] {
            let r = confirm_with("Update? [y/N] ", reader(granted)).expect("read ok");
            assert!(r, "{granted:?} must grant");
        }
    }

    #[test]
    fn confirm_typed_word_empty_input_is_denied() {
        for denied in ["", "y\n"] {
            let r = confirm_typed_word_with("t: ", "override", reader(denied)).expect("read ok");
            assert!(!r, "{denied:?} must deny");
        }
        let r = confirm_typed_word_with("t: ", "override", reader("Override\n")).expect("ok");
        assert!(r);
    }

    #[test]
    fn confirm_read_failure_denies_by_error() {
        let err = |_: &str| -> nono::Result<String> {
            Err(nono::NonoError::SandboxInit("no console".to_string()))
        };
        assert!(confirm_with("p", err).is_err());
    }

    #[test]
    fn build_run_profile_patch_adds_override_deny_for_sensitive_file() {
        let _env_lock = lock_env();
        let temp_home = TempDir::new().expect("temp home");
        let _env = EnvVarGuard::set_all(&[("HOME", temp_home.path().to_str().expect("home path"))]);

        let target = temp_home.path().join(".claude").join("settings.json");
        std::fs::create_dir_all(target.parent().expect("parent")).expect("mkdir");
        std::fs::write(&target, b"{}").expect("write");

        let explanation = PolicyExplanation {
            path: target,
            access: AccessMode::Read,
            reason: "sensitive_path".to_string(),
        };

        let patch = build_run_profile_patch(
            &[explanation],
            &ErrorObservation::default(),
            &CapabilitySet::new(),
            &[],
        )
        .expect("build patch")
        .expect("patch");

        assert_eq!(patch.filesystem.read_file, vec!["~/.claude/settings.json"]);
        assert_eq!(
            patch.policy.bypass_protection,
            vec!["~/.claude/settings.json"]
        );
    }

    fn protected_fixture() -> (TempDir, PathBuf, Vec<PathBuf>) {
        let temp = TempDir::new().expect("temp home");
        let home = temp.path().to_path_buf();
        let protected = home.join(".nono");
        std::fs::create_dir_all(protected.join("sub")).expect("mkdir protected");
        (temp, home, vec![protected])
    }

    /// WR-03: an existing AppData/config directory is never saved as a grant.
    /// IN-08: the fixture creates its own config dir under a temp HOME, so the
    /// assertion can never be skipped for want of a host config directory.
    #[test]
    fn existing_sensitive_directory_is_refused() {
        let _env_lock = lock_env();
        let temp_home = TempDir::new().expect("temp home");
        let config_dir = temp_home.path().join(".config");
        std::fs::create_dir_all(&config_dir).expect("mkdir config");
        let _env = EnvVarGuard::set_all(&[
            ("HOME", temp_home.path().to_str().expect("home path")),
            ("XDG_CONFIG_HOME", config_dir.to_str().expect("config path")),
        ]);
        assert_eq!(
            dirs::config_dir().as_deref(),
            Some(config_dir.as_path()),
            "precondition: the injected config dir must be the one dirs resolves"
        );
        let mut grants = BTreeMap::new();
        let outcome = add_patch_grant(
            &mut grants,
            &config_dir,
            AccessMode::Read,
            "path_not_granted",
            &[],
            &[],
        );
        // R4: a sensitive root is NOT "protected nono state".
        assert!(
            matches!(
                outcome,
                PatchGrantOutcome::Refused {
                    reason: query_ext::RefusalReason::SensitiveRoot,
                    ..
                }
            ),
            "got {outcome:?}"
        );
        assert!(grants.is_empty(), "a refused grant must not be recorded");
    }

    /// R1 (REVIEW-2 CR-01): the saved key is the CANONICAL target, so an agent
    /// symlink cannot be re-pointed after the operator approved it.
    #[test]
    fn saved_grant_is_canonical_not_the_symlink_spelling() {
        let _env_lock = lock_env();
        let temp_home = TempDir::new().expect("temp home");
        let home = temp_home.path().canonicalize().expect("canon");
        let _env = EnvVarGuard::set_all(&[("HOME", home.to_str().expect("home path"))]);
        let real = home.join("elsewhere");
        std::fs::create_dir_all(&real).expect("mkdir real");
        std::fs::create_dir_all(home.join("ws")).expect("mkdir ws");
        std::os::unix::fs::symlink(&real, home.join("ws").join("l")).expect("ln");

        for raw in [
            home.join("ws").join("l"),
            home.join("ws").join("l").join("new"),
        ] {
            let mut grants = BTreeMap::new();
            let outcome = add_patch_grant(
                &mut grants,
                &raw,
                AccessMode::Write,
                "path_not_granted",
                &[],
                &[],
            );
            assert_eq!(outcome, PatchGrantOutcome::Added, "{raw:?}");
            assert!(
                grants.contains_key(&real),
                "saved key must be the canonical target {real:?}, got {:?}",
                grants.keys().collect::<Vec<_>>()
            );
            assert!(
                grants.keys().all(|k| !k.starts_with(home.join("ws"))),
                "the link spelling must never be persisted: {:?}",
                grants.keys().collect::<Vec<_>>()
            );
        }
    }

    /// R2 / IN-01 (REVIEW-2): a `..` that survives canonicalization is refused,
    /// never saved in its raw spelling.
    #[test]
    fn unresolvable_parent_dir_is_refused_not_saved() {
        let _env_lock = lock_env();
        let temp_home = TempDir::new().expect("temp home");
        let home = temp_home.path().canonicalize().expect("canon");
        let _env = EnvVarGuard::set_all(&[("HOME", home.to_str().expect("home path"))]);
        std::fs::create_dir_all(home.join("proj")).expect("mkdir");
        let raw = home.join("proj").join("nope").join("..").join("x");
        let mut grants = BTreeMap::new();
        let outcome = add_patch_grant(
            &mut grants,
            &raw,
            AccessMode::Write,
            "path_not_granted",
            &[],
            &[],
        );
        assert!(
            matches!(
                outcome,
                PatchGrantOutcome::Refused {
                    reason: query_ext::RefusalReason::Unresolvable,
                    ..
                }
            ),
            "got {outcome:?}"
        );
        assert!(grants.is_empty(), "nothing may be recorded for a `..` path");
    }

    #[test]
    fn protected_root_inside_is_refused() {
        let (_temp, home, roots) = protected_fixture();
        let mut grants = BTreeMap::new();
        let outcome = add_patch_grant(
            &mut grants,
            &home.join(".nono").join("sub"),
            AccessMode::Read,
            "path_not_granted",
            &[],
            &roots,
        );
        assert!(matches!(
            outcome,
            PatchGrantOutcome::Refused {
                reason: query_ext::RefusalReason::ProtectedState,
                ..
            }
        ));
        assert!(grants.is_empty(), "a refused grant must not be recorded");
    }

    #[test]
    fn protected_root_contained_by_target_is_refused() {
        let (_temp, home, roots) = protected_fixture();
        let mut grants = BTreeMap::new();
        // The home directory contains the protected root: granting it would
        // grant the protected state.
        let outcome = add_patch_grant(
            &mut grants,
            &home,
            AccessMode::Read,
            "path_not_granted",
            &[],
            &roots,
        );
        assert!(matches!(
            outcome,
            PatchGrantOutcome::Refused {
                reason: query_ext::RefusalReason::ProtectedState,
                ..
            }
        ));
        assert!(grants.is_empty());
    }

    #[test]
    fn protected_root_valid_denial_is_still_added() {
        let (_temp, home, roots) = protected_fixture();
        let project = home.join("project");
        std::fs::create_dir_all(&project).expect("mkdir project");
        let mut grants = BTreeMap::new();
        let outcome = add_patch_grant(
            &mut grants,
            &project,
            AccessMode::Read,
            "path_not_granted",
            &[],
            &roots,
        );
        assert_eq!(outcome, PatchGrantOutcome::Added);
        assert!(grants.contains_key(&project));
    }

    #[test]
    fn add_patch_grant_missing_home_child_uses_exact_path() {
        let _env_lock = lock_env();
        let temp_home = TempDir::new().expect("temp home");
        let _env = EnvVarGuard::set_all(&[("HOME", temp_home.path().to_str().expect("home path"))]);
        let missing = temp_home.path().join("newfile");
        let mut grants = BTreeMap::new();
        let outcome = add_patch_grant(
            &mut grants,
            &missing,
            AccessMode::Write,
            "path_not_granted",
            &[],
            &[],
        );
        assert_eq!(outcome, PatchGrantOutcome::Added);
        let grant = grants.get(&missing).expect("exact path grant");
        assert!(grant.is_file, "exact missing child is a file grant");
        assert!(
            !grants.contains_key(temp_home.path()),
            "never the home directory"
        );

        let mut grants = BTreeMap::new();
        let root_child = PathBuf::from("/nono-test-missing-x");
        let outcome = add_patch_grant(
            &mut grants,
            &root_child,
            AccessMode::Write,
            "path_not_granted",
            &[],
            &[],
        );
        assert_eq!(outcome, PatchGrantOutcome::Added);
        assert!(grants.contains_key(&root_child));
        assert!(!grants.contains_key(Path::new("/")), "never the root");
    }

    #[test]
    fn build_run_profile_patch_merges_read_and_write_to_allow_file() {
        let _env_lock = lock_env();
        let temp_home = TempDir::new().expect("temp home");
        let _env = EnvVarGuard::set_all(&[("HOME", temp_home.path().to_str().expect("home path"))]);

        let target = temp_home.path().join("config.json");
        std::fs::write(&target, b"{}").expect("write");

        let read = PolicyExplanation {
            path: target.clone(),
            access: AccessMode::Read,
            reason: "path_not_granted".to_string(),
        };
        let write = PolicyExplanation {
            path: target,
            access: AccessMode::Write,
            reason: "insufficient_access".to_string(),
        };

        let patch = build_run_profile_patch(
            &[read, write],
            &ErrorObservation::default(),
            &CapabilitySet::new(),
            &[],
        )
        .expect("build patch")
        .expect("patch");

        assert_eq!(patch.filesystem.allow_file, vec!["~/config.json"]);
        assert!(patch.filesystem.read_file.is_empty());
        assert!(patch.filesystem.write_file.is_empty());
    }

    #[test]
    fn build_run_profile_patch_suppresses_paths_in_ignored_denial_list() {
        // Phase 40 Plan 40-05 (D-20 manual replay of upstream 9b07bf7):
        // verify that paths matching `suppress_save_prompt` entries are
        // filtered out of the save-profile patch before they reach the
        // interactive prompt.
        let _env_lock = lock_env();
        let temp_home = TempDir::new().expect("temp home");
        let _env = EnvVarGuard::set_all(&[("HOME", temp_home.path().to_str().expect("home path"))]);

        let suppressed_target = temp_home.path().join("secret.json");
        std::fs::write(&suppressed_target, b"{}").expect("write secret");
        let visible_target = temp_home.path().join("visible.json");
        std::fs::write(&visible_target, b"{}").expect("write visible");

        // Canonicalize the suppressed path the same way the runtime does
        // (mirrors `canonicalize_suppress_entry` after `~/...` expansion).
        let canonical_suppressed = nono::try_canonicalize(&suppressed_target);

        let suppressed_denial = PolicyExplanation {
            path: suppressed_target,
            access: AccessMode::Read,
            reason: "path_not_granted".to_string(),
        };
        let visible_denial = PolicyExplanation {
            path: visible_target,
            access: AccessMode::Read,
            reason: "path_not_granted".to_string(),
        };

        let patch = build_run_profile_patch(
            &[suppressed_denial, visible_denial],
            &ErrorObservation::default(),
            &CapabilitySet::new(),
            &[canonical_suppressed],
        )
        .expect("build patch")
        .expect("patch");

        // visible.json must appear; secret.json must be filtered out.
        assert_eq!(patch.filesystem.read_file, vec!["~/visible.json"]);
        assert!(
            !patch
                .filesystem
                .read_file
                .iter()
                .any(|p| p.contains("secret.json")),
            "secret.json must be suppressed from save-profile patch"
        );
    }

    #[test]
    fn build_run_profile_patch_suppresses_via_directory_prefix() {
        // Phase 40 Plan 40-05: directory-prefix entries in
        // `suppress_save_prompt` should cover sub-paths via
        // component-wise `Path::starts_with` (not string starts_with).
        let _env_lock = lock_env();
        let temp_home = TempDir::new().expect("temp home");
        let _env = EnvVarGuard::set_all(&[("HOME", temp_home.path().to_str().expect("home path"))]);

        let nested_dir = temp_home.path().join(".secrets");
        std::fs::create_dir_all(&nested_dir).expect("mkdir");
        let nested_target = nested_dir.join("creds.toml");
        std::fs::write(&nested_target, b"").expect("write nested");

        let canonical_dir = nono::try_canonicalize(&nested_dir);

        let denial = PolicyExplanation {
            path: nested_target,
            access: AccessMode::Read,
            reason: "path_not_granted".to_string(),
        };

        let patch = build_run_profile_patch(
            &[denial],
            &ErrorObservation::default(),
            &CapabilitySet::new(),
            &[canonical_dir],
        )
        .expect("build patch");

        assert!(
            patch.is_none(),
            "directory-prefix suppression must filter the only candidate, leaving no patch"
        );
    }

    #[test]
    fn build_run_profile_patch_empty_ignored_list_is_noop() {
        // Phase 40 Plan 40-05: empty `ignored_denial_paths` must short-circuit
        // (no syscall traffic from canonicalization) and pass all denials through.
        let _env_lock = lock_env();
        let temp_home = TempDir::new().expect("temp home");
        let _env = EnvVarGuard::set_all(&[("HOME", temp_home.path().to_str().expect("home path"))]);

        let target = temp_home.path().join("file.json");
        std::fs::write(&target, b"").expect("write");

        let denial = PolicyExplanation {
            path: target,
            access: AccessMode::Read,
            reason: "path_not_granted".to_string(),
        };

        let patch = build_run_profile_patch(
            &[denial],
            &ErrorObservation::default(),
            &CapabilitySet::new(),
            &[],
        )
        .expect("build patch")
        .expect("patch present");

        assert_eq!(patch.filesystem.read_file, vec!["~/file.json"]);
    }

    #[test]
    fn filesystem_config_accepts_suppress_save_prompt_and_ignore_alias() {
        // Phase 40 Plan 40-05: serde deserialize round-trip for the new
        // `suppress_save_prompt` field — both the canonical key and the
        // upstream-compatible `ignore` alias should produce identical
        // FilesystemConfig values (mirrors D-36-B3 bypass_protection /
        // override_deny alias discipline).
        let canonical = r#"{"suppress_save_prompt": ["/etc", "~/.secrets"]}"#;
        let aliased = r#"{"ignore": ["/etc", "~/.secrets"]}"#;
        let from_canonical: profile::FilesystemConfig =
            serde_json::from_str(canonical).expect("canonical");
        let from_aliased: profile::FilesystemConfig =
            serde_json::from_str(aliased).expect("aliased");
        assert_eq!(
            from_canonical.suppress_save_prompt, from_aliased.suppress_save_prompt,
            "ignore alias must yield identical suppress_save_prompt"
        );
        assert_eq!(
            from_canonical.suppress_save_prompt,
            vec!["/etc".to_string(), "~/.secrets".to_string()]
        );
    }

    #[test]
    fn prepare_profile_save_from_patch_updates_existing_user_profile() {
        let _env_lock = lock_env();
        let temp_home = TempDir::new().expect("temp home");
        let temp_config = TempDir::new().expect("temp config");
        let _env = EnvVarGuard::set_all(&[
            ("HOME", temp_home.path().to_str().expect("home path")),
            (
                "XDG_CONFIG_HOME",
                temp_config.path().to_str().expect("config path"),
            ),
        ]);

        let existing_path =
            profile::get_user_profile_path("claude-code-local").expect("profile path");
        std::fs::create_dir_all(existing_path.parent().expect("profile dir")).expect("mkdir");
        std::fs::write(
            &existing_path,
            "{\n  \"meta\": {\n    \"name\": \"claude-code-local\",\n    \"version\": \"1.0.0\"\n  },\n  \"filesystem\": {\n    \"read_file\": [\"~/old.json\"]\n  },\n  \"policy\": {\n    \"bypass_protection\": [\"~/old.json\"]\n  }\n}\n",
        )
        .expect("write profile");

        let mut patch = profile::Profile::default();
        patch.filesystem.read_file = vec!["~/.claude/settings.json".to_string()];
        patch.policy.bypass_protection = vec!["~/.claude/settings.json".to_string()];

        let prepared = prepare_profile_save_from_patch(
            &patch,
            "claude",
            "claude-code-local",
            Some("claude-code"),
        )
        .expect("prepare");

        assert!(matches!(prepared.action, SaveAction::Updated));
        assert_eq!(
            prepared.profile.filesystem.read_file,
            vec![
                "~/old.json".to_string(),
                "~/.claude/settings.json".to_string()
            ]
        );
        assert_eq!(
            prepared.profile.policy.bypass_protection,
            vec![
                "~/old.json".to_string(),
                "~/.claude/settings.json".to_string()
            ]
        );
    }

    #[test]
    fn prepare_profile_save_from_patch_preserves_registry_ref_as_extends() {
        let _env_lock = lock_env();
        let temp_home = TempDir::new().expect("temp home");
        let temp_config = TempDir::new().expect("temp config");
        let _env = EnvVarGuard::set_all(&[
            ("HOME", temp_home.path().to_str().expect("home path")),
            (
                "XDG_CONFIG_HOME",
                temp_config.path().to_str().expect("config path"),
            ),
        ]);

        let patch = profile::Profile {
            filesystem: profile::FilesystemConfig {
                suppress_save_prompt: vec!["~/.copilot/settings.json".to_string()],
                ..Default::default()
            },
            ..Default::default()
        };

        let prepared = prepare_profile_save_from_patch(
            &patch,
            "claude",
            "claude-test",
            Some("always-further/claude"),
        )
        .expect("prepare");

        assert!(matches!(prepared.action, SaveAction::Created));
        assert_eq!(
            prepared.profile.extends,
            Some(vec!["always-further/claude".to_string()])
        );
    }

    #[test]
    fn prepare_profile_save_from_patch_preserves_versioned_registry_ref() {
        let _env_lock = lock_env();
        let temp_home = TempDir::new().expect("temp home");
        let temp_config = TempDir::new().expect("temp config");
        let _env = EnvVarGuard::set_all(&[
            ("HOME", temp_home.path().to_str().expect("home path")),
            (
                "XDG_CONFIG_HOME",
                temp_config.path().to_str().expect("config path"),
            ),
        ]);

        let mut patch = profile::Profile::default();
        patch.filesystem.read = vec!["~/workspace".to_string()];

        let prepared = prepare_profile_save_from_patch(
            &patch,
            "claude",
            "claude-test",
            Some("always-further/claude@1.2.0"),
        )
        .expect("prepare");

        assert_eq!(
            prepared.profile.extends,
            Some(vec!["always-further/claude@1.2.0".to_string()])
        );
    }

    #[test]
    fn prepare_profile_save_from_patch_still_avoids_self_reference() {
        let _env_lock = lock_env();
        let temp_home = TempDir::new().expect("temp home");
        let temp_config = TempDir::new().expect("temp config");
        let _env = EnvVarGuard::set_all(&[
            ("HOME", temp_home.path().to_str().expect("home path")),
            (
                "XDG_CONFIG_HOME",
                temp_config.path().to_str().expect("config path"),
            ),
        ]);

        let mut patch = profile::Profile::default();
        patch.filesystem.read = vec!["~/workspace".to_string()];

        let prepared =
            prepare_profile_save_from_patch(&patch, "claude", "my-profile", Some("my-profile"))
                .expect("prepare");

        assert!(prepared.profile.extends.is_none());
    }

    #[test]
    fn would_shadow_existing_profile_flags_known_builtin_names() {
        let _env_lock = lock_env();
        let temp_home = TempDir::new().expect("temp home");
        let temp_config = TempDir::new().expect("temp config");
        let _env = EnvVarGuard::set_all(&[
            ("HOME", temp_home.path().to_str().expect("home path")),
            (
                "XDG_CONFIG_HOME",
                temp_config.path().to_str().expect("config path"),
            ),
        ]);

        // `claude-code` is a known built-in; writing to that user path would shadow it.
        assert!(would_shadow_existing_profile("claude-code"));
        // Names that don't exist as built-ins or pack profiles are fine.
        assert!(!would_shadow_existing_profile("my-unique-saved-profile"));
    }

    #[test]
    fn would_shadow_existing_profile_allows_short_name_matching_pack_install_as() {
        let _env_lock = lock_env();
        let temp_home = TempDir::new().expect("temp home");
        let temp_config = TempDir::new().expect("temp config");
        let _env = EnvVarGuard::set_all(&[
            ("HOME", temp_home.path().to_str().expect("home path")),
            (
                "XDG_CONFIG_HOME",
                temp_config.path().to_str().expect("config path"),
            ),
        ]);

        // Set up a fake pack store: $XDG_CONFIG_HOME/nono/packages/test-ns/test-pack/
        let pack_dir = temp_config
            .path()
            .join("nono")
            .join("packages")
            .join("test-ns")
            .join("test-pack");
        std::fs::create_dir_all(pack_dir.join("profiles")).expect("mkdir pack");

        let manifest = r#"{
            "schema_version": 1,
            "name": "test-pack",
            "artifacts": [
                {"type": "profile", "path": "profiles/hermes.json", "install_as": "hermes"}
            ]
        }"#;
        std::fs::write(pack_dir.join("package.json"), manifest).expect("write manifest");
        std::fs::write(
            pack_dir.join("profiles").join("hermes.json"),
            "{\"meta\":{\"name\":\"hermes\",\"version\":\"1.0.0\"}}\n",
        )
        .expect("write pack profile");

        // Pack profiles are referenced by `org/name` (an invalid profile name),
        // so a user profile named "hermes" does not shadow the pack.
        assert!(!would_shadow_existing_profile("hermes"));
        assert!(!would_shadow_existing_profile("my-unique-saved-profile"));
    }

    #[test]
    fn would_shadow_existing_profile_allows_update_of_existing_user_override() {
        let _env_lock = lock_env();
        let temp_home = TempDir::new().expect("temp home");
        let temp_config = TempDir::new().expect("temp config");
        let _env = EnvVarGuard::set_all(&[
            ("HOME", temp_home.path().to_str().expect("home path")),
            (
                "XDG_CONFIG_HOME",
                temp_config.path().to_str().expect("config path"),
            ),
        ]);

        // Pre-create a user override of a built-in. A subsequent save to the
        // same name is an update, not a new shadow, and must be allowed.
        let path = profile::get_user_profile_path("openclaw").expect("profile path");
        std::fs::create_dir_all(path.parent().expect("dir")).expect("mkdir");
        std::fs::write(
            &path,
            "{\"meta\":{\"name\":\"openclaw\",\"version\":\"1.0.0\"}}\n",
        )
        .expect("write");

        assert!(!would_shadow_existing_profile("openclaw"));
    }

    #[test]
    fn atomic_write_replaces_existing_file_without_truncating_on_failure() {
        let dir = TempDir::new().expect("temp dir");
        let target = dir.path().join("profile.json");
        std::fs::write(&target, b"original\n").expect("seed");

        atomic_write(&target, b"updated\n").expect("atomic write");

        let contents = std::fs::read(&target).expect("read");
        assert_eq!(contents, b"updated\n");

        // No stray temp siblings left behind on success.
        let leftover = std::fs::read_dir(dir.path())
            .expect("readdir")
            .filter_map(|e| e.ok())
            .any(|e| {
                e.file_name()
                    .to_string_lossy()
                    .starts_with(".profile.json.tmp.")
            });
        assert!(!leftover, "temp file should be renamed into place");
    }
}
