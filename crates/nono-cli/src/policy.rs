//! Group-based policy resolver
//!
//! Parses `policy.json` and resolves named groups into `CapabilitySet` entries
//! and platform-specific rules using composable, platform-aware groups.

// The deny/grant metacharacter predicates are shared with the daemon
// resolver (`agent_daemon/deny_groups.rs`) through `deny_model` (R2 IN-04).
use crate::deny_model::{
    body_has_glob_meta, deny_body_has_rejected_meta, DenySet, GlobDenyRoot, LinkProvenance,
};
use crate::package;
use crate::profile;
use nono::{
    AccessMode, CapabilitySet, CapabilitySource, FsCapability, NonoError, Result,
    UnixSocketCapability,
};
use serde::Deserialize;
use sha2::Digest as _;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use tracing::{debug, warn};

// ============================================================================
// JSON schema types
// ============================================================================

/// Root policy file structure
#[derive(Debug, Clone, Deserialize)]
pub struct Policy {
    #[allow(dead_code)]
    pub meta: PolicyMeta,
    pub groups: HashMap<String, Group>,
    /// Built-in profile definitions
    #[serde(default)]
    pub profiles: HashMap<String, ProfileDef>,
    /// Namespace-form aliases mapping to bare profile names (D-07/D-08).
    /// e.g. "always-further/claude" -> "claude-code"
    #[serde(default)]
    pub profile_aliases: HashMap<String, String>,
}

/// Policy metadata
#[derive(Debug, Clone, Deserialize)]
pub struct PolicyMeta {
    #[allow(dead_code)]
    pub version: u64,
    #[allow(dead_code)]
    pub schema_version: String,
}

/// A named group of rules
#[derive(Debug, Clone, Deserialize)]
pub struct Group {
    #[allow(dead_code)]
    pub description: String,
    /// If set, this group only applies on the specified platform
    #[serde(default)]
    pub platform: Option<String>,
    /// If true, this group cannot be removed via group exclusions
    #[serde(default)]
    pub required: bool,
    /// Allow operations
    #[serde(default)]
    pub allow: Option<AllowOps>,
    /// Deny operations
    #[serde(default)]
    pub deny: Option<DenyOps>,
    /// macOS symlink path pairs (symlink -> real target)
    #[serde(default)]
    pub symlink_pairs: Option<HashMap<String, String>>,
}

/// Allow operations nested under `allow`
#[derive(Debug, Clone, Default, Deserialize)]
pub struct AllowOps {
    /// Paths granted read access
    #[serde(default)]
    pub read: Vec<String>,
    /// Paths granted write-only access
    #[serde(default)]
    pub write: Vec<String>,
    /// Paths granted read+write access
    #[serde(default)]
    pub readwrite: Vec<String>,
}

/// Deny operations nested under `deny`
#[derive(Debug, Clone, Default, Deserialize)]
pub struct DenyOps {
    /// Paths denied all content access (read+write; metadata still allowed)
    #[serde(default)]
    pub access: Vec<String>,
    /// Block file deletion globally
    #[serde(default)]
    pub unlink: bool,
    /// Override unlink denial for user-writable paths
    #[serde(default)]
    pub unlink_override_for_user_writable: bool,
    /// Commands to block
    #[serde(default)]
    pub commands: Vec<String>,
}

/// Profile definition as stored in policy.json.
///
/// Separate from `profile::Profile` because built-in policy profiles allow
/// profile-level group exclusion fields, while `security.groups` means
/// "additional groups on top of base", not the complete merged list.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct ProfileDef {
    #[serde(default)]
    pub extends: Option<String>,
    #[serde(default)]
    pub meta: profile::ProfileMeta,
    #[serde(default)]
    pub security: profile::SecurityConfig,
    /// Preferred built-in profile exclusions.
    #[serde(default)]
    pub exclude_groups: Vec<String>,
    #[serde(default)]
    pub filesystem: profile::FilesystemConfig,
    #[serde(default)]
    pub policy: profile::PolicyPatchConfig,
    #[serde(default)]
    pub network: profile::NetworkConfig,
    #[serde(default, alias = "secrets")]
    pub env_credentials: profile::SecretsConfig,
    #[serde(default)]
    pub workdir: profile::WorkdirConfig,
    #[serde(default)]
    pub hooks: profile::HooksConfig,
    #[serde(default, alias = "undo")]
    pub rollback: profile::RollbackConfig,
    #[serde(default)]
    pub open_urls: Option<profile::OpenUrlConfig>,
    #[serde(default)]
    pub allow_launch_services: Option<bool>,
    #[serde(default)]
    pub interactive: bool,
    /// Phase 18 Plan 18-03: per-handle-type AIPC capability widening
    /// (CapabilitiesConfig.aipc). Built-in profiles set this in policy.json;
    /// default is `None` aipc block (hard-coded supervisor defaults apply).
    #[serde(default)]
    pub capabilities: profile::CapabilitiesConfig,
    /// PROF-01 (Phase 22) per upstream e3decf9d: built-in profiles MAY declare
    /// raw Seatbelt rules. Forwarded via `to_raw_profile` so future curated
    /// built-ins can ship rule sets without data loss on conversion. Runtime
    /// application is macOS-only (sandbox_prepare gates with cfg).
    #[serde(default)]
    pub unsafe_macos_seatbelt_rules: Vec<String>,
    /// PROF-02 (Phase 22): pack dependencies. Built-in profiles MAY declare
    /// packs via policy.json; resolution lands in Plan 22-03 (PKG).
    #[serde(default)]
    pub packs: Vec<String>,
    /// PROF-02 (Phase 22): extra child-process arguments. Built-in profiles
    /// MAY declare these via policy.json; expansion lands in Plan 22-03.
    #[serde(default)]
    pub command_args: Vec<String>,
    /// Phase 51 D-03: Windows-only. When true, routes non-PTY supervised
    /// launches through WindowsTokenArm::BrokerLaunchNoPty. Only the
    /// claude-code built-in profile sets this to true in v2.7.
    #[serde(default)]
    pub windows_low_il_broker: bool,
    /// Phase 71 Plan 01 (D-02): Windows-only. Bare exe names of the interpreter(s)
    /// this engine's launch program will spawn (e.g. `python.exe`). Engine profiles
    /// (aider, langchain-python) declare this in policy.json; forwarded verbatim
    /// via `to_raw_profile()`. Ignored on Linux/macOS (deserialize-only).
    #[serde(default)]
    pub windows_interpreters: Vec<String>,
    /// Phase 58: session lifecycle hooks from policy.json built-in profiles.
    /// Built-in profiles may declare session_hooks in policy.json; forwarded
    /// verbatim via `to_raw_profile()`.
    #[serde(default)]
    pub session_hooks: profile::SessionHooks,
    /// Phase 126.1 plan 21 (B-WR-09): a built-in agent block is deserialized
    /// and forwarded by `to_raw_profile`, never silently dropped. The
    /// profile-origin rule in `profile::load_profile_with_context` then
    /// refuses it for `nono run` (agent blocks are honoured only from a local
    /// user profile), so every consumer sees the same block. A malformed agent
    /// object fails the policy load, which is fatal by design.
    #[serde(default)]
    pub agent: Option<profile::agent::AgentConfig>,
}

impl ProfileDef {
    /// Convert to a raw Profile without merging implicit default groups.
    pub fn to_raw_profile(&self) -> profile::Profile {
        let mut policy = self.policy.clone();
        policy.exclude_groups =
            profile::dedup_append(&self.exclude_groups, &self.policy.exclude_groups);
        profile::Profile {
            extends: self.extends.as_ref().map(|s| vec![s.clone()]),
            meta: self.meta.clone(),
            security: profile::SecurityConfig {
                groups: self.security.groups.clone(),
                allowed_commands: self.security.allowed_commands.clone(),
                signal_mode: self.security.signal_mode,
                process_info_mode: self.security.process_info_mode,
                ipc_mode: self.security.ipc_mode,
                capability_elevation: self.security.capability_elevation,
                wsl2_proxy_policy: self.security.wsl2_proxy_policy,
            },
            filesystem: self.filesystem.clone(),
            policy,
            network: self.network.clone(),
            diagnostics: profile::DiagnosticsConfig::default(),
            linux: profile::LinuxConfig::default(),
            env_credentials: self.env_credentials.clone(),
            // Plan 34-08a Task 3 (D-20 manual replay of upstream `1b412a7`):
            // built-in policy.json profiles don't declare env-filter today;
            // the field is plumbed for struct-literal completeness.
            environment: None,
            workdir: self.workdir.clone(),
            hooks: self.hooks.clone(),
            rollback: self.rollback.clone(),
            open_urls: self.open_urls.clone(),
            allow_launch_services: self.allow_launch_services,
            interactive: self.interactive,
            skipdirs: Vec::new(),
            // Phase 18 Plan 18-03: forward the `capabilities` block from
            // policy.json verbatim. Default (empty `CapabilitiesConfig`) means
            // the hard-coded supervisor defaults apply (D-05).
            capabilities: self.capabilities.clone(),
            // PROF-01 (Phase 22) per upstream e3decf9d: forward the rules
            // verbatim so built-in profiles can declare them via policy.json.
            // Runtime application is macOS-only (sandbox_prepare cfg-gates).
            unsafe_macos_seatbelt_rules: self.unsafe_macos_seatbelt_rules.clone(),
            // PROF-02 (Phase 22) per upstream 088bdad7: forward packs +
            // command_args. Resolution + variable expansion land in Plan 22-03.
            packs: self.packs.clone(),
            binary: None,
            command_args: self.command_args.clone(),
            // Plan 36-01b: canonical commands section per upstream f0abd413.
            // Built-in policy.json profiles don't declare this section today;
            // default (empty CommandsConfig) means no additional command
            // policy beyond the group-based allow/deny lists.
            commands: profile::CommandsConfig::default(),
            // Built-in policy.json profiles use strict parent-of-protected
            // checking; individual user profiles can opt in via the field.
            allow_parent_of_protected: None,
            // Phase 110 Plan 01 (PROF-01): built-in policy.json profiles don't
            // declare platform_overrides today; the field is plumbed for
            // struct-literal completeness (same pattern as `environment: None`
            // above).
            platform_overrides: None,
            // Phase 51 D-03: forward windows_low_il_broker from policy.json.
            // Only the claude-code built-in profile sets this to true.
            windows_low_il_broker: self.windows_low_il_broker,
            // Phase 126.1 plan 21 (B-WR-09): forwarded, then refused for
            // `nono run` by the profile-origin rule (built-in origin).
            agent: self.agent.clone(),
            agent_source: None,
            // Phase 71 Plan 01 (D-02): forward windows_interpreters from policy.json.
            // Engine profiles (aider, langchain-python) declare interpreter coverage here.
            windows_interpreters: self.windows_interpreters.clone(),
            // Phase 58: forward session_hooks from policy.json built-in profile verbatim.
            session_hooks: self.session_hooks.clone(),
        }
    }
}

// ============================================================================
// Platform detection
// ============================================================================

/// Current platform identifier
pub(crate) fn current_platform() -> &'static str {
    if cfg!(target_os = "macos") {
        "macos"
    } else if cfg!(target_os = "linux") {
        "linux"
    } else if cfg!(target_os = "windows") {
        "windows"
    } else {
        "unknown"
    }
}

/// Check if a group applies to the current platform
pub(crate) fn group_matches_platform(group: &Group) -> bool {
    match &group.platform {
        Some(platform) => platform == current_platform(),
        None => true, // No platform restriction = applies everywhere
    }
}

// ============================================================================
// Path expansion
// ============================================================================

/// Expand `~` to $HOME and `$TMPDIR` to the environment variable value.
///
/// Returns an error if HOME or TMPDIR are set to non-absolute paths.
pub(crate) fn expand_path(path_str: &str) -> Result<PathBuf> {
    use crate::config;

    let expanded = if let Some(rest) = path_str.strip_prefix("~/") {
        let home = config::validated_home()?;
        format!("{}/{}", home, rest)
    } else if path_str == "~" || path_str == "$HOME" {
        config::validated_home()?
    } else if let Some(rest) = path_str.strip_prefix("$HOME/") {
        let home = config::validated_home()?;
        format!("{}/{}", home, rest)
    } else if path_str == "$TMPDIR" {
        config::validated_tmpdir()?
    } else if let Some(rest) = path_str.strip_prefix("$TMPDIR/") {
        let tmpdir = config::validated_tmpdir()?;
        format!("{}/{}", tmpdir, rest)
    } else {
        path_str.to_string()
    };

    Ok(PathBuf::from(expanded))
}

/// Scan `s` for bare `$IDENTIFIER` tokens and replace each with the result of
/// `lookup(name)`. `var_start` gates which characters may begin an identifier
/// immediately after `$`; once started, subsequent characters are restricted
/// to `[A-Za-z0-9_]`. `${VAR}`-braced forms and a lone trailing `$` pass
/// through unchanged (ported from upstream `2cbaa9a0`, #1296).
///
/// Generic over the lookup closure's error type so callers can plug in a
/// fallible or infallible variable source (e.g. process-env lookup, which is
/// infallible, vs. a future caller that might need a `Result`-returning
/// source).
pub(crate) fn substitute_vars<E>(
    s: &str,
    var_start: impl Fn(char) -> bool,
    lookup: impl Fn(&str) -> std::result::Result<Option<String>, E>,
) -> std::result::Result<String, E> {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.char_indices().peekable();

    while let Some((_, c)) = chars.next() {
        if c != '$' {
            out.push(c);
            continue;
        }

        match chars.peek().copied() {
            Some((_, next_c)) if var_start(next_c) => {
                let mut name = String::new();
                while let Some((_, nc)) = chars.peek().copied() {
                    if is_template_name_char(nc) {
                        name.push(nc);
                        chars.next();
                    } else {
                        break;
                    }
                }
                match lookup(&name)? {
                    Some(value) => out.push_str(&value),
                    None => {
                        out.push('$');
                        out.push_str(&name);
                    }
                }
            }
            _ => {
                // `${VAR}` braced form and a lone trailing `$` both pass
                // through unchanged — only the bare `$IDENTIFIER` form is
                // expanded here.
                out.push('$');
            }
        }
    }

    Ok(out)
}

/// Expand bare `$VAR` tokens in `s` against the current process environment.
/// Unset variables are left unexpanded (the literal `$VAR` text passes
/// through), matching upstream `2cbaa9a0`'s fail-open-to-literal behavior for
/// profile path templates (the built-in `$HOME`/`$WORKDIR`/etc. expansion in
/// `profile::expand_vars` runs afterward and still applies).
pub(crate) fn expand_env_vars(s: &str) -> String {
    substitute_vars(
        s,
        is_template_name_char,
        |name| -> std::result::Result<Option<String>, std::convert::Infallible> {
            Ok(std::env::var(name).ok())
        },
    )
    .unwrap_or_else(|e| match e {})
}

/// The one predicate that decides which characters make up a `$NAME` token,
/// both as its first character and as its continuation. Shared by
/// [`substitute_vars`], [`expand_env_vars`] and the template classifier so the
/// classifier can never disagree with the expander about where a token ends.
fn is_template_name_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// Class of a template token found in profile text. It deliberately carries no
/// name: a refusal built from it can say which kind of template was found, and
/// can never echo the variable's name or value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TemplateToken {
    /// A bare `$NAME` that `expand_env_vars` would look up in the environment.
    Bare,
    /// A braced `${...}` form (not expanded by nono, passed through).
    Braced,
    /// A `%NAME%` form (not expanded by nono; a `cmd` child expands it).
    Percent,
}

/// The `$NAME` names `expand_env_vars` would look up in `s`, in order. Driven
/// through [`substitute_vars`] itself, so tokenization is by construction the
/// expander's own.
fn env_template_names(s: &str) -> Vec<String> {
    let seen = std::cell::RefCell::new(Vec::new());
    let _ = substitute_vars(
        s,
        is_template_name_char,
        |name| -> std::result::Result<Option<String>, std::convert::Infallible> {
            seen.borrow_mut().push(name.to_string());
            Ok(None)
        },
    );
    seen.into_inner()
}

/// True when `s` contains `${`.
fn has_braced_template(s: &str) -> bool {
    s.contains("${")
}

/// True when `s` contains `%NAME%` with `NAME` = `[A-Za-z_][A-Za-z0-9_]*`.
fn has_percent_template(s: &str) -> bool {
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let start = i.saturating_add(1);
            let mut j = start;
            while j < bytes.len() && (bytes[j].is_ascii_alphanumeric() || bytes[j] == b'_') {
                j = j.saturating_add(1);
            }
            if j > start && j < bytes.len() && bytes[j] == b'%' && !bytes[start].is_ascii_digit() {
                return true;
            }
        }
        i = i.saturating_add(1);
    }
    false
}

/// Classify every template token in `s` that is NOT one of `builtins`.
///
/// `builtins` are the exact (case-sensitive) names nono itself replaces. Any
/// other bare `$NAME` would be read from the supervisor's environment by
/// [`expand_env_vars`], so it is reported; so is any `${...}` and any
/// `%NAME%`. An empty result means `s` names only nono's own variables.
pub(crate) fn non_builtin_template_tokens(s: &str, builtins: &[&str]) -> Vec<TemplateToken> {
    let mut found: Vec<TemplateToken> = env_template_names(s)
        .iter()
        .filter(|name| !builtins.contains(&name.as_str()))
        .map(|_| TemplateToken::Bare)
        .collect();
    if has_braced_template(s) {
        found.push(TemplateToken::Braced);
    }
    if has_percent_template(s) {
        found.push(TemplateToken::Percent);
    }
    found
}

/// Check whether a path resides inside the Nix store (`/nix/store`).
///
/// The Nix store is immutable by design — its contents are content-addressed
/// and read-only. On NixOS with home-manager, shell config files such as
/// `~/.zshrc` are often symlinks into `/nix/store/...`. Because these paths
/// cannot be modified at runtime, deny rules targeting them for secret
/// protection are unnecessary.
fn is_nix_store_path(path: &Path) -> bool {
    path.starts_with("/nix/store")
}

/// Decide whether a resolved (canonical) deny target should be skipped.
///
/// On Linux, symlink targets inside `/nix/store` are immutable and cannot
/// hold runtime secrets, so adding them to the deny list is both unnecessary
/// and harmful (causes Landlock deny-overlap errors when `/nix/store` is
/// allowed by the `nix_runtime` group). The original symlink path is still
/// denied, so the security posture is unchanged for non-Nix environments.
///
/// On macOS this always returns `false` — Seatbelt handles deny-within-allow
/// natively, and the canonical form is needed for correct kernel matching.
fn should_skip_resolved_deny_target(resolved: &Path) -> bool {
    cfg!(target_os = "linux") && is_nix_store_path(resolved)
}

/// Convert a PathBuf to a UTF-8 string, returning an error for non-UTF-8 paths.
///
/// Non-UTF-8 paths would produce incorrect Seatbelt rules via lossy conversion,
/// potentially targeting the wrong path in deny rules.
pub(crate) fn path_to_utf8(path: &Path) -> Result<&str> {
    path.to_str().ok_or_else(|| {
        NonoError::ConfigParse(format!("Path contains non-UTF-8 bytes: {}", path.display()))
    })
}

/// Escape a path for Seatbelt profile strings.
///
/// Paths are placed inside double-quoted S-expression strings where `\` and `"`
/// are the significant characters. Control characters are rejected (not stripped)
/// to match the library's escape_path behavior — silently stripping could cause
/// deny rules to target wrong paths.
pub(crate) fn escape_seatbelt_path(path: &str) -> Result<String> {
    let mut result = String::with_capacity(path.len());
    for c in path.chars() {
        if c.is_control() {
            return Err(NonoError::ConfigParse(format!(
                "Path contains control character: {:?}",
                path
            )));
        }
        match c {
            '\\' => result.push_str("\\\\"),
            '"' => result.push_str("\\\""),
            _ => result.push(c),
        }
    }
    Ok(result)
}

// ============================================================================
// Group resolution
// ============================================================================

/// Load policy from JSON string
pub fn load_policy(json: &str) -> Result<Policy> {
    serde_json::from_str(json)
        .map_err(|e| NonoError::ConfigParse(format!("Failed to parse policy.json: {}", e)))
}

/// Result of resolving policy groups
pub struct ResolvedGroups {
    /// Names of groups that were resolved (platform-matching only)
    pub names: Vec<String>,
    /// Whether unlink overrides should be applied after all paths are finalized.
    /// This is deferred because the caller may add more writable paths (e.g., from
    /// the profile's [filesystem] section or CLI flags) after group resolution.
    pub needs_unlink_overrides: bool,
    /// Expanded deny.access paths for post-resolution validation.
    /// On macOS these also generate platform_rules; on Linux they're
    /// validation-only since Landlock has no deny semantics.
    pub deny: DenySet,
}

/// Resolve a list of group names into capability set entries and platform rules.
///
/// For each group:
/// - `allow.read` paths become `FsCapability` with `AccessMode::Read`
/// - `allow.write` paths become `FsCapability` with `AccessMode::Write`
/// - `allow.readwrite` paths become `FsCapability` with `AccessMode::ReadWrite`
/// - `deny.access` paths become platform rules (deny read data + deny write)
/// - `deny.unlink` becomes a platform rule
/// - `deny.commands` are added to the blocked commands list
/// - `symlink_pairs` become platform rules for non-canonical paths
///
/// Groups with a `platform` field that doesn't match the current OS are skipped.
/// Non-existent allow paths are skipped with a warning.
/// Non-existent deny paths still generate rules (defensive).
///
/// **Important**: If `resolved.needs_unlink_overrides` is true, the caller MUST call
/// `apply_unlink_overrides(caps)` after all writable paths have been added to the
/// capability set (including profile [filesystem] and CLI overrides).
pub fn resolve_groups(
    policy: &Policy,
    group_names: &[String],
    caps: &mut CapabilitySet,
) -> Result<ResolvedGroups> {
    let mut resolved_groups = Vec::new();
    let mut needs_unlink_overrides = false;
    let mut deny = DenySet::default();

    for name in group_names {
        let group = policy
            .groups
            .get(name.as_str())
            .ok_or_else(|| NonoError::ConfigParse(format!("Unknown policy group: '{}'", name)))?;

        if !group_matches_platform(group) {
            debug!(
                "Skipping group '{}' (platform {:?} != {})",
                name,
                group.platform,
                current_platform()
            );
            continue;
        }

        if resolve_single_group(name, group, caps, &mut deny)? {
            needs_unlink_overrides = true;
        }
        resolved_groups.push(name.clone());
    }

    Ok(ResolvedGroups {
        names: resolved_groups,
        needs_unlink_overrides,
        deny,
    })
}

/// Resolve a single group into capability set entries.
/// Returns true if unlink overrides were requested (to be deferred).
fn resolve_single_group(
    group_name: &str,
    group: &Group,
    caps: &mut CapabilitySet,
    deny_set: &mut DenySet,
) -> Result<bool> {
    let source = CapabilitySource::Group(group_name.to_string());
    let mut needs_unlink_overrides = false;

    // Process allow operations
    if let Some(allow) = &group.allow {
        for path_str in &allow.read {
            add_fs_capability(group_name, path_str, AccessMode::Read, &source, caps)?;
        }
        for path_str in &allow.write {
            add_fs_capability(group_name, path_str, AccessMode::Write, &source, caps)?;
        }
        for path_str in &allow.readwrite {
            add_fs_capability(group_name, path_str, AccessMode::ReadWrite, &source, caps)?;
        }
    }

    // Process deny operations
    if let Some(deny) = &group.deny {
        for path_str in &deny.access {
            add_deny_entry(path_str, caps, deny_set)?;
        }

        // Seatbelt-only: global unlink denial. Landlock handles file/directory
        // deletion via AccessFs flags in access_to_landlock() (RemoveFile + RemoveDir).
        if deny.unlink && cfg!(target_os = "macos") {
            caps.add_platform_rule("(deny file-write-unlink)")?;
        }

        if deny.unlink_override_for_user_writable {
            // Deferred: caller must call apply_unlink_overrides() after all writable
            // paths are finalized (profile [filesystem] + CLI overrides).
            needs_unlink_overrides = true;
        }

        for cmd in &deny.commands {
            caps.add_blocked_command(cmd.clone());
        }
    }

    // Process symlink pairs (Seatbelt-only: macOS symlink → target path handling)
    if cfg!(target_os = "macos") {
        if let Some(pairs) = &group.symlink_pairs {
            for symlink in pairs.keys() {
                let expanded = expand_path(symlink)?;
                let escaped = escape_seatbelt_path(path_to_utf8(&expanded)?)?;
                caps.add_platform_rule(format!("(allow file-read* (subpath \"{}\"))", escaped))?;
            }
        }
    }

    Ok(needs_unlink_overrides)
}

fn canonicalize_for_comparison(path: &Path) -> PathBuf {
    match path.canonicalize() {
        Ok(canonical) => canonical,
        Err(_) => path.to_path_buf(),
    }
}

/// Skip implicit Linux temp-root grants that would cover HOME.
///
/// Landlock cannot enforce deny paths beneath an allowed parent. When HOME is
/// nested under `/tmp` or `$TMPDIR`, the broad system temp grants from
/// `system_write_linux` would silently disable default deny rules such as
/// `~/.aws` and `~/.bash_history`. In that environment, fail secure by dropping
/// the broad system grant and requiring explicit user/profile grants instead.
fn should_skip_group_allow_path(group_name: &str, path: &Path) -> Result<bool> {
    if !cfg!(target_os = "linux") || group_name != "system_write_linux" || !path.is_dir() {
        return Ok(false);
    }

    let home = PathBuf::from(crate::config::validated_home()?);
    let home_raw_overlaps = home.starts_with(path);
    let home_canonical = canonicalize_for_comparison(&home);
    let path_canonical = canonicalize_for_comparison(path);
    let home_canonical_overlaps = home_canonical.starts_with(&path_canonical);

    if !home_raw_overlaps && !home_canonical_overlaps {
        return Ok(false);
    }

    warn!(
        "Skipping Linux system temp grant '{}' from group '{}' because HOME '{}' is nested \
         inside it. Landlock cannot enforce deny rules beneath an allowed parent.",
        path.display(),
        group_name,
        home.display()
    );
    Ok(true)
}

/// Add a filesystem capability from a group path, handling expansion and existence checks
fn add_fs_capability(
    group_name: &str,
    path_str: &str,
    mode: AccessMode,
    source: &CapabilitySource,
    caps: &mut CapabilitySet,
) -> Result<()> {
    let path = expand_path(path_str)?;

    if !path.exists() {
        debug!(
            "Group path '{}' (expanded to '{}') does not exist, skipping",
            path_str,
            path.display()
        );
        return Ok(());
    }

    if should_skip_group_allow_path(group_name, &path)? {
        return Ok(());
    }

    if path.is_dir() {
        match FsCapability::new_dir(&path, mode) {
            Ok(mut cap) => {
                cap.source = source.clone();
                caps.add_fs(cap);
            }
            Err(e) => {
                debug!("Could not add group directory {}: {}", path_str, e);
            }
        }
    } else {
        // Accepts regular files, character devices (/dev/urandom, /dev/null, etc.),
        // symlinks, and other non-directory paths — matching FsCapability::new_file()
        // which rejects only directories.
        match FsCapability::new_file(&path, mode) {
            Ok(mut cap) => {
                cap.source = source.clone();
                caps.add_fs(cap);
            }
            Err(e) => {
                debug!("Could not add group file {}: {}", path_str, e);
            }
        }
    }

    Ok(())
}

/// Resolve symlinks in parent directories when the leaf path does not exist.
///
/// `path.canonicalize()` fails when the leaf is absent (e.g. a socket that
/// hasn't been created yet). This helper walks upward until it finds an
/// existing ancestor, canonicalizes it, then re-appends the non-existent
/// suffix components. Returns `Ok(None)` when no symlinks are found in
/// parents (resolved path equals the original).
///
/// Example on macOS:
/// - requested path: `/var/run/future.sock`
/// - `/future.sock` doesn't exist, but `/var/run` does
/// - `/var/run` canonicalizes to `/private/var/run`
/// - result: `Some("/private/var/run/future.sock")`
fn resolve_parent_symlinks(path: &Path) -> Result<Option<PathBuf>> {
    let mut suffix = Vec::new();
    let mut cur = path;

    loop {
        if cur.exists() {
            break;
        }
        let name = cur.file_name().ok_or_else(|| {
            NonoError::ConfigParse(format!(
                "cannot resolve parent symlinks for {}",
                path.display()
            ))
        })?;
        suffix.push(name.to_os_string());
        cur = cur.parent().ok_or_else(|| {
            NonoError::ConfigParse(format!(
                "cannot resolve parent symlinks for {}",
                path.display()
            ))
        })?;
    }

    let mut resolved = cur
        .canonicalize()
        .map_err(|e| NonoError::ConfigParse(format!("canonicalize {}: {}", cur.display(), e)))?;
    for part in suffix.iter().rev() {
        resolved.push(part);
    }

    Ok((resolved != path).then_some(resolved))
}

// ============================================================================
// Deny entries: literal paths and bounded glob expansion (WPATH-01)
// ============================================================================

/// Maximum directory entries visited while expanding one glob deny entry.
pub(crate) const GLOB_DENY_MAX_ENTRIES: usize = 200_000;
/// Maximum directory depth walked while expanding one glob deny entry.
pub(crate) const GLOB_DENY_MAX_DEPTH: usize = 64;

/// True when `prefix` is a UNC (redirector) path rather than a local disk path.
fn is_unc_prefix(prefix: &str) -> bool {
    let norm = prefix.replace('/', "\\");
    if norm.starts_with(r"\\?\UNC\") {
        return true;
    }
    norm.starts_with(r"\\") && !norm.starts_with(r"\\?\") && !norm.starts_with(r"\\.\")
}

/// Add one deny entry: a literal path (unchanged behaviour) or, when the entry
/// contains `*`, a launch-time glob expansion plus a recorded glob root.
///
/// A glob deny is a launch-time safety assertion (D-11): matches that exist
/// now become literal deny paths; files created later are covered only by the
/// recorded [`GlobDenyRoot`].
pub(crate) fn add_deny_entry(
    path_str: &str,
    caps: &mut CapabilitySet,
    deny: &mut DenySet,
) -> Result<()> {
    add_expanded_deny_entry(path_str, path_str, caps, deny)
}

/// [`add_deny_entry`] for a caller that expanded the entry itself
/// (`$WORKDIR`/`$HOME`/env vars, dynamic tokens) before handing it over
/// (R2 WR-03).
///
/// `raw` is the entry exactly as the user wrote it; `expanded` is the path
/// after the caller's expansion. Glob syntax is a property of what the user
/// wrote, so the `? [ ] { }` gate and the glob-vs-literal decision are made
/// on `raw` only: a working directory or env value that happens to contain
/// `[ ] { }` (or `*`) is literal path text, not a wildcard.
pub(crate) fn add_expanded_deny_entry(
    raw: &str,
    expanded: &str,
    caps: &mut CapabilitySet,
    deny: &mut DenySet,
) -> Result<()> {
    add_deny_entry_inner(
        raw,
        expanded,
        caps,
        deny,
        GLOB_DENY_MAX_ENTRIES,
        GLOB_DENY_MAX_DEPTH,
        cfg!(target_os = "windows"),
        &|dir| std::fs::read_dir(dir),
    )
}

/// D-09 / D-11 / D-18 syntax gate for one raw (pre-expansion) path entry
/// from a source that does not go through profile-load validation, i.e. the
/// `--config` manifest (WR-01). Mirrors the profile rules: a deny entry is
/// checked against the Windows path-syntax rules (on Windows) and may only
/// use `*` / `**`; a grant may not contain any glob character.
///
/// # Errors
/// Returns `NonoError::ConfigParse` naming the field, the entry and the rule.
pub(crate) fn validate_raw_path_entry(
    field: &str,
    raw: &str,
    is_deny: bool,
    windows: bool,
) -> Result<()> {
    if is_deny {
        if windows {
            if let Some(rule) = nono::windows_path_syntax_violation(raw) {
                return Err(NonoError::ConfigParse(format!(
                    "{field} entry {raw:?}: {rule}"
                )));
            }
        }
        if deny_body_has_rejected_meta(raw) {
            return Err(NonoError::ConfigParse(format!(
                "{field} entry {raw:?}: only '*' and '**' are supported glob wildcards; \
                 '?', '[', ']', '{{' and '}}' are rejected (D-11)"
            )));
        }
    } else if body_has_glob_meta(raw) {
        return Err(NonoError::ConfigParse(format!(
            "{field} entry {raw:?}: glob is deny-only (D-18); wildcard characters \
             are not permitted in grants"
        )));
    }
    Ok(())
}

/// Directory-listing function used by the glob walk (a seam so tests can
/// inject I/O errors deterministically).
type ReadDirFn<'a> = &'a dyn Fn(&Path) -> std::io::Result<std::fs::ReadDir>;

/// `raw` is the entry as written (judged for glob syntax); `path_str` is the
/// entry after any caller-side expansion (the path actually denied). For a
/// caller that does no expansion of its own the two are the same string.
#[allow(clippy::too_many_arguments)]
fn add_deny_entry_inner(
    raw: &str,
    path_str: &str,
    caps: &mut CapabilitySet,
    deny: &mut DenySet,
    max_entries: usize,
    max_depth: usize,
    windows: bool,
    read_dir: ReadDirFn<'_>,
) -> Result<()> {
    // WR-01: one gate for every deny source (groups, profile, `--config`
    // manifest). '?', '[', ']', '{' and '}' are rejected whether or not the
    // entry contains '*': otherwise such an entry is pushed as a literal path
    // that silently matches nothing.
    //
    // R2 WR-03: judged on the RAW entry only. Expanded text (a `$WORKDIR`,
    // `$HOME` or env value) is literal path text and is never re-judged.
    if deny_body_has_rejected_meta(raw) {
        return Err(NonoError::ConfigParse(format!(
            "deny entry {raw:?}: only '*' and '**' are supported glob wildcards; \
             '?', '[', ']', '{{' and '}}' are rejected (D-11)"
        )));
    }

    let expanded = expand_path(path_str)?;
    let pattern = expanded.to_string_lossy().into_owned();

    // D-09: ADS / drive-relative / device namespace can arrive through an
    // environment variable, so re-check after expansion. The 8.3 rule is not
    // applied here (a home directory may legitimately contain a short name).
    if windows {
        if let Some(rule) = nono::windows_path_syntax_violation(&pattern) {
            if rule != nono::WindowsPathViolation::ShortName {
                return Err(NonoError::ConfigParse(format!(
                    "deny entry {path_str:?} expands to {pattern:?}: {rule}"
                )));
            }
        }
    }

    // R2 WR-03: glob-vs-literal is decided by what the user wrote. A raw
    // entry without '*' is a literal path even if its expansion contains '*'
    // (legal in a Unix directory name).
    if !raw.contains('*') {
        return add_deny_access_rules(path_str, caps, deny.paths_mut());
    }

    if !expanded.is_absolute() {
        return Err(NonoError::ConfigParse(format!(
            "glob deny entry {path_str:?} must be an absolute pattern (got {pattern:?})"
        )));
    }

    // R3 WR-01: the pattern is split at its FIRST '*' to find the literal
    // root, so a '*' contributed by expansion (a working directory or home
    // spelled `a*b`) would move the root and change what the entry denies,
    // or land in the wildcard remainder and act as a wildcard. Only the '*'
    // the user wrote may act as a wildcard: an expansion that adds one
    // refuses (fail closed) instead of silently reshaping the rule.
    if pattern.matches('*').count() != raw.matches('*').count() {
        return Err(NonoError::ConfigParse(format!(
            "glob deny entry {raw:?} expands to {pattern:?}, which contains a '*' the entry \
             did not write (it comes from an expanded variable such as $WORKDIR or $HOME); \
             a glob entry's expansion may not add wildcards, refusing"
        )));
    }
    #[cfg(target_os = "linux")]
    warn!(
        "glob deny entry {pattern:?} is a launch-time assertion only: files created after \
         launch that match it are not blocked by Landlock"
    );

    let entry_pattern = pattern.clone();
    let (links, segments, primary_root) = expand_glob_pattern(
        pattern,
        None,
        caps,
        deny,
        max_entries,
        max_depth,
        windows,
        read_dir,
    )?;

    // R3 CR-04: the walk does not follow links, so a directory link under
    // the root through which a match could exist (`proj/app -> other/app`
    // with `proj/*/secrets/*.key`) left the link's target unguarded: a grant
    // of `other/app` exposed `proj/app/secrets/a.key` without crossing any
    // hop. Each such link's canonical target becomes a derived glob root
    // with the rest of the pattern (existing matches under it are denied
    // literally too), so the overlap check refuses a grant reaching the
    // target exactly as the literal deny of the same path refuses.
    expand_glob_links(
        &entry_pattern,
        &primary_root,
        links,
        segments,
        caps,
        deny,
        max_entries,
        max_depth,
        windows,
        read_dir,
    )
}

/// Expand one absolute glob pattern at launch (D-11): split it at its
/// literal prefix, canonicalize that prefix as the root, walk the root,
/// deny each existing match literally and record the root rule. Returns the
/// links met under the root (not followed) with their `/`-joined relative
/// paths, the remainder's segments and the canonical root, for
/// [`expand_glob_links`]. A rule derived through a link carries its
/// `provenance` (R4 IN-03), recorded with the root and its literal matches.
#[allow(clippy::too_many_arguments)]
fn expand_glob_pattern(
    pattern: String,
    provenance: Option<LinkProvenance>,
    caps: &mut CapabilitySet,
    deny: &mut DenySet,
    max_entries: usize,
    max_depth: usize,
    windows: bool,
    read_dir: ReadDirFn<'_>,
) -> Result<(GlobLinks, Vec<String>, PathBuf)> {
    let Some((prefix, remainder)) = crate::deny_model::split_literal_prefix(&pattern, windows)
    else {
        return Err(NonoError::ConfigParse(format!(
            "glob deny entry {pattern:?} has no literal directory prefix before its wildcard"
        )));
    };
    // The literal prefix is walked and compared as path text, never compiled
    // as a glob, so `[ ] { }` that come from expansion (e.g. a working
    // directory `proj [v2]`) are legal there; the raw entry was gated above
    // (R2 WR-03). `[ ] { } ?` from expansion that land in the wildcard
    // remainder are refused by `compile_remainder`, and a '*' added by
    // expansion anywhere was refused above (R3 WR-01); both fail closed.
    let matcher = crate::deny_model::compile_remainder(remainder, windows)?;

    // Walk bound: without `**` the pattern can only match at a fixed depth.
    let has_globstar = remainder.contains("**");
    let sep_is = |c: char| c == '/' || (windows && c == '\\');
    let needed_depth = remainder.split(sep_is).filter(|s| !s.is_empty()).count();
    if !has_globstar && needed_depth > max_depth {
        return Err(NonoError::ConfigParse(format!(
            "glob deny entry {pattern:?} is nested deeper than the walk limit ({max_depth})"
        )));
    }
    let depth_limit = if has_globstar {
        max_depth
    } else {
        needed_depth
    };

    // Verbatim (`\\?\`) paths do not accept `/`, so build the root with native
    // separators on Windows.
    let root_path = if cfg!(target_os = "windows") {
        PathBuf::from(prefix.replace('/', "\\"))
    } else {
        PathBuf::from(prefix)
    };
    if windows && is_unc_prefix(prefix) {
        // D-12: a UNC root whose redirector form cannot be resolved refuses.
        let resolvable = root_path
            .ancestors()
            .any(|a| !a.as_os_str().is_empty() && a.canonicalize().is_ok());
        if !resolvable {
            return Err(NonoError::ConfigParse(format!(
                "glob deny entry {pattern:?}: UNC root {prefix:?} could not be \
                 canonicalized; refusing to start rather than skip the rule"
            )));
        }
    }
    let exists = root_path.try_exists().map_err(|e| {
        NonoError::ConfigParse(format!(
            "glob deny entry {pattern:?}: cannot inspect root {prefix:?}: {e}"
        ))
    })?;
    let canonical_root = if exists {
        root_path.canonicalize().map_err(|e| {
            NonoError::ConfigParse(format!(
                "glob deny entry {pattern:?}: cannot canonicalize root {prefix:?}: {e}"
            ))
        })?
    } else {
        nono::try_canonicalize(&root_path)
    };

    let (matches, links) = if exists {
        walk_glob_matches(
            &canonical_root,
            &matcher,
            depth_limit,
            has_globstar,
            max_entries,
            &pattern,
            read_dir,
        )?
    } else {
        (Vec::new(), Vec::new())
    };

    let segments = remainder_segments(remainder, windows);
    let glob_root = GlobDenyRoot {
        pattern: pattern.clone(),
        root: canonical_root.clone(),
        via_link: provenance.as_ref().and_then(|p| p.links.last().cloned()),
    };
    let before = deny.paths().len();
    deny_glob_matches(&glob_root, matches, caps, deny, windows)?;
    match provenance {
        Some(provenance) => {
            deny.record_derived_literals(before, &provenance);
            deny.push_derived_glob_root(glob_root, provenance);
        }
        None => deny.push_glob_root(glob_root),
    }
    Ok((links, segments, canonical_root))
}

/// The non-empty separator-delimited segments of a glob remainder.
fn remainder_segments(remainder: &str, windows: bool) -> Vec<String> {
    remainder
        .split(|c: char| c == '/' || (windows && c == '\\'))
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
}

/// Deny each existing match of `glob_root` literally, after checking that
/// the expansion walk and the root matcher agree (if they do not, later
/// launch-time checks would be unsound, so refuse).
fn deny_glob_matches(
    glob_root: &GlobDenyRoot,
    matches: Vec<PathBuf>,
    caps: &mut CapabilitySet,
    deny: &mut DenySet,
    windows: bool,
) -> Result<()> {
    for m in matches {
        if !glob_root.matches_with(&m, windows) {
            return Err(NonoError::ConfigParse(format!(
                "glob deny entry {:?}: expansion matched {} but the glob-root matcher \
                 disagrees; refusing",
                glob_root.pattern,
                m.display()
            )));
        }
        add_deny_access_rules(&m.to_string_lossy(), caps, deny.paths_mut())?;
    }
    Ok(())
}

/// The pattern positions (indices into `segments`, all `< segments.len()`)
/// a match can still be at after its first components spelled `parts`
/// (R3 CR-04). Empty when no match can pass through that path. `*` matches
/// one component, `**` zero or more, as in the compiled matcher.
fn glob_states_after(segments: &[String], parts: &[&str], windows: bool) -> Result<Vec<usize>> {
    fn close(segments: &[String], states: &mut Vec<usize>) {
        let mut i = 0;
        while i < states.len() {
            let s = states[i];
            if s < segments.len() && segments[s] == "**" && !states.contains(&(s + 1)) {
                states.push(s + 1);
            }
            i += 1;
        }
    }
    let n = segments.len();
    let mut states = vec![0usize];
    close(segments, &mut states);
    for part in parts {
        let mut next: Vec<usize> = Vec::new();
        for &s in &states {
            if s >= n {
                continue;
            }
            let advance = if segments[s] == "**" {
                Some(s)
            } else if crate::deny_model::compile_remainder(&segments[s], windows)?.is_match(part) {
                Some(s + 1)
            } else {
                None
            };
            if let Some(t) = advance {
                if !next.contains(&t) {
                    next.push(t);
                }
            }
        }
        close(segments, &mut next);
        states = next;
        if states.is_empty() {
            break;
        }
    }
    states.retain(|&s| s < n);
    states.sort_unstable();
    states.dedup();
    Ok(states)
}

/// Canonical target of a link met by the glob walk, or `None` for a link to
/// a non-directory (nothing can match below it). A dangling link is treated
/// as a directory link to where it points (fail closed).
fn glob_link_dir_target(link: &Path, pattern: &str) -> Result<Option<PathBuf>> {
    let refuse = |what: &str, e: &dyn std::fmt::Display| {
        NonoError::ConfigParse(format!(
            "glob deny entry {pattern:?}: cannot {what} link {} under its root: {e}; \
             refusing rather than skip it",
            link.display()
        ))
    };
    match std::fs::metadata(link) {
        Ok(meta) if meta.is_dir() => link
            .canonicalize()
            .map(Some)
            .map_err(|e| refuse("canonicalize", &e)),
        Ok(_) => Ok(None),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let target = std::fs::read_link(link).map_err(|e| refuse("read", &e))?;
            let absolute = if target.is_absolute() || target.has_root() {
                target
            } else {
                link.parent()
                    .map(|parent| parent.join(&target))
                    .unwrap_or(target)
            };
            Ok(Some(nono::try_canonicalize(&absolute)))
        }
        Err(e) => Err(refuse("inspect", &e)),
    }
}

/// True when the rule `(target, segments[state..])` derived through a link is
/// already covered by the rule `(rule_root, segments)` whose walk met the
/// link (R4 WR-02): `target` lies under `rule_root` (both canonical) and the
/// pattern can be at position `state` after `target`'s components below the
/// root, so every match of the derived rule is a match of the parent rule at
/// its real location. The parent walk reaches that location (canonical paths
/// cross no links), so its existing matches and its links are handled there.
/// A non-UTF-8 component is never treated as covered (fail closed: the link
/// is extended and counted).
fn derived_rule_is_subsumed(
    rule_root: &Path,
    target: &Path,
    segments: &[String],
    state: usize,
    windows: bool,
) -> Result<bool> {
    if !nono::paths_start_with(target, rule_root) {
        return Ok(false);
    }
    let skip = rule_root
        .components()
        .filter(|c| matches!(c, std::path::Component::Normal(_)))
        .count();
    let mut parts: Vec<&str> = Vec::new();
    for c in target.components() {
        if let std::path::Component::Normal(name) = c {
            match name.to_str() {
                Some(s) => parts.push(s),
                None => return Ok(false),
            }
        }
    }
    let below = parts.get(skip..).unwrap_or(&[]);
    Ok(glob_states_after(segments, below, windows)?.contains(&state))
}

/// Derive and expand a glob root for every directory link under a glob root
/// through which a match could exist (R3 CR-04), following links found under
/// derived roots too. Bounded by [`nono::path::MAX_SYMLINK_HOPS`] derived
/// roots per entry; a repeated `(target, rest of pattern)` pair is expanded
/// once, so link cycles terminate.
#[allow(clippy::too_many_arguments)]
fn expand_glob_links(
    entry_pattern: &str,
    primary_root: &Path,
    links: Vec<(PathBuf, String)>,
    segments: Vec<String>,
    caps: &mut CapabilitySet,
    deny: &mut DenySet,
    max_entries: usize,
    max_depth: usize,
    windows: bool,
    read_dir: ReadDirFn<'_>,
) -> Result<()> {
    // Each queued link carries the links followed to reach it (R4 IN-03).
    let mut queue: Vec<(PathBuf, String, Vec<String>, Vec<PathBuf>)> = links
        .into_iter()
        .map(|(link, rel)| (link, rel, segments.clone(), Vec::new()))
        .collect();
    let mut seen: Vec<(PathBuf, String)> = Vec::new();
    while let Some((link, rel, segs, chain)) = queue.pop() {
        let parts: Vec<&str> = rel.split('/').collect();
        let states = glob_states_after(&segs, &parts, windows)?;
        if states.is_empty() {
            continue;
        }
        let Some(target) = glob_link_dir_target(&link, entry_pattern)? else {
            continue;
        };
        // R4 CR-01: a link to a UNC or device path (e.g. `\\localhost\C$\x`)
        // would derive a root no local grant can be compared with, while it
        // may alias a local directory. Refuse rather than record it.
        if crate::deny_model::is_unc_or_device_form(&target) {
            return Err(NonoError::ConfigParse(format!(
                "glob deny entry {entry_pattern:?}: link {} points to UNC or device path {}; \
                 a rule extended there cannot be judged against local grants, refusing",
                link.display(),
                target.display()
            )));
        }
        // The root of the rule whose walk met this link: the walk builds the
        // link path as that root joined with the components of `rel`.
        let rule_root = link.ancestors().nth(parts.len());
        for state in states {
            // R4 WR-02: a link back into the same rule's subtree (pnpm's
            // `node_modules/pkg -> node_modules/.pnpm/...`) adds nothing the
            // parent rule does not already cover; it is neither expanded nor
            // counted against the cap. Links pointing outside still are.
            if let Some(r) = rule_root {
                if derived_rule_is_subsumed(r, &target, &segs, state, windows)? {
                    continue;
                }
            }
            let rest: Vec<String> = segs[state..].to_vec();
            let rest_text = rest.join("/");
            if seen
                .iter()
                .any(|(root, r)| *r == rest_text && nono::paths_eq(root, &target))
            {
                continue;
            }
            seen.push((target.clone(), rest_text.clone()));
            if seen.len() > nono::path::MAX_SYMLINK_HOPS {
                return Err(NonoError::ConfigParse(format!(
                    "glob deny entry {entry_pattern:?}: more than {} directory links under its \
                     root could lead to a match; refusing (narrow the pattern or remove the links)",
                    nono::path::MAX_SYMLINK_HOPS
                )));
            }
            let target_text = target.to_str().ok_or_else(|| {
                NonoError::ConfigParse(format!(
                    "glob deny entry {entry_pattern:?}: link {} points to a non-UTF-8 path; refusing",
                    link.display()
                ))
            })?;
            if target_text.contains('*') {
                return Err(NonoError::ConfigParse(format!(
                    "glob deny entry {entry_pattern:?}: link {} points to {target_text:?}, whose \
                     name contains '*'; the rule cannot be extended through it, refusing",
                    link.display()
                )));
            }
            let derived_pattern =
                format!("{}/{rest_text}", target_text.trim_end_matches(['/', '\\']));
            let mut links_followed = chain.clone();
            links_followed.push(link.clone());
            let provenance = LinkProvenance {
                primary_root: primary_root.to_path_buf(),
                links: links_followed,
            };
            if !rest_text.contains('*') {
                // The rest of the pattern is literal: it names one path under
                // the target, denied like any literal entry.
                let before = deny.paths().len();
                add_deny_access_rules(&derived_pattern, caps, deny.paths_mut())?;
                deny.record_derived_literals(before, &provenance);
                continue;
            }
            let nested_chain = provenance.links.clone();
            let (nested, nested_segments, _) = expand_glob_pattern(
                derived_pattern,
                Some(provenance),
                caps,
                deny,
                max_entries,
                max_depth,
                windows,
                read_dir,
            )?;
            for (nested_link, nested_rel) in nested {
                queue.push((
                    nested_link,
                    nested_rel,
                    nested_segments.clone(),
                    nested_chain.clone(),
                ));
            }
        }
    }
    Ok(())
}

/// Bounded, link-non-following walk of `root`, returning entries whose
/// `/`-joined relative path matches `matcher`, plus every link that does not
/// itself match, with its relative path (R3 CR-04: the caller extends the
/// rule through links instead of silently not following them). Any I/O
/// error, cap overflow or non-UTF-8 name refuses (never skips).
fn walk_glob_matches(
    root: &Path,
    matcher: &globset::GlobMatcher,
    depth_limit: usize,
    has_globstar: bool,
    max_entries: usize,
    pattern: &str,
    read_dir: ReadDirFn<'_>,
) -> Result<GlobWalk> {
    let meta = match std::fs::symlink_metadata(root) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok((Vec::new(), Vec::new())),
        Err(e) => {
            return Err(NonoError::ConfigParse(format!(
                "glob deny entry {pattern:?}: cannot stat root {}: {e}",
                root.display()
            )))
        }
    };
    if !meta.is_dir() {
        return Ok((Vec::new(), Vec::new()));
    }

    let mut out = Vec::new();
    let mut links: Vec<(PathBuf, String)> = Vec::new();
    let mut visited: usize = 0;
    // (directory, depth of its children, relative prefix)
    let mut stack: Vec<(PathBuf, usize, String)> = vec![(root.to_path_buf(), 1, String::new())];
    while let Some((dir, depth, rel_prefix)) = stack.pop() {
        let read = read_dir(&dir).map_err(|e| {
            NonoError::ConfigParse(format!(
                "glob deny entry {pattern:?}: cannot read directory {}: {e}",
                dir.display()
            ))
        })?;
        for entry in read {
            let entry = entry.map_err(|e| {
                NonoError::ConfigParse(format!(
                    "glob deny entry {pattern:?}: error reading {}: {e}",
                    dir.display()
                ))
            })?;
            visited = visited.saturating_add(1);
            if visited > max_entries {
                return Err(NonoError::ConfigParse(format!(
                    "glob deny entry {pattern:?}: walk exceeded {max_entries} entries; \
                     narrow the pattern"
                )));
            }
            let name = entry.file_name();
            let Some(name) = name.to_str() else {
                return Err(NonoError::ConfigParse(format!(
                    "glob deny entry {pattern:?}: non-UTF-8 name under {}",
                    dir.display()
                )));
            };
            let rel = if rel_prefix.is_empty() {
                name.to_string()
            } else {
                format!("{rel_prefix}/{name}")
            };
            let path = entry.path();
            let matched = matcher.is_match(&rel);
            if matched {
                out.push(path.clone());
            }
            let file_type = entry.file_type().map_err(|e| {
                NonoError::ConfigParse(format!(
                    "glob deny entry {pattern:?}: cannot stat {}: {e}",
                    path.display()
                ))
            })?;
            // Links are matched but never followed. A matching link is
            // denied as a literal path (its target is resolved there); a
            // non-matching one is handed back so the caller can extend the
            // rule to its target (R3 CR-04).
            if file_type.is_symlink() && !matched {
                links.push((path.clone(), rel.clone()));
            }
            if file_type.is_dir() && !file_type.is_symlink() {
                if depth < depth_limit {
                    stack.push((path, depth + 1, rel));
                } else if has_globstar {
                    return Err(NonoError::ConfigParse(format!(
                        "glob deny entry {pattern:?}: walk exceeded depth {depth_limit}; \
                         narrow the pattern"
                    )));
                }
            }
        }
    }
    Ok((out, links))
}

/// Links met by a glob walk, each with its `/`-joined path relative to the
/// walked root.
type GlobLinks = Vec<(PathBuf, String)>;

/// Result of [`walk_glob_matches`]: the matching entries, and the
/// non-matching links met.
type GlobWalk = (Vec<PathBuf>, GlobLinks);

/// Add deny.access rules, collecting the expanded path for validation.
///
/// On macOS, generates Seatbelt platform rules:
/// - `(allow file-read-metadata ...)` — programs can stat/check existence
/// - `(deny file-read-data ...)` — deny reading content
/// - `(deny file-write* ...)` — deny writing
/// - `(deny network-outbound ...)` — blocks Unix socket connections, recursively
///   (`subpath`) when the denied target is a directory or does not exist yet,
///   exactly (`path`) for an existing non-directory leaf
///
/// On Linux, deny paths are collected for overlap validation only —
/// Landlock has no deny semantics so platform rules would be ignored.
///
/// Uses `subpath` for directories, `literal` for files.
/// For non-existent paths, defaults to `subpath` (defensive).
///
/// Both the original and the kernel-resolved (canonical) path receive deny
/// rules so Seatbelt matches regardless of which form the kernel sees.
/// When the leaf does not yet exist (e.g. a future socket), parent symlinks
/// are resolved via `resolve_parent_symlinks` so the derived canonical path
/// is also covered.
pub(crate) fn add_deny_access_rules(
    path_str: &str,
    caps: &mut CapabilitySet,
    deny_paths: &mut Vec<PathBuf>,
) -> Result<()> {
    let path = expand_path(path_str)?;
    deny_paths.push(path.clone());

    // Canonicalize to resolve symlinks anywhere in the path (the deny target
    // itself, or any parent directory such as /var -> /private/var on macOS).
    // Seatbelt operates on kernel-resolved paths, so deny rules must use
    // the canonical form. We also keep the original to cover both forms.
    let canonical = path.canonicalize().ok();
    if let Some(ref canonical) = canonical {
        if *canonical != path {
            if should_skip_resolved_deny_target(canonical) {
                debug!(
                    "Skipping deny canonical path '{}' (Nix store immutable symlink target of '{}')",
                    canonical.display(),
                    path.display(),
                );
            } else {
                deny_paths.push(canonical.clone());
            }
        }
    }

    // When the full path doesn't exist yet (canonicalize failed), resolve
    // symlinks in parent directories so the derived canonical path is still
    // covered — important for sockets that are created after sandbox_init.
    let parent_resolved = if canonical.is_none() {
        match resolve_parent_symlinks(&path) {
            Ok(resolved) => resolved,
            Err(e) => {
                warn!(
                    "Skipping parent-symlink resolution for {}: {}",
                    path.display(),
                    e
                );
                None
            }
        }
    } else {
        None
    };
    if let Some(ref resolved) = parent_resolved {
        deny_paths.push(resolved.clone());
    }

    // Seatbelt deny rules only apply on macOS
    if cfg!(target_os = "macos") {
        // Emit deny rules for the original path
        emit_macos_deny_rules_for_path(&path, caps)?;

        // Emit deny rules for the canonical path too (covers parent symlinks on existing paths)
        if let Some(ref canonical) = canonical {
            if *canonical != path {
                if let Err(e) = emit_macos_deny_rules_for_path(canonical, caps) {
                    warn!(
                        "Skipping canonical deny rules for {}: {}",
                        canonical.display(),
                        e
                    );
                }
            }
        }

        // Emit deny rules for the parent-resolved path (covers non-existent paths
        // whose parents contain symlinks, e.g. /var/run/future.sock -> /private/var/run/future.sock)
        if let Some(ref resolved) = parent_resolved {
            if let Err(e) = emit_macos_deny_rules_for_path(resolved, caps) {
                warn!(
                    "Skipping parent-resolved deny rules for {}: {}",
                    resolved.display(),
                    e
                );
            }
        }
    }

    Ok(())
}

/// Whether a deny/bypass target is an existing non-directory leaf (file,
/// socket node, ...). Missing targets and directories are NOT leaves.
///
/// Single shared predicate for every Seatbelt deny/bypass emitter (D-07): the
/// policy.rs deny emitter, `protected_paths::emit_deny_rules_for_path` and
/// `apply_deny_overrides` all classify a target through this function so the
/// leaf-versus-subtree rule cannot drift between mirrors.
pub(crate) fn is_deny_leaf(p: &Path) -> bool {
    p.exists() && !p.is_dir()
}

/// Emit macOS Seatbelt denials for file operations and Unix-socket connects.
///
/// SECURITY: Seatbelt classifies `connect(2)` on an AF_UNIX pathname as
/// `network-outbound`, not as file I/O, so the file denials alone never block a
/// socket connect. Directory file denials are recursive, so the matching
/// network denial must be a `subpath` too: an exact `path` rule on a directory
/// does not cover sockets beneath it. Targets that do not exist yet keep the
/// fail-secure directory interpretation (`subpath`) so a socket created after
/// sandbox application is still covered. Existing non-directories (including
/// socket nodes) use exact `literal` / `path` rules.
pub(crate) fn emit_macos_deny_rules_for_path(p: &Path, caps: &mut CapabilitySet) -> Result<()> {
    let escaped = escape_seatbelt_path(path_to_utf8(p)?)?;
    let leaf = is_deny_leaf(p);
    let file_filter = if leaf {
        format!("literal \"{}\"", escaped)
    } else {
        format!("subpath \"{}\"", escaped)
    };
    let network_filter = if leaf {
        format!("path \"{}\"", escaped)
    } else {
        format!("subpath \"{}\"", escaped)
    };

    caps.add_platform_rule(format!("(allow file-read-metadata ({}))", file_filter))?;
    caps.add_platform_rule(format!("(deny file-read-data ({}))", file_filter))?;
    caps.add_platform_rule(format!("(deny file-write* ({}))", file_filter))?;
    caps.add_platform_rule(format!("(deny network-outbound ({}))", network_filter))?;
    Ok(())
}

/// Escape a path for a Seatbelt `(regex #"...")` literal.
///
/// Regex metacharacters are backslash-escaped and the double quote is escaped
/// so a crafted path cannot terminate the literal and inject profile text.
/// Control characters (newline, carriage return, NUL, ...) are rejected rather
/// than stripped, with an error that names the offending entry (D-02).
///
/// This is the single CLI definition (D-23); the library keeps its own in
/// `nono::sandbox::seatbelt_rules`, and both are run against the same corpus.
pub(crate) fn escape_seatbelt_regex_path(path: &str) -> Result<String> {
    let mut out = String::with_capacity(path.len() + 8);
    for c in path.chars() {
        if c.is_control() {
            return Err(NonoError::SandboxInit(format!(
                "path contains control character 0x{:02X}: {:?}",
                c as u32, path
            )));
        }
        match c {
            '.' | '+' | '*' | '?' | '(' | ')' | '[' | ']' | '{' | '}' | '|' | '^' | '$' | '\\' => {
                out.push('\\');
                out.push(c);
            }
            '"' => out.push_str("\\\""),
            _ => out.push(c),
        }
    }
    Ok(out)
}

/// Seatbelt rule permitting atomic-write temp files next to `path`.
#[cfg(any(target_os = "macos", test))]
pub(crate) fn atomic_temp_write_rule(path: &str) -> Result<String> {
    let escaped = escape_seatbelt_regex_path(path)?;
    Ok(format!(
        "(allow file-write* file-read-metadata (regex #\"^{}\\.tmp\\.[0-9]+\\.[0-9a-f]+$\"))",
        escaped
    ))
}

/// Seatbelt rule permitting unlink of atomic-write temp files next to `path`.
pub(crate) fn atomic_temp_unlink_rule(path: &str) -> Result<String> {
    let escaped = escape_seatbelt_regex_path(path)?;
    Ok(format!(
        "(allow file-write-unlink (regex #\"^{}\\.tmp\\.[0-9]+\\.[0-9a-f]+$\"))",
        escaped
    ))
}

/// Returns `true` when `cap` counts as explicit user intent to access the
/// keychain database at `db`.
///
/// Mirror of `nono::sandbox::seatbelt_rules::fs_cap_counts_as_explicit_keychain_access`.
pub(crate) fn keychain_exception_cap_matches(cap: &FsCapability, db: &Path) -> bool {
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

/// Seatbelt filter shape used to re-allow a socket under a bypassed deny.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SocketBypassFilter {
    /// Exact socket path.
    Path,
    /// Direct children of a directory (non-recursive).
    Children,
    /// A directory subtree.
    Subtree,
}

/// The narrowest filter and path set that re-allows `cap` under `bypass`, or
/// `None` when the grant and the bypass do not overlap.
///
/// Path relationships use `Path` component comparison, never string prefixes.
fn socket_bypass_targets(
    cap: &UnixSocketCapability,
    bypass: &Path,
) -> Option<(SocketBypassFilter, Vec<PathBuf>)> {
    use nono::SocketScope;

    if is_deny_leaf(bypass) {
        return cap
            .covers(bypass)
            .then(|| (SocketBypassFilter::Path, vec![bypass.to_path_buf()]));
    }

    let own_paths = || vec![cap.resolved.clone(), cap.original.clone()];
    match cap.scope {
        SocketScope::File if cap.resolved.starts_with(bypass) => {
            Some((SocketBypassFilter::Path, own_paths()))
        }
        SocketScope::DirChildren if cap.resolved.starts_with(bypass) => {
            Some((SocketBypassFilter::Children, own_paths()))
        }
        SocketScope::DirSubtree if cap.resolved.starts_with(bypass) => {
            Some((SocketBypassFilter::Subtree, own_paths()))
        }
        // The bypass is narrower than the grant: re-allow only the bypass.
        SocketScope::DirSubtree if bypass.starts_with(&cap.resolved) => {
            Some((SocketBypassFilter::Subtree, vec![bypass.to_path_buf()]))
        }
        _ => None,
    }
}

/// User-intent Unix-socket grants that overlap a `bypass_protection` path.
///
/// Group- and system-sourced socket grants are never returned: a bypass only
/// re-opens what the user explicitly asked to connect to (D-09).
pub(crate) fn socket_bypass_intersection(
    caps: &CapabilitySet,
    bypass_paths: &[PathBuf],
) -> Vec<UnixSocketCapability> {
    caps.unix_socket_capabilities()
        .iter()
        .filter(|cap| cap.source.is_user_intent())
        .filter(|cap| {
            bypass_paths
                .iter()
                .any(|bypass| socket_bypass_targets(cap, bypass).is_some())
        })
        .cloned()
        .collect()
}

/// Re-allow granted control sockets that sit under a bypassed deny.
///
/// Emits `(allow network-outbound ...)` (and `network-bind` only for a
/// `ConnectBind` grant) for the intersection of the bypass paths and the
/// user-intent socket grants. Must run after the deny rules are added so the
/// allow follows the deny in the generated profile.
pub(crate) fn emit_macos_socket_bypass_rules(
    caps: &mut CapabilitySet,
    bypass_paths: &[PathBuf],
) -> Result<()> {
    // Only user-intent grants that overlap a bypass path are re-opened.
    let socket_caps = socket_bypass_intersection(caps, bypass_paths);
    let mut rules: Vec<String> = Vec::new();

    for bypass in bypass_paths {
        for cap in &socket_caps {
            let Some((filter, mut paths)) = socket_bypass_targets(cap, bypass) else {
                continue;
            };
            paths.sort_unstable();
            paths.dedup();

            for path in paths {
                let path = path_to_utf8(&path)?;
                let filter_text = match filter {
                    SocketBypassFilter::Path => {
                        format!("path \"{}\"", escape_seatbelt_path(path)?)
                    }
                    SocketBypassFilter::Children => {
                        format!("regex #\"^{}/[^/]+$\"", escape_seatbelt_regex_path(path)?)
                    }
                    SocketBypassFilter::Subtree => {
                        format!("subpath \"{}\"", escape_seatbelt_path(path)?)
                    }
                };
                let mut candidate = vec![format!("(allow network-outbound ({}))", filter_text)];
                if cap.mode.permits_bind() {
                    candidate.push(format!("(allow network-bind ({}))", filter_text));
                }
                for rule in candidate {
                    if !rules.contains(&rule) {
                        rules.push(rule);
                    }
                }
            }
        }
    }

    for rule in rules {
        caps.add_platform_rule(rule)?;
    }
    Ok(())
}

/// Add a narrow macOS exception for explicit keychain DB file grants.
///
/// This keeps broad keychain deny groups active while allowing only the exact
/// file capability intended by a profile or CLI flag.
pub fn apply_macos_keychain_db_exception(caps: &mut CapabilitySet) {
    if !cfg!(target_os = "macos") {
        return;
    }

    let mut keychain_dbs: Vec<PathBuf> = vec![
        PathBuf::from("/Library/Keychains/login.keychain-db"),
        PathBuf::from("/Library/Keychains/metadata.keychain-db"),
    ];
    if let Ok(home) = std::env::var("HOME") {
        keychain_dbs.push(Path::new(&home).join("Library/Keychains/login.keychain-db"));
        keychain_dbs.push(Path::new(&home).join("Library/Keychains/metadata.keychain-db"));
    }

    // Only user-intent grants (a file grant of the DB, or a directory grant
    // covering it) count; group-sourced grants must not reopen the keychain.
    let allow_rules: Vec<String> = keychain_dbs
        .into_iter()
        .filter(|db| {
            caps.fs_capabilities().iter().any(|cap| {
                matches!(cap.access, AccessMode::Read | AccessMode::ReadWrite)
                    && keychain_exception_cap_matches(cap, db)
            })
        })
        .filter_map(|path| {
            let path_str = match path_to_utf8(&path) {
                Ok(s) => s,
                Err(e) => {
                    warn!(
                        "Skipping keychain DB exception for {}: {}",
                        path.display(),
                        e
                    );
                    return None;
                }
            };
            let escaped = match escape_seatbelt_path(path_str) {
                Ok(v) => v,
                Err(e) => {
                    warn!(
                        "Skipping keychain DB exception for {}: {}",
                        path.display(),
                        e
                    );
                    return None;
                }
            };
            Some(format!("(allow file-read-data (literal \"{}\"))", escaped))
        })
        .collect();

    for rule in allow_rules {
        if let Err(e) = caps.add_platform_rule(rule) {
            warn!("Failed to add keychain DB exception rule: {}", e);
        }
    }
}

/// Apply deny overrides for specific paths, punching targeted holes through deny groups.
///
/// For each override path:
/// 1. Expands `~`
/// 2. On macOS: emits Seatbelt allow rules more specific than the deny rules
/// 3. Removes the path from `deny_paths` so Linux `validate_deny_overlaps` passes
/// 4. Warns to stderr for each override applied (security relaxation must be visible)
///
/// The override path must also be explicitly granted via `--allow`, `--read`, or `--write`.
/// `--override-deny` only removes the deny; it does not implicitly grant access.
pub fn apply_deny_overrides(
    overrides: &[std::path::PathBuf],
    deny: &mut DenySet,
    caps: &mut CapabilitySet,
) -> Result<()> {
    if overrides.is_empty() {
        return Ok(());
    }

    for override_path in overrides {
        // Expand ~ in the override path
        let path_str = override_path.to_str().ok_or_else(|| {
            NonoError::ConfigParse(format!(
                "Override path contains non-UTF-8 bytes: {}",
                override_path.display()
            ))
        })?;
        let expanded = expand_path(path_str)?;

        // Canonicalize if the path exists, otherwise use the expanded form
        let canonical = if expanded.exists() {
            expanded.canonicalize().map_err(|e| {
                NonoError::ConfigParse(format!(
                    "Failed to canonicalize override path {}: {}",
                    expanded.display(),
                    e
                ))
            })?
        } else {
            expanded.clone()
        };

        // Verify the override path is actually granted via explicit user intent
        // (CLI flags or profile filesystem/policy config), not just covered by a
        // system or group grant. Without this, a deny override under /tmp would
        // silently pass because system_write_macos grants /var/folders, creating
        // an unintended permission grant.
        //
        // Compute the union of access modes across ALL matching user-intent grants.
        // This runs before deduplicate() which merges complementary Read + Write
        // grants into ReadWrite, so we must aggregate here to avoid emitting
        // Seatbelt allow rules for only the first grant's access mode.
        let mut grant_has_read = false;
        let mut grant_has_write = false;
        for cap in caps.fs_capabilities() {
            if !cap.source.is_user_intent() {
                continue;
            }
            let covers = if cap.is_file {
                nono::paths_eq(&cap.resolved, &canonical)
            } else {
                nono::paths_start_with(&canonical, &cap.resolved)
            };
            if covers {
                match cap.access {
                    AccessMode::Read => grant_has_read = true,
                    AccessMode::Write => grant_has_write = true,
                    AccessMode::ReadWrite => {
                        grant_has_read = true;
                        grant_has_write = true;
                    }
                }
            }
        }
        if !grant_has_read && !grant_has_write {
            // PROF-04 (Phase 22) cross-platform safety: if the bypass_protection
            // target isn't actually denied on this platform (e.g. the deny
            // rule comes from a `platform: "macos"` group while we're running
            // on Windows), the override is a noop. Surfacing this as a hard
            // error breaks cross-platform profile loading for profiles that
            // mix platform-gated denies with profile-level bypass_protection —
            // see e.g. claude-code's $HOME/Library/Keychains on Windows.
            //
            // Detect the noop case: the canonical path is NOT present in
            // `deny_paths` (which already excludes platform-mismatched
            // groups). When that's true, just warn and continue.
            let path_is_actually_denied =
                deny.paths().iter().any(|d| nono::paths_eq(d, &canonical));
            if !path_is_actually_denied {
                crate::output::print_warning(&format!(
                    "bypass_protection for '{}' has no matching grant AND no matching deny on this platform — skipping",
                    canonical.display()
                ));
                continue;
            }
            return Err(NonoError::SandboxInit(format!(
                "bypass_protection '{}' has no matching grant. \
                 Add a filesystem allow (--allow, --read, --write, or profile filesystem/policy) \
                 for this path.",
                override_path.display(),
            )));
        }

        // Warn about the security relaxation
        crate::output::print_warning(&format!(
            "bypass_protection relaxing deny rule for '{}'",
            canonical.display()
        ));

        // On macOS: emit Seatbelt allow rules to punch through deny.
        // Only emit rules matching the effective access mode from the union
        // of all covering grants to preserve least-privilege.
        if cfg!(target_os = "macos") {
            // Emit allow rules for both the canonical path and the original
            // expanded path (if it differs, e.g. symlink). This mirrors
            // add_deny_access_rules which denies both the symlink and target.
            let mut override_paths = vec![canonical.clone()];
            if expanded != canonical {
                override_paths.push(expanded.clone());
            }

            for op in &override_paths {
                let path_utf8 = path_to_utf8(op)?;
                let escaped = escape_seatbelt_path(path_utf8)?;

                let filter = if is_deny_leaf(op) {
                    format!("literal \"{}\"", escaped)
                } else {
                    format!("subpath \"{}\"", escaped)
                };

                if grant_has_read {
                    caps.add_platform_rule(format!("(allow file-read-data ({}))", filter))?;
                }
                if grant_has_write {
                    caps.add_platform_rule(format!("(allow file-write* ({}))", filter))?;
                }
            }

            emit_macos_socket_bypass_rules(caps, &override_paths)?;
        }

        // Remove deny entries that the override covers (equal or child of the override path).
        // Check both the canonical and expanded (symlink) forms so that deny entries
        // recorded for either the symlink or its target are removed.
        // Do NOT remove broader deny entries when the override is a child — e.g.,
        // overriding ~/.aws must not remove a deny on the entire home directory.
        deny.retain_paths(|dp| {
            !nono::paths_start_with(dp, &canonical) && !nono::paths_start_with(dp, &expanded)
        });
        // A bypass also lifts any glob root that lies at or under the bypassed path.
        deny.retain_glob_roots(|g| {
            !nono::paths_start_with(&g.root, &canonical)
                && !nono::paths_start_with(&g.root, &expanded)
        });
        // R4 IN-03: and the denies derived through links (R3 CR-04) from a
        // lifted root or through a link at or under the bypassed path, which
        // lie elsewhere (at the link targets). On macOS the derived literals
        // already carry Seatbelt deny rules that this does not retract, so
        // they stay denied (fail closed) and are named.
        let kept = deny.lift_link_derived(
            &[canonical.as_path(), expanded.as_path()],
            !cfg!(target_os = "macos"),
        );
        if !kept.is_empty() {
            crate::output::print_warning(&format!(
                "bypass_protection for '{}' does not lift {} deny rule(s) derived through                  links under it on this platform; they stay denied: {}",
                canonical.display(),
                kept.len(),
                kept.iter()
                    .map(|p| p.display().to_string())
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
    }

    Ok(())
}

/// Apply unlink override rules for all writable paths in the capability set.
///
/// This allows file deletion in paths that have Write or ReadWrite access,
/// counteracting a global `(deny file-write-unlink)` rule.
///
/// Seatbelt-only: Landlock handles file deletion via `AccessFs` flags in
/// `access_to_landlock()` and has no equivalent deny-then-allow mechanism.
///
/// **Must be called after all paths are finalized** (groups + profile + CLI overrides).
pub fn apply_unlink_overrides(caps: &mut CapabilitySet) {
    if !cfg!(target_os = "macos") {
        // Unlink overrides emit Seatbelt-syntax `(allow file-write-unlink ...)`
        // rules; only macOS Seatbelt can enforce them. On Linux, Landlock has
        // no deny semantics, so the rules would be ignored. On Windows, they
        // would be retained as platform_rules and trip the live-run gate at
        // `crates/nono/src/sandbox/windows.rs` (preview_runtime_status), even
        // though the rule text is meaningless to the Windows backend.
        return;
    }

    let mut unlink_rules = Vec::new();

    for cap in caps
        .fs_capabilities()
        .iter()
        .filter(|cap| matches!(cap.access, AccessMode::Write | AccessMode::ReadWrite))
    {
        for path in [&cap.original, &cap.resolved] {
            let path_str = match path_to_utf8(path) {
                Ok(s) => s,
                Err(e) => {
                    tracing::warn!("Skipping unlink override for {}: {}", path.display(), e);
                    continue;
                }
            };
            let escaped = match escape_seatbelt_path(path_str) {
                Ok(e) => e,
                Err(e) => {
                    tracing::warn!("Skipping unlink override for {}: {}", path.display(), e);
                    continue;
                }
            };
            let filter = if cap.is_file {
                format!("literal \"{}\"", escaped)
            } else {
                format!("subpath \"{}\"", escaped)
            };
            unlink_rules.push(format!("(allow file-write-unlink ({}))", filter));

            // Atomic-write temp files (`file.tmp.PID.HEX`) must be unlinkable
            // too: the writer creates then renames/removes them (#1657).
            if cap.is_file {
                match atomic_temp_unlink_rule(path_str) {
                    Ok(rule) => unlink_rules.push(rule),
                    Err(e) => {
                        tracing::warn!(
                            "Skipping atomic temp unlink override for {}: {}",
                            path.display(),
                            e
                        );
                    }
                }
            }
        }
    }

    unlink_rules.sort_unstable();
    unlink_rules.dedup();

    for rule in unlink_rules {
        if let Err(e) = caps.add_platform_rule(rule) {
            tracing::warn!("Skipping unlink override rule: {}", e);
        }
    }
}

/// Resolve deny.access paths for a group list without mutating caller capabilities.
#[cfg(test)]
pub fn resolve_deny_paths_for_groups(
    policy: &Policy,
    group_names: &[String],
) -> Result<Vec<PathBuf>> {
    let mut tmp_caps = CapabilitySet::new();
    let resolved = resolve_groups(policy, group_names, &mut tmp_caps)?;
    Ok(resolved.deny.into_paths())
}

pub use crate::deny_model::{grant_overlaps_deny, validate_deny_overlaps};

/// Find user-granted paths that are blocked by deny rules.
///
/// Returns a list of `(deny_path, group_name)` pairs where the deny path overlaps
/// with an explicit user-intent grant (via `--allow`, `--read`, `--write`, or profile
/// `filesystem`). On macOS, these grants are silently ineffective because Seatbelt
/// deny rules override earlier allow rules for content access. The caller should
/// warn the user to use `--override-deny`.
///
/// The group name is `None` when the deny comes from a profile-level
/// `add_deny_access` rather than a named policy group.
///
/// This function is platform-independent (the overlap detection is pure logic),
/// but the caller should only emit warnings on macOS where the conflict is real.
pub fn find_denied_user_grants(
    deny_paths: &[PathBuf],
    caps: &CapabilitySet,
    policy: &Policy,
) -> Vec<(PathBuf, Option<String>)> {
    let mut conflicts = Vec::new();

    for deny_path in deny_paths {
        let has_user_grant = caps.fs_capabilities().iter().any(|cap| {
            if !cap.source.is_user_intent() {
                return false;
            }
            grant_overlaps_deny(&cap.resolved, cap.is_file, deny_path)
        });

        if !has_user_grant {
            continue;
        }

        let group_name = find_deny_group_for_path(policy, deny_path);
        conflicts.push((deny_path.clone(), group_name));
    }

    conflicts
}

/// Find which deny group blocks a given path by cross-referencing the policy.
fn find_deny_group_for_path(policy: &Policy, deny_path: &Path) -> Option<String> {
    for (name, group) in &policy.groups {
        if let Some(deny) = &group.deny {
            for path_str in &deny.access {
                if let Ok(expanded) = expand_path(path_str) {
                    if nono::paths_eq(&expanded, deny_path) {
                        return Some(name.clone());
                    }
                    if let Ok(canonical) = expanded.canonicalize() {
                        if nono::paths_eq(&canonical, deny_path) {
                            return Some(name.clone());
                        }
                    }
                }
            }
        }
    }
    None
}

/// Get the list of all group names defined in the policy
#[cfg(test)]
pub fn list_groups(policy: &Policy) -> Vec<&str> {
    let mut names: Vec<&str> = policy.groups.keys().map(|s| s.as_str()).collect();
    names.sort();
    names
}

/// Get group description by name
#[cfg(test)]
pub fn group_description<'a>(policy: &'a Policy, name: &str) -> Option<&'a str> {
    policy.groups.get(name).map(|g| g.description.as_str())
}

// ============================================================================
// Query helpers: extract flat lists from policy groups
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SensitivePathRule {
    pub expanded_path: String,
    pub group_name: String,
    pub description: String,
}

/// Get all sensitive (deny.access) paths from platform-matching policy groups.
///
/// Returns a list of expanded deny rules suitable for display in `nono why`.
/// Paths are expanded (~ -> $HOME, $TMPDIR -> value).
pub fn get_sensitive_paths(policy: &Policy) -> Result<Vec<SensitivePathRule>> {
    let mut result = Vec::new();

    for (group_name, group) in &policy.groups {
        if !group_matches_platform(group) {
            continue;
        }
        if let Some(deny) = &group.deny {
            for path_str in &deny.access {
                let expanded = expand_path(path_str)?;
                result.push(SensitivePathRule {
                    expanded_path: expanded.to_string_lossy().into_owned(),
                    group_name: group_name.clone(),
                    description: group.description.clone(),
                });

                // If the deny path is a symlink, also mark the resolved target
                // as sensitive. Without this, querying a symlinked path like
                // ~/.zshrc -> ~/dev/dotfiles/.zshrc would miss the deny.
                //
                // Exception: on Linux, skip resolved targets inside /nix/store.
                // NixOS home-manager creates symlinks from shell configs into the
                // immutable Nix store, and the sandbox correctly allows reading
                // those paths (see add_deny_access_rules). Marking the Nix store
                // target as sensitive would cause `nono why` to report a false
                // denial for paths the sandbox actually permits.
                if expanded.is_symlink() {
                    if let Ok(resolved) = expanded.canonicalize() {
                        if resolved != expanded && !should_skip_resolved_deny_target(&resolved) {
                            result.push(SensitivePathRule {
                                expanded_path: resolved.to_string_lossy().into_owned(),
                                group_name: group_name.clone(),
                                description: group.description.clone(),
                            });
                        }
                    }
                }
            }
        }
    }

    Ok(result)
}

/// Get all dangerous (deny.commands) from platform-matching policy groups.
///
/// Returns a flat set of command names that should be blocked.
pub fn get_dangerous_commands(policy: &Policy) -> HashSet<String> {
    let mut result = HashSet::new();

    for group in policy.groups.values() {
        if !group_matches_platform(group) {
            continue;
        }
        if let Some(deny) = &group.deny {
            for cmd in &deny.commands {
                result.insert(cmd.clone());
            }
        }
    }

    result
}

/// Get all system read paths from allow.read groups for the current platform.
///
/// Collects `allow.read` entries from all platform-matching groups. Paths are
/// returned unexpanded (with `~` and `$TMPDIR` intact) for caller to expand.
/// Used by learn mode.
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub fn get_system_read_paths(policy: &Policy) -> Vec<String> {
    let mut result = Vec::new();

    for group in policy.groups.values() {
        if !group_matches_platform(group) {
            continue;
        }
        if let Some(allow) = &group.allow {
            result.extend(allow.read.iter().cloned());
        }
    }

    result
}

/// Validate that a group exclusion list does not attempt to remove required groups.
///
/// Required groups have `required: true` in policy.json and cannot be excluded
/// by profiles or user configuration. Returns an error listing all violations.
pub fn validate_group_exclusions(policy: &Policy, excluded_groups: &[String]) -> Result<()> {
    let violations: Vec<&String> = excluded_groups
        .iter()
        .filter(|name| policy.groups.get(name.as_str()).is_some_and(|g| g.required))
        .collect();

    if violations.is_empty() {
        return Ok(());
    }

    let names = violations
        .iter()
        .map(|n| format!("'{}'", n))
        .collect::<Vec<_>>()
        .join(", ");

    Err(NonoError::ConfigParse(format!(
        "Cannot exclude required groups: {}",
        names
    )))
}

/// Get a built-in profile from embedded policy.json.
///
/// Returns `None` if the profile name is not defined in policy.json.
pub fn get_policy_profile(name: &str) -> Result<Option<profile::Profile>> {
    let policy = load_embedded_policy()?;
    // First try canonical bare-name lookup.
    if let Some(def) = policy.profiles.get(name) {
        return Ok(Some(crate::profile::resolve_and_finalize_profile(
            def.to_raw_profile(),
        )?));
    }
    // Second: check profile_aliases (D-07/D-08).
    // Aliases map namespace forms ("always-further/claude") to bare names ("claude-code").
    // Only one hop is permitted — aliases cannot point to other aliases.
    if let Some(bare_name) = policy.profile_aliases.get(name) {
        if let Some(def) = policy.profiles.get(bare_name.as_str()) {
            return Ok(Some(crate::profile::resolve_and_finalize_profile(
                def.to_raw_profile(),
            )?));
        }
    }
    Ok(None)
}

/// List all built-in profile names from embedded policy.json.
pub fn list_policy_profiles() -> Result<Vec<String>> {
    let policy = load_embedded_policy()?;
    let mut names: Vec<String> = policy.profiles.keys().cloned().collect();
    names.sort();
    Ok(names)
}

/// Load the embedded policy and return the parsed Policy struct.
///
/// The policy JSON is embedded at compile time and never changes at runtime,
/// so we parse it once and cache the result. This avoids re-parsing ~23 KB of
/// JSON on every call (up to ~18 call sites per CLI invocation).
pub fn load_embedded_policy() -> Result<Policy> {
    static CACHED: std::sync::OnceLock<Policy> = std::sync::OnceLock::new();

    // The embedded JSON is baked in at build time — parse failure here means
    // a build-system bug, not a runtime condition.  We cache the successful
    // parse and clone on each call (cheap: Policy is a handful of HashMaps
    // whose keys and values are small strings).
    if let Some(policy) = CACHED.get() {
        return Ok(policy.clone());
    }

    let json = crate::config::embedded::embedded_policy_json();
    #[cfg_attr(test, allow(unused_mut))]
    let mut policy = load_policy(json)?;
    // WR-04: unit tests run in parallel in one process and pack tests point
    // the config dir at fixtures (some deliberately untrusted). The cache is
    // first-caller-wins, so reading pack groups here under `cfg(test)` would
    // make every unlocked caller depend on whichever env was live at first
    // call. Tests that need pack groups call `load_package_groups` directly.
    // Production builds always merge (and fail closed on) pack groups.
    #[cfg(not(test))]
    load_package_groups(&mut policy)?;
    // Another thread may have raced us; that's fine — OnceLock keeps the
    // first value and our `policy` is simply dropped.
    let _ = CACHED.set(policy.clone());
    Ok(policy)
}

/// Merge package-provided policy groups into the embedded policy.
///
/// Each installed package may ship a `groups.json` alongside its other
/// artifacts. Those groups are security policy, so a pack's `groups.json` is
/// merged only when the pack manifest declares a Groups artifact (found by
/// type through the installer's key -> install-path mapping, not by a literal
/// `groups.json` key) that is a lockfile artifact of that pack, the pack passes
/// the same end-to-end trust verification as every other pack artifact
/// (lockfile SHA-256 plus Sigstore bundle and signer pin), and the bytes that
/// are parsed hash to the lockfile value (one read, same file). Merged groups
/// are required to use a unique name (no collisions with embedded groups).
///
/// A missing lockfile means no packs are installed and is not an error; an
/// unreadable or corrupt lockfile fails closed.
pub fn load_package_groups(policy: &mut Policy) -> Result<()> {
    let lockfile = package::read_lockfile()?;
    for (package_key, locked) in &lockfile.packages {
        let (namespace, name) = package_key.split_once('/').ok_or_else(|| {
            NonoError::PackageInstall(format!("invalid lockfile package key '{package_key}'"))
        })?;
        let groups_path = package::package_groups_path(namespace, name).map_err(|e| {
            NonoError::PackageInstall(format!(
                "lockfile package key '{package_key}' is invalid: {e}"
            ))
        })?;
        if !groups_path.exists() {
            continue;
        }

        // WR-02: the Groups artifact is found by its manifest type through the
        // installer's own key -> install-path mapping (it is always installed
        // as `groups.json`, whatever name it was published under). The layout
        // is read once and the same manifest bytes are trust-verified below.
        let install_dir = package::package_install_dir(namespace, name)?;
        let layout = crate::profile_runtime::read_pack_layout(package_key, &install_dir, locked)?;
        let groups_key = layout
            .groups_key()
            .ok_or_else(|| NonoError::PackageVerification {
                package: package_key.clone(),
                reason: format!(
                    "pack '{package_key}' ships groups.json that is not a declared Groups \
                     artifact - reinstall with: nono pull {package_key} --force"
                ),
            })?;
        let expected_sha256 = locked
            .artifacts
            .get(groups_key)
            .map(|artifact| artifact.sha256.as_str())
            .ok_or_else(|| NonoError::PackageVerification {
                package: package_key.clone(),
                reason: format!(
                    "pack '{package_key}' ships groups.json that is not a lockfile artifact - \
                     reinstall with: nono pull {package_key} --force"
                ),
            })?;

        crate::profile_runtime::verify_pack_trust(package_key, &install_dir, locked, &layout)?;

        // Single read: the bytes hashed here are the bytes parsed below.
        let bytes = std::fs::read(&groups_path).map_err(|e| NonoError::ConfigRead {
            path: groups_path.clone(),
            source: e,
        })?;
        let actual_sha256 = sha2::Sha256::digest(&bytes)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>();
        if actual_sha256 != expected_sha256 {
            return Err(NonoError::PackageVerification {
                package: package_key.clone(),
                reason: format!(
                    "groups.json of pack '{package_key}' does not match the lockfile hash - \
                     reinstall with: nono pull {package_key} --force"
                ),
            });
        }

        let groups: HashMap<String, Group> = serde_json::from_slice(&bytes).map_err(|e| {
            NonoError::ConfigParse(format!("failed to parse {}: {e}", groups_path.display()))
        })?;

        for (group_name, group) in groups {
            if policy.groups.contains_key(&group_name) {
                return Err(NonoError::PackageInstall(format!(
                    "package group '{}' collides with an existing policy group",
                    group_name
                )));
            }
            policy.groups.insert(group_name, group);
        }
    }

    Ok(())
}

// ============================================================================
// EGRESS-04: AI-provider preset token → FQDN expansion (Plan 83-03)
// ============================================================================

/// Expand a slice of AI-provider preset group TOKENS into a flat list of FQDN
/// host strings by looking each token up in the embedded `network-policy.json`
/// groups map.
///
/// # Design (D-11 / D-12)
///
/// ADMX named toggles write a stable group TOKEN (e.g. `"anthropic"`) into
/// `HKLM\SOFTWARE\Policies\nono`.  Plan 02 calls this function to turn the
/// raw `MachineEgressPolicy.preset_tokens` into the proxy / HostFilter
/// allowlist.  The token→FQDN map lives here (CLI layer) so the core library
/// stays policy-free (CLAUDE.md § Library vs CLI Boundary).
///
/// # Fail-Secure (T-83-token-widen)
///
/// An unknown or misspelled token expands to an **empty** host list — it never
/// silently widens the allowlist to all hosts.  The caller appends the
/// returned entries to the allowlist built from `MachineEgressPolicy.raw_allowlist()`.
///
/// # Example
///
/// ```rust,no_run
/// # fn main() -> nono::Result<()> {
/// let hosts = nono_cli::policy::expand_egress_preset_tokens(&["anthropic".to_string()])?;
/// // hosts contains "*.anthropic.com"
/// # Ok(())
/// # }
/// ```
// EGRESS-04 (Plan 83-03, WR-02): this is the CLI-layer preset-token expander.
// It delegates to the canonical implementation in the core nono crate
// (nono::machine_policy::expand_preset_tokens) which is also used by the
// standalone nono-agentd binary.  Dead code suppression is scoped to the binary
// target only (not test targets, where the function is fully exercised):
// the duplicate-expander finding (WR-02) is resolved; this function is a thin
// shim pending wiring of machine policy preset expansion for `nono run`.
#[cfg_attr(not(test), allow(dead_code))]
pub fn expand_egress_preset_tokens(tokens: &[String]) -> Result<Vec<String>> {
    let json = crate::config::embedded::embedded_network_policy_json();
    nono::machine_policy::expand_preset_tokens(tokens, json)
}

// ============================================================================
// Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_policy_json() -> &'static str {
        r#"{
            "meta": { "version": 2, "schema_version": "2.0" },
            "groups": {
                "test_read": {
                    "description": "Test read group",
                    "allow": { "read": ["/tmp"] }
                },
                "test_deny": {
                    "description": "Test deny group",
                    "deny": { "access": ["/nonexistent/test/path"] }
                },
                "test_commands": {
                    "description": "Test command blocking",
                    "deny": { "commands": ["rm", "dd"] }
                },
                "test_macos_only": {
                    "description": "macOS-only group",
                    "platform": "macos",
                    "allow": { "read": ["/tmp"] }
                },
                "test_linux_only": {
                    "description": "Linux-only group",
                    "platform": "linux",
                    "allow": { "read": ["/tmp"] }
                },
                "test_unlink": {
                    "description": "Unlink protection",
                    "deny": { "unlink": true }
                },
                "test_symlinks": {
                    "description": "Symlink test",
                    "symlink_pairs": { "/etc": "/private/etc" }
                },
                "test_required": {
                    "description": "Required deny group",
                    "required": true,
                    "deny": { "access": ["/nonexistent/required/path"] }
                }
            }
        }"#
    }

    /// [`sample_policy_json`] with its read grants repointed at a directory
    /// that genuinely exists on the host running the test.
    ///
    /// Quick task 260815-gfd. `resolve_groups` silently drops allow paths that
    /// do not exist, so any test asserting on a RESOLVED capability needs a
    /// real directory — unlike the fifteen parse-only callers of
    /// [`sample_policy_json`], for which the Unix literal `/tmp` is inert text
    /// and correctly stays a literal. On Windows `/tmp` is a root-relative
    /// path resolving to `C:\tmp`, which happens to exist on this project's
    /// dev host as accumulated scratch and does NOT exist on the CI runner —
    /// so `test_resolve_read_group` was passing here for an accident of the
    /// filesystem and failing there with `assertion failed: caps.has_fs()`.
    fn sample_policy_json_reading(dir: &Path) -> String {
        let quoted =
            serde_json::to_string(&dir.to_string_lossy()).expect("JSON-encode a filesystem path");
        sample_policy_json().replace("\"/tmp\"", &quoted)
    }

    #[test]
    fn test_load_policy() {
        let policy = load_policy(sample_policy_json());
        assert!(policy.is_ok());
        let policy = policy.expect("parse failed");
        assert_eq!(policy.meta.version, 2);
        assert_eq!(policy.groups.len(), 8);
    }

    #[test]
    fn test_load_embedded_policy() {
        let json = crate::config::embedded::embedded_policy_json();
        let policy = load_policy(json);
        assert!(policy.is_ok(), "Failed to parse embedded policy.json");
        let policy = policy.expect("parse failed");
        assert!(policy.meta.version >= 2);
        assert!(!policy.groups.is_empty());
    }

    #[test]
    fn test_embedded_claude_code_profile_uses_platform_groups_for_os_paths() {
        let policy = load_embedded_policy().expect("embedded policy");
        let profile = policy
            .profiles
            .get("claude-code")
            .expect("claude-code profile missing");

        assert!(profile
            .security
            .groups
            .contains(&"claude_code_macos".to_string()));
        assert!(profile
            .security
            .groups
            .contains(&"claude_code_linux".to_string()));
        assert!(profile
            .security
            .groups
            .contains(&"vscode_macos".to_string()));
        assert!(profile
            .security
            .groups
            .contains(&"vscode_linux".to_string()));
        assert!(!profile
            .filesystem
            .read
            .contains(&"$HOME/.local/share/claude".to_string()));
        assert!(!profile
            .filesystem
            .allow_file
            .contains(&"$HOME/Library/Keychains/login.keychain-db".to_string()));
        assert!(!profile
            .filesystem
            .allow_file
            .contains(&"$HOME/Library/Keychains/metadata.keychain-db".to_string()));
        assert!(profile
            .filesystem
            .allow_file
            .contains(&"$HOME/.claude.lock".to_string()));
    }

    #[test]
    fn test_embedded_claude_code_platform_groups_have_expected_paths() {
        let policy = load_embedded_policy().expect("embedded policy");

        let claude_code_macos = policy
            .groups
            .get("claude_code_macos")
            .expect("claude_code_macos group missing");
        assert_eq!(claude_code_macos.platform.as_deref(), Some("macos"));
        let claude_code_macos_paths = &claude_code_macos
            .allow
            .as_ref()
            .expect("claude_code_macos allow missing")
            .readwrite;
        // PROF-04 (Phase 22): upstream broadened keychain access to include
        // the entire `~/Library/Keychains` directory (was per-file in v0.37).
        // The pre-existing per-file assertions remain in place to keep both
        // the broader directory grant AND the legacy file-scoped grants
        // valid against the policy.json.
        assert!(claude_code_macos_paths.contains(&"$HOME/Library/Keychains".to_string()));
        // a524b1a7 (Phase 22): claude_code_macos.allow.read now includes
        // `$HOME/.local/share/claude` so claude-code can resolve its
        // versioned symlink target (`.../versions/<v>`).
        assert!(claude_code_macos
            .allow
            .as_ref()
            .expect("claude_code_macos allow missing")
            .read
            .contains(&"$HOME/.local/share/claude".to_string()));
        // 7d1d9a0d (Phase 22): claude-code-macos now reads the URL Handler
        // app bundle so claude-ai:// links work through Open URLs IPC.
        assert!(claude_code_macos
            .allow
            .as_ref()
            .expect("claude_code_macos allow missing")
            .read
            .contains(&"$HOME/Applications/Claude Code URL Handler.app".to_string()));
        assert!(claude_code_macos_paths
            .contains(&"$HOME/Library/Keychains/login.keychain-db".to_string()));
        assert!(claude_code_macos_paths
            .contains(&"$HOME/Library/Keychains/metadata.keychain-db".to_string()));

        let claude_code_linux = policy
            .groups
            .get("claude_code_linux")
            .expect("claude_code_linux group missing");
        assert_eq!(claude_code_linux.platform.as_deref(), Some("linux"));
        assert!(claude_code_linux
            .allow
            .as_ref()
            .expect("claude_code_linux allow missing")
            .read
            .contains(&"$HOME/.local/share/claude".to_string()));

        let vscode_macos = policy
            .groups
            .get("vscode_macos")
            .expect("vscode_macos group missing");
        assert_eq!(vscode_macos.platform.as_deref(), Some("macos"));
        let vscode_macos_paths = &vscode_macos
            .allow
            .as_ref()
            .expect("vscode_macos allow missing")
            .readwrite;
        assert!(vscode_macos_paths.contains(&"$HOME/.vscode".to_string()));
        assert!(vscode_macos_paths.contains(&"$HOME/Library/Application Support/Code".to_string()));

        let vscode_linux = policy
            .groups
            .get("vscode_linux")
            .expect("vscode_linux group missing");
        assert_eq!(vscode_linux.platform.as_deref(), Some("linux"));
        let vscode_linux_paths = &vscode_linux
            .allow
            .as_ref()
            .expect("vscode_linux allow missing")
            .readwrite;
        assert!(vscode_linux_paths.contains(&"$HOME/.vscode".to_string()));
        assert!(vscode_linux_paths.contains(&"$HOME/.config/Code".to_string()));
    }

    #[test]
    fn test_user_caches_macos_includes_dot_cache() {
        let policy = load_embedded_policy().expect("embedded policy");

        let user_caches_macos = policy
            .groups
            .get("user_caches_macos")
            .expect("user_caches_macos group missing");
        assert_eq!(user_caches_macos.platform.as_deref(), Some("macos"));
        let user_caches_macos_paths = &user_caches_macos
            .allow
            .as_ref()
            .expect("user_caches_macos allow missing")
            .readwrite;
        // Upstream #1378 (ca888108): some macOS tools (uv, Corepack) write to
        // ~/.cache despite the platform convention being ~/Library/Caches.
        // The pre-existing entries remain asserted as a regression guard
        // proving this is an additive fix, not a replacement.
        assert!(user_caches_macos_paths.contains(&"~/.cache".to_string()));
        assert!(user_caches_macos_paths.contains(&"~/Library/Caches".to_string()));
        assert!(user_caches_macos_paths.contains(&"~/Library/Logs".to_string()));
    }

    #[test]
    fn test_embedded_claude_code_platform_groups_filter_by_os() {
        let policy = load_embedded_policy().expect("embedded policy");
        let mut caps = CapabilitySet::new();
        let resolved = resolve_groups(
            &policy,
            &[
                "claude_code_macos".to_string(),
                "claude_code_linux".to_string(),
                "vscode_macos".to_string(),
                "vscode_linux".to_string(),
            ],
            &mut caps,
        )
        .expect("resolve failed");

        if cfg!(target_os = "macos") {
            assert_eq!(resolved.names.len(), 2);
            assert!(resolved.names.contains(&"claude_code_macos".to_string()));
            assert!(resolved.names.contains(&"vscode_macos".to_string()));
        } else if cfg!(target_os = "linux") {
            assert_eq!(resolved.names.len(), 2);
            assert!(resolved.names.contains(&"claude_code_linux".to_string()));
            assert!(resolved.names.contains(&"vscode_linux".to_string()));
        } else {
            assert!(resolved.names.is_empty());
        }
    }

    #[test]
    fn test_resolve_read_group() {
        // The grant path must EXIST for `resolve_groups` to produce a
        // capability, so build the fixture around a real directory rather
        // than the literal `/tmp` (which is not a path on Windows at all).
        let dir = tempfile::tempdir().expect("tempdir");
        let json = sample_policy_json_reading(dir.path());
        let policy = load_policy(&json).expect("parse failed");
        let mut caps = CapabilitySet::new();
        let resolved = resolve_groups(&policy, &["test_read".to_string()], &mut caps);
        assert!(resolved.is_ok());
        assert!(
            caps.has_fs(),
            "a read group naming an existing directory ({}) must resolve to a filesystem \
             capability",
            dir.path().display()
        );
    }

    #[test]
    fn test_resolve_deny_group() {
        let policy = load_policy(sample_policy_json()).expect("parse failed");
        let mut caps = CapabilitySet::new();
        let resolved =
            resolve_groups(&policy, &["test_deny".to_string()], &mut caps).expect("resolve failed");

        // Deny paths should always be collected regardless of platform
        assert!(!resolved.deny.paths().is_empty());

        if cfg!(target_os = "macos") {
            // On macOS, should have platform rules for deny
            assert!(!caps.platform_rules().is_empty());
            let rules = caps.platform_rules().join("\n");
            assert!(rules.contains("deny file-read-data"));
            assert!(rules.contains("deny file-write*"));
            assert!(rules.contains("allow file-read-metadata"));
        } else {
            // On Linux, no platform rules (Landlock has no deny semantics)
            assert!(caps.platform_rules().is_empty());
        }
    }

    #[test]
    fn test_resolve_command_group() {
        let policy = load_policy(sample_policy_json()).expect("parse failed");
        let mut caps = CapabilitySet::new();
        let resolved = resolve_groups(&policy, &["test_commands".to_string()], &mut caps);
        assert!(resolved.is_ok());
        assert!(caps.blocked_commands().contains(&"rm".to_string()));
        assert!(caps.blocked_commands().contains(&"dd".to_string()));
    }

    #[test]
    fn test_platform_filtering() {
        let policy = load_policy(sample_policy_json()).expect("parse failed");
        let mut caps = CapabilitySet::new();

        // Resolve both platform groups - only the matching one should be active
        let resolved = resolve_groups(
            &policy,
            &["test_macos_only".to_string(), "test_linux_only".to_string()],
            &mut caps,
        )
        .expect("resolve failed");

        if cfg!(target_os = "macos") {
            assert_eq!(resolved.names.len(), 1);
            assert_eq!(resolved.names[0], "test_macos_only");
        } else if cfg!(target_os = "linux") {
            assert_eq!(resolved.names.len(), 1);
            assert_eq!(resolved.names[0], "test_linux_only");
        } else {
            assert!(resolved.names.is_empty());
        }
    }

    #[test]
    fn test_unknown_group_error() {
        let policy = load_policy(sample_policy_json()).expect("parse failed");
        let mut caps = CapabilitySet::new();
        let result = resolve_groups(&policy, &["nonexistent_group".to_string()], &mut caps);
        assert!(result.is_err());
    }

    #[test]
    fn test_unlink_protection() {
        let policy = load_policy(sample_policy_json()).expect("parse failed");
        let mut caps = CapabilitySet::new();
        let resolved = resolve_groups(&policy, &["test_unlink".to_string()], &mut caps);
        assert!(resolved.is_ok());

        if cfg!(target_os = "macos") {
            assert!(caps
                .platform_rules()
                .iter()
                .any(|r| r.contains("deny file-write-unlink")));
        } else {
            // On Linux, unlink protection is Seatbelt-only
            assert!(!caps
                .platform_rules()
                .iter()
                .any(|r| r.contains("deny file-write-unlink")));
        }
    }

    #[test]
    fn test_symlink_pairs() {
        let policy = load_policy(sample_policy_json()).expect("parse failed");
        let mut caps = CapabilitySet::new();
        let resolved = resolve_groups(&policy, &["test_symlinks".to_string()], &mut caps);
        assert!(resolved.is_ok());

        if cfg!(target_os = "macos") {
            assert!(caps.platform_rules().iter().any(|r| r.contains("/etc")));
        } else {
            // On Linux, symlink pairs are Seatbelt-only
            assert!(caps.platform_rules().is_empty());
        }
    }

    #[test]
    fn test_expand_path_tilde() {
        let path = expand_path("~/.ssh").expect("HOME must be valid");
        assert!(path.to_string_lossy().contains(".ssh"));
        assert!(!path.to_string_lossy().starts_with("~"));
    }

    #[test]
    fn test_expand_path_tmpdir() {
        let path = expand_path("$TMPDIR").expect("TMPDIR must be valid");
        assert!(!path.to_string_lossy().starts_with("$"));
    }

    #[test]
    fn test_expand_path_absolute() {
        let path = expand_path("/usr/bin").expect("absolute path needs no env");
        assert_eq!(path, PathBuf::from("/usr/bin"));
    }

    #[test]
    fn test_list_groups() {
        let policy = load_policy(sample_policy_json()).expect("parse failed");
        let names = list_groups(&policy);
        assert!(names.contains(&"test_read"));
        assert!(names.contains(&"test_deny"));
    }

    #[test]
    fn test_group_description() {
        let policy = load_policy(sample_policy_json()).expect("parse failed");
        assert_eq!(
            group_description(&policy, "test_read"),
            Some("Test read group")
        );
        assert_eq!(group_description(&policy, "nonexistent"), None);
    }

    #[test]
    fn test_deny_access_collects_path_and_generates_rules() {
        let mut caps = CapabilitySet::new();
        let mut deny_paths = Vec::new();
        add_deny_access_rules("/nonexistent/test/deny", &mut caps, &mut deny_paths)
            .expect("expand_path should succeed for absolute paths");

        // Deny path should always be collected regardless of platform
        assert!(
            deny_paths
                .iter()
                .any(|path| path == &PathBuf::from("/nonexistent/test/deny")),
            "deny paths should include the original path, got: {:?}",
            deny_paths
        );

        if cfg!(target_os = "macos") {
            // On macOS, Seatbelt platform rules should be generated
            let rules = caps.platform_rules();
            assert_eq!(rules.len(), 4);
            assert!(rules[0].contains("allow file-read-metadata"));
            assert!(rules[1].contains("deny file-read-data"));
            assert!(rules[2].contains("deny file-write*"));
            assert!(
                rules[3].contains("deny network-outbound")
                    && rules[3].contains("subpath \"/nonexistent/test/deny\""),
                "missing target must get a recursive subpath network deny, got: {}",
                rules[3]
            );
        } else {
            // On Linux, no platform rules generated (Landlock has no deny semantics)
            assert!(caps.platform_rules().is_empty());
        }
    }

    #[cfg(unix)]
    #[test]
    fn test_deny_access_includes_symlink_target() {
        // Create a temp dir with a file and a symlink to it
        let dir = tempfile::tempdir().expect("create tempdir");
        let target = dir.path().join("real_file");
        std::fs::write(&target, "secret").expect("write target");
        let link = dir.path().join("link_file");
        std::os::unix::fs::symlink(&target, &link).expect("create symlink");

        let mut caps = CapabilitySet::new();
        let mut deny_paths = Vec::new();
        let link_str = link.to_str().expect("valid utf8");
        add_deny_access_rules(link_str, &mut caps, &mut deny_paths)
            .expect("add deny rules for symlink");

        // Both the symlink path and resolved target should be in deny_paths
        let link_canonical = link.canonicalize().expect("canonicalize link");
        assert!(
            deny_paths.contains(&link),
            "deny_paths must contain the symlink path"
        );
        assert!(
            deny_paths.contains(&link_canonical),
            "deny_paths must contain the resolved target path"
        );

        if cfg!(target_os = "macos") {
            // Should have 8 rules: 4 for symlink path + 4 for resolved target
            let rules = caps.platform_rules();
            assert_eq!(rules.len(), 8, "expected 8 Seatbelt rules for symlink deny");
        }
    }

    #[test]
    fn test_deny_access_non_symlink_no_duplicate() {
        // A regular (non-symlink) file whose parents also resolve to the same
        // canonical path should produce one deny_paths entry. On macOS tempdir
        // lives under /var/folders (symlink to /private/var/folders), so the
        // canonical and original paths differ — that's two entries, which is
        // correct because Seatbelt needs both forms.
        let dir = tempfile::tempdir().expect("create tempdir");
        let file = dir.path().join("regular_file");
        std::fs::write(&file, "content").expect("write file");

        let canonical = file.canonicalize().expect("canonicalize");
        let parent_is_symlinked = canonical != file;

        let mut caps = CapabilitySet::new();
        let mut deny_paths = Vec::new();
        let file_str = file.to_str().expect("valid utf8");
        add_deny_access_rules(file_str, &mut caps, &mut deny_paths)
            .expect("add deny rules for regular file");

        let expected = if parent_is_symlinked { 2 } else { 1 };
        assert_eq!(
            deny_paths.len(),
            expected,
            "deny_paths entries: expected {} (parent symlinked: {}), got {:?}",
            expected,
            parent_is_symlinked,
            deny_paths
        );
    }

    #[cfg(unix)]
    #[test]
    fn test_resolve_parent_symlinks_nonexistent_leaf() {
        // Create a dir with a symlinked parent, then ask for a non-existent
        // child inside it. resolve_parent_symlinks should give back the
        // canonical form with the leaf appended.
        let dir = tempfile::tempdir().expect("create tempdir");

        // Build: dir/real_dir/  and  dir/link_dir -> real_dir
        let real_dir = dir.path().join("real_dir");
        std::fs::create_dir(&real_dir).expect("create real_dir");
        let link_dir = dir.path().join("link_dir");
        std::os::unix::fs::symlink(&real_dir, &link_dir).expect("create symlink");

        // The leaf (future.sock) does not exist yet
        let future = link_dir.join("future.sock");
        assert!(!future.exists(), "test precondition: leaf must not exist");

        let result = resolve_parent_symlinks(&future).expect("resolve_parent_symlinks");

        // The real_dir canonical path must be used as the parent
        let real_dir_canonical = real_dir.canonicalize().expect("canonicalize real_dir");
        let expected = real_dir_canonical.join("future.sock");

        // Only returns Some when the resolved path differs from the original
        if link_dir.canonicalize().ok().as_deref() != Some(&*real_dir_canonical)
            || link_dir != real_dir
        {
            assert_eq!(result, Some(expected));
        }
    }

    #[test]
    fn test_resolve_parent_symlinks_existing_path() {
        // When the full path already exists, resolve_parent_symlinks returns
        // None if it equals the original (no parent symlinks), or Some if
        // parent symlinks make it differ — consistent with canonicalize().
        let dir = tempfile::tempdir().expect("create tempdir");
        let file = dir.path().join("existing.txt");
        std::fs::write(&file, "content").expect("write file");

        let result = resolve_parent_symlinks(&file).expect("resolve_parent_symlinks");
        let canonical = file.canonicalize().expect("canonicalize");
        if canonical == file {
            assert_eq!(result, None, "no parent symlinks means None");
        } else {
            assert_eq!(
                result,
                Some(canonical),
                "parent symlinks means Some(canonical)"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn test_deny_access_nonexistent_under_symlinked_parent() {
        // Simulate /var/run/future.sock on macOS: the leaf doesn't exist yet
        // but the parent directory contains a symlink. Both the original and
        // the parent-resolved path should appear in deny_paths, and on macOS
        // both should get Seatbelt rules (4 rules each = 8 total).
        let dir = tempfile::tempdir().expect("create tempdir");

        let real_dir = dir.path().join("real_run");
        std::fs::create_dir(&real_dir).expect("create real_run");
        let link_dir = dir.path().join("run");
        std::os::unix::fs::symlink(&real_dir, &link_dir).expect("create symlink");

        let socket_path = link_dir.join("daemon.sock");
        assert!(
            !socket_path.exists(),
            "test precondition: socket must not exist"
        );

        let mut caps = CapabilitySet::new();
        let mut deny_paths = Vec::new();
        let path_str = socket_path.to_str().expect("valid utf8");
        add_deny_access_rules(path_str, &mut caps, &mut deny_paths)
            .expect("add deny rules for non-existent socket under symlinked parent");

        let real_dir_canonical = real_dir.canonicalize().expect("canonicalize real_dir");
        let resolved_socket = real_dir_canonical.join("daemon.sock");

        let parent_is_symlinked = link_dir.canonicalize().ok().as_deref()
            != Some(&*real_dir_canonical)
            || link_dir != real_dir;

        if parent_is_symlinked && resolved_socket != socket_path {
            assert!(
                deny_paths.contains(&socket_path.to_path_buf()),
                "deny_paths must contain the original path"
            );
            assert!(
                deny_paths.contains(&resolved_socket),
                "deny_paths must contain the parent-resolved path; got {:?}",
                deny_paths
            );

            if cfg!(target_os = "macos") {
                let rules = caps.platform_rules();
                assert_eq!(
                    rules.len(),
                    8,
                    "expected 8 Seatbelt rules (4 original + 4 resolved); got: {:?}",
                    rules
                );
            }
        } else {
            // Parent was not actually a symlink (unlikely in this test but safe to handle)
            assert!(deny_paths.contains(&socket_path.to_path_buf()));
        }
    }

    #[cfg(unix)]
    #[test]
    fn test_sensitive_paths_includes_symlink_targets() {
        // Create a temp dir with a symlink
        let dir = tempfile::tempdir().expect("create tempdir");
        let target = dir.path().join("real_config");
        std::fs::write(&target, "secret").expect("write target");
        let link = dir.path().join("link_config");
        std::os::unix::fs::symlink(&target, &link).expect("create symlink");

        // Build a minimal policy with a deny group pointing at the symlink
        let link_str = link.to_str().expect("valid utf8");
        let json = format!(
            r#"{{
              "meta": {{ "version": 1, "schema_version": "1.0" }},
              "groups": {{
                "test_deny_symlink": {{
                  "description": "Test deny with symlink",
                  "deny": {{ "access": ["{}"] }}
                }}
              }}
            }}"#,
            link_str
        );
        let policy = load_policy(&json).expect("parse test policy");
        let sensitive = get_sensitive_paths(&policy).expect("get sensitive paths");

        let link_canonical = link.canonicalize().expect("canonicalize");
        let paths: Vec<&str> = sensitive
            .iter()
            .map(|rule| rule.expanded_path.as_str())
            .collect();
        assert!(
            paths.contains(&link_str),
            "sensitive paths must contain symlink path"
        );
        assert!(
            paths.contains(&link_canonical.to_str().expect("utf8")),
            "sensitive paths must contain resolved target"
        );
    }

    #[test]
    fn test_should_skip_resolved_deny_target() {
        // Directly exercise the shared predicate used by both
        // add_deny_access_rules and get_sensitive_paths.

        let nix_paths = [
            Path::new("/nix/store/abc123-home-manager-files/.zshrc"),
            Path::new("/nix/store/xyz789-zsh-5.9/share/zsh"),
            Path::new("/nix/store"),
        ];

        let non_nix_paths = [
            Path::new("/home/user/.zshrc"),
            Path::new("/nix/var/nix/profiles/default"),
            Path::new("/nix"),
            Path::new("/nix/stored-elsewhere"),
            Path::new("/tmp/nix/store/fake"),
        ];

        for p in &nix_paths {
            if cfg!(target_os = "linux") {
                assert!(
                    should_skip_resolved_deny_target(p),
                    "Linux must skip Nix store target: {}",
                    p.display()
                );
            } else {
                assert!(
                    !should_skip_resolved_deny_target(p),
                    "macOS must NOT skip Nix store target (Seatbelt needs it): {}",
                    p.display()
                );
            }
        }

        for p in &non_nix_paths {
            assert!(
                !should_skip_resolved_deny_target(p),
                "must never skip non-Nix-store path: {}",
                p.display()
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn test_sensitive_paths_nix_store_symlink_end_to_end() {
        // End-to-end: a symlinked deny target whose canonical form is NOT
        // in /nix/store is included. We cannot create real /nix/store files
        // in tests, but should_skip_resolved_deny_target (tested above)
        // covers the /nix/store branch directly. Here we verify that the
        // integration between get_sensitive_paths and the predicate works:
        // non-skipped symlink targets must appear in the result.
        let dir = tempfile::tempdir().expect("create tempdir");
        let target = dir.path().join("real_zshrc");
        std::fs::write(&target, "config").expect("write");
        let link = dir.path().join("linked_zshrc");
        std::os::unix::fs::symlink(&target, &link).expect("symlink");

        let link_str = link.to_str().expect("utf8");
        let json = format!(
            r#"{{
              "meta": {{ "version": 1, "schema_version": "1.0" }},
              "groups": {{
                "test_deny": {{
                  "description": "Test deny",
                  "deny": {{ "access": ["{}"] }}
                }}
              }}
            }}"#,
            link_str
        );
        let policy = load_policy(&json).expect("parse");
        let sensitive = get_sensitive_paths(&policy).expect("sensitive paths");
        let canonical = link.canonicalize().expect("canonicalize");
        let paths: Vec<&str> = sensitive.iter().map(|r| r.expanded_path.as_str()).collect();

        // The canonical target is not in /nix/store, so it must be included
        assert!(
            !should_skip_resolved_deny_target(&canonical),
            "precondition: tempdir canonical is not a nix store path"
        );
        assert!(
            paths.contains(&link_str),
            "sensitive paths must contain the symlink path"
        );
        assert!(
            paths.contains(&canonical.to_str().expect("utf8")),
            "non-nix canonical target must be in sensitive paths"
        );
    }

    #[test]
    fn test_escape_seatbelt_path() {
        assert_eq!(
            escape_seatbelt_path("/simple/path").expect("simple path"),
            "/simple/path"
        );
        assert_eq!(
            escape_seatbelt_path("/path with\\slash").expect("backslash"),
            "/path with\\\\slash"
        );
        assert_eq!(
            escape_seatbelt_path("/path\"quoted").expect("quote"),
            "/path\\\"quoted"
        );
    }

    #[test]
    fn test_escape_seatbelt_path_rejects_control_chars() {
        assert!(escape_seatbelt_path("/path\nwith\nnewlines").is_err());
        assert!(escape_seatbelt_path("/path\rwith\rreturns").is_err());
        assert!(escape_seatbelt_path("/path\0with\0nulls").is_err());
        assert!(escape_seatbelt_path("/path\twith\ttabs").is_err());
        assert!(escape_seatbelt_path("/path\x0bwith\x0cfeeds").is_err());
        assert!(escape_seatbelt_path("/path\x1bwith\x1bescape").is_err());
        assert!(escape_seatbelt_path("/path\x7fwith\x7fdel").is_err());
    }

    #[test]
    fn test_escape_seatbelt_path_injection_via_newline() {
        let malicious = "/tmp/evil\n(allow file-read* (subpath \"/\"))";
        // Control characters are now rejected outright
        assert!(escape_seatbelt_path(malicious).is_err());
    }

    #[test]
    fn test_escape_seatbelt_path_injection_via_quote() {
        let malicious = "/tmp/evil\")(allow file-read* (subpath \"/\"))(\"";
        let escaped = escape_seatbelt_path(malicious).expect("no control chars");
        let chars: Vec<char> = escaped.chars().collect();
        for (i, &c) in chars.iter().enumerate() {
            if c == '"' {
                assert!(
                    i > 0 && chars[i - 1] == '\\',
                    "unescaped quote at position {}",
                    i
                );
            }
        }
    }

    #[test]
    fn test_validate_deny_overlaps_detects_conflict() {
        use nono::FsCapability;

        let mut caps = CapabilitySet::new();
        // Allow a real directory (parent). Quick task 260815-gfd: this used
        // the literal `/tmp`, which is not a path on Windows — it resolves to
        // `C:\tmp`, absent on CI, so `new_dir` returned `PathNotFound("/tmp")`.
        let dir = tempfile::tempdir().expect("tempdir");
        let cap = FsCapability::new_dir(dir.path(), AccessMode::Read)
            .expect("the temp dir just created must exist");
        // Build the deny child from the CANONICALIZED grant, not from the raw
        // tempdir path: `starts_with` below compares against `cap.resolved`,
        // and on macOS `/tmp` canonicalizes to `/private/tmp`.
        let allowed = cap.resolved.clone();
        caps.add_fs(cap);

        // Deny <allowed>/secret (child of allowed parent)
        let deny_paths = vec![allowed.join("secret")];

        // The shared predicate flags the overlap on every OS.
        assert!(
            deny_paths
                .iter()
                .any(|d| grant_overlaps_deny(&allowed, false, d)),
            "Should detect <allowed>/secret overlapping with the allowed dir {}",
            allowed.display()
        );

        let set = DenySet::from_parts(deny_paths, Vec::new());
        if cfg!(any(target_os = "linux", target_os = "windows")) {
            let err = validate_deny_overlaps(&set, &caps)
                .expect_err("Expected overlap to fail on Linux and Windows");
            let text = err.to_string();
            if cfg!(windows) {
                assert!(text.contains("Windows"), "got: {text}");
                assert!(!text.contains("Landlock"), "got: {text}");
                assert!(text.contains("bypass_protection"), "got: {text}");
            } else {
                assert!(text.contains("Landlock deny-overlap"), "got: {text}");
            }
        } else {
            validate_deny_overlaps(&set, &caps).expect("no-op on macOS (Seatbelt enforces)");
        }
    }

    #[test]
    fn test_validate_deny_overlaps_no_false_positive() {
        use nono::FsCapability;

        let mut caps = CapabilitySet::new();
        // Allow a real directory. Same `/tmp` → `C:\tmp` defect as the sibling
        // conflict test above (quick task 260815-gfd).
        let dir = tempfile::tempdir().expect("tempdir");
        let cap = FsCapability::new_dir(dir.path(), AccessMode::Read)
            .expect("the temp dir just created must exist");
        let allowed = cap.resolved.clone();
        caps.add_fs(cap);

        // Deny a path that is NOT under the allowed dir — no overlap. It need
        // not exist; deny paths are compared, not opened. Asserted below
        // rather than assumed, so a future temp-dir layout cannot make this
        // test vacuous.
        let deny_paths = vec![PathBuf::from("/home/secret")];
        assert!(
            !deny_paths[0].starts_with(&allowed),
            "test precondition: the deny path {} must not sit under the allowed dir {}",
            deny_paths[0].display(),
            allowed.display()
        );

        assert!(
            !grant_overlaps_deny(&allowed, false, &deny_paths[0]),
            "Should not detect overlap for unrelated paths"
        );

        validate_deny_overlaps(&DenySet::from_parts(deny_paths, Vec::new()), &caps)
            .expect("No overlap should succeed");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn test_should_skip_system_write_linux_tmp_grant_when_home_is_nested() {
        // Use `keep()` so the temp dir is NOT auto-deleted. Tests that call
        // `tempdir()` concurrently (without the env lock) may create dirs
        // inside our temp_root while TMPDIR points to it. If we deleted it,
        // those dirs would vanish and cause flaky failures.  The OS reclaims
        // /tmp contents on its own schedule.
        let temp_root = tempfile::tempdir().expect("tmpdir").keep();
        let home = temp_root.join("home");
        std::fs::create_dir_all(&home).expect("create home");

        let _guard = match crate::test_env::ENV_LOCK.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };

        let _env = crate::test_env::EnvVarGuard::set_all(&[
            ("HOME", home.to_str().expect("home path")),
            ("TMPDIR", temp_root.to_str().expect("tmpdir path")),
        ]);

        let skip_tmp = should_skip_group_allow_path("system_write_linux", Path::new("/tmp"))
            .expect("check /tmp skip");
        let skip_tmpdir = should_skip_group_allow_path("system_write_linux", &temp_root)
            .expect("check TMPDIR skip");

        assert!(
            skip_tmp,
            "/tmp should be skipped when HOME is nested under it"
        );
        assert!(
            skip_tmpdir,
            "$TMPDIR should be skipped when HOME is nested under it"
        );
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn test_validate_deny_overlaps_group_overlap_is_fatal() {
        use nono::FsCapability;

        let mut caps = CapabilitySet::new();
        let mut cap = FsCapability::new_dir(std::path::Path::new("/tmp"), AccessMode::Read)
            .expect("/tmp must exist");
        cap.source = CapabilitySource::Group("user_tools".to_string());
        caps.add_fs(cap);

        let deny_paths = vec![PathBuf::from("/tmp/secret")];

        // Group-sourced overlaps must be fatal on Linux — Landlock cannot
        // enforce deny-within-allow, so silently ignoring the conflict
        // gives the user a false sense of security.
        // On macOS this is a no-op (Seatbelt handles deny-within-allow natively).
        let result = validate_deny_overlaps(&DenySet::from_parts(deny_paths, Vec::new()), &caps);
        assert!(
            result.is_err(),
            "group-sourced deny overlap must be a hard error on Linux"
        );
    }

    #[test]
    fn test_all_groups_no_deny_within_allow_overlap() {
        // Invariant: across ALL Linux-applicable groups in the policy, no
        // deny.access path may be equal to or a child of any allow path.
        // Landlock is strictly allow-list: it cannot deny a path that falls
        // under an allowed subtree, and allowing + denying the same directory
        // means the allow wins. Both cases silently disable the deny.
        //
        // We check every group because profiles can
        // combine arbitrary groups, and validate_deny_overlaps rejects
        // overlaps at runtime. This test catches regressions in the
        // embedded policy at compile time.
        //
        // We filter to Linux-applicable groups (platform: None or "linux")
        // and check directly from parsed policy so this catches regressions
        // on all CI platforms (including macOS).
        //
        // We hold ENV_LOCK because expand_path() reads HOME/TMPDIR from the
        // process env, and other tests in the suite mutate those vars.
        let _guard = match crate::test_env::ENV_LOCK.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        let policy = load_embedded_policy().expect("embedded policy must load");

        let is_linux_applicable =
            |g: &Group| g.platform.is_none() || g.platform.as_deref() == Some("linux");

        let mut deny_paths: Vec<(String, PathBuf)> = Vec::new();
        let mut allow_paths: Vec<(String, PathBuf)> = Vec::new();

        for (name, group) in &policy.groups {
            if !is_linux_applicable(group) {
                continue;
            }

            if let Some(deny) = &group.deny {
                for p in &deny.access {
                    let expanded = expand_path(p).unwrap_or_else(|e| {
                        panic!("expand_path({p}) failed in group '{name}': {e}")
                    });
                    deny_paths.push((name.clone(), expanded));
                }
            }

            if let Some(allow) = &group.allow {
                for p in allow
                    .read
                    .iter()
                    .chain(&allow.write)
                    .chain(&allow.readwrite)
                {
                    let expanded = expand_path(p).unwrap_or_else(|e| {
                        panic!("expand_path({p}) failed in group '{name}': {e}")
                    });
                    if should_skip_group_allow_path(name, &expanded).unwrap_or_else(|e| {
                        panic!(
                            "should_skip_group_allow_path({}, {}) failed: {e}",
                            name,
                            expanded.display()
                        )
                    }) {
                        continue;
                    }
                    allow_paths.push((name.clone(), expanded));
                }
            }
        }

        for (deny_group, deny_path) in &deny_paths {
            for (allow_group, allow_path) in &allow_paths {
                // Landlock is purely additive: if a path is allowed, denying
                // that same path or any child has no effect. This covers both
                // child overlaps (deny starts_with allow) and exact matches.
                // CR-01: an allowed directory INSIDE a denied directory
                // defeats the deny for that subtree too, so the sweep uses
                // the shared (bidirectional) launch predicate.
                assert!(
                    !grant_overlaps_deny(allow_path, false, deny_path),
                    "Deny-within-allow overlap on Linux: deny '{}' (group: {}) \
                     overlaps allowed '{}' (group: {}) (deny at/under the \
                     allow, or the allow inside the deny). Landlock \
                     cannot enforce this. Narrow the allow path or move the \
                     deny into a separate explicit grant path.",
                    deny_path.display(),
                    deny_group,
                    allow_path.display(),
                    allow_group,
                );
            }
        }
    }

    // ------------------------------------------------------------------
    // Phase 126 plan 04 (D-02, D-08): Windows built-in sweep and the
    // deny-matching class agreement test.
    // ------------------------------------------------------------------

    /// Every (deny, grant) pair where the shared predicate says the grant
    /// overlaps the deny. `allows` carries `(label, path, is_file)`.
    #[cfg(windows)]
    fn deny_allow_conflicts(
        denies: &[(String, PathBuf)],
        allows: &[(String, PathBuf, bool)],
    ) -> Vec<String> {
        let mut out = Vec::new();
        for (deny_label, deny) in denies {
            for (allow_label, allow, is_file) in allows {
                if crate::deny_model::grant_overlaps_deny(allow, *is_file, deny) {
                    out.push(format!(
                        "deny '{}' ({deny_label}) vs grant '{}' ({allow_label})",
                        deny.display(),
                        allow.display()
                    ));
                }
            }
        }
        out
    }

    /// Non-vacuity proof for the sweep: a case-variant allow of a denied
    /// path IS a conflict, an unrelated sibling is not.
    #[cfg(windows)]
    #[test]
    fn deny_allow_conflicts_detects_case_variant_on_windows() {
        let deny = vec![("g".to_string(), PathBuf::from(r"C:\Users\tester\.ssh"))];
        let case_variant = vec![(
            "p".to_string(),
            PathBuf::from(r"c:/USERS/Tester/.SSH"),
            false,
        )];
        assert_eq!(deny_allow_conflicts(&deny, &case_variant).len(), 1);
        let parent = vec![("p".to_string(), PathBuf::from(r"C:\USERS\tester"), false)];
        assert_eq!(deny_allow_conflicts(&deny, &parent).len(), 1);
        let sibling = vec![(
            "p".to_string(),
            PathBuf::from(r"C:\Users\tester\.ssh-backup"),
            false,
        )];
        assert!(deny_allow_conflicts(&deny, &sibling).is_empty());
        let file_under = vec![(
            "p".to_string(),
            PathBuf::from(r"C:\Users\Tester\.SSH\id_rsa"),
            true,
        )];
        assert_eq!(deny_allow_conflicts(&deny, &file_under).len(), 1);
    }

    /// Phase 126 D-20 / T-126-08-02: the daemon's lean group-deny resolver
    /// (`agent_daemon/deny_groups.rs`, included into this test binary) must
    /// produce the same FULL deny set as the CLI resolver for every built-in
    /// profile: policy-group denies plus profile-level `filesystem.deny` and
    /// `policy.add_deny_access` entries, compared as sets after the CLI's own
    /// canonical/parent-resolved expansion.
    #[cfg(windows)]
    #[test]
    fn daemon_deny_resolver_matches_policy_resolver_for_every_builtin_profile() {
        let _guard = match crate::test_env::ENV_LOCK.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        let home = tempfile::tempdir().expect("tempdir");
        std::fs::create_dir_all(home.path().join(".ssh")).expect("mkdir .ssh");
        let home_str = home.path().to_string_lossy().into_owned();
        let _env = crate::test_env::EnvVarGuard::set_all(&[
            ("HOME", home_str.as_str()),
            ("USERPROFILE", home_str.as_str()),
        ]);

        let policy = load_embedded_policy().expect("embedded policy must load");
        let policy_json: serde_json::Value =
            serde_json::from_str(crate::config::embedded::embedded_policy_json())
                .expect("embedded policy json parses");
        let names = list_policy_profiles().expect("list profiles");
        assert!(names.len() > 5, "expected the built-in profile set");

        for name in names {
            let profile = get_policy_profile(&name)
                .expect("profile resolves")
                .expect("profile exists");

            let mut cli = resolve_deny_paths_for_groups(&policy, &profile.security.groups)
                .unwrap_or_else(|e| panic!("cli groups for '{name}': {e}"));
            let mut scratch = CapabilitySet::new();
            for raw in profile
                .filesystem
                .deny
                .iter()
                .chain(&profile.policy.add_deny_access)
            {
                add_deny_access_rules(raw, &mut scratch, &mut cli)
                    .unwrap_or_else(|e| panic!("cli profile deny '{raw}' for '{name}': {e}"));
            }

            let mut daemon =
                crate::daemon_deny_groups_for_test::resolve_group_denies(&policy_json, &name)
                    .unwrap_or_else(|e| panic!("daemon resolver for '{name}': {e}"));

            cli.sort();
            cli.dedup();
            daemon.sort();
            daemon.dedup();
            assert_eq!(
                daemon, cli,
                "deny sets differ for built-in profile '{name}'"
            );
            assert!(!daemon.is_empty(), "profile '{name}' resolved no denies");

            // R3 CR-05: the hand-chained `cli` set above lists the deny
            // sources; it does not prove `nono run` applies them. Build the
            // real CLI deny set through `CapabilitySet::from_profile` and
            // require every daemon deny to be in it, except a deny lifted by
            // the profile's own `bypass_protection` (the daemon deliberately
            // ignores bypasses, the fail-secure direction).
            let bypass: Vec<PathBuf> = profile
                .policy
                .bypass_protection
                .iter()
                .filter_map(|raw| crate::profile::expand_vars(raw, home.path()).ok())
                .map(|p| nono::try_canonicalize(&p))
                .collect();
            let real = <CapabilitySet as crate::capability_ext::CapabilitySetExt>::from_profile(
                &profile,
                home.path(),
                &crate::cli::SandboxArgs::default(),
            )
            .unwrap_or_else(|e| panic!("from_profile for '{name}': {e}"))
            .deny_paths;
            for d in &daemon {
                let lifted = bypass.iter().any(|b| nono::paths_start_with(d, b));
                assert!(
                    lifted || real.iter().any(|r| nono::paths_eq(r, d)),
                    "built-in profile '{name}': deny {} is applied by the daemon but \
                     dropped by `nono run` (from_profile)",
                    d.display()
                );
            }
        }
    }

    /// Phase 126 D-15 / D-20 class test: the child cwd/env finalizer runs on
    /// EVERY Windows launch path (direct and daemon), and the daemon spawn no
    /// longer hands `CreateProcessW` a NULL environment or current directory.
    /// Scans the production halves (comments and `cfg(test)` regions removed),
    /// so a comment naming the call cannot satisfy it.
    #[test]
    fn child_env_rule_applies_on_every_windows_launch_path() {
        use crate::cfg_test_regions::scan_production;

        fn production(label: &str, src: &str) -> String {
            let scan = scan_production(src);
            assert!(
                scan.unterminated_block_comment.is_none() && scan.unclosed_regions.is_empty(),
                "{label}: scanner could not split the file cleanly"
            );
            scan.assert_split_is_correct(label);
            scan.lines
                .into_iter()
                .map(|(_, l)| l)
                .collect::<Vec<_>>()
                .join(
                    "
",
                )
        }

        let direct = production(
            "exec_strategy_windows/launch.rs",
            include_str!("exec_strategy_windows/launch.rs"),
        );
        let daemon = production(
            "agent_daemon/launch.rs",
            include_str!("agent_daemon/launch.rs"),
        );
        assert!(
            direct.contains("finalize_child_cwd_env("),
            "direct launch path must call finalize_child_cwd_env"
        );
        assert!(
            daemon.contains("finalize_child_cwd_env("),
            "daemon launch path must call finalize_child_cwd_env"
        );

        // Split the argument list of every `CreateProcessW(` call in the
        // daemon file and require arg 6 (lpEnvironment) and arg 7
        // (lpCurrentDirectory) to be explicit buffers, not NULL.
        let mut calls = 0usize;
        let mut from = 0usize;
        while let Some(rel) = daemon[from..].find("CreateProcessW(") {
            let start = from + rel + "CreateProcessW(".len();
            from = start;
            let mut depth = 1i32;
            let mut args: Vec<String> = vec![String::new()];
            for ch in daemon[start..].chars() {
                match ch {
                    '(' | '[' | '{' => depth += 1,
                    ')' | ']' | '}' => {
                        depth -= 1;
                        if depth == 0 {
                            break;
                        }
                    }
                    _ => {}
                }
                if ch == ',' && depth == 1 {
                    args.push(String::new());
                } else if let Some(last) = args.last_mut() {
                    last.push(ch);
                }
            }
            // Mentions inside format strings (`"CreateProcessW({:?}) failed"`)
            // are not calls; a real call has the full 10-argument shape.
            if args.len() < 8 {
                continue;
            }
            calls += 1;
            for (idx, what) in [(6usize, "lpEnvironment"), (7, "lpCurrentDirectory")] {
                assert!(
                    !args[idx].contains("null"),
                    "daemon CreateProcessW {what} must be explicit, got {:?}",
                    args[idx].trim()
                );
            }
        }
        assert!(
            calls >= 1,
            "daemon launch.rs has no CreateProcessW call to check"
        );
    }

    /// Windows sibling of `test_all_groups_no_deny_within_allow_overlap`
    /// (kept byte-stable above). For EVERY built-in profile, as resolved by
    /// the real profile finalizer (default + own groups + excludes), the
    /// windows-applicable groups' denies must not overlap any group allow,
    /// profile filesystem allow, or `policy.add_allow_*` grant. Equality
    /// counts. A conflict here would make the profile refuse to start on
    /// Windows (126-03), so it is fixed in policy.json, never exempted.
    #[cfg(windows)]
    #[test]
    fn test_all_groups_no_deny_within_allow_overlap_windows() {
        let _guard = match crate::test_env::ENV_LOCK.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        let policy = load_embedded_policy().expect("embedded policy must load");
        let workdir = PathBuf::from(r"C:\nono-sweep-workdir");

        // Reduce a deny.access entry to the path it denies: a glob entry is
        // represented by its literal root (a directory grant containing the
        // root is the refusing case, as in validate_deny_overlaps).
        let deny_root = |raw: &str| -> PathBuf {
            let expanded = expand_path(raw).unwrap_or_else(|e| panic!("expand_path({raw}): {e}"));
            let mut root = PathBuf::new();
            for component in expanded.components() {
                if component
                    .as_os_str()
                    .to_string_lossy()
                    .contains(['*', '?', '['])
                {
                    break;
                }
                root.push(component);
            }
            root
        };

        let names = crate::profile::builtin::list_builtin();
        assert!(
            names.len() >= 19,
            "expected the 19 built-in profiles, found {}: {names:?}",
            names.len()
        );

        let mut swept = 0usize;
        let mut all_conflicts: Vec<String> = Vec::new();
        for name in &names {
            let profile = crate::profile::builtin::get_builtin(name)
                .unwrap_or_else(|| panic!("built-in profile '{name}' must resolve"));

            let mut denies: Vec<(String, PathBuf)> = Vec::new();
            let mut allows: Vec<(String, PathBuf, bool)> = Vec::new();

            for group_name in &profile.security.groups {
                let group = policy.groups.get(group_name).unwrap_or_else(|| {
                    panic!("profile '{name}' names unknown group '{group_name}'")
                });
                if !group_matches_platform(group) {
                    continue;
                }
                if let Some(deny) = &group.deny {
                    for raw in &deny.access {
                        denies.push((format!("{name}:{group_name}"), deny_root(raw)));
                    }
                }
                if let Some(allow) = &group.allow {
                    for raw in allow
                        .read
                        .iter()
                        .chain(&allow.write)
                        .chain(&allow.readwrite)
                    {
                        let path = expand_path(raw).unwrap_or_else(|e| {
                            panic!("expand_path({raw}) in '{group_name}': {e}")
                        });
                        allows.push((format!("{name}:{group_name}"), path, false));
                    }
                }
            }
            for raw in &profile.policy.add_deny_access {
                let p = crate::profile::expand_vars(raw, &workdir)
                    .unwrap_or_else(|e| panic!("expand_vars({raw}) in '{name}': {e}"));
                denies.push((format!("{name}:add_deny_access"), p));
            }

            // bypass_protection lifts every deny at or under the bypassed path.
            let bypass: Vec<PathBuf> = profile
                .policy
                .bypass_protection
                .iter()
                .map(|raw| {
                    crate::profile::expand_vars(raw, &workdir)
                        .unwrap_or_else(|e| panic!("expand_vars({raw}) in '{name}': {e}"))
                })
                .collect();
            denies.retain(|(_, d)| !bypass.iter().any(|b| nono::paths_start_with(d, b)));

            let fs = &profile.filesystem;
            let dir_entries = fs
                .allow
                .iter()
                .chain(&fs.read)
                .chain(&fs.write)
                .chain(&profile.policy.add_allow_read)
                .chain(&profile.policy.add_allow_write)
                .chain(&profile.policy.add_allow_readwrite)
                .map(|raw| (raw, false));
            let file_entries = fs
                .allow_file
                .iter()
                .chain(&fs.read_file)
                .chain(&fs.write_file)
                .map(|raw| (raw, true));
            for (raw, is_file) in dir_entries.chain(file_entries) {
                let p = crate::profile::expand_vars(raw, &workdir)
                    .unwrap_or_else(|e| panic!("expand_vars({raw}) in '{name}': {e}"));
                allows.push((format!("{name}:filesystem"), p, is_file));
            }

            all_conflicts.extend(deny_allow_conflicts(&denies, &allows));
            swept += 1;
        }

        assert_eq!(swept, names.len(), "every built-in profile must be swept");
        assert!(
            all_conflicts.is_empty(),
            "Windows deny-within-allow in built-in profile data (these would refuse \
             to start): {all_conflicts:#?}"
        );
    }

    /// One fixture path in every Windows spelling.
    #[cfg(windows)]
    fn windows_spellings(path: &Path) -> Vec<(&'static str, PathBuf)> {
        use std::os::windows::ffi::{OsStrExt, OsStringExt};
        use windows_sys::Win32::Storage::FileSystem::GetShortPathNameW;

        let plain = path.to_string_lossy().to_string();
        let plain = plain.strip_prefix(r"\\?\").unwrap_or(&plain).to_string();
        let mut out = vec![
            ("exact", path.to_path_buf()),
            ("upper", PathBuf::from(plain.to_uppercase())),
            ("lower", PathBuf::from(plain.to_lowercase())),
            ("mixed-separators", PathBuf::from(plain.replace('\\', "/"))),
            ("verbatim", PathBuf::from(format!(r"\\?\{plain}"))),
            ("no-prefix", PathBuf::from(plain.clone())),
        ];

        // 8.3 form, only when the volume can produce one for this path.
        let wide: Vec<u16> = std::ffi::OsStr::new(&plain)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let mut buf = vec![0u16; 2048];
        // SAFETY: `wide` is a NUL-terminated UTF-16 buffer and `buf` is a
        // writable buffer whose length is passed alongside it.
        let n = unsafe { GetShortPathNameW(wide.as_ptr(), buf.as_mut_ptr(), buf.len() as u32) };
        if n > 0 && (n as usize) < buf.len() {
            let short = std::ffi::OsString::from_wide(&buf[..n as usize]);
            if short.to_string_lossy().to_lowercase() != plain.to_lowercase() {
                out.push(("8.3", PathBuf::from(short)));
            }
        }
        out
    }

    /// Every deny-matching site must give the same verdict for the same
    /// fixture in every Windows spelling (Phase 126 D-08, class rule). The
    /// site table is explicit: a newly added site is a deliberate edit here.
    #[cfg(windows)]
    #[test]
    fn deny_matching_sites_agree_on_windows_spellings() {
        use crate::query_ext::{cap_covers_path, grant_target_overlaps_deny, path_is_overridden};
        let _guard = match crate::test_env::ENV_LOCK.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };

        let (_t, root) = canon_tempdir();
        // Long names so the volume can generate 8.3 aliases.
        let deny_dir = root.join("SecretFixtureDirectory");
        let child = deny_dir.join("ChildFixtureFile.txt");
        let deny_file = root.join("SecretFixtureFile.txt");
        let sibling_dir = root.join("SecretFixtureDirectory-backup");
        let sibling_child = sibling_dir.join("ChildFixtureFile.txt");
        let sibling_file = root.join("SecretFixtureFile.txt.bak");
        std::fs::create_dir_all(&deny_dir).expect("mkdir");
        std::fs::create_dir_all(&sibling_dir).expect("mkdir sibling");
        for f in [&child, &deny_file, &sibling_child, &sibling_file] {
            std::fs::write(f, b"x").expect("write fixture file");
        }

        /// Whether a site matches by equality (file/exact) or prefix (dir).
        #[derive(Clone, Copy, PartialEq)]
        enum Kind {
            Equal,
            Under,
        }
        type Matcher = Box<dyn Fn(&Path, &Path) -> bool>;

        let root_for_caps = root.clone();
        let sites: Vec<(&str, Kind, Matcher)> = vec![
            (
                "find_deny_group_for_path",
                Kind::Equal,
                Box::new(|deny, query| {
                    let json = serde_json::json!({
                        "meta": {"version": 2, "schema_version": "2.0"},
                        "groups": {"deny_fixture": {
                            "description": "fixture",
                            "deny": {"access": [deny.to_string_lossy()]}
                        }}
                    });
                    let policy = load_policy(&json.to_string()).expect("policy");
                    find_deny_group_for_path(&policy, query).is_some()
                }),
            ),
            (
                "apply_deny_overrides",
                Kind::Equal,
                Box::new(move |deny, query| {
                    let mut set = DenySet::from_parts(vec![deny.to_path_buf()], Vec::new());
                    let mut caps = CapabilitySet::new();
                    caps.add_fs(
                        FsCapability::new_dir(&root_for_caps, AccessMode::Read).expect("root cap"),
                    );
                    apply_deny_overrides(&[query.to_path_buf()], &mut set, &mut caps).is_ok()
                        && set.paths().is_empty()
                }),
            ),
            (
                "remove_exact_file_caps_for_paths",
                Kind::Equal,
                Box::new(|deny, query| {
                    let mut cap = FsCapability::new_file(deny, AccessMode::Read).expect("cap");
                    cap.source = CapabilitySource::Group("g".to_string());
                    let mut caps = CapabilitySet::new();
                    caps.add_fs(cap);
                    caps.remove_exact_file_caps_for_paths(&[query.to_path_buf()]) == 1
                }),
            ),
            (
                "matching_deny_path",
                Kind::Under,
                Box::new(|deny, query| {
                    crate::why_runtime::matching_deny_path(query, &[deny.to_path_buf()]).is_some()
                }),
            ),
            (
                "path_is_overridden",
                Kind::Under,
                Box::new(|deny, query| path_is_overridden(query, &[deny.to_path_buf()])),
            ),
            (
                "cap_covers_path",
                Kind::Under,
                Box::new(|deny, query| {
                    let cap = FsCapability {
                        original: deny.to_path_buf(),
                        resolved: deny.to_path_buf(),
                        access: AccessMode::Read,
                        is_file: false,
                        source: CapabilitySource::User,
                    };
                    cap_covers_path(&cap, query)
                }),
            ),
            (
                "grant_target_overlaps_deny",
                Kind::Under,
                Box::new(|deny, query| grant_target_overlaps_deny(query, deny)),
            ),
            (
                "grant_overlaps_deny",
                Kind::Under,
                Box::new(|deny, query| crate::deny_model::grant_overlaps_deny(query, true, deny)),
            ),
            // CR-01: the predicate in DIRECTORY mode, both directions. A
            // directory grant inside a denied directory overlaps ...
            (
                "grant_overlaps_deny(dir grant inside deny)",
                Kind::Under,
                Box::new(|deny, query| crate::deny_model::grant_overlaps_deny(query, false, deny)),
            ),
            // ... and a directory grant containing a deny overlaps.
            (
                "grant_overlaps_deny(deny inside dir grant)",
                Kind::Under,
                Box::new(|deny, query| crate::deny_model::grant_overlaps_deny(deny, false, query)),
            ),
        ];

        let mut disagreements: Vec<String> = Vec::new();
        let mut checked = 0usize;
        for (site, kind, matcher) in &sites {
            let (deny_canon, query_canon, sibling) = match kind {
                Kind::Equal => (&deny_file, &deny_file, &sibling_file),
                Kind::Under => (&deny_dir, &child, &sibling_child),
            };
            let deny_spellings = windows_spellings(deny_canon);
            let query_spellings = windows_spellings(query_canon);
            assert!(
                deny_spellings.len() >= 6,
                "spelling fixture must not be vacuous"
            );

            // Production canonicalizes at the enforcement boundary, so an 8.3
            // alias reaches a lexical site as its long form; only a site that
            // canonicalizes itself is handed the raw alias.
            let boundary = |label: &str, p: &PathBuf| -> PathBuf {
                if label == "8.3" && *site != "matching_deny_path" {
                    nono::try_canonicalize(p)
                } else {
                    p.clone()
                }
            };
            // Spelled deny against the canonical query (what production passes).
            for (label, deny) in &deny_spellings {
                let deny = &boundary(label, deny);
                checked += 1;
                if !matcher(deny, query_canon) {
                    disagreements.push(format!("{site}: deny spelled '{label}' did not match"));
                }
                if matcher(deny, sibling) {
                    disagreements.push(format!("{site}: sibling matched deny spelled '{label}'"));
                }
            }
            // Canonical deny against the spelled query.
            for (label, query) in &query_spellings {
                let query = &boundary(label, query);
                checked += 1;
                if !matcher(deny_canon, query) {
                    disagreements.push(format!("{site}: query spelled '{label}' did not match"));
                }
            }
        }
        assert!(checked >= sites.len() * 12, "table must actually run");
        assert!(
            disagreements.is_empty(),
            "deny-matching sites disagree across Windows spellings: {disagreements:#?}"
        );

        // check_sensitive_path: same spellings of a real sensitive path.
        let home = crate::config::validated_home().expect("home");
        let sensitive = PathBuf::from(format!("{home}\\.ssh\\id_rsa"));
        for (label, spelled) in windows_spellings(&sensitive) {
            if label == "8.3" {
                continue;
            }
            let verdict = crate::config::check_sensitive_path(&spelled.to_string_lossy())
                .expect("check_sensitive_path");
            assert!(
                verdict.is_some(),
                "check_sensitive_path missed sensitive path spelled '{label}': {}",
                spelled.display()
            );
        }
    }

    /// Source scan (D-08): every deny-matching site file compares through the
    /// shared helper somewhere in its PRODUCTION code. Files are located by an
    /// explicit table; a site added elsewhere is a deliberate edit here.
    #[test]
    fn deny_matching_site_files_use_shared_path_helpers() {
        let files: [(&str, &str); 6] = [
            (
                "capability.rs",
                include_str!("../../nono/src/capability.rs"),
            ),
            ("why_runtime.rs", include_str!("why_runtime.rs")),
            ("query_ext.rs", include_str!("query_ext.rs")),
            ("config/mod.rs", include_str!("config/mod.rs")),
            ("deny_model.rs", include_str!("deny_model.rs")),
            ("policy.rs", include_str!("policy.rs")),
        ];
        for (label, src) in files {
            let src = src.replace("\r\n", "\n");
            let scan = crate::cfg_test_regions::scan_production(&src);
            scan.assert_split_is_correct(label);
            let uses_helper = scan
                .lines
                .iter()
                .any(|(_, l)| l.contains("paths_start_with") || l.contains("paths_eq"));
            assert!(
                uses_helper,
                "{label}: production code must use nono::paths_start_with / paths_eq for deny matching"
            );
        }
    }

    #[test]
    fn test_resolve_deny_group_collects_deny_paths() {
        let policy = load_policy(sample_policy_json()).expect("parse failed");
        let mut caps = CapabilitySet::new();
        let resolved =
            resolve_groups(&policy, &["test_deny".to_string()], &mut caps).expect("resolve failed");

        // deny_paths should be populated with the expanded deny.access paths
        assert!(
            resolved
                .deny
                .paths()
                .iter()
                .any(|path| path.to_string_lossy().contains("nonexistent/test/path")),
            "Expected deny path to contain 'nonexistent/test/path', got: {:?}",
            resolved.deny.paths()
        );
    }

    #[test]
    fn test_validate_group_exclusions_allows_non_required() {
        let policy = load_policy(sample_policy_json()).expect("parse failed");
        let result = validate_group_exclusions(&policy, &["test_read".to_string()]);
        assert!(result.is_ok(), "Non-required group should be removable");
    }

    #[test]
    fn test_validate_group_exclusions_rejects_required() {
        let policy = load_policy(sample_policy_json()).expect("parse failed");
        let result = validate_group_exclusions(&policy, &["test_required".to_string()]);
        assert!(result.is_err(), "Required group must not be removable");
        let err = result.expect_err("expected error");
        assert!(
            err.to_string().contains("test_required"),
            "Error should name the group: {}",
            err
        );
    }

    #[test]
    fn test_validate_group_exclusions_ignores_unknown() {
        let policy = load_policy(sample_policy_json()).expect("parse failed");
        let result = validate_group_exclusions(&policy, &["nonexistent_group".to_string()]);
        assert!(
            result.is_ok(),
            "Unknown groups should not trigger required check"
        );
    }

    #[test]
    fn test_profile_def_to_raw_profile_combines_exclude_groups() {
        let def = ProfileDef {
            exclude_groups: vec!["preferred".to_string()],
            policy: profile::PolicyPatchConfig {
                exclude_groups: vec!["policy".to_string()],
                ..Default::default()
            },
            ..Default::default()
        };

        let raw = def.to_raw_profile();

        assert_eq!(
            raw.policy.exclude_groups,
            vec!["preferred".to_string(), "policy".to_string()]
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn test_resolve_character_device_files() {
        // Character device files like /dev/urandom must be included in the
        // capability set. Rust's Path::is_file() returns false for device
        // files, so the resolver must not gate on is_file().
        let policy_json = r#"{
            "meta": { "version": 2, "schema_version": "2.0" },
            "groups": {
                "test_devices": {
                    "description": "Device files",
                    "platform": "linux",
                    "allow": { "read": ["/dev/urandom", "/dev/null", "/dev/zero"] }
                }
            }
        }"#;
        let policy = load_policy(policy_json).expect("parse failed");
        let mut caps = CapabilitySet::new();
        resolve_groups(&policy, &["test_devices".to_string()], &mut caps).expect("resolve failed");

        let resolved_paths: Vec<PathBuf> = caps
            .fs_capabilities()
            .iter()
            .map(|c| c.resolved.clone())
            .collect();

        for device in &["/dev/urandom", "/dev/null", "/dev/zero"] {
            assert!(
                resolved_paths.iter().any(|p| p == Path::new(device)),
                "{} must be included, got: {:?}",
                device,
                resolved_paths
            );
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn test_embedded_policy_includes_device_files() {
        // The system_read_linux_core group lists /dev/urandom, /dev/null, etc.
        // Verify they survive policy resolution and end up in the capability set.
        let policy = load_embedded_policy().expect("embedded policy");
        let mut caps = CapabilitySet::new();
        resolve_groups(&policy, &["system_read_linux_core".to_string()], &mut caps)
            .expect("resolve failed");

        let resolved_paths: Vec<PathBuf> = caps
            .fs_capabilities()
            .iter()
            .map(|c| c.resolved.clone())
            .collect();

        for device in &["/dev/urandom", "/dev/null", "/dev/zero", "/dev/random"] {
            assert!(
                resolved_paths.iter().any(|p| p == Path::new(device)),
                "{} must be included in system_read_linux_core capabilities, got: {:?}",
                device,
                resolved_paths
            );
        }
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn test_embedded_policy_includes_windows_system_read_group() {
        let policy = load_embedded_policy().expect("embedded policy");
        let mut caps = CapabilitySet::new();
        resolve_groups(&policy, &["system_read_windows".to_string()], &mut caps)
            .expect("resolve failed");
        let windows_dir = Path::new(r"C:\Windows")
            .canonicalize()
            .expect("canonicalize windows dir");

        let resolved_paths: Vec<PathBuf> = caps
            .fs_capabilities()
            .iter()
            .map(|c| c.resolved.clone())
            .collect();

        assert!(
            resolved_paths.iter().any(|p| p == &windows_dir),
            "C:\\Windows must be included in system_read_windows capabilities, got: {:?}",
            resolved_paths
        );
    }

    #[test]
    fn test_embedded_policy_required_groups() {
        let policy = load_embedded_policy().expect("embedded policy");
        let required: Vec<&str> = policy
            .groups
            .iter()
            .filter(|(_, g)| g.required)
            .map(|(name, _)| name.as_str())
            .collect();
        assert!(
            required.contains(&"deny_credentials"),
            "deny_credentials must be required"
        );
        assert!(
            required.contains(&"deny_shell_configs"),
            "deny_shell_configs must be required"
        );
    }

    #[test]
    fn test_system_read_linux_core_does_not_grant_bare_etc_or_proc() {
        let policy = load_embedded_policy().expect("embedded policy must parse");
        let group = policy
            .groups
            .get("system_read_linux_core")
            .expect("system_read_linux_core group must exist");
        let read_paths = group
            .allow
            .as_ref()
            .map(|a| a.read.as_slice())
            .unwrap_or(&[]);

        assert!(
            !read_paths.iter().any(|p| p == "/etc"),
            "system_read_linux_core must not grant bare '/etc'; use specific paths instead. Found: {:?}",
            read_paths
        );
        assert!(
            !read_paths.iter().any(|p| p == "/proc"),
            "system_read_linux_core must not grant bare '/proc'; use specific paths instead. Found: {:?}",
            read_paths
        );
    }

    #[test]
    fn test_linux_core_excludes_runtime_state_sysfs_temp_and_nix() {
        let policy = load_embedded_policy().expect("embedded policy must parse");
        let group = policy
            .groups
            .get("system_read_linux_core")
            .expect("system_read_linux_core group must exist");
        let read_paths = group
            .allow
            .as_ref()
            .map(|a| a.read.as_slice())
            .unwrap_or(&[]);

        for disallowed in ["/run", "/var/run", "/sys", "/tmp", "/nix"] {
            assert!(
                !read_paths.iter().any(|p| p == disallowed),
                "system_read_linux_core must not include '{}'. Found: {:?}",
                disallowed,
                read_paths
            );
        }
    }

    #[test]
    fn test_linux_compat_groups_expose_expected_paths() {
        let policy = load_embedded_policy().expect("embedded policy must parse");

        let runtime = policy
            .groups
            .get("linux_runtime_state")
            .expect("linux_runtime_state group must exist");
        let runtime_paths = runtime
            .allow
            .as_ref()
            .map(|a| a.read.as_slice())
            .unwrap_or(&[]);
        assert!(runtime_paths.iter().any(|p| p == "/run"));
        assert!(runtime_paths.iter().any(|p| p == "/var/run"));

        let sysfs = policy
            .groups
            .get("linux_sysfs_read")
            .expect("linux_sysfs_read group must exist");
        let sysfs_paths = sysfs
            .allow
            .as_ref()
            .map(|a| a.read.as_slice())
            .unwrap_or(&[]);
        assert_eq!(sysfs_paths, ["/sys"]);

        let temp = policy
            .groups
            .get("linux_temp_read")
            .expect("linux_temp_read group must exist");
        let temp_paths = temp
            .allow
            .as_ref()
            .map(|a| a.read.as_slice())
            .unwrap_or(&[]);
        assert_eq!(temp_paths, ["/tmp"]);
    }

    #[test]
    fn test_default_user_groups_do_not_grant_local_state() {
        let policy = load_embedded_policy().expect("embedded policy must parse");

        let user_tools = policy
            .groups
            .get("user_tools")
            .expect("user_tools group must exist");
        let user_tools_allow = user_tools.allow.as_ref().expect("user_tools allow rules");
        assert!(
            !user_tools_allow.read.iter().any(|p| p == "~/.local/state"),
            "user_tools must not grant ~/.local/state"
        );
        assert!(
            !user_tools_allow
                .readwrite
                .iter()
                .any(|p| p == "~/.local/state"),
            "user_tools must not grant ~/.local/state"
        );

        let user_caches_linux = policy
            .groups
            .get("user_caches_linux")
            .expect("user_caches_linux group must exist");
        let user_caches_allow = user_caches_linux
            .allow
            .as_ref()
            .expect("user_caches_linux allow rules");
        assert!(
            !user_caches_allow.read.iter().any(|p| p == "~/.local/state"),
            "user_caches_linux must not grant ~/.local/state"
        );
        assert!(
            !user_caches_allow
                .readwrite
                .iter()
                .any(|p| p == "~/.local/state"),
            "user_caches_linux must not grant ~/.local/state"
        );
    }

    #[test]
    fn test_apply_deny_overrides_removes_from_deny_paths() {
        let dir = tempfile::tempdir().expect("tmpdir");
        let denied = dir.path().join("denied");
        std::fs::create_dir_all(&denied).expect("mkdir denied");
        let other = dir.path().join("other");
        std::fs::create_dir_all(&other).expect("mkdir other");

        let denied_canonical = denied.canonicalize().expect("canonicalize denied");
        let other_canonical = other.canonicalize().expect("canonicalize other");

        let mut deny_paths = DenySet::from_parts(
            vec![denied_canonical.clone(), other_canonical.clone()],
            Vec::new(),
        );
        let mut caps = CapabilitySet::new();
        caps.add_fs(FsCapability::new_dir(dir.path(), AccessMode::ReadWrite).expect("grant dir"));
        let overrides = vec![denied.clone()];

        apply_deny_overrides(&overrides, &mut deny_paths, &mut caps).expect("should succeed");

        assert_eq!(deny_paths.paths().len(), 1);
        assert_eq!(deny_paths.paths()[0], other_canonical);
    }

    #[test]
    fn test_apply_deny_overrides_empty_is_noop() {
        let mut deny_paths = DenySet::from_parts(vec![PathBuf::from("/tmp/denied")], Vec::new());
        let mut caps = CapabilitySet::new();

        apply_deny_overrides(&[], &mut deny_paths, &mut caps)
            .expect("empty overrides should succeed");

        assert_eq!(
            deny_paths.paths().len(),
            1,
            "deny_paths should be unchanged"
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn test_apply_deny_overrides_emits_seatbelt_rules() {
        let mut deny_paths = DenySet::from_parts(vec![PathBuf::from("/tmp")], Vec::new());
        let mut caps = CapabilitySet::new();
        // Add a grant covering the override path (required by validation)
        caps.add_fs(
            FsCapability::new_dir(Path::new("/tmp"), AccessMode::ReadWrite).expect("grant /tmp"),
        );
        let overrides = vec![PathBuf::from("/tmp")];

        apply_deny_overrides(&overrides, &mut deny_paths, &mut caps).expect("should succeed");

        let rules = caps.platform_rules().join("\n");
        assert!(
            rules.contains("allow file-read-data"),
            "should emit read allow rule, got: {}",
            rules
        );
        assert!(
            rules.contains("allow file-write*"),
            "should emit write allow rule, got: {}",
            rules
        );
        // /tmp is a directory, so should use subpath
        assert!(
            rules.contains("subpath"),
            "should use subpath for directory, got: {}",
            rules
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn test_apply_unlink_overrides_emits_literal_rule_for_writable_file_caps() {
        let mut caps = CapabilitySet::new();
        let file_path = PathBuf::from("/tmp/.claude.lock");
        caps.add_fs(FsCapability {
            original: file_path.clone(),
            resolved: file_path.clone(),
            access: AccessMode::ReadWrite,
            is_file: true,
            source: CapabilitySource::Profile,
        });

        apply_unlink_overrides(&mut caps);

        let escaped =
            escape_seatbelt_path(file_path.to_str().expect("utf8 path")).expect("escaped path");
        let rules = caps.platform_rules().join("\n");
        assert!(
            rules.contains(&format!(
                "(allow file-write-unlink (literal \"{}\"))",
                escaped
            )),
            "expected literal unlink override for writable file cap, got: {}",
            rules
        );
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn test_apply_unlink_overrides_no_op_on_non_macos() {
        // Regression: `apply_unlink_overrides` is Seatbelt-only and must early-return
        // on Linux and Windows. Previously the early-return condition was
        // `cfg!(target_os = "linux")`, which let Windows fall through and emit
        // Seatbelt-syntax rules into `platform_rules`. Those rules are unenforceable
        // on Windows but tripped the preview_runtime_status live-run gate
        // (sandbox/windows.rs:179-181), causing the claude-code profile to fail
        // `nono shell` / `nono run` with a "platform-specific sandbox rules" error.
        let mut caps = CapabilitySet::new();
        let path = PathBuf::from("/tmp/test-unlink-target");
        caps.add_fs(FsCapability {
            original: path.clone(),
            resolved: path,
            access: AccessMode::ReadWrite,
            is_file: false,
            source: CapabilitySource::Profile,
        });

        apply_unlink_overrides(&mut caps);

        assert!(
            caps.platform_rules().is_empty(),
            "apply_unlink_overrides must be a no-op on non-macOS (Seatbelt-specific); got rules: {:?}",
            caps.platform_rules()
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn test_apply_macos_keychain_db_exception_adds_login_db_allow_rule() {
        let mut caps = CapabilitySet::new();
        let home = std::env::var("HOME").unwrap_or_else(|_| "/Users/test".to_string());
        let login_db = PathBuf::from(home).join("Library/Keychains/login.keychain-db");
        caps.add_fs(FsCapability {
            original: login_db.clone(),
            resolved: login_db.clone(),
            access: AccessMode::ReadWrite,
            is_file: true,
            source: CapabilitySource::Profile,
        });

        apply_macos_keychain_db_exception(&mut caps);

        let rules = caps.platform_rules().join("\n");
        assert!(
            rules.contains(&format!(
                "(allow file-read-data (literal \"{}\"))",
                escape_seatbelt_path(login_db.to_str().expect("utf8 path")).expect("escaped path")
            )),
            "expected login keychain DB exception rule, got: {}",
            rules
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn test_apply_macos_keychain_db_exception_adds_metadata_db_allow_rule() {
        let mut caps = CapabilitySet::new();
        let home = std::env::var("HOME").unwrap_or_else(|_| "/Users/test".to_string());
        let metadata_db = PathBuf::from(home).join("Library/Keychains/metadata.keychain-db");
        caps.add_fs(FsCapability {
            original: metadata_db.clone(),
            resolved: metadata_db.clone(),
            access: AccessMode::ReadWrite,
            is_file: true,
            source: CapabilitySource::Profile,
        });

        apply_macos_keychain_db_exception(&mut caps);

        let rules = caps.platform_rules().join("\n");
        assert!(
            rules.contains(&format!(
                "(allow file-read-data (literal \"{}\"))",
                escape_seatbelt_path(metadata_db.to_str().expect("utf8 path"))
                    .expect("escaped path")
            )),
            "expected metadata keychain DB exception rule, got: {}",
            rules
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn test_apply_deny_overrides_respects_read_only_grant() {
        let dir = tempfile::tempdir().expect("tmpdir");
        let denied = dir.path().join("readonly");
        std::fs::create_dir_all(&denied).expect("mkdir");

        let denied_canonical = denied.canonicalize().expect("canonicalize");
        let mut deny_paths = DenySet::from_parts(vec![denied_canonical], Vec::new());
        let mut caps = CapabilitySet::new();
        // Grant read-only access
        caps.add_fs(FsCapability::new_dir(&denied, AccessMode::Read).expect("grant"));
        let overrides = vec![denied];

        apply_deny_overrides(&overrides, &mut deny_paths, &mut caps).expect("should succeed");

        let rules = caps.platform_rules().join("\n");
        assert!(
            rules.contains("allow file-read-data"),
            "should emit read rule for read-only grant, got: {}",
            rules
        );
        assert!(
            !rules.contains("allow file-write*"),
            "must NOT emit write rule for read-only grant, got: {}",
            rules
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn test_apply_deny_overrides_respects_write_only_grant() {
        let dir = tempfile::tempdir().expect("tmpdir");
        let denied = dir.path().join("writeonly");
        std::fs::create_dir_all(&denied).expect("mkdir");

        let denied_canonical = denied.canonicalize().expect("canonicalize");
        let mut deny_paths = DenySet::from_parts(vec![denied_canonical], Vec::new());
        let mut caps = CapabilitySet::new();
        // Grant write-only access
        caps.add_fs(FsCapability::new_dir(&denied, AccessMode::Write).expect("grant"));
        let overrides = vec![denied];

        apply_deny_overrides(&overrides, &mut deny_paths, &mut caps).expect("should succeed");

        let rules = caps.platform_rules().join("\n");
        assert!(
            !rules.contains("allow file-read-data"),
            "must NOT emit read rule for write-only grant, got: {}",
            rules
        );
        assert!(
            rules.contains("allow file-write*"),
            "should emit write rule for write-only grant, got: {}",
            rules
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn test_apply_deny_overrides_merges_complementary_read_write_grants() {
        let dir = tempfile::tempdir().expect("tmpdir");
        let denied = dir.path().join("merged_rw");
        std::fs::create_dir_all(&denied).expect("mkdir");

        let denied_canonical = denied.canonicalize().expect("canonicalize");
        let mut deny_paths = DenySet::from_parts(vec![denied_canonical], Vec::new());
        let mut caps = CapabilitySet::new();
        // Two separate grants: Read and Write (not yet deduplicated)
        caps.add_fs(FsCapability::new_dir(&denied, AccessMode::Read).expect("read grant"));
        caps.add_fs(FsCapability::new_dir(&denied, AccessMode::Write).expect("write grant"));
        let overrides = vec![denied];

        apply_deny_overrides(&overrides, &mut deny_paths, &mut caps).expect("should succeed");

        let rules = caps.platform_rules().join("\n");
        assert!(
            rules.contains("allow file-read-data"),
            "should emit read rule from merged Read+Write grants, got: {}",
            rules
        );
        assert!(
            rules.contains("allow file-write*"),
            "should emit write rule from merged Read+Write grants, got: {}",
            rules
        );
    }

    #[test]
    fn test_apply_deny_overrides_does_not_remove_broader_deny() {
        // Overriding a child path must NOT remove a broader parent deny.
        let dir = tempfile::tempdir().expect("tmpdir");
        let sub = dir.path().join("sub");
        std::fs::create_dir_all(&sub).expect("mkdir sub");

        let dir_canonical = dir.path().canonicalize().expect("canonicalize dir");
        let sub_canonical = sub.canonicalize().expect("canonicalize sub");

        let mut deny_paths = DenySet::from_parts(
            vec![dir_canonical.clone(), sub_canonical.clone()],
            Vec::new(),
        );
        let mut caps = CapabilitySet::new();
        caps.add_fs(FsCapability::new_dir(&sub, AccessMode::ReadWrite).expect("grant sub"));
        let overrides = vec![sub.clone()];

        apply_deny_overrides(&overrides, &mut deny_paths, &mut caps).expect("should succeed");

        // sub should be removed, but parent dir must remain
        assert_eq!(deny_paths.paths().len(), 1);
        assert_eq!(deny_paths.paths()[0], dir_canonical);
    }

    #[test]
    fn test_apply_deny_overrides_rejects_missing_grant() {
        let dir = tempfile::tempdir().expect("tmpdir");
        let denied = dir.path().join("denied");
        std::fs::create_dir_all(&denied).expect("mkdir denied");

        let denied_canonical = denied.canonicalize().expect("canonicalize");
        let mut deny_paths = DenySet::from_parts(vec![denied_canonical], Vec::new());
        let mut caps = CapabilitySet::new();
        // No grant added — override should fail
        let overrides = vec![denied];

        let result = apply_deny_overrides(&overrides, &mut deny_paths, &mut caps);
        assert!(result.is_err());
        let err = result.expect_err("expected error");
        assert!(
            err.to_string().contains("no matching grant"),
            "error should mention missing grant, got: {}",
            err
        );
    }

    #[test]
    fn test_apply_deny_overrides_rejects_group_sourced_grant() {
        let dir = tempfile::tempdir().expect("tmpdir");
        let denied = dir.path().join("group_granted");
        std::fs::create_dir_all(&denied).expect("mkdir");

        let denied_canonical = denied.canonicalize().expect("canonicalize");
        let mut deny_paths = DenySet::from_parts(vec![denied_canonical], Vec::new());
        let mut caps = CapabilitySet::new();
        // Add a group-sourced grant (not user intent)
        let mut cap = FsCapability::new_dir(dir.path(), AccessMode::ReadWrite).expect("grant");
        cap.source = CapabilitySource::Group("system_write".to_string());
        caps.add_fs(cap);
        let overrides = vec![denied];

        let result = apply_deny_overrides(&overrides, &mut deny_paths, &mut caps);
        assert!(result.is_err());
        let err = result.expect_err("expected error");
        assert!(
            err.to_string().contains("no matching grant"),
            "group grant should not satisfy bypass_protection, got: {}",
            err
        );
    }

    #[cfg(unix)]
    #[test]
    fn test_apply_deny_overrides_removes_symlink_and_target_deny_paths() {
        let dir = tempfile::tempdir().expect("tmpdir");
        let target = dir.path().join("real_dir");
        std::fs::create_dir_all(&target).expect("mkdir target");
        let link = dir.path().join("link_dir");
        std::os::unix::fs::symlink(&target, &link).expect("symlink");

        let target_canonical = target.canonicalize().expect("canonicalize target");
        let link_expanded = link.clone();

        // add_deny_access_rules records both the symlink path and the resolved target
        let mut deny_paths = DenySet::from_parts(
            vec![link_expanded.clone(), target_canonical.clone()],
            Vec::new(),
        );
        let mut caps = CapabilitySet::new();
        // Grant via the target (which is what profile filesystem grants canonicalize to)
        caps.add_fs(FsCapability::new_dir(&target, AccessMode::ReadWrite).expect("grant"));
        // Override via the symlink path (what the user writes in their profile)
        let overrides = vec![link];

        apply_deny_overrides(&overrides, &mut deny_paths, &mut caps).expect("should succeed");

        assert!(
            deny_paths.paths().is_empty(),
            "both symlink and target deny paths should be removed, remaining: {:?}",
            deny_paths
        );
    }

    #[cfg(unix)]
    #[test]
    fn test_deny_access_skips_nix_store_canonical_on_linux() {
        // Verify that add_deny_access_rules still includes canonical paths
        // for non-Nix-store symlinks (the skip logic only fires for
        // /nix/store targets, tested via should_skip_resolved_deny_target).
        let dir = tempfile::tempdir().expect("create tempdir");
        let target = dir.path().join("real_file");
        std::fs::write(&target, "content").expect("write target");
        let link = dir.path().join("link_file");
        std::os::unix::fs::symlink(&target, &link).expect("create symlink");

        let mut caps = CapabilitySet::new();
        let mut deny_paths = Vec::new();
        let link_str = link.to_str().expect("valid utf8");
        add_deny_access_rules(link_str, &mut caps, &mut deny_paths).expect("add deny rules");

        let link_canonical = link.canonicalize().expect("canonicalize");

        // Precondition: the canonical is not a nix store path
        assert!(
            !should_skip_resolved_deny_target(&link_canonical),
            "precondition: tempdir canonical is not a nix store path"
        );

        // Both the symlink and its canonical target should be in deny_paths
        assert!(
            deny_paths.contains(&link),
            "deny_paths must contain the symlink path"
        );
        assert!(
            deny_paths.contains(&link_canonical),
            "non-nix-store canonical should still be added to deny_paths"
        );
    }

    #[test]
    fn test_nix_runtime_group_includes_nix_store() {
        let json = crate::config::embedded::embedded_policy_json();
        let policy = load_policy(json).expect("parse policy.json");
        let group = policy
            .groups
            .get("nix_runtime")
            .expect("nix_runtime group must exist");
        let read_paths = &group
            .allow
            .as_ref()
            .expect("nix_runtime must have allow block")
            .read;
        assert!(
            read_paths.contains(&"/nix/store".to_string()),
            "nix_runtime group must include /nix/store for NixOS compatibility"
        );
    }

    // ------------------------------------------------------------------
    // Plan 126-03: deny-within-allow refusal on Linux and Windows.
    // ------------------------------------------------------------------

    fn canon_tempdir() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().expect("tempdir");
        let canon = dir.path().canonicalize().expect("canonicalize");
        (dir, canon)
    }

    /// `true` when the deny-within-allow refusal runs on this OS.
    const OVERLAP_REFUSES: bool = cfg!(any(target_os = "linux", target_os = "windows"));

    /// #2019 spike (D-06): an explicit FILE grant inside a denied directory
    /// used to be skipped by `validate_deny_overlaps` (`if cap.is_file {
    /// continue; }`), so the deny silently did nothing for it. Answer: yes on
    /// Linux (Landlock cannot deny under a grant), yes on Windows once the
    /// gate lifts, no on macOS (Seatbelt emits platform deny rules after the
    /// allow rules, so the deny wins and `find_denied_user_grants` reports it).
    #[test]
    fn file_grant_inside_denied_dir_is_refused() {
        let (_t, root) = canon_tempdir();
        let secrets = root.join("secrets");
        std::fs::create_dir_all(&secrets).expect("mkdir");
        let token = secrets.join("token");
        std::fs::write(&token, b"x").expect("write");

        let mut caps = CapabilitySet::new();
        caps.add_fs(FsCapability::new_file(&token, AccessMode::Read).expect("file cap"));
        let deny = DenySet::from_parts(vec![secrets.clone()], Vec::new());

        if OVERLAP_REFUSES {
            let err = validate_deny_overlaps(&deny, &caps)
                .expect_err("file grant under a denied dir must refuse");
            assert!(err.to_string().contains("token"), "{err}");
        } else {
            validate_deny_overlaps(&deny, &caps).expect("macOS: Seatbelt enforces");
        }
        // The report path (macOS) flags the same grant through the same predicate.
        let policy = load_policy(r#"{"meta":{"version":2,"schema_version":"2.0"},"groups":{}}"#)
            .expect("parse policy");
        assert_eq!(
            find_denied_user_grants(std::slice::from_ref(&secrets), &caps, &policy).len(),
            1
        );

        // Lift half: denying the exact file and bypassing it clears the check.
        let mut exact = DenySet::from_parts(vec![token.clone()], Vec::new());
        apply_deny_overrides(std::slice::from_ref(&token), &mut exact, &mut caps)
            .expect("bypass of an explicitly granted file");
        validate_deny_overlaps(&exact, &caps).expect("lifted deny passes");
    }

    #[test]
    fn glob_root_dir_grant_refused_and_bypass_lifts_it() {
        let (_t, root) = canon_tempdir();
        let r = root.join("r");
        std::fs::create_dir_all(&r).expect("mkdir");
        let glob = GlobDenyRoot {
            pattern: format!("{}/*.key", r.display()),
            root: r.clone(),
            via_link: None,
        };
        let mut deny = DenySet::from_parts(Vec::new(), vec![glob]);
        let mut caps = CapabilitySet::new();
        caps.add_fs(FsCapability::new_dir(&r, AccessMode::Read).expect("dir cap"));

        if OVERLAP_REFUSES {
            validate_deny_overlaps(&deny, &caps).expect_err("allowed dir equals glob root");
        }
        apply_deny_overrides(std::slice::from_ref(&r), &mut deny, &mut caps)
            .expect("bypass covering the root");
        assert!(deny.glob_roots().is_empty(), "bypass lifts the glob root");
        validate_deny_overlaps(&deny, &caps).expect("lifted glob passes");
    }

    #[test]
    fn apply_deny_overrides_does_not_lift_sibling_glob_root() {
        let (_t, root) = canon_tempdir();
        let a = root.join("a");
        let b = root.join("b");
        std::fs::create_dir_all(&a).expect("mkdir");
        std::fs::create_dir_all(&b).expect("mkdir");
        let glob = GlobDenyRoot {
            pattern: format!("{}/*.key", b.display()),
            root: b.clone(),
            via_link: None,
        };
        let mut deny = DenySet::from_parts(vec![b.join("x.key")], vec![glob]);
        let mut caps = CapabilitySet::new();
        caps.add_fs(FsCapability::new_dir(&a, AccessMode::Read).expect("dir cap"));
        apply_deny_overrides(std::slice::from_ref(&a), &mut deny, &mut caps).expect("bypass a");
        assert_eq!(deny.glob_roots().len(), 1);
        assert_eq!(deny.paths().len(), 1);
    }

    /// R2 WR-02: the refusal text's bypass guidance matches what
    /// `apply_deny_overrides` + `validate_deny_overlaps` actually do for a
    /// directory grant inside a denied directory (CR-01 conflict kind).
    /// Bypassing the granted subpath does not lift the broader deny;
    /// bypassing the deny without an allow covering it is an error; only
    /// allowing and bypassing the whole denied path resolves it. (On macOS
    /// the subpath bypass works through Seatbelt allow rules; whether
    /// Linux/Windows should accept it is an open operator decision.)
    #[test]
    fn dir_grant_inside_denied_dir_bypass_semantics_match_refusal_text() {
        let (_t, root) = canon_tempdir();
        let denied = root.join("docker");
        let inner = denied.join("cli-plugins");
        std::fs::create_dir_all(&inner).expect("mkdir");
        let grant_inner = || {
            let mut caps = CapabilitySet::new();
            caps.add_fs(FsCapability::new_dir(&inner, AccessMode::Read).expect("dir cap"));
            caps
        };

        // The refusal names the conflict kind and the accurate remedy.
        if OVERLAP_REFUSES {
            let deny = DenySet::from_parts(vec![denied.clone()], Vec::new());
            let msg = validate_deny_overlaps(&deny, &grant_inner())
                .expect_err("grant inside a denied directory refuses")
                .to_string();
            assert!(msg.contains("covers allowed directory"), "{msg}");
            assert!(msg.contains("not resolved by bypassing a subpath"), "{msg}");
            assert!(
                !msg.contains("or lift the deny with bypass_protection"),
                "{msg}"
            );
        }

        // 1. Bypassing the granted subpath leaves the broader deny in place.
        let mut deny = DenySet::from_parts(vec![denied.clone()], Vec::new());
        let mut caps = grant_inner();
        apply_deny_overrides(std::slice::from_ref(&inner), &mut deny, &mut caps)
            .expect("the subpath is covered by the grant");
        assert_eq!(
            deny.paths().len(),
            1,
            "a subpath bypass never lifts the parent"
        );
        if OVERLAP_REFUSES {
            validate_deny_overlaps(&deny, &caps).expect_err("still refused after subpath bypass");
        }

        // 2. Bypassing the denied directory without an allow covering it errors.
        let mut deny = DenySet::from_parts(vec![denied.clone()], Vec::new());
        let mut caps = grant_inner();
        let err = apply_deny_overrides(std::slice::from_ref(&denied), &mut deny, &mut caps)
            .expect_err("no allow covers the denied directory");
        assert!(err.to_string().contains("has no matching grant"), "{err}");

        // 3. Allowing and bypassing the whole denied directory resolves it.
        let mut deny = DenySet::from_parts(vec![denied.clone()], Vec::new());
        let mut caps = grant_inner();
        caps.add_fs(FsCapability::new_dir(&denied, AccessMode::Read).expect("dir cap"));
        apply_deny_overrides(std::slice::from_ref(&denied), &mut deny, &mut caps)
            .expect("an allow covers the denied directory");
        assert!(deny.paths().is_empty());
        validate_deny_overlaps(&deny, &caps).expect("whole-deny bypass passes");
    }

    #[cfg(windows)]
    #[test]
    fn apply_deny_overrides_case_variant_lifts_deny_on_windows() {
        let (_t, root) = canon_tempdir();
        // Neither path exists, so no canonicalization normalizes the case.
        let sub = root.join("sub");
        let mut deny = DenySet::from_parts(vec![sub.clone()], Vec::new());
        let mut caps = CapabilitySet::new();
        caps.add_fs(FsCapability::new_dir(&root, AccessMode::Read).expect("dir cap"));
        let upper = PathBuf::from(sub.to_string_lossy().to_uppercase());
        apply_deny_overrides(std::slice::from_ref(&upper), &mut deny, &mut caps)
            .expect("case-variant bypass");
        assert!(deny.paths().is_empty(), "case variant must lift the deny");

        let sibling = root.join("sub-other");
        let mut deny = DenySet::from_parts(vec![sibling.clone()], Vec::new());
        apply_deny_overrides(std::slice::from_ref(&upper), &mut deny, &mut caps)
            .expect("bypass of a different path");
        assert_eq!(deny.paths().len(), 1, "sibling deny must survive");
    }

    #[cfg(windows)]
    #[test]
    fn find_deny_group_for_path_matches_case_variant_on_windows() {
        let policy = load_policy(
            r#"{"meta":{"version":2,"schema_version":"2.0"},"groups":{
                "deny_creds":{"description":"creds","deny":{"access":["C:\\nono-test-nonexistent\\Secret"]}}
            }}"#,
        )
        .expect("parse policy");
        assert_eq!(
            find_deny_group_for_path(&policy, Path::new(r"c:\NONO-TEST-NONEXISTENT\secret"))
                .as_deref(),
            Some("deny_creds")
        );
    }

    /// Refuse (Linux/Windows) and report (macOS) must flag the same grants:
    /// both go through `grant_overlaps_deny`.
    #[test]
    fn shared_predicate_agreement_between_refuse_and_report() {
        let (_t, root) = canon_tempdir();
        let a = root.join("a");
        let secrets = a.join("secrets");
        let other = root.join("other");
        for d in [&secrets, &other] {
            std::fs::create_dir_all(d).expect("mkdir");
        }
        let token = secrets.join("token");
        std::fs::write(&token, b"x").expect("write");
        let policy = load_policy(r#"{"meta":{"version":2,"schema_version":"2.0"},"groups":{}}"#)
            .expect("parse policy");

        // (grant, is_file, deny, expected overlap)
        let fixtures: Vec<(PathBuf, bool, PathBuf, bool)> = vec![
            (a.clone(), false, secrets.clone(), true),
            (secrets.clone(), false, secrets.clone(), true),
            (token.clone(), true, secrets.clone(), true),
            (token.clone(), true, token.clone(), true),
            (other.clone(), false, secrets.clone(), false),
            (token.clone(), true, other.clone(), false),
            // CR-01: a directory grant inside a denied directory overlaps.
            (secrets.clone(), false, a.clone(), true),
            (other.clone(), false, a.clone(), false),
        ];
        for (grant, is_file, deny, expected) in fixtures {
            let cap = if is_file {
                FsCapability::new_file(&grant, AccessMode::Read).expect("file cap")
            } else {
                FsCapability::new_dir(&grant, AccessMode::Read).expect("dir cap")
            };
            let mut caps = CapabilitySet::new();
            caps.add_fs(cap);

            let reported =
                !find_denied_user_grants(std::slice::from_ref(&deny), &caps, &policy).is_empty();
            assert_eq!(reported, expected, "report {grant:?} vs {deny:?}");
            if OVERLAP_REFUSES {
                let refused = validate_deny_overlaps(
                    &DenySet::from_parts(vec![deny.clone()], Vec::new()),
                    &caps,
                )
                .is_err();
                assert_eq!(refused, reported, "refuse vs report {grant:?} vs {deny:?}");
            }
        }
    }

    #[test]
    fn test_find_denied_user_grants_detects_overlap() {
        let path = PathBuf::from("/nonexistent/test/secret");
        let policy = load_policy(
            r#"{"meta":{"version":2,"schema_version":"2.0"},"groups":{
                "deny_creds":{"description":"creds","deny":{"access":["/nonexistent/test/secret"]}}
            }}"#,
        )
        .expect("parse policy");

        let mut caps = CapabilitySet::new();
        caps.add_fs(FsCapability {
            original: path.clone(),
            resolved: path.clone(),
            access: AccessMode::ReadWrite,
            is_file: false,
            source: CapabilitySource::User,
        });

        let conflicts = find_denied_user_grants(&[path], &caps, &policy);
        assert_eq!(conflicts.len(), 1);
        assert_eq!(conflicts[0].1.as_deref(), Some("deny_creds"));
    }

    #[test]
    fn test_find_denied_user_grants_ignores_non_user_grants() {
        let path = PathBuf::from("/nonexistent/test/secret");
        let policy = load_policy(sample_policy_json()).expect("parse policy");

        let mut caps = CapabilitySet::new();
        caps.add_fs(FsCapability {
            original: path.clone(),
            resolved: path.clone(),
            access: AccessMode::ReadWrite,
            is_file: false,
            source: CapabilitySource::Group("system".to_string()),
        });

        let conflicts = find_denied_user_grants(&[path], &caps, &policy);
        assert!(conflicts.is_empty());
    }

    #[test]
    fn test_find_denied_user_grants_profile_deny_without_group() {
        let path = PathBuf::from("/nonexistent/test/profile_denied");
        let policy = load_policy(r#"{"meta":{"version":2,"schema_version":"2.0"},"groups":{}}"#)
            .expect("parse policy");

        let mut caps = CapabilitySet::new();
        caps.add_fs(FsCapability {
            original: path.clone(),
            resolved: path.clone(),
            access: AccessMode::ReadWrite,
            is_file: false,
            source: CapabilitySource::User,
        });

        let conflicts = find_denied_user_grants(&[path], &caps, &policy);
        assert_eq!(conflicts.len(), 1);
        assert!(conflicts[0].1.is_none());
    }

    /// Phase 58: nono-profile.schema.json must contain "session_hooks" as a property key.
    #[test]
    fn test_schema_has_session_hooks_property() {
        let schema = crate::config::embedded::embedded_profile_schema();
        assert!(
            schema.contains("\"session_hooks\""),
            "nono-profile.schema.json must contain \"session_hooks\" property; got schema of length {}",
            schema.len()
        );
    }

    /// Phase 58: nono-profile.schema.json must contain SessionHooks and SessionHook $defs.
    #[test]
    fn test_schema_has_session_hooks_defs() {
        let schema = crate::config::embedded::embedded_profile_schema();
        assert!(
            schema.contains("\"SessionHooks\""),
            "nono-profile.schema.json must contain \"SessionHooks\" $def"
        );
        assert!(
            schema.contains("\"SessionHook\""),
            "nono-profile.schema.json must contain \"SessionHook\" $def"
        );
    }

    /// Phase 58: to_raw_profile() must include session_hooks in the produced Profile.
    #[test]
    fn test_to_raw_profile_includes_session_hooks() {
        let def = ProfileDef {
            session_hooks: profile::SessionHooks {
                before: Some(profile::SessionHook {
                    script: std::path::PathBuf::from("/usr/local/bin/pre.sh"),
                    timeout_secs: Some(30),
                    sha256: None,
                    source_pack: None,
                }),
                after: None,
            },
            ..Default::default()
        };
        let raw = def.to_raw_profile();
        assert!(
            raw.session_hooks.before.is_some(),
            "to_raw_profile() must forward session_hooks.before into the produced Profile"
        );
        let before = raw
            .session_hooks
            .before
            .expect("session_hooks.before must be present after to_raw_profile()");
        assert_eq!(
            before.script,
            std::path::PathBuf::from("/usr/local/bin/pre.sh"),
            "session_hooks.before.script must survive to_raw_profile() passthrough"
        );
        assert_eq!(
            before.timeout_secs,
            Some(30),
            "session_hooks.before.timeout_secs must survive to_raw_profile() passthrough"
        );
        assert!(
            raw.session_hooks.after.is_none(),
            "session_hooks.after must be None when not set in ProfileDef"
        );
    }

    // =========================================================================
    // EGRESS-04: AI-provider preset groups and token expansion (Plan 83-03)
    // =========================================================================

    /// EGRESS-04: the embedded network-policy.json must contain the three
    /// AI-provider preset groups with the expected wildcard-FQDN host entries.
    #[test]
    fn policy_egress_groups_present_in_network_policy() {
        let json = crate::config::embedded::embedded_network_policy_json();
        let policy = crate::network_policy::load_network_policy(json)
            .expect("network-policy.json must parse");

        // anthropic preset: must contain *.anthropic.com
        let anthropic = policy
            .groups
            .get("anthropic")
            .expect("network-policy.json must contain 'anthropic' preset group");
        assert!(
            anthropic.hosts.iter().any(|h| h == "*.anthropic.com"),
            "anthropic group must contain '*.anthropic.com'; got: {:?}",
            anthropic.hosts
        );

        // openai preset: must contain *.openai.com
        let openai = policy
            .groups
            .get("openai")
            .expect("network-policy.json must contain 'openai' preset group");
        assert!(
            openai.hosts.iter().any(|h| h == "*.openai.com"),
            "openai group must contain '*.openai.com'; got: {:?}",
            openai.hosts
        );

        // github-api preset: must contain api.github.com
        let github_api = policy
            .groups
            .get("github-api")
            .expect("network-policy.json must contain 'github-api' preset group");
        assert!(
            github_api.hosts.iter().any(|h| h == "api.github.com"),
            "github-api group must contain 'api.github.com'; got: {:?}",
            github_api.hosts
        );
    }

    /// EGRESS-04: token expansion for the three AI-provider preset tokens.
    #[test]
    fn policy_egress_groups_expand_anthropic_token() {
        let hosts = expand_egress_preset_tokens(&["anthropic".to_string()])
            .expect("expand must not fail for known token");
        assert!(
            hosts.iter().any(|h| h == "*.anthropic.com"),
            "expanding 'anthropic' must return '*.anthropic.com'; got: {hosts:?}"
        );
    }

    #[test]
    fn policy_egress_groups_expand_openai_token() {
        let hosts = expand_egress_preset_tokens(&["openai".to_string()])
            .expect("expand must not fail for known token");
        assert!(
            hosts.iter().any(|h| h == "*.openai.com"),
            "expanding 'openai' must return '*.openai.com'; got: {hosts:?}"
        );
    }

    #[test]
    fn policy_egress_groups_expand_github_api_token() {
        let hosts = expand_egress_preset_tokens(&["github-api".to_string()])
            .expect("expand must not fail for known token");
        assert!(
            hosts.iter().any(|h| h == "api.github.com"),
            "expanding 'github-api' must return 'api.github.com'; got: {hosts:?}"
        );
    }

    /// EGRESS-04 / T-83-token-widen: an unknown token must expand to an empty
    /// list — never silently widen the allowlist to all hosts.
    #[test]
    fn policy_egress_groups_unknown_token_expands_to_empty() {
        let hosts = expand_egress_preset_tokens(&["nonexistent-preset-xyz".to_string()])
            .expect("expand must return Ok even for unknown tokens");
        assert!(
            hosts.is_empty(),
            "unknown token must expand to empty list (fail-secure); got: {hosts:?}"
        );
    }

    /// EGRESS-04: union of all three preset group hosts covers expected FQDNs.
    #[test]
    fn policy_egress_groups_union_hosts() {
        let hosts = expand_egress_preset_tokens(&[
            "anthropic".to_string(),
            "openai".to_string(),
            "github-api".to_string(),
        ])
        .expect("expand must succeed for known tokens");
        assert!(
            hosts.iter().any(|h| h == "*.anthropic.com"),
            "missing *.anthropic.com"
        );
        assert!(
            hosts.iter().any(|h| h == "*.openai.com"),
            "missing *.openai.com"
        );
        assert!(
            hosts.iter().any(|h| h == "api.github.com"),
            "missing api.github.com"
        );
    }

    // ------------------------------------------------------------------
    // Pack-provided groups.json must be attested before it is merged.
    // These call load_package_groups directly on a fresh Policy (not the
    // OnceLock-cached load_embedded_policy).
    // ------------------------------------------------------------------

    const PACK_GROUPS_JSON: &str =
        r#"{"acme_widget_group":{"description":"pack group","allow":{"read":["/tmp"]}}}"#;

    fn sha256_hex_of(bytes: &[u8]) -> String {
        use sha2::Digest as _;
        sha2::Sha256::digest(bytes)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>()
    }

    /// Run `f` with the user config dir pointed at a fresh tempdir. Holds the
    /// process-wide env lock and restores the environment on return.
    fn with_pack_config_env<F, R>(f: F) -> R
    where
        F: FnOnce() -> R,
    {
        let _guard = crate::test_env::lock_env();
        let tmp = tempfile::TempDir::new().expect("failed to create tempdir");
        let config_dir = tmp
            .path()
            .canonicalize()
            .expect("failed to canonicalize tempdir");
        let config_str = config_dir
            .to_str()
            .expect("tempdir path is not valid UTF-8");
        let _env = crate::test_env::EnvVarGuard::set_all(&[
            ("XDG_CONFIG_HOME", config_str),
            ("APPDATA", config_str),
        ]);
        f()
    }

    /// Write a lockfile listing `acme/widget` with the given artifact hashes.
    fn write_pack_lockfile(artifacts_in: &[(&str, String)]) {
        let mut artifacts = std::collections::BTreeMap::new();
        for (name, sha256) in artifacts_in {
            artifacts.insert(
                (*name).to_string(),
                package::LockedArtifact {
                    sha256: sha256.clone(),
                    artifact_type: package::ArtifactType::Groups,
                    installed_path: None,
                },
            );
        }
        let mut packages = std::collections::BTreeMap::new();
        packages.insert(
            "acme/widget".to_string(),
            package::LockedPackage {
                version: "1.0.0".to_string(),
                installed_at: "2026-01-01T00:00:00Z".to_string(),
                pinned: false,
                provenance: Some(package::PackageProvenance {
                    signer_identity:
                        "https://github.com/acme/repo/.github/workflows/release.yml@refs/tags/v1.0.0"
                            .to_string(),
                    repository: "acme/repo".to_string(),
                    workflow: ".github/workflows/release.yml".to_string(),
                    git_ref: "refs/tags/v1.0.0".to_string(),
                    rekor_log_index: 1,
                    signed_at: "2026-01-01T00:00:00Z".to_string(),
                }),
                artifacts,
            },
        );
        let lockfile = package::Lockfile {
            lockfile_version: package::LOCKFILE_VERSION,
            registry: "https://registry.example.test".to_string(),
            packages,
        };
        package::write_lockfile(&lockfile).expect("failed to write lockfile");
    }

    fn write_pack_groups_json() {
        let dir = package::package_install_dir("acme", "widget").expect("install dir");
        std::fs::create_dir_all(&dir).expect("create pack dir");
        std::fs::write(dir.join("groups.json"), PACK_GROUPS_JSON).expect("write groups.json");
    }

    /// Write the pack manifest (`package.json`) declaring `artifacts`.
    fn write_pack_manifest(artifacts: serde_json::Value) {
        let dir = package::package_install_dir("acme", "widget").expect("install dir");
        std::fs::create_dir_all(&dir).expect("create pack dir");
        let manifest = serde_json::json!({
            "schema_version": 1,
            "name": "widget",
            "artifacts": artifacts,
        });
        std::fs::write(dir.join("package.json"), manifest.to_string()).expect("write manifest");
    }

    fn fresh_policy() -> Policy {
        load_policy(sample_policy_json()).expect("parse failed")
    }

    fn assert_group_not_merged(policy: &Policy, before: usize) {
        assert_eq!(
            policy.groups.len(),
            before,
            "policy.groups must be unchanged"
        );
        assert!(!policy.groups.contains_key("acme_widget_group"));
    }

    #[test]
    fn load_package_groups_rejects_groups_json_without_trust_bundle() {
        with_pack_config_env(|| {
            write_pack_groups_json();
            write_pack_manifest(serde_json::json!([{ "type": "groups", "path": "groups.json" }]));
            write_pack_lockfile(&[("groups.json", sha256_hex_of(PACK_GROUPS_JSON.as_bytes()))]);
            let mut policy = fresh_policy();
            let before = policy.groups.len();
            let result = load_package_groups(&mut policy);
            assert_group_not_merged(&policy, before);
            let err = result.expect_err("groups.json without a trust bundle must be rejected");
            let msg = err.to_string();
            assert!(
                msg.contains(".nono-trust.bundle"),
                "unexpected error: {msg}"
            );
            assert!(msg.contains("--force"), "unexpected error: {msg}");
        });
    }

    #[test]
    fn load_package_groups_rejects_groups_json_not_in_lockfile() {
        with_pack_config_env(|| {
            write_pack_groups_json();
            write_pack_manifest(serde_json::json!([
                { "type": "profile", "path": "profile.json", "install_as": "p" }
            ]));
            write_pack_lockfile(&[("profile.json", sha256_hex_of(b"{}"))]);
            let mut policy = fresh_policy();
            let before = policy.groups.len();
            let result = load_package_groups(&mut policy);
            assert_group_not_merged(&policy, before);
            let err = result.expect_err("groups.json not declared by the pack must be rejected");
            let msg = err.to_string();
            assert!(
                msg.contains("groups.json that is not a declared Groups"),
                "unexpected error: {msg}"
            );
            assert!(msg.contains("--force"), "unexpected error: {msg}");
        });
    }

    /// WR-02: a Groups artifact published under another name is installed as
    /// `groups.json`; it must be found by its manifest type, not by the literal
    /// lockfile key. With `bundle: {}` stubbed the pack must reach the Sigstore
    /// stage instead of being rejected as "not a lockfile artifact".
    #[test]
    fn load_package_groups_finds_groups_artifact_by_type_not_key() {
        with_pack_config_env(|| {
            write_pack_groups_json();
            let groups_sha = sha256_hex_of(PACK_GROUPS_JSON.as_bytes());
            write_pack_lockfile(&[("policy-groups.json", groups_sha.clone())]);
            let dir = package::package_install_dir("acme", "widget").expect("install dir");
            let manifest = serde_json::to_vec(&serde_json::json!({
                "schema_version": 1,
                "name": "widget",
                "artifacts": [{ "type": "groups", "path": "policy-groups.json" }],
            }))
            .expect("manifest");
            std::fs::write(dir.join("package.json"), &manifest).expect("write manifest");
            let bundle = serde_json::json!([
                {
                    "artifact": "package.json",
                    "installed_path": "package.json",
                    "digest": sha256_hex_of(&manifest),
                    "bundle": {},
                },
                {
                    "artifact": "policy-groups.json",
                    "installed_path": "groups.json",
                    "digest": groups_sha,
                    "bundle": {},
                },
            ]);
            std::fs::write(dir.join(".nono-trust.bundle"), bundle.to_string())
                .expect("write bundle");
            let mut policy = fresh_policy();
            let before = policy.groups.len();
            let result = load_package_groups(&mut policy);
            assert_group_not_merged(&policy, before);
            let msg = result
                .expect_err("stub bundles cannot pass Sigstore")
                .to_string();
            for phrase in [
                "not a lockfile artifact",
                "not a declared",
                "missing artifact",
                "does not match",
                "not declared",
                "no install path",
            ] {
                assert!(
                    !msg.contains(phrase),
                    "groups artifact rejected by a non-crypto check ({phrase}): {msg}"
                );
            }
        });
    }

    #[test]
    fn load_package_groups_rejects_groups_json_with_tampered_bytes() {
        with_pack_config_env(|| {
            write_pack_groups_json();
            write_pack_manifest(serde_json::json!([{ "type": "groups", "path": "groups.json" }]));
            write_pack_lockfile(&[("groups.json", sha256_hex_of(b"different bytes"))]);
            let dir = package::package_install_dir("acme", "widget").expect("install dir");
            std::fs::write(dir.join(".nono-trust.bundle"), "[]").expect("write bundle");
            let mut policy = fresh_policy();
            let before = policy.groups.len();
            let result = load_package_groups(&mut policy);
            assert_group_not_merged(&policy, before);
            assert!(result.is_err(), "tampered groups.json must be rejected");
        });
    }

    #[test]
    fn load_package_groups_rejects_corrupt_lockfile() {
        with_pack_config_env(|| {
            let path = package::lockfile_path().expect("lockfile path");
            std::fs::create_dir_all(path.parent().expect("lockfile parent"))
                .expect("create store dir");
            std::fs::write(&path, "{ this is not json").expect("write corrupt lockfile");
            let mut policy = fresh_policy();
            let before = policy.groups.len();
            let result = load_package_groups(&mut policy);
            assert_group_not_merged(&policy, before);
            assert!(
                result.is_err(),
                "a corrupt lockfile must fail closed, not be swallowed"
            );
        });
    }

    /// WR-04: the OnceLock-cached `load_embedded_policy()` must not depend on
    /// the process-wide config-dir env that pack tests override. Under the
    /// override, an untrusted pack with `groups.json` makes
    /// `load_package_groups` fail; a cold-cache caller (any test that does not
    /// hold the env lock) would otherwise get `Err` and panic on `.expect`.
    #[test]
    fn load_embedded_policy_does_not_read_pack_groups_in_tests() {
        with_pack_config_env(|| {
            write_pack_groups_json();
            write_pack_lockfile(&[("groups.json", sha256_hex_of(PACK_GROUPS_JSON.as_bytes()))]);
            let policy = load_embedded_policy()
                .expect("cached embedded policy must not read pack groups under cfg(test)");
            assert!(!policy.groups.contains_key("acme_widget_group"));
        });
    }

    #[test]
    fn load_package_groups_accepts_missing_lockfile() {
        with_pack_config_env(|| {
            let mut policy = fresh_policy();
            let before = policy.groups.len();
            load_package_groups(&mut policy).expect("no lockfile means no packs and is Ok");
            assert_group_not_merged(&policy, before);
        });
    }

    #[test]
    fn pack_groups_load_rejects_invalid_lockfile_key() {
        with_pack_config_env(|| {
            let mut packages = std::collections::BTreeMap::new();
            packages.insert("../evil".to_string(), package::LockedPackage::default());
            package::write_lockfile(&package::Lockfile {
                lockfile_version: package::LOCKFILE_VERSION,
                registry: "https://registry.example.test".to_string(),
                packages,
            })
            .expect("write lockfile");
            let mut policy = fresh_policy();
            let err = load_package_groups(&mut policy)
                .expect_err("a traversal lockfile key must fail closed");
            let msg = err.to_string();
            assert!(msg.contains("../evil"), "must name the pack: {msg}");
            assert!(msg.contains("invalid package"), "must name the rule: {msg}");
        });
    }

    // ------------------------------------------------------------------
    // UNIXP-01: directory deny covers sockets beneath it (301d2c20 + d34f7a28)
    // ------------------------------------------------------------------

    fn rules_for_deny(path: &Path) -> Vec<String> {
        let mut caps = CapabilitySet::new();
        emit_macos_deny_rules_for_path(path, &mut caps).expect("emit deny rules");
        caps.platform_rules().to_vec()
    }

    fn escaped(path: &Path) -> String {
        escape_seatbelt_path(path_to_utf8(path).expect("utf8")).expect("escape")
    }

    #[test]
    fn emit_macos_deny_directory_uses_subpath_network_rule() {
        let dir = tempfile::tempdir().expect("tempdir");
        let rules = rules_for_deny(dir.path());
        let e = escaped(dir.path());
        let expected = format!("(deny network-outbound (subpath \"{e}\"))");
        assert!(rules.contains(&expected), "directory deny: {rules:?}");
        assert!(
            !rules.contains(&format!("(deny network-outbound (path \"{e}\"))")),
            "directory deny must not be an exact-path network rule: {rules:?}"
        );
        assert!(rules.contains(&format!("(deny file-write* (subpath \"{e}\"))")));
    }

    #[test]
    fn emit_macos_deny_missing_target_uses_subpath_network_rule() {
        let dir = tempfile::tempdir().expect("tempdir");
        let missing = dir.path().join("not-yet-created");
        let rules = rules_for_deny(&missing);
        let e = escaped(&missing);
        assert!(
            rules.contains(&format!("(deny network-outbound (subpath \"{e}\"))")),
            "missing target is treated as a directory (fail secure): {rules:?}"
        );
    }

    #[test]
    fn emit_macos_deny_regular_file_uses_path_network_rule() {
        let dir = tempfile::tempdir().expect("tempdir");
        let file = dir.path().join("leaf.txt");
        std::fs::write(&file, b"x").expect("write leaf");
        let rules = rules_for_deny(&file);
        let e = escaped(&file);
        assert!(
            rules.contains(&format!("(deny network-outbound (path \"{e}\"))")),
            "leaf deny: {rules:?}"
        );
        assert!(rules.contains(&format!("(deny file-read-data (literal \"{e}\"))")));
    }

    #[cfg(unix)]
    #[test]
    fn emit_macos_deny_unix_socket_leaf_uses_path_network_rule() {
        let dir = tempfile::Builder::new()
            .prefix("nono-deny-sock-")
            .tempdir_in("/tmp")
            .expect("tempdir in /tmp");
        let socket_path = dir.path().join("service.sock");
        let _listener =
            std::os::unix::net::UnixListener::bind(&socket_path).expect("bind test socket");
        assert!(is_deny_leaf(&socket_path), "a socket node is a leaf");
        let rules = rules_for_deny(&socket_path);
        let e = escaped(&socket_path);
        assert!(
            rules.contains(&format!("(deny network-outbound (path \"{e}\"))")),
            "socket leaf network deny must be exact: {rules:?}"
        );
        assert!(
            rules.contains(&format!("(deny file-read-data (literal \"{e}\"))")),
            "socket leaf file deny must be literal: {rules:?}"
        );
    }

    #[test]
    fn deny_leaf_rule_mirrors() {
        let dir = tempfile::tempdir().expect("tempdir");
        let file = dir.path().join("leaf.txt");
        std::fs::write(&file, b"x").expect("write leaf");
        let missing = dir.path().join("missing");
        let cases: [(&Path, bool); 3] = [(dir.path(), false), (&missing, false), (&file, true)];

        for (path, expect_leaf) in cases {
            assert_eq!(is_deny_leaf(path), expect_leaf, "is_deny_leaf({path:?})");
            let e = escaped(path);
            let want = if expect_leaf {
                format!("(deny network-outbound (path \"{e}\"))")
            } else {
                format!("(deny network-outbound (subpath \"{e}\"))")
            };

            let mut policy_caps = CapabilitySet::new();
            emit_macos_deny_rules_for_path(path, &mut policy_caps).expect("policy emitter");
            assert!(
                policy_caps.platform_rules().contains(&want),
                "policy emitter disagrees for {path:?}: {:?}",
                policy_caps.platform_rules()
            );

            let mut protected_caps = CapabilitySet::new();
            crate::protected_paths::emit_deny_rules_for_path(path, &mut protected_caps)
                .expect("protected_paths emitter");
            assert!(
                protected_caps.platform_rules().contains(&want),
                "protected_paths emitter disagrees for {path:?}: {:?}",
                protected_caps.platform_rules()
            );
        }

        // Source scan: no site may re-derive the leaf rule with `.is_file()`.
        let src = include_str!("policy.rs");
        for name in ["fn apply_deny_overrides", "fn add_deny_access_rules"] {
            let start = src.find(name).expect("function present");
            let body_len = src[start..].find("\n}\n").expect("function end");
            let body = &src[start..start + body_len];
            assert!(
                !body.contains(".is_file()"),
                "{name} must use is_deny_leaf, not is_file()"
            );
        }
    }

    /// Production passes canonical bypass paths (see `apply_deny_overrides`).
    fn canon(p: &Path) -> PathBuf {
        p.canonicalize().expect("canonicalize")
    }

    fn user_socket_cap(path: &Path, mode: nono::UnixSocketMode) -> UnixSocketCapability {
        UnixSocketCapability::new_file(path, mode).expect("socket cap")
    }

    #[test]
    fn socket_bypass_intersection_includes_covered_grant() {
        let dir = tempfile::tempdir().expect("tempdir");
        let sock = dir.path().join("agent.sock");
        std::fs::write(&sock, b"").expect("stand-in socket file");
        let mut caps = CapabilitySet::new();
        caps.add_unix_socket(user_socket_cap(&sock, nono::UnixSocketMode::Connect));

        let by_file = socket_bypass_intersection(&caps, &[canon(&sock)]);
        assert_eq!(by_file.len(), 1, "bypass on the socket itself");
        let by_dir = socket_bypass_intersection(&caps, &[canon(dir.path())]);
        assert_eq!(by_dir.len(), 1, "bypass on the containing directory");
    }
    #[test]
    fn socket_bypass_intersection_excludes_unrelated_bypass() {
        let dir = tempfile::tempdir().expect("tempdir");
        let other = tempfile::tempdir().expect("other tempdir");
        let sock = dir.path().join("agent.sock");
        let sock_other = other.path().join("other.sock");
        std::fs::write(&sock, b"").expect("stand-in socket file");
        std::fs::write(&sock_other, b"").expect("stand-in socket file");
        let mut caps = CapabilitySet::new();
        caps.add_unix_socket(user_socket_cap(&sock, nono::UnixSocketMode::Connect));
        let overlapping = user_socket_cap(&sock_other, nono::UnixSocketMode::Connect);
        let overlapping_resolved = overlapping.resolved.clone();
        caps.add_unix_socket(overlapping);

        // Positive control: only the grant under the bypassed directory is
        // returned, so an always-empty implementation cannot pass.
        let result = socket_bypass_intersection(&caps, &[canon(other.path())]);
        assert_eq!(result.len(), 1, "exactly the overlapping grant: {result:?}");
        assert_eq!(result[0].resolved, overlapping_resolved);
    }

    #[test]
    fn socket_bypass_intersection_excludes_group_sourced_grant() {
        let dir = tempfile::tempdir().expect("tempdir");
        let user_sock = dir.path().join("user.sock");
        let group_sock = dir.path().join("group.sock");
        std::fs::write(&user_sock, b"").expect("stand-in socket file");
        std::fs::write(&group_sock, b"").expect("stand-in socket file");
        let user_cap = user_socket_cap(&user_sock, nono::UnixSocketMode::Connect);
        let user_resolved = user_cap.resolved.clone();
        let mut group_cap = user_socket_cap(&group_sock, nono::UnixSocketMode::Connect);
        group_cap.source = CapabilitySource::Group("some_group".to_string());
        let mut caps = CapabilitySet::new();
        caps.add_unix_socket(user_cap);
        caps.add_unix_socket(group_cap);

        // Both grants sit under the bypassed directory; only the user-intent
        // one may be returned.
        let result = socket_bypass_intersection(&caps, &[canon(dir.path())]);
        assert_eq!(result.len(), 1, "group-sourced grant excluded: {result:?}");
        assert_eq!(result[0].resolved, user_resolved);
    }
    #[test]
    fn socket_bypass_intersection_bind_rule_only_for_connect_bind() {
        let dir = tempfile::tempdir().expect("tempdir");
        let connect = dir.path().join("connect.sock");
        let bind = dir.path().join("bind.sock");
        std::fs::write(&connect, b"").expect("stand-in");
        std::fs::write(&bind, b"").expect("stand-in");
        let mut caps = CapabilitySet::new();
        caps.add_unix_socket(user_socket_cap(&connect, nono::UnixSocketMode::Connect));
        caps.add_unix_socket(user_socket_cap(&bind, nono::UnixSocketMode::ConnectBind));

        emit_macos_socket_bypass_rules(&mut caps, &[canon(&connect), canon(&bind)])
            .expect("emit bypass");
        let rules = caps.platform_rules().to_vec();

        let ec = escaped(&user_socket_cap(&connect, nono::UnixSocketMode::Connect).resolved);
        let eb = escaped(&user_socket_cap(&bind, nono::UnixSocketMode::Connect).resolved);
        assert!(rules.contains(&format!("(allow network-outbound (path \"{ec}\"))")));
        assert!(rules.contains(&format!("(allow network-outbound (path \"{eb}\"))")));
        assert!(rules.contains(&format!("(allow network-bind (path \"{eb}\"))")));
        assert!(
            !rules.contains(&format!("(allow network-bind (path \"{ec}\"))")),
            "Connect scope must not gain bind: {rules:?}"
        );
    }

    #[test]
    fn socket_bypass_dir_children_uses_escaped_regex() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut caps = CapabilitySet::new();
        caps.add_unix_socket(
            UnixSocketCapability::new_dir(dir.path(), nono::UnixSocketMode::Connect)
                .expect("dir cap"),
        );
        emit_macos_socket_bypass_rules(&mut caps, &[canon(dir.path())]).expect("emit bypass");
        let rules = caps.platform_rules().to_vec();
        assert!(
            rules
                .iter()
                .any(|r| r.starts_with("(allow network-outbound (regex #\"^")
                    && r.ends_with("/[^/]+$\"))")),
            "children grant must re-allow via a regex: {rules:?}"
        );
    }

    /// Shared escaper corpus (mirrored in `nono` `seatbelt_rules::tests`).
    const ESCAPER_CORPUS: &[&str] = &[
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
    fn escape_seatbelt_regex_corpus() {
        for input in ESCAPER_CORPUS {
            let out = escape_seatbelt_regex_path(input).expect("corpus input escapes");
            assert!(
                !has_unescaped_quote(&out),
                "unescaped quote in {out:?} for input {input:?}"
            );
        }
        for (input, name) in [
            ("/tmp/a\nb", "0x0A"),
            ("/tmp/a\rb", "0x0D"),
            ("/tmp/a\0b", "0x00"),
        ] {
            let err = escape_seatbelt_regex_path(input).expect_err("control char rejected");
            assert!(err.to_string().contains(name), "must name the char: {err}");
            assert!(
                err.to_string().contains("/tmp/a"),
                "must name the entry: {err}"
            );
        }
        assert_eq!(
            escape_seatbelt_regex_path("/Users/me/.claude.json").expect("escapes"),
            "/Users/me/\\.claude\\.json"
        );
        assert_eq!(
            escape_seatbelt_regex_path("/usr/local/bin").expect("escapes"),
            "/usr/local/bin"
        );
    }

    /// Test-local model of the temp-name regex
    /// `^<base>\.tmp\.[0-9]+\.[0-9a-f]+$` (no `regex` dev-dependency exists).
    fn temp_name_matches(base: &str, candidate: &str) -> bool {
        let Some(rest) = candidate.strip_prefix(base) else {
            return false;
        };
        let Some(rest) = rest.strip_prefix(".tmp.") else {
            return false;
        };
        let Some((pid, suffix)) = rest.split_once('.') else {
            return false;
        };
        !pid.is_empty()
            && pid.chars().all(|c| c.is_ascii_digit())
            && !suffix.is_empty()
            && suffix
                .chars()
                .all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c))
    }

    #[test]
    fn atomic_temp_write_rule_matches_hex_suffix() {
        let rule = atomic_temp_write_rule("/Users/me/.claude.json").expect("rule");
        assert!(rule.contains("file-write*"), "{rule}");
        assert!(rule.contains("file-read-metadata"), "{rule}");
        assert!(rule.contains("regex #\""), "{rule}");
        assert!(rule.contains(r"\.tmp\.[0-9]+\.[0-9a-f]+$"), "{rule}");
        let base = "/Users/me/.claude.json";
        assert!(temp_name_matches(
            base,
            "/Users/me/.claude.json.tmp.10121.9d049ca368db"
        ));
        assert!(temp_name_matches("f", "f.tmp.1.2"));
        assert!(!temp_name_matches("f", "f.tmp.1.zz"));
        assert!(!temp_name_matches("f", "f.tmp.1."));
        assert!(!temp_name_matches("f", "f.tmpx.1.2"));
    }

    #[test]
    fn atomic_temp_write_rule_escapes_quote_and_rejects_control() {
        let rule = atomic_temp_write_rule("/tmp/a\"b").expect("rule");
        assert!(rule.contains("a\\\"b"), "{rule}");
        assert!(atomic_temp_write_rule("/tmp/a\nb").is_err());
    }

    #[test]
    fn atomic_temp_unlink_rule_covers_temp_names() {
        let rule = atomic_temp_unlink_rule("/Users/me/.claude.json").expect("rule");
        assert!(
            rule.starts_with("(allow file-write-unlink (regex #\"^"),
            "{rule}"
        );
        assert!(rule.contains(r"\.tmp\.[0-9]+\.[0-9a-f]+$"), "{rule}");
        let quoted = atomic_temp_unlink_rule("/tmp/a\"b").expect("rule");
        assert!(quoted.contains("a\\\"b"), "{quoted}");
        assert!(atomic_temp_unlink_rule("/tmp/a\nb").is_err());
        assert!(atomic_temp_unlink_rule("/tmp/a\0b").is_err());
    }

    // Shared table: identical cases are asserted in `nono`
    // `sandbox::seatbelt_rules::tests::keychain_predicate_table_matches_expectations`.
    #[test]
    fn keychain_exception_predicate_agrees_with_lib() {
        use nono::CapabilitySource as S;
        let db_str = "/Users/x/Library/Keychains/login.keychain-db";
        let db = Path::new(db_str);
        let mk = |p: &str, is_file: bool, source: S| FsCapability {
            original: PathBuf::from(p),
            resolved: PathBuf::from(p),
            access: AccessMode::Read,
            is_file,
            source,
        };
        let table = vec![
            (mk(db_str, true, S::User), true, "user exact file"),
            (mk(db_str, true, S::Profile), true, "profile exact file"),
            (
                mk(db_str, true, S::Group("claude_code_macos".into())),
                false,
                "group exact file",
            ),
            (
                mk("/Users/x/Library/Keychains", false, S::User),
                true,
                "user directory ancestor",
            ),
            (
                mk("/Users/x/Library/Keychains", false, S::Group("g".into())),
                false,
                "group directory ancestor",
            ),
            (
                mk("/Users/x/Library/Keychains", false, S::System),
                false,
                "system dir",
            ),
            (
                mk("/Users/x/Library/KeychainsEvil", false, S::User),
                false,
                "sibling with shared string prefix",
            ),
            (
                mk(
                    "/Users/x/Library/Keychains/other.keychain-db",
                    true,
                    S::User,
                ),
                false,
                "different file",
            ),
        ];
        for (cap, expected, name) in table {
            assert_eq!(
                keychain_exception_cap_matches(&cap, db),
                expected,
                "case: {name}"
            );
        }
    }

    /// A directory grant whose text is a string prefix of the DB path but not a
    /// path ancestor must not count (perturbation gap for row 20d).
    #[test]
    fn keychain_exception_string_prefix_directory_is_not_an_ancestor() {
        let db = Path::new("/Users/x/Library/Keychains/login.keychain-db");
        let cap = FsCapability {
            original: PathBuf::from("/Users/x/Library/Keychain"),
            resolved: PathBuf::from("/Users/x/Library/Keychain"),
            access: AccessMode::Read,
            is_file: false,
            source: nono::CapabilitySource::User,
        };
        assert!(db
            .to_string_lossy()
            .starts_with("/Users/x/Library/Keychain"));
        assert!(!keychain_exception_cap_matches(&cap, db));
    }

    #[test]
    fn keychain_sites_reference_is_user_intent() {
        let policy_full = include_str!("policy.rs");
        let policy_src = policy_full
            .split("\nmod tests {")
            .next()
            .expect("production slice");
        let start = policy_src
            .find("fn keychain_exception_cap_matches")
            .expect("cli predicate present");
        assert!(
            policy_src[start..(start + 900).min(policy_src.len())].contains("is_user_intent"),
            "CLI predicate must gate on is_user_intent"
        );
        let lib_src = include_str!("../../nono/src/sandbox/seatbelt_rules.rs");
        let start = lib_src
            .find("fn fs_cap_counts_as_explicit_keychain_access")
            .expect("lib predicate present");
        assert!(
            lib_src[start..(start + 900).min(lib_src.len())].contains("is_user_intent"),
            "lib predicate must gate on is_user_intent"
        );
        let macos_src = include_str!("../../nono/src/sandbox/macos.rs");
        let start = macos_src
            .find("fn has_explicit_keychain_db_access")
            .expect("macos site present");
        assert!(
            macos_src[start..(start + 1500).min(macos_src.len())]
                .contains("fs_cap_counts_as_explicit_keychain_access"),
            "macos.rs must call the shared predicate"
        );
        assert!(
            policy_src.contains("keychain_exception_cap_matches(cap"),
            "apply_macos_keychain_db_exception must call the CLI predicate"
        );
    }

    #[test]
    fn no_second_private_regex_escaper() {
        for src in [include_str!("policy.rs"), include_str!("capability_ext.rs")] {
            let prod = src.split("\nmod tests {").next().expect("production slice");
            assert_eq!(prod.matches("fn regex_escape_path").count(), 0);
        }
    }

    #[test]
    fn capability_ext_has_no_private_regex_escaper() {
        let src = include_str!("capability_ext.rs");
        assert!(
            !src.contains("fn regex_escape_path("),
            "capability_ext.rs must use policy::escape_seatbelt_regex_path (D-23)"
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn test_apply_deny_overrides_reopens_explicit_unix_socket() {
        let dir = tempfile::Builder::new()
            .prefix("nono-bypass-sock-")
            .tempdir_in("/tmp")
            .expect("tempdir in /tmp");
        let socket_path = dir.path().join("agent.sock");
        let _listener =
            std::os::unix::net::UnixListener::bind(&socket_path).expect("bind test socket");
        let canonical = socket_path.canonicalize().expect("canonicalize socket");
        let mut deny_paths = DenySet::from_parts(
            vec![dir.path().canonicalize().expect("canonicalize deny")],
            Vec::new(),
        );
        let mut caps = CapabilitySet::new();
        caps.add_fs(
            FsCapability::new_file(&socket_path, AccessMode::Read).expect("grant socket path"),
        );
        caps.add_unix_socket(
            UnixSocketCapability::new_file(&socket_path, nono::UnixSocketMode::Connect)
                .expect("grant socket connect"),
        );

        apply_deny_overrides(
            std::slice::from_ref(&socket_path),
            &mut deny_paths,
            &mut caps,
        )
        .expect("apply socket bypass");

        let expected = format!(
            "(allow network-outbound (path \"{}\"))",
            canonical.display()
        );
        assert!(
            caps.platform_rules().iter().any(|rule| rule == &expected),
            "socket bypass must emit an exact network exception: {:?}",
            caps.platform_rules()
        );
    }

    // ------------------------------------------------------------------
    // WPATH-01 glob deny entries (126-02)
    // ------------------------------------------------------------------

    fn glob_deny_run(
        pattern: &str,
        max_entries: usize,
        max_depth: usize,
        windows: bool,
    ) -> Result<DenySet> {
        let mut caps = CapabilitySet::new();
        let mut deny = DenySet::default();
        add_deny_entry_inner(
            pattern,
            pattern,
            &mut caps,
            &mut deny,
            max_entries,
            max_depth,
            windows,
            &|dir| std::fs::read_dir(dir),
        )?;
        Ok(deny)
    }

    fn glob_deny_default(pattern: &str) -> Result<DenySet> {
        glob_deny_run(
            pattern,
            GLOB_DENY_MAX_ENTRIES,
            GLOB_DENY_MAX_DEPTH,
            cfg!(target_os = "windows"),
        )
    }

    fn glob_deny_fixture() -> (tempfile::TempDir, PathBuf) {
        let tmp = tempfile::tempdir().expect("tempdir");
        let secrets = tmp.path().join("secrets");
        std::fs::create_dir(&secrets).expect("mkdir");
        for name in ["a.key", "b.key", "c.txt"] {
            std::fs::write(secrets.join(name), b"x").expect("write");
        }
        let canonical = secrets.canonicalize().expect("canonicalize");
        (tmp, canonical)
    }

    fn glob_deny_has(deny: &DenySet, p: &Path) -> bool {
        deny.paths().iter().any(|d| nono::paths_eq(d, p))
    }

    #[test]
    fn glob_deny_expands_matches_and_records_root() {
        let (_tmp, secrets) = glob_deny_fixture();
        let pattern = format!("{}/*.key", secrets.display());
        let deny = glob_deny_default(&pattern).expect("expand");
        assert!(glob_deny_has(&deny, &secrets.join("a.key")));
        assert!(glob_deny_has(&deny, &secrets.join("b.key")));
        assert!(!glob_deny_has(&deny, &secrets.join("c.txt")));
        assert_eq!(deny.glob_roots().len(), 1);
        assert!(nono::paths_eq(&deny.glob_roots()[0].root, &secrets));
        assert!(deny.glob_roots()[0].pattern.ends_with("*.key"));
    }

    #[test]
    fn glob_deny_root_is_never_a_literal_path() {
        let (_tmp, secrets) = glob_deny_fixture();
        let pattern = format!("{}/*.key", secrets.display());
        let deny = glob_deny_default(&pattern).expect("expand");
        assert!(
            !glob_deny_has(&deny, &secrets),
            "root must not be pushed into the literal deny list: {:?}",
            deny.paths()
        );
    }

    #[test]
    fn glob_deny_star_does_not_cross_separator() {
        let (_tmp, secrets) = glob_deny_fixture();
        let sub = secrets.join("sub");
        std::fs::create_dir(&sub).expect("mkdir");
        std::fs::write(sub.join("d.key"), b"x").expect("write");
        let pattern = format!("{}/*.key", secrets.display());
        let deny = glob_deny_default(&pattern).expect("expand");
        assert!(!glob_deny_has(&deny, &sub.join("d.key")));
    }

    #[test]
    fn glob_deny_globstar_crosses_separator() {
        let (_tmp, secrets) = glob_deny_fixture();
        let sub = secrets.join("sub").join("deeper");
        std::fs::create_dir_all(&sub).expect("mkdir");
        std::fs::write(sub.join("d.key"), b"x").expect("write");
        let pattern = format!("{}/**/*.key", secrets.display());
        let deny = glob_deny_default(&pattern).expect("expand");
        assert!(glob_deny_has(&deny, &sub.join("d.key")));
    }

    #[test]
    fn glob_deny_windows_matching_is_case_insensitive() {
        let (_tmp, secrets) = glob_deny_fixture();
        let pattern = format!("{}/*.KEY", secrets.display());
        let deny = glob_deny_run(&pattern, 1000, 8, true).expect("expand");
        assert!(glob_deny_has(&deny, &secrets.join("a.key")));
        // Case-sensitive platforms flag stays off.
        let deny = glob_deny_run(&pattern, 1000, 8, false).expect("expand");
        assert!(!glob_deny_has(&deny, &secrets.join("a.key")));
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn glob_deny_windows_accepts_backslash_separators() {
        let (_tmp, secrets) = glob_deny_fixture();
        let pattern = format!("{}\\*.key", secrets.display());
        let deny = glob_deny_default(&pattern).expect("expand");
        assert!(glob_deny_has(&deny, &secrets.join("a.key")));
        assert_eq!(deny.glob_roots().len(), 1);
    }

    #[test]
    fn glob_deny_late_file_is_covered_by_root_not_paths() {
        let (_tmp, secrets) = glob_deny_fixture();
        let pattern = format!("{}/*.key", secrets.display());
        let deny = glob_deny_default(&pattern).expect("expand");
        let late = secrets.join("late.key");
        std::fs::write(&late, b"x").expect("write");
        assert!(!glob_deny_has(&deny, &late));
        assert!(deny.glob_roots()[0].matches(&late));
        assert!(!deny.glob_roots()[0].matches(&secrets.join("late.txt")));
    }

    /// `(literal refuses, glob refuses)` for one grant spelling in the
    /// spelling table: the literal deny of `canon_region` and the glob rooted
    /// at it. Relative spellings resolve against the process's current
    /// directory, so the table runs those rows in a child process.
    fn spelling_mirror_decide(canon_region: &Path, grant: &Path) -> (bool, bool) {
        let literal = DenySet::from_parts(vec![canon_region.to_path_buf()], Vec::new());
        let glob = DenySet::from_parts(
            Vec::new(),
            vec![GlobDenyRoot {
                pattern: format!("{}/*/secrets/*.key", canon_region.display()),
                root: canon_region.to_path_buf(),
                via_link: None,
            }],
        );
        let mut caps = CapabilitySet::new();
        caps.add_fs(
            nono::FsCapability::new_dir(grant, AccessMode::Read)
                .unwrap_or_else(|e| panic!("grant {grant:?}: {e}")),
        );
        (
            validate_deny_overlaps(&literal, &caps).is_err(),
            validate_deny_overlaps(&glob, &caps).is_err(),
        )
    }

    const SPELLING_CHILD_TEST: &str = "policy::tests::spelling_class_relative_row_child";
    const SPELLING_CHILD_REGION: &str = "NONO_TEST_SPELLING_REGION";
    const SPELLING_CHILD_GRANT: &str = "NONO_TEST_SPELLING_GRANT";

    /// R4 WR-07: run one relative-spelling row of the spelling table in a
    /// child test process started in `cwd`, so this process never changes
    /// its (process-global) working directory.
    fn spelling_row_in_subprocess(canon_region: &Path, grant: &Path, cwd: &Path) -> (bool, bool) {
        let exe = std::env::current_exe().expect("test binary");
        let out = std::process::Command::new(exe)
            .args([
                "--exact",
                SPELLING_CHILD_TEST,
                "--ignored",
                "--nocapture",
                "--test-threads=1",
            ])
            .env(SPELLING_CHILD_REGION, canon_region)
            .env(SPELLING_CHILD_GRANT, grant)
            .current_dir(cwd)
            .output()
            .expect("run child test");
        let stdout = String::from_utf8_lossy(&out.stdout);
        let line = stdout
            .lines()
            .find_map(|l| l.split("SPELLING_ROW ").nth(1))
            .unwrap_or_else(|| {
                panic!(
                    "child test reported no row for {grant:?}: {:?}\nstdout: {stdout}\nstderr: {}",
                    out.status,
                    String::from_utf8_lossy(&out.stderr)
                )
            });
        (line.contains("literal=true"), line.contains("glob=true"))
    }

    /// The child half of [`spelling_row_in_subprocess`]: ignored unless run
    /// by the table, which passes the row in the environment of a fresh
    /// process whose working directory is the row's.
    #[test]
    #[ignore = "run only as a child process of spelling_class_mirror_table_literal_equals_glob"]
    fn spelling_class_relative_row_child() {
        let (Some(region), Some(grant)) = (
            std::env::var_os(SPELLING_CHILD_REGION),
            std::env::var_os(SPELLING_CHILD_GRANT),
        ) else {
            return;
        };
        let (lit, glb) = spelling_mirror_decide(Path::new(&region), Path::new(&grant));
        println!("SPELLING_ROW literal={lit} glob={glb}");
    }

    /// The 8.3 short form of `path`, or `None` if the volume made none.
    #[cfg(windows)]
    fn wr02_short_path(path: &Path) -> Option<PathBuf> {
        use std::ffi::OsString;
        use std::os::windows::ffi::{OsStrExt, OsStringExt};
        use windows_sys::Win32::Storage::FileSystem::GetShortPathNameW;
        let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
        let mut buf = vec![0u16; 1024];
        // SAFETY: `wide` is NUL-terminated, `buf` holds 1024 u16s.
        let n = unsafe { GetShortPathNameW(wide.as_ptr(), buf.as_mut_ptr(), 1024) };
        let n = usize::try_from(n).ok()?;
        if n == 0 || n >= buf.len() {
            return None;
        }
        buf.truncate(n);
        Some(PathBuf::from(OsString::from_wide(&buf)))
    }

    /// The loopback UNC spellings of a local drive path (R4 CR-01):
    /// `\\localhost\X$\...`, `\\127.0.0.1\X$\...`, `\\?\UNC\localhost\X$\...`,
    /// paired with `labels` in that order.
    #[cfg(windows)]
    fn cr01_unc_spellings(path: &Path, labels: [&'static str; 3]) -> Vec<(&'static str, PathBuf)> {
        use std::path::{Component, Prefix};
        let mut comps = path.components();
        let letter = match comps.next() {
            Some(Component::Prefix(p)) => match p.kind() {
                Prefix::Disk(l) | Prefix::VerbatimDisk(l) => char::from(l),
                _ => return Vec::new(),
            },
            _ => return Vec::new(),
        };
        let rest: PathBuf = comps
            .filter(|c| matches!(c, Component::Normal(_)))
            .collect();
        let shares = [
            format!(r"\\localhost\{letter}$"),
            format!(r"\\127.0.0.1\{letter}$"),
            format!(r"\\?\UNC\localhost\{letter}$"),
        ];
        labels
            .into_iter()
            .zip(shares)
            .map(|(label, share)| (label, PathBuf::from(format!(r"{share}\{}", rest.display()))))
            .collect()
    }

    /// R3 WR-02: the R2 WR-01 tests only ever spelled a grant as an
    /// absolute, canonical, `..`-free path, so CR-01/02/03 all passed them.
    /// This table varies the SPELLING of one grant that reaches the deny
    /// region `ProjectLongName` through the link `ProjectLongName/app ->
    /// other/app`, and asserts the classification rule is the same for the
    /// literal deny of the region and for the glob rooted at it:
    /// literal == glob == REFUSES, for every spelling the OS accepts.
    /// Negative rows (a grant reaching nothing in the region) must be
    /// accepted by both. 8.3 and relative-symlink rows are skipped with a
    /// message when the host cannot create them.
    #[test]
    fn spelling_class_mirror_table_literal_equals_glob() {
        // A long (8.3-eligible), non-ASCII region name.
        const REGION: &str = "ProjectLongName\u{d6}";
        let tmp = tempfile::tempdir().expect("tempdir");
        let raw_root = tmp.path().to_path_buf();
        let canon_root = raw_root.canonicalize().expect("canonicalize");
        let region = raw_root.join(REGION);
        let other_app = raw_root.join("other").join("app");
        let unrelated = raw_root.join("other").join("unrelated");
        let deep = raw_root.join("elsewhere").join("deep");
        let outside = raw_root.join("outside");
        for d in [
            &region,
            &other_app.join("secrets"),
            &unrelated,
            &deep,
            &outside,
        ] {
            std::fs::create_dir_all(d).expect("mkdir");
        }
        cr04_dir_link(&region.join("app"), &other_app);
        cr04_dir_link(&outside.join("x"), &deep);
        cr04_dir_link(&outside.join("away"), &unrelated);

        let canon_region = canon_root.join(REGION);
        let refuses = cfg!(any(target_os = "linux", target_os = "windows"));

        // (label, grant spelling, cwd for a relative spelling, expected)
        let mut rows: Vec<(&str, PathBuf, Option<PathBuf>, bool)> = vec![
            ("canonical", canon_region.join("app"), None, refuses),
            ("non-canonical", region.join("app"), None, refuses),
            (
                "relative",
                PathBuf::from("app"),
                Some(region.clone()),
                refuses,
            ),
            (
                "dot-relative",
                Path::new(".").join("app"),
                Some(region.clone()),
                refuses,
            ),
            (
                "parent-relative",
                Path::new("..").join(REGION).join("app"),
                Some(outside.clone()),
                refuses,
            ),
            (
                "dot-dot through a link",
                outside
                    .join("x")
                    .join("..")
                    .join("..")
                    .join(REGION)
                    .join("app"),
                None,
                refuses,
            ),
            (
                "dot-dot after the hop",
                region.join("app").join("..").join("app"),
                None,
                refuses,
            ),
            ("negative: link outside", outside.join("away"), None, false),
            ("negative: unrelated", unrelated.clone(), None, false),
        ];
        #[cfg(windows)]
        {
            rows.push((
                "case variant",
                PathBuf::from(region.join("app").to_string_lossy().to_uppercase()),
                None,
                refuses,
            ));
            // `Ö` -> `ö`: a case difference `eq_ignore_ascii_case` does not fold.
            rows.push((
                "non-ASCII case variant",
                raw_root.join("projectlongname\u{f6}").join("APP"),
                None,
                refuses,
            ));
            match wr02_short_path(&region.join("app"))
                .filter(|s| !s.to_string_lossy().contains("ProjectLongName"))
            {
                Some(short) => rows.push(("8.3 short name", short, None, refuses)),
                None => eprintln!("SKIP 8.3 row: the volume made no short name for the region"),
            }
            // R4 CR-01: loopback UNC aliases of the region and of the hop.
            // They need the admin shares; a host without them skips loudly.
            let unc_rows = cr01_unc_spellings(
                &region,
                [
                    "UNC localhost region",
                    "UNC 127.0.0.1 region",
                    "verbatim UNC region",
                ],
            )
            .into_iter()
            .chain(cr01_unc_spellings(
                &region.join("app"),
                ["UNC localhost hop", "UNC 127.0.0.1 hop", "verbatim UNC hop"],
            ));
            for (label, unc) in unc_rows {
                if unc.exists() {
                    rows.push((label, unc, None, refuses));
                } else {
                    eprintln!("SKIP {label} row: {unc:?} is unreachable (no admin share)");
                }
            }
            // A local link whose target is a loopback UNC alias of the region.
            if let Some((_, unc_region)) =
                cr01_unc_spellings(&region, ["", "", ""]).into_iter().next()
            {
                match std::os::windows::fs::symlink_dir(&unc_region, outside.join("unc_link")) {
                    Ok(()) if outside.join("unc_link").exists() => {
                        rows.push((
                            "local link to UNC alias",
                            outside.join("unc_link"),
                            None,
                            refuses,
                        ));
                    }
                    Ok(()) => eprintln!("SKIP local-link-to-UNC row: target unreachable"),
                    Err(e) => eprintln!("SKIP local-link-to-UNC row: cannot create symlink: {e}"),
                }
            }
        }
        let relative_target = Path::new("..").join(REGION).join("app");
        #[cfg(unix)]
        let made = std::os::unix::fs::symlink(&relative_target, outside.join("l1"));
        #[cfg(windows)]
        let made = std::os::windows::fs::symlink_dir(&relative_target, outside.join("l1"));
        match made {
            Ok(()) => rows.push(("relative link target", outside.join("l1"), None, refuses)),
            Err(e) => eprintln!("SKIP relative-link-target row: cannot create symlink: {e}"),
        }

        // Every row is evaluated before asserting, so one run reports every
        // spelling class that diverges.
        let mut failures = Vec::new();
        for (label, grant, cwd, expected) in rows {
            // R4 WR-07: a relative row runs in a child process started in its
            // directory; this process's working directory is never changed.
            let (lit, glb) = match &cwd {
                Some(dir) => spelling_row_in_subprocess(&canon_region, &grant, dir),
                None => spelling_mirror_decide(&canon_region, &grant),
            };
            if lit != expected || glb != expected {
                failures.push(format!(
                    "{label} ({grant:?}): literal={lit} glob={glb} expected={expected}"
                ));
            }
        }
        assert!(
            failures.is_empty(),
            "spelling classes diverged:
{}",
            failures.join(
                "
"
            )
        );
    }

    /// Directory link for the CR-04 tests: junction on Windows, symlink
    /// elsewhere.
    fn cr04_dir_link(link: &Path, target: &Path) {
        #[cfg(windows)]
        {
            let out = std::process::Command::new("cmd")
                .arg("/C")
                .arg("mklink")
                .arg("/J")
                .arg(link)
                .arg(target)
                .output()
                .expect("run mklink");
            assert!(out.status.success(), "mklink /J failed: {out:?}");
        }
        #[cfg(not(windows))]
        std::os::unix::fs::symlink(target, link).expect("symlink");
    }

    /// R4 CR-01: a link under a glob root whose target is a loopback UNC
    /// alias would derive a root no local grant can be compared with; the
    /// expansion refuses instead.
    #[cfg(windows)]
    #[test]
    fn glob_deny_link_to_unc_alias_refuses() {
        let (_t, _root, proj, app) = cr04_fixture();
        let Some((_, unc_app)) = cr01_unc_spellings(&app, ["", "", ""]).into_iter().next() else {
            panic!("fixture is not on a drive path: {app:?}");
        };
        if !unc_app.exists() {
            eprintln!("SKIP: {unc_app:?} is unreachable (no admin share)");
            return;
        }
        if let Err(e) = std::os::windows::fs::symlink_dir(&unc_app, proj.join("unc")) {
            eprintln!("SKIP: cannot create symlink: {e}");
            return;
        }
        let pattern = format!("{}/*/secrets/*.key", proj.display());
        let err = glob_deny_default(&pattern).expect_err("a link to a UNC alias must refuse");
        assert!(err.to_string().contains("UNC or device"), "{err}");
    }

    /// `(tmp, canonical root, proj, other/app)` with `proj/app -> other/app`
    /// and an existing `other/app/secrets/a.key`.
    fn cr04_fixture() -> (tempfile::TempDir, PathBuf, PathBuf, PathBuf) {
        let tmp = tempfile::tempdir().expect("tempdir");
        let root = tmp.path().canonicalize().expect("canonicalize");
        let proj = root.join("proj");
        let app = root.join("other").join("app");
        std::fs::create_dir_all(&proj).expect("mkdir");
        std::fs::create_dir_all(app.join("secrets")).expect("mkdir");
        std::fs::create_dir_all(app.join("src")).expect("mkdir");
        std::fs::write(app.join("secrets").join("a.key"), b"x").expect("write");
        cr04_dir_link(&proj.join("app"), &app);
        (tmp, root, proj, app)
    }

    fn cr04_refuses(deny: &DenySet, grant: &Path) -> bool {
        let mut caps = CapabilitySet::new();
        caps.add_fs(nono::FsCapability::new_dir(grant, AccessMode::Read).expect("grant"));
        crate::deny_model::validate_deny_overlaps(deny, &caps).is_err()
    }

    /// R4 IN-03: `bypass_protection` of the glob's root (or of the link
    /// under it) also lifts the CR-04 rule derived through that link and the
    /// literal deny of its existing match at the link target. An unrelated
    /// bypass lifts nothing, and the same path denied by an explicit entry
    /// stays denied. On macOS the derived literal keeps its Seatbelt rule,
    /// so it stays in the set (fail closed).
    #[test]
    fn bypass_lifts_link_derived_glob_denies() {
        let (_tmp, root, proj, app) = cr04_fixture();
        let pattern = format!("{}/*/secrets/*.key", proj.display());
        let key = app.join("secrets").join("a.key");
        let unrelated = root.join("unrelated");
        std::fs::create_dir_all(&unrelated).expect("mkdir");
        let lifts_literals = !cfg!(target_os = "macos");
        let bypass = |deny: &mut DenySet, path: &Path| {
            let mut caps = CapabilitySet::new();
            caps.add_fs(nono::FsCapability::new_dir(path, AccessMode::Read).expect("grant"));
            apply_deny_overrides(&[path.to_path_buf()], deny, &mut caps).expect("bypass");
        };

        for bypassed in [proj.clone(), proj.join("app")] {
            let mut deny = glob_deny_default(&pattern).expect("expand");
            assert!(glob_deny_has(&deny, &key), "{:?}", deny.paths());
            bypass(&mut deny, &bypassed);
            assert!(
                deny.glob_roots().iter().all(|g| g.via_link.is_none()),
                "{bypassed:?}: derived root not lifted: {:?}",
                deny.glob_roots()
            );
            assert_eq!(
                glob_deny_has(&deny, &key),
                !lifts_literals,
                "{bypassed:?}: derived literal: {:?}",
                deny.paths()
            );
        }

        let mut deny = glob_deny_default(&pattern).expect("expand");
        bypass(&mut deny, &unrelated);
        assert!(deny.glob_roots().iter().any(|g| g.via_link.is_some()));
        assert!(glob_deny_has(&deny, &key));

        let mut deny = glob_deny_default(&pattern).expect("expand");
        add_deny_access_rules(
            &key.to_string_lossy(),
            &mut CapabilitySet::new(),
            deny.paths_mut(),
        )
        .expect("explicit");
        bypass(&mut deny, &proj);
        assert!(
            glob_deny_has(&deny, &key),
            "an explicit deny of the same path must survive: {:?}",
            deny.paths()
        );
    }

    /// R3 CR-04 (the review's repro): `proj/app -> other/app` with the glob
    /// `proj/*/secrets/*.key`. A grant of the link TARGET `other/app` crosses
    /// no hop and resolves outside the root, yet `proj/app/secrets/a.key`
    /// is reachable through it. The literal deny of the same file refuses
    /// that grant; the glob must refuse it too. The existing match through
    /// the link is denied literally, and the link's target becomes a derived
    /// glob root naming the link.
    #[test]
    fn glob_deny_extends_through_dir_link_under_root() {
        let (_tmp, root, proj, app) = cr04_fixture();
        let pattern = format!("{}/*/secrets/*.key", proj.display());
        let deny = glob_deny_default(&pattern).expect("expand");
        assert!(
            glob_deny_has(&deny, &app.join("secrets").join("a.key")),
            "existing match through the link must be denied: {:?}",
            deny.paths()
        );
        let derived: Vec<_> = deny
            .glob_roots()
            .iter()
            .filter(|g| g.via_link.is_some())
            .collect();
        assert_eq!(derived.len(), 1, "{:?}", deny.glob_roots());
        assert!(
            nono::paths_eq(
                derived[0].via_link.as_deref().expect("link"),
                &proj.join("app")
            ),
            "{derived:?}"
        );
        // A derived root's rule is consistent with its own pattern.
        assert!(derived[0].matches(&app.join("secrets").join("late.key")));
        assert!(!derived[0].matches(&app.join("src").join("late.key")));

        // Literal mirror: the literal deny of the same file refuses the
        // same grant; the glob agrees.
        let mut literal = DenySet::default();
        add_deny_access_rules(
            &proj
                .join("app")
                .join("secrets")
                .join("a.key")
                .to_string_lossy(),
            &mut CapabilitySet::new(),
            literal.paths_mut(),
        )
        .expect("literal");
        let refuses = cfg!(any(target_os = "linux", target_os = "windows"));
        for grant in [app.clone(), app.join("secrets"), root.join("other")] {
            assert_eq!(cr04_refuses(&deny, &grant), refuses, "glob {grant:?}");
            assert_eq!(cr04_refuses(&literal, &grant), refuses, "literal {grant:?}");
        }
        // A sibling of the target that cannot expose a match still runs.
        std::fs::create_dir_all(root.join("other").join("unrelated")).expect("mkdir");
        assert!(!cr04_refuses(&deny, &root.join("other").join("unrelated")));
    }

    /// R3 CR-04: a link whose name cannot lead to a match is not extended,
    /// a link whose target is a file is not extended, links found under a
    /// derived root are followed, `**` patterns extend through links at any
    /// depth, and the rest of a pattern that is literal is denied literally.
    #[test]
    fn glob_deny_link_extension_rules() {
        let (_tmp, root, proj, app) = cr04_fixture();
        let refuses = cfg!(any(target_os = "linux", target_os = "windows"));

        // `node` does not match `*.d`: no derived root, the target runs.
        let node = root.join("node");
        std::fs::create_dir_all(&node).expect("mkdir");
        cr04_dir_link(&proj.join("node"), &node);
        let deny =
            glob_deny_default(&format!("{}/*.d/secrets/*.key", proj.display())).expect("expand");
        assert!(deny.glob_roots().iter().all(|g| g.via_link.is_none()));
        assert!(!cr04_refuses(&deny, &node));

        // Nested: other/app/inner -> far/inner, pattern proj/*/inner/*.key.
        let far = root.join("far").join("inner");
        std::fs::create_dir_all(&far).expect("mkdir");
        cr04_dir_link(&app.join("inner"), &far);
        let deny = glob_deny_default(&format!("{}/*/inner/*.key", proj.display())).expect("expand");
        assert_eq!(cr04_refuses(&deny, &far), refuses, "nested link target");

        // `**` extends through a link at any depth.
        let deny = glob_deny_default(&format!("{}/**/*.key", proj.display())).expect("expand");
        assert!(glob_deny_has(&deny, &app.join("secrets").join("a.key")));
        assert_eq!(cr04_refuses(&deny, &app.join("src")), refuses, "globstar");

        // Literal rest: `proj/*/secrets` names other/app/secrets literally.
        let deny = glob_deny_default(&format!("{}/*/secrets", proj.display())).expect("expand");
        assert!(
            glob_deny_has(&deny, &app.join("secrets")),
            "{:?}",
            deny.paths()
        );
    }

    /// R3 CR-04: a link cycle under a `**` root terminates, and more derived
    /// roots than the hop cap refuse instead of being truncated.
    #[test]
    fn glob_deny_link_extension_is_bounded() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let root = tmp.path().canonicalize().expect("canonicalize");
        let proj = root.join("proj");
        std::fs::create_dir_all(&proj).expect("mkdir");
        cr04_dir_link(&proj.join("loop"), &proj);
        glob_deny_default(&format!("{}/**/*.key", proj.display()))
            .expect("a cycle through the root terminates");

        let wide = root.join("wide");
        std::fs::create_dir_all(&wide).expect("mkdir");
        for i in 0..=nono::path::MAX_SYMLINK_HOPS {
            let target = root.join(format!("t{i}"));
            std::fs::create_dir_all(&target).expect("mkdir");
            cr04_dir_link(&wide.join(format!("l{i}")), &target);
        }
        let err = glob_deny_default(&format!("{}/*/*.key", wide.display()))
            .expect_err("more derived roots than the cap must refuse");
        assert!(err.to_string().contains("directory links"), "{err}");
    }

    /// R4 WR-02: a pnpm-shaped workspace (more than the cap of links, each
    /// pointing back inside the same `**` root) expands without refusing,
    /// and a match reachable through those links is still denied at its real
    /// location. A link pointing outside the root is still extended.
    #[test]
    fn glob_deny_links_back_into_the_root_do_not_count_toward_the_cap() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let root = tmp.path().canonicalize().expect("canonicalize");
        let ws = root.join("ws");
        let nm = ws.join("node_modules");
        for i in 0..=nono::path::MAX_SYMLINK_HOPS {
            let real = nm
                .join(".pnpm")
                .join(format!("pkg{i}@1.0.0"))
                .join("node_modules")
                .join(format!("pkg{i}"));
            std::fs::create_dir_all(&real).expect("mkdir");
            cr04_dir_link(&nm.join(format!("pkg{i}")), &real);
        }
        let env0 = nm
            .join(".pnpm")
            .join("pkg0@1.0.0")
            .join("node_modules")
            .join("pkg0")
            .join(".env");
        std::fs::write(&env0, b"x").expect("write");
        let outside = root.join("outside");
        std::fs::create_dir_all(&outside).expect("mkdir");
        cr04_dir_link(&ws.join("ext"), &outside);

        let deny = glob_deny_default(&format!("{}/**/.env", ws.display()))
            .expect("links back into the root must not hit the cap");
        assert!(glob_deny_has(&deny, &env0), "real-location match denied");
        let derived: Vec<_> = deny
            .glob_roots()
            .iter()
            .filter(|g| g.via_link.is_some())
            .collect();
        assert_eq!(
            derived.len(),
            1,
            "only the outside link derives: {derived:?}"
        );
        assert!(nono::paths_eq(&derived[0].root, &outside), "{derived:?}");
        assert!(
            cr04_refuses(&deny, &outside),
            "grant of the outside target refuses"
        );
        assert!(
            cr04_refuses(&deny, env0.parent().expect("parent")),
            "grant of an in-root link target refuses"
        );
    }

    #[test]
    fn glob_deny_root_star_does_not_cross_separator() {
        let (_tmp, secrets) = glob_deny_fixture();
        let pattern = format!("{}/*.key", secrets.display());
        let deny = glob_deny_default(&pattern).expect("expand");
        let root = &deny.glob_roots()[0];
        assert!(root.matches(&secrets.join("late.key")));
        assert!(!root.matches(&secrets.join("sub").join("late.key")));
    }

    #[test]
    fn glob_deny_globstar_expansion_agrees_with_root_matcher() {
        let (_tmp, secrets) = glob_deny_fixture();
        let deep = secrets.join("sub").join("deeper");
        std::fs::create_dir_all(&deep).expect("mkdir");
        let pattern = format!("{}/**/*.key", secrets.display());
        let deny = glob_deny_default(&pattern).expect("expand");
        let root = &deny.glob_roots()[0];
        assert!(root.matches(&deep.join("late.key")));
        assert!(root.matches(&secrets.join("late.key")));
        assert!(!root.matches(&deep.join("late.txt")));
    }

    #[test]
    fn glob_deny_rejects_unsupported_metacharacters() {
        let (_tmp, secrets) = glob_deny_fixture();
        for bad in ["a?.key", "[ab].key", "{a,b}.key", "a].key"] {
            let pattern = format!("{}/*{bad}", secrets.display());
            assert!(glob_deny_default(&pattern).is_err(), "{pattern}");
        }
        let pattern = format!("{}/x[1]/*.key", secrets.display());
        assert!(glob_deny_default(&pattern).is_err(), "prefix metachar");
    }

    #[test]
    fn glob_deny_rejects_relative_pattern() {
        assert!(glob_deny_default("*.key").is_err());
        assert!(glob_deny_default("secrets/*.key").is_err());
    }

    #[test]
    fn glob_deny_entry_cap_refuses() {
        let (_tmp, secrets) = glob_deny_fixture();
        let pattern = format!("{}/*.key", secrets.display());
        let err = glob_deny_run(&pattern, 2, 8, cfg!(target_os = "windows"))
            .expect_err("3 entries exceed a cap of 2");
        assert!(err.to_string().contains("exceeded 2 entries"), "{err}");
    }

    #[test]
    fn glob_deny_depth_cap_refuses() {
        let (_tmp, secrets) = glob_deny_fixture();
        let deep = secrets.join("l1").join("l2").join("l3");
        std::fs::create_dir_all(&deep).expect("mkdir");
        let pattern = format!("{}/**/*.key", secrets.display());
        let err = glob_deny_run(&pattern, 1000, 2, cfg!(target_os = "windows"))
            .expect_err("depth exceeds cap");
        assert!(err.to_string().contains("depth"), "{err}");
        // A fixed-depth pattern that is deeper than the cap refuses upfront.
        let pattern = format!("{}/*/*/*/*.key", secrets.display());
        assert!(glob_deny_run(&pattern, 1000, 2, cfg!(target_os = "windows")).is_err());
    }

    #[test]
    fn glob_deny_io_error_refuses() {
        let (_tmp, secrets) = glob_deny_fixture();
        let sub = secrets.join("locked");
        std::fs::create_dir(&sub).expect("mkdir");
        let pattern = format!("{}/**/*.key", secrets.display());
        let mut caps = CapabilitySet::new();
        let mut deny = DenySet::default();
        let locked = sub.clone();
        let err = add_deny_entry_inner(
            &pattern,
            &pattern,
            &mut caps,
            &mut deny,
            1000,
            8,
            cfg!(target_os = "windows"),
            &|dir| {
                if dir == locked {
                    Err(std::io::Error::from(std::io::ErrorKind::PermissionDenied))
                } else {
                    std::fs::read_dir(dir)
                }
            },
        )
        .expect_err("an unreadable directory must refuse, not skip");
        assert!(err.to_string().contains("cannot read directory"), "{err}");
    }

    /// WR-01: a deny entry with '?' / '[' / '{' and no '*' is refused by the
    /// shared deny gate instead of becoming a literal that matches nothing.
    #[test]
    fn deny_entry_rejects_unsupported_meta_without_star() {
        let tmp = tempfile::tempdir().expect("tempdir");
        for bad in ["id_?sa", "id_[r]sa", "id_{a,b}"] {
            let entry = format!("{}/{bad}", tmp.path().display());
            let mut caps = CapabilitySet::new();
            let mut deny = DenySet::default();
            let err = add_deny_entry(&entry, &mut caps, &mut deny)
                .expect_err("unsupported glob syntax must refuse");
            assert!(err.to_string().contains("only '*' and '**'"), "{err}");
            assert!(deny.paths().is_empty(), "nothing may be pushed: {bad}");
        }
    }

    /// R2 WR-03: glob syntax is judged on the RAW entry only. An expansion
    /// (a working directory or env value) containing `[ ] { }` or `*` is
    /// literal path text: a literal raw entry stays literal and is accepted,
    /// and a glob raw entry keeps its expanded prefix as a literal root. A
    /// raw entry that itself uses `? [ ] { }` still refuses (fail closed).
    #[test]
    fn expanded_deny_entry_judges_glob_syntax_on_raw_only() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let base = tmp.path().canonicalize().expect("canonicalize");
        let workdir = base.join("proj [v2] {x}");
        let secrets = workdir.join("secrets");
        std::fs::create_dir_all(&secrets).expect("mkdir");
        std::fs::write(secrets.join("a.key"), b"x").expect("write");

        // Literal raw entry, bracketed expansion: accepted, literal path.
        let expanded = workdir.join(".env");
        let expanded = expanded.to_str().expect("utf-8");
        let mut caps = CapabilitySet::new();
        let mut deny = DenySet::default();
        add_expanded_deny_entry("$WORKDIR/.env", expanded, &mut caps, &mut deny)
            .expect("expanded brackets are literal text");
        assert!(
            deny.paths().iter().any(|p| p.to_str() == Some(expanded)),
            "{:?}",
            deny.paths()
        );
        assert!(
            deny.glob_roots().is_empty(),
            "a literal raw entry is not a glob"
        );

        // Glob raw entry under a bracketed expansion: accepted, the literal
        // prefix becomes the root and the existing match is denied.
        let pattern = format!("{}/*.key", secrets.display());
        let mut caps = CapabilitySet::new();
        let mut deny = DenySet::default();
        add_expanded_deny_entry("$WORKDIR/secrets/*.key", &pattern, &mut caps, &mut deny)
            .expect("expanded brackets in a glob prefix are literal text");
        assert_eq!(deny.glob_roots().len(), 1);
        assert!(nono::paths_eq(&deny.glob_roots()[0].root, &secrets));
        assert!(deny
            .paths()
            .iter()
            .any(|p| nono::paths_eq(p, &secrets.join("a.key"))));

        // A '*' that only comes from expansion does not make a literal raw
        // entry a glob.
        let starred = format!("{}/we*ird/.env", base.display());
        let mut caps = CapabilitySet::new();
        let mut deny = DenySet::default();
        add_expanded_deny_entry("$HOME/.env", &starred, &mut caps, &mut deny)
            .expect("expanded '*' is literal text");
        assert!(deny.glob_roots().is_empty());
        assert!(deny
            .paths()
            .iter()
            .any(|p| p.to_str() == Some(starred.as_str())));

        // Fail closed: '? [ ] { }' in the RAW entry still refuses, whatever
        // the expansion looks like.
        for raw in [
            "$WORKDIR/id_[r]sa",
            "$WORKDIR/id_?sa",
            "$WORKDIR/{a}",
            "$WORKDIR/x}",
        ] {
            let mut caps = CapabilitySet::new();
            let mut deny = DenySet::default();
            let err = add_expanded_deny_entry(raw, expanded, &mut caps, &mut deny)
                .expect_err("raw glob metacharacters must refuse");
            assert!(err.to_string().contains("only '*' and '**'"), "{err}");
            assert!(deny.paths().is_empty() && deny.glob_roots().is_empty());
        }
    }

    /// R3 WR-01: a glob entry's expansion may not add wildcards. A '*' from
    /// an expanded working directory (`a*b`) would otherwise move the root
    /// (`$WORKDIR/secrets/*.key` became root `/home/u` with remainder
    /// `a*b/secrets/*.key`), and one landing in the remainder would act as a
    /// wildcard. Both refuse with a message naming the expansion; expanded
    /// `[ ]` in the remainder refuses too. The entry's own '*' still works.
    #[test]
    fn glob_entry_expansion_adding_wildcards_refuses() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let base = tmp.path().canonicalize().expect("canonicalize");
        let base = base.display();
        for (raw, expanded) in [
            (
                "$WORKDIR/secrets/*.key",
                format!("{base}/a*b/secrets/*.key"),
            ),
            ("/x/*/$X", format!("{base}/x/*/b*")),
        ] {
            let mut caps = CapabilitySet::new();
            let mut deny = DenySet::default();
            let err = add_expanded_deny_entry(raw, &expanded, &mut caps, &mut deny)
                .expect_err("an expansion adding '*' must refuse");
            let msg = err.to_string();
            assert!(msg.contains("did not write"), "{raw}: {msg}");
            assert!(msg.contains("a*b") || msg.contains("b*"), "{raw}: {msg}");
            assert!(deny.paths().is_empty() && deny.glob_roots().is_empty());
        }
        // Expanded brackets in the wildcard remainder: refused, not compiled.
        let mut caps = CapabilitySet::new();
        let mut deny = DenySet::default();
        let err =
            add_expanded_deny_entry("/x/*/$X", &format!("{base}/x/*/[b]"), &mut caps, &mut deny)
                .expect_err("expanded brackets in the remainder must refuse");
        assert!(err.to_string().contains("only '*' and '**'"), "{err}");
        // The entry's own wildcard, with a star-free expansion, is a glob.
        let mut caps = CapabilitySet::new();
        let mut deny = DenySet::default();
        add_expanded_deny_entry(
            "$WORKDIR/secrets/*.key",
            &format!("{base}/plain/secrets/*.key"),
            &mut caps,
            &mut deny,
        )
        .expect("the entry's own '*' is a wildcard");
        assert_eq!(deny.glob_roots().len(), 1);
    }

    /// WR-01: the manifest syntax gate mirrors the profile-load rules.
    #[test]
    fn raw_path_entry_gate_mirrors_profile_rules() {
        for bad in ["/tmp/id_?sa", "/tmp/a[b]", "/tmp/{a}"] {
            assert!(validate_raw_path_entry("filesystem.deny", bad, true, false).is_err());
        }
        validate_raw_path_entry("filesystem.deny", "/tmp/*.key", true, false)
            .expect("star accepted in deny");
        validate_raw_path_entry("filesystem.deny", r"\\?\C:\Users\x\.ssh", true, true)
            .expect("verbatim prefix is not a wildcard");
        for bad in [r"C:\a\b.txt:ads", "C:foo", r"\\.\pipe\x", r"C:\PROGRA~1\x"] {
            let e = validate_raw_path_entry("filesystem.deny", bad, true, true)
                .expect_err("windows syntax rejected");
            assert!(e.to_string().contains("filesystem.deny"), "{e}");
        }
        for bad in ["/tmp/x*", "/tmp/x?", "/tmp/[x]"] {
            let e = validate_raw_path_entry("filesystem.grants", bad, false, false)
                .expect_err("grant glob rejected");
            assert!(e.to_string().contains("glob is deny-only"), "{e}");
        }
        validate_raw_path_entry("filesystem.grants", "/tmp/plain", false, false)
            .expect("plain grant accepted");
    }

    #[test]
    fn glob_deny_nonexistent_root_yields_no_matches_but_records_root() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let pattern = format!("{}/not-there/*.key", tmp.path().display());
        let deny = glob_deny_default(&pattern).expect("expand");
        assert!(deny.paths().is_empty());
        assert_eq!(deny.glob_roots().len(), 1);
    }

    #[test]
    fn glob_deny_literal_entry_is_unchanged() {
        let (_tmp, secrets) = glob_deny_fixture();
        let target = secrets.join("a.key");
        let deny = glob_deny_default(&target.to_string_lossy()).expect("literal");
        assert!(glob_deny_has(&deny, &target));
        assert!(deny.glob_roots().is_empty());
    }

    #[test]
    fn glob_deny_post_expansion_syntax_refused_on_windows() {
        for bad in [r"C:\x\a:ads", r"C:foo", r"\\.\pipe\x"] {
            let err = glob_deny_run(bad, 10, 2, true).expect_err(bad);
            assert!(err.to_string().contains("expands to"), "{bad}: {err}");
        }
        // Applies to glob entries too.
        assert!(glob_deny_run(r"C:\x\a:ads\*.key", 10, 2, true).is_err());
        // The 8.3 rule is NOT applied post-expansion.
        glob_deny_run(r"C:\PROGRA~1\nono-test-missing", 10, 2, true)
            .expect("short name accepted after expansion");
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn glob_deny_unc_unresolvable_root_refuses() {
        let err = glob_deny_run(r"\\127.0.0.1\nono-no-such-share-zz\*.key", 10, 2, true)
            .expect_err("unresolvable UNC root must refuse");
        assert!(err.to_string().contains("UNC root"), "{err}");
    }

    #[cfg(unix)]
    #[test]
    fn glob_deny_does_not_follow_links() {
        let (_tmp, secrets) = glob_deny_fixture();
        let outside = tempfile::tempdir().expect("tempdir");
        std::fs::write(outside.path().join("z.key"), b"x").expect("write");
        std::os::unix::fs::symlink(outside.path(), secrets.join("link")).expect("symlink");
        let pattern = format!("{}/**/*.key", secrets.display());
        let deny = glob_deny_default(&pattern).expect("expand");
        // The walk itself never follows the link (no match is reported under
        // the link spelling); R3 CR-04 instead extends the rule to the link's
        // canonical target, so `secrets/link/z.key` (a match) is denied at
        // its real location and the target is a derived glob root.
        let z = outside
            .path()
            .join("z.key")
            .canonicalize()
            .expect("canonicalize");
        assert!(!deny
            .paths()
            .iter()
            .any(|p| p.starts_with(&secrets.join("link"))));
        assert!(glob_deny_has(&deny, &z), "{:?}", deny.paths());
        assert!(deny
            .glob_roots()
            .iter()
            .any(|g| g.via_link.as_deref() == Some(secrets.join("link").as_path())));
    }

    // ---- plan 126.1-36 (R3-B-CR-01): template token classifier ----

    /// (input, names `substitute_vars` must look up, in order). The oracle is
    /// written by hand from the tokenization rules, independent of the code.
    const TEMPLATE_TOKEN_ROWS: &[(&str, &[&str])] = &[
        ("", &[]),
        ("plain/path", &[]),
        ("$HOME", &["HOME"]),
        ("$HOME/x", &["HOME"]),
        ("$HOMEX", &["HOMEX"]),
        ("$HOME_X", &["HOME_X"]),
        ("$home", &["home"]),
        ("$1", &["1"]),
        ("$1abc/x", &["1abc"]),
        ("$_x", &["_x"]),
        ("$$HOME", &["HOME"]),
        ("$$", &[]),
        ("a$", &[]),
        ("$", &[]),
        ("$ HOME", &[]),
        ("${HOME}", &[]),
        ("${HOME}/$WORKDIR", &["WORKDIR"]),
        ("pre$NAME/post", &["NAME"]),
        ("$A$B", &["A", "B"]),
        ("$A-$B", &["A", "B"]),
        ("$A.$B\\$C", &["A", "B", "C"]),
        ("%USERPROFILE%", &[]),
        ("%20", &[]),
        ("~/x", &[]),
        ("C:\\nono-probe\\$NONO_R3_X", &["NONO_R3_X"]),
        ("$NONO_USER_KEY", &["NONO_USER_KEY"]),
    ];

    #[test]
    fn template_tokens_tokenize_like_substitute_vars() {
        assert!(TEMPLATE_TOKEN_ROWS.len() >= 20, "table shrank");
        for (input, expected) in TEMPLATE_TOKEN_ROWS {
            // What substitute_vars itself passes to its lookup.
            let seen = std::cell::RefCell::new(Vec::<String>::new());
            let _ = substitute_vars(
                input,
                is_template_name_char,
                |name| -> std::result::Result<Option<String>, std::convert::Infallible> {
                    seen.borrow_mut().push(name.to_string());
                    Ok(None)
                },
            );
            let seen = seen.into_inner();
            assert_eq!(&seen, expected, "oracle vs substitute_vars: {input:?}");
            assert_eq!(
                &env_template_names(input),
                expected,
                "classifier names: {input:?}"
            );
            // No builtins: every bare name is reported, once per name.
            let bare = non_builtin_template_tokens(input, &[])
                .iter()
                .filter(|t| **t == TemplateToken::Bare)
                .count();
            assert_eq!(bare, expected.len(), "bare count: {input:?}");
        }
    }

    #[test]
    fn template_tokens_classes_and_builtin_exactness() {
        let b = &["HOME", "WORKDIR"];
        assert!(non_builtin_template_tokens("$HOME/x/$WORKDIR", b).is_empty());
        assert!(non_builtin_template_tokens("~/x", b).is_empty());
        assert!(non_builtin_template_tokens("%20/100%", b).is_empty());
        assert!(non_builtin_template_tokens("a$", b).is_empty());
        // Exact, case-sensitive.
        for s in ["$home", "$HOMEX", "$HOME_X", "$1", "$_x", "$NONO_USER_KEY"] {
            assert_eq!(
                non_builtin_template_tokens(s, b),
                vec![TemplateToken::Bare],
                "{s}"
            );
        }
        assert_eq!(
            non_builtin_template_tokens("${HOME}", b),
            vec![TemplateToken::Braced]
        );
        assert_eq!(
            non_builtin_template_tokens("%USERPROFILE%", b),
            vec![TemplateToken::Percent]
        );
        assert_eq!(
            non_builtin_template_tokens("x/%_a1%/y", b),
            vec![TemplateToken::Percent]
        );
    }
}
