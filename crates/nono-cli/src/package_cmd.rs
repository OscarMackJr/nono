//! Pack command handlers.

use crate::cli::{
    ListArgs, OutdatedArgs, PinArgs, PullArgs, RemoveArgs, SearchArgs, UnpinArgs, UpdateArgs,
};
use crate::package::{
    self, ArtifactEntry, ArtifactType, LockedArtifact, LockedPackage, PackageManifest,
    PackageProvenance, PackageRef, PullResponse,
};
use crate::registry_client::{resolve_registry_url, RegistryClient};
use chrono::{DateTime, Local, Utc};
use nono::{NonoError, Result, SignerIdentity};
use semver::Version;
use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use tempfile::TempDir;

pub fn run_pull(args: PullArgs) -> Result<()> {
    let package_ref = package::parse_package_ref(&args.package_ref)?;
    let registry_url = resolve_registry_url(args.registry.as_deref());
    let client = RegistryClient::new(registry_url.clone());

    let requested_version = package_ref.version.as_deref().unwrap_or("latest");
    let pull = client.fetch_pull_response(&package_ref, requested_version)?;
    validate_pull_response(&package_ref, &pull)?;

    let lockfile = package::read_lockfile()?;
    if let Some(existing) = lockfile.packages.get(&package_ref.key()) {
        if existing.version == pull.version && !args.force {
            eprintln!(
                "{} is already up to date at {}",
                package_ref.key(),
                pull.version
            );
            return Ok(());
        }
    }

    let downloads = download_and_verify_artifacts(&client, &package_ref, &pull)?;
    let manifest = load_manifest(&downloads.artifacts)?;
    validate_manifest(&manifest)?;

    let signer_identity = signer_identity_uri(&downloads.signer_identity)?;
    enforce_signer_pinning(
        lockfile.packages.get(&package_ref.key()),
        &signer_identity,
        args.force,
    )?;

    let install = install_package(&package_ref, &manifest, &downloads, args.init, args.force)?;
    update_lockfile(
        &package_ref,
        &registry_url,
        &pull,
        &signer_identity,
        &downloads.artifacts,
        &install.external_paths,
    )?;

    print_pull_summary(&package_ref, &manifest, &pull, &install);

    Ok(())
}

pub fn run_remove(args: RemoveArgs) -> Result<()> {
    // D-06: parse strictly first; if the name is no longer valid under the
    // current grammar, fall back to the structural-only removal grammar so an
    // already-installed pack can still be removed (nothing is auto-deleted).
    let package_ref = match package::parse_package_ref(&args.package_ref) {
        Ok(r) => r,
        Err(strict_err) => match package::parse_package_ref_for_removal(&args.package_ref) {
            Ok(r) => {
                tracing::warn!(
                    "removing '{}' although its name is no longer valid: {strict_err}",
                    args.package_ref
                );
                r
            }
            Err(_) => return Err(strict_err),
        },
    };

    // Resolve everything that can be fatal BEFORE any teardown, so a failure
    // here cannot leave a half-removed pack.
    let install_dir =
        package::package_install_dir_for_removal(&package_ref.namespace, &package_ref.name)?;
    let lockfile = package::read_lockfile()?;
    let locked_pkg = lockfile.packages.get(&package_ref.key());
    let install_dir_existed = install_dir.exists();

    if locked_pkg.is_none() && !install_dir_existed {
        return Err(NonoError::PackageInstall(format!(
            "package {} is not installed",
            package_ref.key()
        )));
    }

    // Remove externally placed files tracked in the lockfile.
    if let Some(pkg) = locked_pkg {
        remove_external_artifacts(pkg);
        // Unregister hooks from target app settings.
        unregister_package_hooks(&package_ref, &install_dir);
    }

    // Remove profile symlinks. The link is keyed by PACK name, which may
    // legitimately contain '_' and '.', so the lenient removal path is used;
    // structurally unsafe names simply have no link to remove.
    if let Some(profile_link) = package::profile_link_path_for_removal(&package_ref.name) {
        if profile_link.exists() && package::link_points_into_package_store(&profile_link).is_some()
        {
            fs::remove_file(&profile_link).map_err(NonoError::Io)?;
        }
    }

    // Also check for other profile symlinks from the manifest.
    if install_dir.exists() {
        remove_all_profile_symlinks_for_package(&install_dir)?;
    }

    // Remove the package store directory.
    if install_dir.exists() {
        fs::remove_dir_all(&install_dir).map_err(NonoError::Io)?;
    }

    // Clean up empty namespace directory.
    if let Some(ns_dir) = install_dir.parent() {
        if ns_dir.exists() && is_dir_empty(ns_dir) {
            let _ = fs::remove_dir(ns_dir);
        }
    }

    package::remove_package_from_lockfile(&package_ref)?;

    eprintln!("Removed {}", package_ref.key());
    Ok(())
}

/// Remove files that were installed outside the package store via install_dir.
fn remove_external_artifacts(pkg: &LockedPackage) {
    for (name, artifact) in &pkg.artifacts {
        if artifact.artifact_type == ArtifactType::Hook {
            tracing::info!(
                "Retaining shared hook script for {} at {:?}",
                name,
                artifact.installed_path
            );
            continue;
        }
        if let Some(installed_path) = &artifact.installed_path {
            let path = Path::new(installed_path);
            // The lockfile is untrusted input: only delete absolute paths with
            // no `..` component, never a relative or traversal path.
            if !path.is_absolute()
                || path
                    .components()
                    .any(|c| matches!(c, std::path::Component::ParentDir))
            {
                tracing::warn!(
                    "Refusing to remove external artifact {}: installed_path '{}' is not an absolute path free of '..'",
                    name,
                    installed_path
                );
                continue;
            }
            if path.exists() {
                if let Err(e) = fs::remove_file(path) {
                    tracing::warn!("Failed to remove external artifact {}: {}", name, e);
                } else {
                    tracing::info!("Removed {}", installed_path);
                }
            }
        }
    }
}

/// Attempt to unregister hooks from target app settings files.
///
/// Reads the package's stored manifest to find hook artifacts with target info,
/// then removes the corresponding entries from the target app's settings.
fn unregister_package_hooks(package_ref: &PackageRef, install_dir: &Path) {
    let manifest_path = install_dir.join("package.json");
    if !manifest_path.exists() {
        return;
    }

    let manifest: PackageManifest = match fs::read_to_string(&manifest_path)
        .ok()
        .and_then(|c| serde_json::from_str(&c).ok())
    {
        Some(m) => m,
        None => return,
    };

    for artifact in &manifest.artifacts {
        if artifact.artifact_type != ArtifactType::Hook {
            continue;
        }

        let target = artifact.target.as_deref().unwrap_or(&package_ref.name);

        match target {
            "claude-code" => {
                if let Err(e) = unregister_claude_code_hook(&artifact.path) {
                    tracing::warn!("Failed to unregister Claude Code hook: {}", e);
                }
            }
            _ => {
                tracing::debug!("No unregistration logic for hook target '{}'", target);
            }
        }
    }
}

/// Remove a hook entry from Claude Code's ~/.claude/settings.json.
fn unregister_claude_code_hook(script_filename: &str) -> Result<()> {
    let home = crate::config::nono_home_dir()?;
    let settings_path = home.join(".claude").join("settings.json");
    if !settings_path.exists() {
        return Ok(());
    }

    let content = fs::read_to_string(&settings_path).map_err(|e| NonoError::ConfigRead {
        path: settings_path.clone(),
        source: e,
    })?;

    let mut settings: serde_json::Value = serde_json::from_str(&content)
        .map_err(|e| NonoError::ConfigParse(format!("failed to parse settings.json: {e}")))?;

    let fname = file_name(script_filename).unwrap_or(script_filename);
    let hook_command = format!("$HOME/.claude/hooks/{fname}");

    let modified = remove_hook_command_from_settings(&mut settings, &hook_command);
    if modified {
        let json = serde_json::to_string_pretty(&settings)
            .map_err(|e| NonoError::ConfigParse(format!("failed to serialize settings: {e}")))?;
        fs::write(&settings_path, json).map_err(NonoError::Io)?;
        tracing::info!("Unregistered hook from {}", settings_path.display());
    }

    Ok(())
}

/// Walk through settings.hooks.* arrays and remove entries whose command
/// matches the given hook_command. Returns true if anything was removed.
fn remove_hook_command_from_settings(settings: &mut serde_json::Value, hook_command: &str) -> bool {
    let hooks = match settings.get_mut("hooks").and_then(|v| v.as_object_mut()) {
        Some(h) => h,
        None => return false,
    };

    let mut modified = false;
    for (_event, entries) in hooks.iter_mut() {
        if let Some(arr) = entries.as_array_mut() {
            let before = arr.len();
            arr.retain(|entry| {
                if let Some(hook_arr) = entry.get("hooks").and_then(|v| v.as_array()) {
                    !hook_arr.iter().any(|h| {
                        h.get("command")
                            .and_then(|c| c.as_str())
                            .map(|c| c == hook_command)
                            .unwrap_or(false)
                    })
                } else {
                    true
                }
            });
            if arr.len() != before {
                modified = true;
            }
        }
    }

    modified
}

/// Find all profile symlinks in the global profiles dir that point into
/// the given package install directory and remove them.
///
/// PT-01-M (Phase 22 review): canonicalize the resolved symlink target
/// AND the install_dir before component-comparison via `Path::starts_with`.
/// A target containing `..` segments (e.g.
/// `../packages/acme/foo/../../../../sensitive`) could otherwise pass the
/// prefix check while pointing outside `install_dir`. CLAUDE.md § Path
/// Handling requires component-comparison on canonicalized paths.
///
/// Broken symlinks and missing entries are skipped (defensive: we should
/// never panic during package removal). If `install_dir` itself is gone
/// there is nothing to clean and we return early.
fn remove_all_profile_symlinks_for_package(install_dir: &Path) -> Result<()> {
    let profiles_dir = package::profiles_dir()?;
    if !profiles_dir.exists() {
        return Ok(());
    }

    // Canonicalize the install_dir once. If it's missing the package was
    // already removed and there are no symlinks to compare against.
    let canonical_install = match fs::canonicalize(install_dir) {
        Ok(c) => c,
        Err(_) => return Ok(()),
    };

    let entries = fs::read_dir(&profiles_dir).map_err(NonoError::Io)?;
    for entry in entries {
        let entry = entry.map_err(NonoError::Io)?;
        let path = entry.path();
        if fs::read_link(&path).is_err() {
            continue;
        }
        // Canonicalize the symlink path itself; this resolves the link
        // target AND any `..` segments, eliminating the lexical-prefix
        // bypass. Skip broken symlinks (target missing on disk).
        let resolved = match fs::canonicalize(&path) {
            Ok(c) => c,
            Err(_) => continue,
        };
        if resolved.starts_with(&canonical_install) {
            let _ = fs::remove_file(&path);
        }
    }

    Ok(())
}

fn is_dir_empty(path: &Path) -> bool {
    fs::read_dir(path)
        .map(|mut entries| entries.next().is_none())
        .unwrap_or(false)
}

pub fn run_update(args: UpdateArgs) -> Result<()> {
    let lockfile = package::read_lockfile()?;

    if lockfile.packages.is_empty() {
        eprintln!("No installed nono packs.");
        return Ok(());
    }

    let registry_url = resolve_registry_url(args.registry.as_deref());
    let client = RegistryClient::new(registry_url.clone());

    // Collect the keys to process: either one specific pack or all installed.
    let keys: Vec<String> = if let Some(ref pkg_ref_str) = args.package_ref {
        let pkg_ref = package::parse_package_ref(pkg_ref_str)?;
        if pkg_ref.version.is_some() {
            return Err(NonoError::PackageInstall(
                "nono update does not accept a version — use `nono pull <ns>/<name>@<version>` for exact installs".to_string(),
            ));
        }
        if !lockfile.packages.contains_key(&pkg_ref.key()) {
            return Err(NonoError::PackageInstall(format!(
                "{} is not installed",
                pkg_ref.key()
            )));
        }
        vec![pkg_ref.key()]
    } else {
        lockfile.packages.keys().cloned().collect()
    };

    let mut updated = 0usize;
    let mut skipped = 0usize;
    let mut failed = 0usize;

    for key in &keys {
        let pkg = match lockfile.packages.get(key) {
            Some(p) => p,
            None => continue,
        };

        let parts: Vec<&str> = key.splitn(2, '/').collect();
        // Phase 44 IN-03 P43 (REQ-REVIEW-FU-01 D-44-B5): defense-in-depth
        // guard. `splitn(2, '/')` on `"/foo"` or `"foo/"` returns 2 parts
        // — one of which is the empty string — which would otherwise be
        // accepted as a valid namespace/name pair. Reject empty
        // segments alongside the wrong-length case so a malformed
        // lockfile key cannot resolve to a `PackageRef` with an empty
        // namespace or name.
        if parts.len() != 2 || parts[0].is_empty() || parts[1].is_empty() {
            eprintln!("  warning: skipping malformed lockfile key '{key}'");
            continue;
        }

        // INTEG-01: the lockfile key is untrusted input. Parse it through the
        // strict grammar (never build a PackageRef by struct literal) and fail
        // closed, naming the key and the rule, before any network call.
        let pkg_ref = package::parse_package_ref(key).map_err(|e| {
            NonoError::PackageInstall(format!("lockfile package key '{key}' is invalid: {e}"))
        })?;
        if pkg_ref.version.is_some() || pkg_ref.key() != *key {
            return Err(NonoError::PackageInstall(format!(
                "lockfile package key '{key}' is invalid: expected <namespace>/<name>"
            )));
        }

        if pkg.pinned && !args.force {
            eprintln!(
                "  {key}@{} pinned — skipped (use --force to update pinned packs)",
                pkg.version
            );
            skipped = skipped.saturating_add(1);
            continue;
        }

        let status = match client.fetch_package_status(&pkg_ref, Some(&pkg.version)) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("  warning: could not check status for {key}: {e}");
                failed = failed.saturating_add(1);
                continue;
            }
        };

        match status.installed_status.as_deref() {
            Some("current") => {
                eprintln!("  {key} {} — up to date", pkg.version);
                skipped = skipped.saturating_add(1);
            }
            Some("ahead") => {
                eprintln!("  {key} {} is ahead of registry — skipped", pkg.version);
                skipped = skipped.saturating_add(1);
            }
            Some("yanked") => {
                eprintln!(
                    "  {key}@{} has been yanked — run `nono pull {key}` to install the latest safe release",
                    pkg.version
                );
                failed = failed.saturating_add(1);
            }
            _ => {
                // "outdated" or "unknown" — attempt update.
                let latest = status.latest_version.as_deref().unwrap_or("latest");
                if args.dry_run {
                    eprintln!("  {key} {} → {latest} (dry run)", pkg.version);
                    updated = updated.saturating_add(1);
                } else {
                    if pkg.pinned {
                        eprintln!(
                            "  {key}@{} is pinned — updating anyway (--force)",
                            pkg.version
                        );
                    }
                    eprintln!("  updating {key} {} → {latest}", pkg.version);
                    match run_pull(PullArgs {
                        package_ref: key.clone(),
                        registry: args.registry.clone(),
                        force: args.force,
                        init: false,
                        help: None,
                    }) {
                        Ok(()) => {
                            updated = updated.saturating_add(1);
                        }
                        Err(e) => {
                            eprintln!("  failed to update {key}: {e}");
                            failed = failed.saturating_add(1);
                        }
                    }
                }
            }
        }
    }

    if args.dry_run {
        eprintln!("\n  dry run: {updated} would be updated, {skipped} skipped");
    } else {
        eprintln!("\n  {updated} updated, {skipped} skipped, {failed} failed");
    }

    if failed > 0 && !args.dry_run {
        Err(NonoError::PackageInstall(format!(
            "{failed} pack(s) failed to update"
        )))
    } else {
        Ok(())
    }
}

pub fn run_search(args: SearchArgs) -> Result<()> {
    let registry_url = resolve_registry_url(args.registry.as_deref());
    let client = RegistryClient::new(registry_url);
    let results = client.search_packages(&args.query)?;

    if args.json {
        let json = serde_json::to_string_pretty(&results).map_err(|e| {
            NonoError::ConfigParse(format!("failed to serialize search results: {e}"))
        })?;
        println!("{json}");
        return Ok(());
    }

    if results.is_empty() {
        println!("No nono packs found.");
        return Ok(());
    }

    for result in results {
        let version = result.latest_version.unwrap_or_else(|| "-".to_string());
        let description = result.description.unwrap_or_default();
        println!(
            "{}\t{}\t{}",
            format_args!("{}/{}", result.namespace, result.name),
            version,
            description
        );
    }

    Ok(())
}

pub fn run_list(args: ListArgs) -> Result<()> {
    let lockfile = package::read_lockfile()?;

    if args.installed {
        if args.json {
            let json = serde_json::to_string_pretty(&lockfile).map_err(|e| {
                NonoError::ConfigParse(format!("failed to serialize lockfile: {e}"))
            })?;
            println!("{json}");
            return Ok(());
        }

        if lockfile.packages.is_empty() {
            println!("No installed nono packs.");
            return Ok(());
        }

        for (name, pkg) in lockfile.packages {
            let installed_at = format_timestamp(&pkg.installed_at);
            println!("{name}\t{}\t{installed_at}", pkg.version);
        }
        return Ok(());
    }

    Err(NonoError::PackageInstall(
        "only `nono list --installed` is currently supported".to_string(),
    ))
}

pub fn run_pin(args: PinArgs) -> Result<()> {
    let package_ref = package::parse_package_ref(&args.package_ref)?;
    if package_ref.version.is_some() {
        return Err(NonoError::PackageInstall(
            "pin takes a pack name without a version — it pins the currently installed version"
                .to_string(),
        ));
    }

    let mut lockfile = package::read_lockfile()?;
    let pkg = lockfile
        .packages
        .get_mut(&package_ref.key())
        .ok_or_else(|| {
            NonoError::PackageInstall(format!("{} is not installed", package_ref.key()))
        })?;

    let pinned_version = pkg.version.clone();
    pkg.pinned = true;
    package::write_lockfile(&lockfile)?;

    eprintln!(
        "  pinned {}@{} — excluded from nono update",
        package_ref.key(),
        pinned_version
    );
    Ok(())
}

pub fn run_unpin(args: UnpinArgs) -> Result<()> {
    let package_ref = package::parse_package_ref(&args.package_ref)?;
    if package_ref.version.is_some() {
        return Err(NonoError::PackageInstall(
            "unpin takes a pack name without a version".to_string(),
        ));
    }

    let mut lockfile = package::read_lockfile()?;
    let pkg = lockfile
        .packages
        .get_mut(&package_ref.key())
        .ok_or_else(|| {
            NonoError::PackageInstall(format!("{} is not installed", package_ref.key()))
        })?;

    pkg.pinned = false;
    package::write_lockfile(&lockfile)?;

    eprintln!(
        "  unpinned {} — will be included in nono update",
        package_ref.key()
    );
    Ok(())
}

#[derive(serde::Serialize)]
struct OutdatedEntry {
    key: String,
    installed: String,
    latest: Option<String>,
    status: String,
    pinned: bool,
}

/// Parse a lockfile key through the strict pack grammar. `None` means the key
/// is unsafe or not a bare `<namespace>/<name>` and must be skipped before any
/// registry call.
fn outdated_pack_ref(key: &str) -> Option<package::PackageRef> {
    match package::parse_package_ref(key) {
        Ok(r) if r.version.is_none() && r.key() == key => Some(r),
        Ok(_) | Err(_) => None,
    }
}

pub fn run_outdated(args: OutdatedArgs) -> Result<()> {
    let lockfile = package::read_lockfile()?;

    if lockfile.packages.is_empty() {
        if args.json {
            println!("[]");
        } else {
            println!("No installed nono packs.");
        }
        return Ok(());
    }

    let registry_url = resolve_registry_url(args.registry.as_deref());
    let client = RegistryClient::new(registry_url);

    let mut entries: Vec<OutdatedEntry> = Vec::new();

    for (key, pkg) in &lockfile.packages {
        let parts: Vec<&str> = key.splitn(2, '/').collect();
        // Phase 44 IN-03 P43 (REQ-REVIEW-FU-01 D-44-B5): defense-in-depth
        // guard mirroring `run_update`. Reject keys whose `splitn(2, '/')`
        // produces an empty namespace or name segment.
        if !(parts.len() == 2 && !parts[0].is_empty() && !parts[1].is_empty()) {
            eprintln!("  warning: skipping malformed lockfile key '{key}'");
            continue;
        }

        // INTEG-01: never build a PackageRef from a lockfile key by struct
        // literal; an unsafe key is reported and skipped (no registry call).
        let Some(pkg_ref) = outdated_pack_ref(key) else {
            eprintln!("  warning: skipping invalid lockfile key '{key}' (unsafe pack name)");
            continue;
        };

        match client.fetch_package_status(&pkg_ref, Some(&pkg.version)) {
            Ok(status) => {
                let status_str = status.installed_status.as_deref().unwrap_or("unknown");
                entries.push(OutdatedEntry {
                    key: key.clone(),
                    installed: pkg.version.clone(),
                    latest: status.latest_version.clone(),
                    status: status_str.to_string(),
                    pinned: pkg.pinned,
                });
            }
            Err(e) => {
                eprintln!("  warning: could not check status for {key}: {e}");
                entries.push(OutdatedEntry {
                    key: key.clone(),
                    installed: pkg.version.clone(),
                    latest: None,
                    status: "unknown".to_string(),
                    pinned: pkg.pinned,
                });
            }
        }
    }

    if args.json {
        let json = serde_json::to_string_pretty(&entries).map_err(|e| {
            NonoError::ConfigParse(format!("failed to serialize outdated results: {e}"))
        })?;
        println!("{json}");
        return Ok(());
    }

    // Phase 44 IN-04 P43 (REQ-REVIEW-FU-01 D-44-B5): the two iterator
    // passes intentionally distinguish "no entry needs action" (no
    // status that is not `"current"` nor `"unknown"`) from
    // "everything is genuinely current" (`all(status == "current")`).
    // The asymmetry is load-bearing: an entry with `status == "unknown"`
    // (typically an untracked sibling pack or a registry lookup that
    // failed silently) should NOT short-circuit into the
    // "All installed packs are up to date." green path — that line is
    // only emitted when EVERY entry is known-current. Future readers:
    // do NOT collapse these two passes into a single classifier without
    // preserving the unknown vs current distinction.
    let needs_attention = entries
        .iter()
        .any(|e| e.status != "current" && e.status != "unknown");

    if !needs_attention && entries.iter().all(|e| e.status == "current") {
        println!("All installed packs are up to date.");
        return Ok(());
    }

    println!("{:<40} {:<12} {:<12} STATUS", "PACK", "INSTALLED", "LATEST");
    for entry in &entries {
        let latest_display = entry.latest.as_deref().unwrap_or("-");
        let mut status_display = entry.status.clone();
        if entry.pinned {
            status_display.push_str(" (pinned)");
        }
        println!(
            "{:<40} {:<12} {:<12} {}",
            entry.key, entry.installed, latest_display, status_display
        );
    }

    Ok(())
}

struct DownloadedArtifact {
    filename: String,
    /// Path to the streamed artifact bytes inside `VerifiedDownloads._tempdir`.
    /// Lifetime is tied to the wrapper struct's TempDir Drop; callers MUST
    /// finish reading from this path before `VerifiedDownloads` is dropped.
    path: PathBuf,
    sha256_digest: String,
}

/// Wraps the per-pull `TempDir` plus the in-memory bundle metadata so
/// every `DownloadedArtifact::path` it produces stays valid until the
/// install copies the bytes into the final package store.
///
/// `_tempdir` is held purely for its `Drop` impl — Drop fires
/// unconditionally on success, error, or panic and removes the
/// staging directory's bytes from disk.
struct VerifiedDownloads {
    _tempdir: TempDir,
    bundle_json: String,
    signer_identity: SignerIdentity,
    artifacts: Vec<DownloadedArtifact>,
}

struct InstallSummary {
    installed_artifacts: usize,
    copied_to_project: usize,
    /// Maps artifact filename -> external installed path (if install_dir was used).
    external_paths: HashMap<String, PathBuf>,
}

fn validate_pull_response(package_ref: &PackageRef, pull: &PullResponse) -> Result<()> {
    if pull.namespace != package_ref.namespace || pull.name != package_ref.name {
        return Err(NonoError::PackageVerification {
            package: package_ref.key(),
            reason: format!(
                "registry returned {} / {} for requested package {}",
                pull.namespace,
                pull.name,
                package_ref.key()
            ),
        });
    }

    if pull.artifacts.is_empty() {
        return Err(NonoError::PackageVerification {
            package: package_ref.key(),
            reason: "pull response did not include any artifacts".to_string(),
        });
    }

    let mut filenames = HashSet::with_capacity(pull.artifacts.len());
    for artifact in &pull.artifacts {
        validate_relative_path(&artifact.filename)?;
        if !filenames.insert(artifact.filename.as_str()) {
            return Err(NonoError::PackageVerification {
                package: package_ref.key(),
                reason: format!(
                    "pull response includes duplicate artifact '{}'",
                    artifact.filename
                ),
            });
        }
    }

    Ok(())
}

fn download_and_verify_artifacts(
    client: &RegistryClient,
    package_ref: &PackageRef,
    pull: &PullResponse,
) -> Result<VerifiedDownloads> {
    // Phase 32 D-32-01: load_production_trusted_root is now sync (reads from cache).
    let trusted_root = nono::trust::load_production_trusted_root()?;
    let policy = nono::trust::VerificationPolicy::any_identity();
    let bundle_path = Path::new(".nono-trust.bundle");

    // Per-pull TempDir for streamed artifact bytes. Drop runs on success,
    // error, or panic — guarantees no partial bytes survive a mid-stream
    // failure. Bound to `VerifiedDownloads._tempdir` so the staged paths
    // stay valid until install copies bytes to the final package store.
    let tempdir = TempDir::new().map_err(NonoError::Io)?;

    // Download the single multi-subject bundle for this version
    let bundle_json = client.download_bundle(&pull.bundle_url)?;
    let bundle = nono::trust::load_bundle_from_str(&bundle_json, bundle_path)?;

    // Extract all subjects from the bundle for digest matching
    let subjects = nono::trust::extract_all_subjects(&bundle, bundle_path)?;
    let subject_digests: std::collections::HashMap<&str, &str> = subjects
        .iter()
        .map(|(name, digest)| (digest.as_str(), name.as_str()))
        .collect();

    // Verify the bundle signature using the first subject's digest
    if let Some((_, first_digest)) = subjects.first() {
        nono::trust::verify_bundle_with_digest(
            first_digest,
            &bundle,
            &trusted_root,
            &policy,
            bundle_path,
        )?;
    } else {
        return Err(NonoError::PackageVerification {
            package: package_ref.key(),
            reason: "bundle contains no subjects".to_string(),
        });
    }

    let signer_identity = nono::trust::extract_signer_identity(&bundle, bundle_path)?;
    enforce_namespace_assertion(package_ref, &signer_identity)?;

    let mut downloads = Vec::with_capacity(pull.artifacts.len());

    for artifact in &pull.artifacts {
        // Stream bytes directly into the staging tempdir. Memory profile is
        // bounded to the registry client's 8 KiB I/O buffer regardless of
        // artifact size; SHA-256 is computed incrementally.
        let path = tempdir.path().join(&artifact.filename);
        let digest = client.download_artifact_to_path(&artifact.download_url, &path)?;
        if digest != artifact.sha256_digest {
            return Err(NonoError::PackageVerification {
                package: package_ref.key(),
                reason: format!(
                    "artifact {} digest mismatch: registry={}, local={}",
                    artifact.filename, artifact.sha256_digest, digest
                ),
            });
        }

        // Verify this artifact's digest is a subject in the bundle
        if !subject_digests.contains_key(digest.as_str()) {
            return Err(NonoError::PackageVerification {
                package: package_ref.key(),
                reason: format!(
                    "artifact {} digest not found in bundle subjects",
                    artifact.filename
                ),
            });
        }

        downloads.push(DownloadedArtifact {
            filename: artifact.filename.clone(),
            path,
            sha256_digest: digest,
        });
    }

    Ok(VerifiedDownloads {
        _tempdir: tempdir,
        bundle_json,
        signer_identity,
        artifacts: downloads,
    })
}

fn load_manifest(downloads: &[DownloadedArtifact]) -> Result<PackageManifest> {
    let manifest = downloads
        .iter()
        .find(|artifact| artifact.filename == "package.json")
        .ok_or_else(|| NonoError::PackageInstall("package is missing package.json".to_string()))?;

    let bytes = fs::read(&manifest.path).map_err(NonoError::Io)?;
    serde_json::from_slice::<PackageManifest>(&bytes).map_err(|e| {
        NonoError::PackageInstall(format!("failed to parse package.json manifest: {e}"))
    })
}

fn validate_manifest(manifest: &PackageManifest) -> Result<()> {
    if !manifest.platforms.is_empty()
        && !manifest
            .platforms
            .iter()
            .any(|platform| platform == current_platform())
    {
        return Err(NonoError::PackageInstall(format!(
            "package does not support {}",
            current_platform()
        )));
    }

    if let Some(min_version) = &manifest.min_nono_version {
        if compare_versions(env!("CARGO_PKG_VERSION"), min_version)?.is_lt() {
            return Err(NonoError::PackageInstall(format!(
                "package requires nono >= {}, current version is {}",
                min_version,
                env!("CARGO_PKG_VERSION")
            )));
        }
    }

    Ok(())
}

// D-20 replay of db073750 (C4): `force` parameter added for the --force recovery
// path. When true, instructs the install path to allow adopting existing unmanaged
// files whose content exactly matches the pack source. The `ExecuteOptions` struct
// is constructed here for forward-compatibility; it will be passed into the full
// WriteFile execute path when that system lands (v2.5-FU-3).
fn install_package(
    package_ref: &PackageRef,
    manifest: &PackageManifest,
    downloads: &VerifiedDownloads,
    init: bool,
    force: bool,
) -> Result<InstallSummary> {
    // Build execute options for forward-compatible force recovery wiring.
    // When the full WriteFile execute system lands (v2.5-FU-3), these options
    // will be threaded into crate::wiring::execute_with_options.
    let execute_opts = crate::wiring::ExecuteOptions {
        allow_unmanaged_identical_write_files: force,
    };
    tracing::debug!(
        "install: force={} (allow_unmanaged_identical_write_files={})",
        force,
        execute_opts.allow_unmanaged_identical_write_files
    );
    let staging_parent = staging_dir_for(&package_ref.namespace)?;
    fs::create_dir_all(&staging_parent).map_err(NonoError::Io)?;
    let tempdir = TempDir::new_in(&staging_parent).map_err(NonoError::Io)?;
    let staging_root = tempdir.path().join(&package_ref.name);
    fs::create_dir_all(&staging_root).map_err(NonoError::Io)?;

    let mut downloaded_by_name: HashMap<&str, &DownloadedArtifact> =
        HashMap::with_capacity(downloads.artifacts.len());
    for artifact in &downloads.artifacts {
        downloaded_by_name.insert(artifact.filename.as_str(), artifact);
    }

    validate_manifest_install_paths(manifest)?;
    write_supporting_artifacts(&staging_root, manifest, downloads)?;

    let mut copied_to_project = 0usize;
    let mut external_paths: HashMap<String, PathBuf> = HashMap::new();
    for artifact in &manifest.artifacts {
        let downloaded = downloaded_by_name
            .get(artifact.path.as_str())
            .ok_or_else(|| {
                NonoError::PackageInstall(format!(
                    "manifest references missing artifact '{}'",
                    artifact.path
                ))
            })?;
        if let Some(ext_path) =
            install_manifest_artifact(&staging_root, artifact, &downloaded.path)?
        {
            external_paths.insert(artifact.path.clone(), ext_path);
        }
        if init
            && artifact.artifact_type == ArtifactType::Instruction
            && artifact.placement.as_deref() == Some("project")
        {
            copy_instruction_to_project(artifact, &downloaded.path)?;
            copied_to_project = copied_to_project.saturating_add(1);
        }
    }

    let final_root = package::package_install_dir(&package_ref.namespace, &package_ref.name)?;
    if let Some(parent) = final_root.parent() {
        fs::create_dir_all(parent).map_err(NonoError::Io)?;
    }
    if final_root.exists() {
        fs::remove_dir_all(&final_root).map_err(NonoError::Io)?;
    }
    fs::rename(&staging_root, &final_root).map_err(NonoError::Io)?;
    tempdir.close().map_err(NonoError::Io)?;

    create_profile_symlinks(package_ref, manifest)?;

    Ok(InstallSummary {
        installed_artifacts: manifest.artifacts.len(),
        copied_to_project,
        external_paths,
    })
}

/// Staging directory for a namespace, proven to sit directly under
/// `<store>/.staging`. The namespace goes through the strict component grammar
/// (so `.staging`, `..`, separators and absolute forms are rejected) and the
/// join is re-proven structurally.
fn staging_dir_for(namespace: &str) -> Result<PathBuf> {
    package::validate_package_component("namespace", namespace)?;
    let staging_root = package::package_store_dir()?.join(".staging");
    let dir = staging_root.join(namespace);
    let rel = dir.strip_prefix(&staging_root).map_err(|_| {
        NonoError::PackageInstall(format!(
            "staging namespace '{namespace}' escapes the staging directory"
        ))
    })?;
    let mut components = rel.components();
    match (components.next(), components.next()) {
        (Some(std::path::Component::Normal(_)), None) => Ok(dir),
        _ => Err(NonoError::PackageInstall(format!(
            "staging namespace '{namespace}' escapes the staging directory"
        ))),
    }
}

fn write_supporting_artifacts(
    staging_root: &Path,
    manifest: &PackageManifest,
    downloads: &VerifiedDownloads,
) -> Result<()> {
    let downloaded_by_name: HashMap<&str, &DownloadedArtifact> = downloads
        .artifacts
        .iter()
        .map(|artifact| (artifact.filename.as_str(), artifact))
        .collect();

    for artifact in &downloads.artifacts {
        if artifact.filename == "package.json" {
            let path = staging_root.join("package.json");
            copy_path(&artifact.path, &path)?;
        }
    }

    // Write per-artifact bundles into a single JSON array at the pack root.
    // Each entry now records `installed_path` (the relative path within the
    // install directory where the artifact is placed) and `sha256_digest`
    // so that offline bundle verification can locate and re-verify each
    // artifact without re-running the full TUF pipeline (D-32-15 invariant).
    let bundle =
        serde_json::from_str::<serde_json::Value>(&downloads.bundle_json).map_err(|e| {
            NonoError::PackageInstall(format!("failed to parse trust bundle from registry: {e}"))
        })?;
    let mut bundles: Vec<serde_json::Value> = Vec::new();
    // package.json itself gets an entry with a fixed installed_path.
    if let Some(package_json) = downloaded_by_name.get("package.json") {
        bundles.push(serde_json::json!({
            "artifact": package_json.filename,
            "installed_path": "package.json",
            "digest": package_json.sha256_digest,
            "bundle": bundle.clone()
        }));
    }
    for artifact in &manifest.artifacts {
        let downloaded = downloaded_by_name
            .get(artifact.path.as_str())
            .ok_or_else(|| {
                NonoError::PackageInstall(format!(
                    "manifest references missing artifact '{}'",
                    artifact.path
                ))
            })?;
        let installed_path = installed_artifact_relative_path(artifact)?;
        bundles.push(serde_json::json!({
            "artifact": downloaded.filename,
            "installed_path": installed_path,
            "digest": downloaded.sha256_digest,
            "bundle": bundle.clone()
        }));
    }

    if !bundles.is_empty() {
        let bundle_path = staging_root.join(".nono-trust.bundle");
        let json = serde_json::to_string_pretty(&bundles).map_err(|e| {
            NonoError::PackageInstall(format!("failed to serialize trust bundle: {e}"))
        })?;
        fs::write(&bundle_path, json).map_err(NonoError::Io)?;
    }

    Ok(())
}

/// Compute the relative path within the package install directory where an
/// artifact entry will be placed. Centralises the manifest-to-path mapping
/// used by both the bundle writer and the lockfile updater.
///
/// Preserves the fork's extended ArtifactType set (Hook, Script) alongside
/// the upstream types. Per CLAUDE.md § Path Handling, all paths are derived
/// from typed enum arms rather than filename inference.
///
/// Explicitly rejects artifacts that attempt to overwrite reserved files
/// (`package.json`, `.nono-trust.bundle`) — defense-in-depth against
/// attacker-crafted manifests that poison the trust record (T-48-08-01).
pub(crate) fn installed_artifact_relative_path(artifact: &ArtifactEntry) -> Result<String> {
    let path = match artifact.artifact_type {
        ArtifactType::Profile => {
            let install_name = artifact.install_as.as_deref().ok_or_else(|| {
                NonoError::PackageInstall(format!(
                    "profile artifact '{}' is missing install_as",
                    artifact.path
                ))
            })?;
            validate_safe_name(install_name, "install_as")?;
            format!("profiles/{install_name}.json")
        }
        ArtifactType::Instruction => {
            validate_relative_path(&artifact.path)?;
            format!("instructions/{}", file_name(&artifact.path)?)
        }
        ArtifactType::TrustPolicy => "trust-policy.json".to_string(),
        ArtifactType::Groups => "groups.json".to_string(),
        // Fork-only ArtifactType variants (Phase 35/45; not in upstream).
        ArtifactType::Hook => {
            validate_relative_path(&artifact.path)?;
            format!("hooks/{}", file_name(&artifact.path)?)
        }
        ArtifactType::Script => {
            validate_relative_path(&artifact.path)?;
            format!("scripts/{}", file_name(&artifact.path)?)
        }
        ArtifactType::Plugin => {
            validate_relative_path(&artifact.path)?;
            format!("plugins/{}", file_name(&artifact.path)?)
        }
    };
    // Guard reserved filenames: package.json and .nono-trust.bundle are managed
    // by the package pipeline itself; an artifact landing on these paths would
    // corrupt the package record or the trust bundle.
    if path == "package.json" || path == ".nono-trust.bundle" {
        return Err(NonoError::PackageInstall(format!(
            "artifact '{}' attempts to overwrite reserved file '{}'",
            artifact.path, path
        )));
    }
    Ok(path)
}

/// Pre-installation check that all artifacts in a manifest install to distinct
/// paths within the package directory. Detects conflicts before any files are
/// written, preventing silent overwrites.
pub(crate) fn validate_manifest_install_paths(manifest: &PackageManifest) -> Result<()> {
    let mut installed_paths = HashSet::with_capacity(manifest.artifacts.len());
    for artifact in &manifest.artifacts {
        let installed_path = installed_artifact_relative_path(artifact)?;
        if !installed_paths.insert(installed_path.clone()) {
            return Err(NonoError::PackageInstall(format!(
                "multiple artifacts install to the same path '{}' (conflict at '{}')",
                installed_path, artifact.path
            )));
        }
    }
    Ok(())
}

/// Install an artifact into the package staging directory and optionally to an
/// external `install_dir` path declared in the manifest. Returns the external
/// path if one was written, so callers can record it in the lockfile.
fn install_manifest_artifact(
    staging_root: &Path,
    artifact: &ArtifactEntry,
    source_path: &Path,
) -> Result<Option<PathBuf>> {
    // REQ-PKGS-02: input-string pre-check (cheap rejection of `..` Path
    // components, absolute paths, Windows drive prefixes) BEFORE any
    // filesystem syscall touches `artifact.path`. Defense-in-depth pair
    // with `validate_path_within(staging_root, &store_path)?;` below.
    validate_relative_path(&artifact.path)?;

    // Write into the package store (staging root) based on type.
    let store_path = match artifact.artifact_type {
        ArtifactType::Profile => {
            let install_name = artifact.install_as.as_deref().ok_or_else(|| {
                NonoError::PackageInstall(format!(
                    "profile artifact '{}' is missing install_as",
                    artifact.path
                ))
            })?;
            validate_safe_name(install_name, "install_as")?;
            let path = staging_root
                .join("profiles")
                .join(format!("{install_name}.json"));
            copy_path(source_path, &path)?;
            parse_json::<crate::profile::Profile>(&path)?;
            path
        }
        ArtifactType::Hook => {
            let path = staging_root.join("hooks").join(file_name(&artifact.path)?);
            copy_path(source_path, &path)?;
            ensure_executable(&path)?;
            path
        }
        ArtifactType::Instruction => {
            let path = staging_root
                .join("instructions")
                .join(file_name(&artifact.path)?);
            copy_path(source_path, &path)?;
            path
        }
        ArtifactType::TrustPolicy => {
            let path = staging_root.join("trust-policy.json");
            copy_path(source_path, &path)?;
            let content = fs::read_to_string(&path).map_err(NonoError::Io)?;
            nono::trust::load_policy_from_str(&content)?;
            path
        }
        ArtifactType::Groups => {
            let prefix = artifact.prefix.as_deref().ok_or_else(|| {
                NonoError::PackageInstall(format!(
                    "groups artifact '{}' is missing prefix",
                    artifact.path
                ))
            })?;
            let path = staging_root.join("groups.json");
            copy_path(source_path, &path)?;
            let bytes = fs::read(&path).map_err(NonoError::Io)?;
            validate_groups(&bytes, prefix)?;
            path
        }
        ArtifactType::Script => {
            let path = staging_root
                .join("scripts")
                .join(file_name(&artifact.path)?);
            copy_path(source_path, &path)?;
            ensure_executable(&path)?;
            path
        }
        ArtifactType::Plugin => {
            // REQ-PKGS-03: place under staging_root/plugins/<file_name>.
            // No special handling beyond staging-path placement; the
            // pre-match validate_relative_path(&artifact.path)? above
            // rejects `..`/absolute/Windows-drive shapes, and the
            // post-match validate_path_within(staging_root, &store_path)?;
            // below covers symlink-traversal post-resolution.
            let path = staging_root
                .join("plugins")
                .join(file_name(&artifact.path)?);
            copy_path(source_path, &path)?;
            path
        }
    };

    // Defense-in-depth (Rule 2): every artifact path must remain inside the
    // staging root, regardless of which arm above produced it. Catches future
    // bugs where a new arm joins an attacker-controlled path component without
    // canonicalizing first. Path-component comparison via Path::starts_with on
    // canonicalized PathBufs (not string starts_with — CLAUDE.md § Common
    // Footguns #1).
    validate_path_within(staging_root, &store_path)?;

    // If the manifest declares an install_dir, also place the file there.
    let external_path = if let Some(install_dir) = &artifact.install_dir {
        let expanded = expand_tilde(install_dir)?;
        if !expanded.is_absolute() {
            return Err(NonoError::PackageInstall(format!(
                "install_dir must be an absolute path, got '{install_dir}'"
            )));
        }
        let dest_name = artifact
            .install_as
            .as_deref()
            .map(|n| -> Result<String> {
                validate_safe_name(n, "install_as")?;
                // For profiles, install_as is already just the name
                Ok(if artifact.artifact_type == ArtifactType::Profile {
                    format!("{n}.json")
                } else {
                    n.to_string()
                })
            })
            .transpose()?
            .unwrap_or_else(|| {
                store_path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("artifact")
                    .to_string()
            });
        let dest = expanded.join(&dest_name);
        copy_path(source_path, &dest)?;
        if matches!(
            artifact.artifact_type,
            ArtifactType::Hook | ArtifactType::Script
        ) {
            ensure_executable(&dest)?;
        }
        Some(dest)
    } else {
        None
    };

    Ok(external_path)
}

fn copy_instruction_to_project(artifact: &ArtifactEntry, source_path: &Path) -> Result<()> {
    let cwd = std::env::current_dir().map_err(NonoError::Io)?;
    let path = cwd.join(file_name(&artifact.path)?);
    if path.exists() {
        return Ok(());
    }
    copy_path(source_path, &path)
}

#[cfg_attr(not(unix), allow(unused_variables))]
fn create_profile_symlinks(package_ref: &PackageRef, manifest: &PackageManifest) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;

        fs::create_dir_all(package::profiles_dir()?).map_err(NonoError::Io)?;
        for artifact in &manifest.artifacts {
            if artifact.artifact_type != ArtifactType::Profile {
                continue;
            }

            let install_name = artifact.install_as.as_deref().ok_or_else(|| {
                NonoError::PackageInstall(format!(
                    "profile artifact '{}' is missing install_as",
                    artifact.path
                ))
            })?;
            validate_safe_name(install_name, "install_as")?;
            let link_path = package::profile_link_path(install_name)?;
            let target = package::package_install_dir(&package_ref.namespace, &package_ref.name)?
                .join("profiles")
                .join(format!("{install_name}.json"));

            if link_path.exists() {
                if package::is_profile_symlink_into_package_store(install_name).is_none() {
                    return Err(NonoError::PackageInstall(format!(
                        "profile '{}' already exists and is not package-managed",
                        install_name
                    )));
                }
                fs::remove_file(&link_path).map_err(NonoError::Io)?;
            }

            symlink(&target, &link_path).map_err(NonoError::Io)?;
        }
    }

    Ok(())
}

fn validate_groups(bytes: &[u8], prefix: &str) -> Result<()> {
    let groups: HashMap<String, crate::policy::Group> = serde_json::from_slice(bytes)
        .map_err(|e| NonoError::PackageInstall(format!("failed to parse groups.json: {e}")))?;
    let embedded = crate::policy::load_policy(crate::config::embedded::embedded_policy_json())?;

    for name in groups.keys() {
        // SAFETY: not a path comparison — `name` is a policy group name
        // (e.g. "my-pack-network") and `prefix` is the package's required
        // group-name prefix. CLAUDE.md § Common Footguns #1 forbids
        // `&str::starts_with` on path inputs, but this is a logical
        // namespace prefix check on group identifiers, not on filesystem
        // paths.
        if !name.starts_with(prefix) {
            return Err(NonoError::PackageInstall(format!(
                "group '{}' does not start with required prefix '{}'",
                name, prefix
            )));
        }
        if embedded.groups.contains_key(name) {
            return Err(NonoError::PackageInstall(format!(
                "group '{}' collides with an embedded policy group",
                name
            )));
        }
    }

    Ok(())
}

fn update_lockfile(
    package_ref: &PackageRef,
    registry_url: &str,
    pull: &PullResponse,
    signer_identity: &str,
    downloads: &[DownloadedArtifact],
    external_paths: &HashMap<String, PathBuf>,
) -> Result<()> {
    let mut lockfile = package::read_lockfile()?;
    lockfile.lockfile_version = package::LOCKFILE_VERSION;
    lockfile.registry = registry_url.to_string();

    let was_pinned = lockfile
        .packages
        .get(&package_ref.key())
        .map(|p| p.pinned)
        .unwrap_or(false);

    let artifacts = downloads
        .iter()
        .filter(|artifact| artifact.filename != "package.json")
        .map(|artifact| {
            let installed_path = external_paths
                .get(&artifact.filename)
                .map(|p| p.to_string_lossy().into_owned());
            (
                artifact.filename.clone(),
                LockedArtifact {
                    sha256: artifact.sha256_digest.clone(),
                    artifact_type: infer_artifact_type(&artifact.filename),
                    installed_path,
                },
            )
        })
        .collect::<BTreeMap<_, _>>();

    lockfile.packages.insert(
        package_ref.key(),
        LockedPackage {
            version: pull.version.clone(),
            installed_at: Utc::now().to_rfc3339(),
            pinned: was_pinned,
            provenance: Some(PackageProvenance {
                signer_identity: signer_identity.to_string(),
                repository: pull.provenance.repository.clone(),
                workflow: pull.provenance.workflow.clone(),
                git_ref: pull.provenance.git_ref.clone(),
                rekor_log_index: pull.provenance.rekor_log_index.unwrap_or_default() as u64,
                signed_at: pull
                    .provenance
                    .signed_at
                    .map(|dt| dt.to_rfc3339())
                    .unwrap_or_else(|| Utc::now().to_rfc3339()),
            }),
            artifacts,
        },
    );

    package::write_lockfile(&lockfile)
}

fn print_pull_summary(
    package_ref: &PackageRef,
    manifest: &PackageManifest,
    pull: &PullResponse,
    install: &InstallSummary,
) {
    eprintln!(
        "Pulled {} {}@{}",
        manifest.pack_type.label(),
        package_ref.key(),
        pull.version
    );
    eprintln!("  Signer: {}", pull.provenance.signer_identity);
    eprintln!("  Repository: {}", pull.provenance.repository);
    eprintln!("  Workflow: {}", pull.provenance.workflow);
    eprintln!(
        "  Scan: {}",
        if pull.scan_passed { "passed" } else { "failed" }
    );
    eprintln!("  Installed {} artifact(s)", install.installed_artifacts);
    for (artifact_name, ext_path) in &install.external_paths {
        eprintln!("    {} -> {}", artifact_name, ext_path.display());
    }
    if install.copied_to_project > 0 {
        eprintln!(
            "  Copied {} instruction file(s) into the current directory",
            install.copied_to_project
        );
    }
}

fn enforce_namespace_assertion(
    package_ref: &PackageRef,
    signer_identity: &SignerIdentity,
) -> Result<()> {
    match signer_identity {
        SignerIdentity::Keyless { repository, .. } => {
            let signer_namespace = repository.split('/').next().unwrap_or_default();
            if signer_namespace != package_ref.namespace {
                return Err(NonoError::PackageVerification {
                    package: package_ref.key(),
                    reason: format!(
                        "signer namespace '{}' does not match requested namespace '{}'",
                        signer_namespace, package_ref.namespace
                    ),
                });
            }
            Ok(())
        }
        SignerIdentity::Keyed { .. } => Err(NonoError::PackageVerification {
            package: package_ref.key(),
            reason: "registry packages must use keyless Sigstore signing".to_string(),
        }),
    }
}

fn enforce_signer_pinning(
    existing: Option<&LockedPackage>,
    signer_identity: &str,
    force: bool,
) -> Result<()> {
    if force {
        return Ok(());
    }

    if let Some(existing) = existing {
        if let Some(provenance) = &existing.provenance {
            if provenance.signer_identity != signer_identity {
                return Err(NonoError::PackageVerification {
                    package: provenance.repository.clone(),
                    reason: format!(
                        "signer identity changed from '{}' to '{}'",
                        provenance.signer_identity, signer_identity
                    ),
                });
            }
        }
    }

    Ok(())
}
fn signer_identity_uri(identity: &SignerIdentity) -> Result<String> {
    match identity {
        SignerIdentity::Keyless {
            repository,
            workflow,
            git_ref,
            ..
        } => Ok(format!(
            "https://github.com/{repository}/{workflow}@{git_ref}"
        )),
        SignerIdentity::Keyed { key_id } => Ok(format!("keyed:{key_id}")),
    }
}

fn infer_artifact_type(filename: &str) -> ArtifactType {
    match filename {
        "groups.json" => ArtifactType::Groups,
        "trust-policy.json" => ArtifactType::TrustPolicy,
        name if name.ends_with(".profile.json") => ArtifactType::Profile,
        name if name.ends_with(".sh") => ArtifactType::Hook,
        name if name.ends_with(".md") => ArtifactType::Instruction,
        _ => ArtifactType::Script,
    }
}

fn parse_json<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T> {
    let content = fs::read_to_string(path).map_err(NonoError::Io)?;
    serde_json::from_str(&content)
        .map_err(|e| NonoError::PackageInstall(format!("failed to parse {}: {e}", path.display())))
}

/// Atomic-ish file copy: ensure parent dir exists, then `fs::copy` from
/// `source` (typically a TempDir-staged streamed artifact) to `dest`.
///
/// Replaces the buffered `write_bytes(&path, bytes)` pattern: bytes
/// land on disk only once (in the staging TempDir), and every install
/// site copies that same on-disk file rather than re-materializing
/// the buffer. This is the supporting piece of the streaming refactor
/// (PKGS-01): RSS stays bounded to the registry client's 8 KiB I/O
/// buffer regardless of artifact size.
fn copy_path(source: &Path, dest: &Path) -> Result<()> {
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent).map_err(NonoError::Io)?;
    }
    fs::copy(source, dest).map_err(NonoError::Io)?;
    Ok(())
}

#[cfg_attr(not(unix), allow(unused_variables))]
fn ensure_executable(path: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = fs::metadata(path).map_err(NonoError::Io)?.permissions();
        perms.set_mode(0o755);
        fs::set_permissions(path, perms).map_err(NonoError::Io)?;
    }

    Ok(())
}

fn expand_tilde(path: &str) -> Result<PathBuf> {
    if let Some(rest) = path.strip_prefix("~/") {
        let home = crate::config::nono_home_dir()?;
        Ok(home.join(rest))
    } else if path == "~" {
        crate::config::nono_home_dir()
    } else {
        Ok(PathBuf::from(path))
    }
}

fn file_name(path: &str) -> Result<&str> {
    Path::new(path)
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| NonoError::PackageInstall(format!("invalid artifact path '{}'", path)))
}

fn validate_safe_name(name: &str, field: &str) -> Result<()> {
    if name.is_empty()
        || name.contains('/')
        || name.contains('\\')
        || name == "."
        || name == ".."
        || name.contains("..")
    {
        return Err(NonoError::PackageInstall(format!(
            "{field} contains unsafe path component: '{name}'"
        )));
    }
    Ok(())
}

fn validate_path_within(base: &Path, full: &Path) -> Result<()> {
    let canonical_base = base.canonicalize().map_err(NonoError::Io)?;
    let canonical_full = full.canonicalize().map_err(NonoError::Io)?;
    if !canonical_full.starts_with(&canonical_base) {
        return Err(NonoError::PackageInstall(format!(
            "path '{}' escapes the allowed directory '{}'",
            full.display(),
            base.display()
        )));
    }
    Ok(())
}

/// Input-string pre-check (REQ-PKGS-02; ported from upstream commit 58b5a24e).
///
/// Rejects absolute paths, root directories, Windows drive prefixes, and `..`
/// `Path::Component::ParentDir` components BEFORE any filesystem syscall fires.
/// This is a CHEAP-REJECTION layer that pairs with the canonicalize-and-
/// component-compare `validate_path_within` (above) for defense-in-depth:
/// the input-string check rejects obviously-bad shapes early; the canonicalize
/// check fires post-write and catches symlink-traversal that an input-string
/// check cannot see.
///
/// Per CLAUDE.md § Path Handling, both layers are kept — fork's stance is
/// stricter than upstream and matches "Defense in Depth" + "Fail Secure".
fn validate_relative_path(path: &str) -> Result<()> {
    let p = Path::new(path);
    if p.is_absolute() {
        return Err(NonoError::PackageInstall(format!(
            "artifact path must be relative, got '{path}'"
        )));
    }
    for component in p.components() {
        match component {
            std::path::Component::ParentDir => {
                return Err(NonoError::PackageInstall(format!(
                    "artifact path contains '..': '{path}'"
                )));
            }
            std::path::Component::RootDir | std::path::Component::Prefix(_) => {
                return Err(NonoError::PackageInstall(format!(
                    "artifact path must be relative, got '{path}'"
                )));
            }
            _ => {}
        }
    }
    Ok(())
}

fn current_platform() -> &'static str {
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

/// Strict semver-aware version comparison.
///
/// Replaces the previous lossy `parse::<u64>().unwrap_or(0)` shape with
/// a proper `semver::Version` parse so prerelease ordering (e.g.
/// `1.0.0-alpha.1 < 1.0.0`) is honored and malformed input fails fast
/// rather than silently coerces to 0. The leading `v` is stripped to
/// match `git describe`-style tags.
fn compare_versions(left: &str, right: &str) -> Result<Ordering> {
    let left = parse_version(left, "current nono version")?;
    let right = parse_version(right, "min_nono_version")?;
    Ok(left.cmp(&right))
}

fn parse_version(value: &str, field: &str) -> Result<Version> {
    let normalized = value.trim().strip_prefix('v').unwrap_or(value.trim());
    Version::parse(normalized)
        .map_err(|error| NonoError::PackageInstall(format!("invalid {field} '{value}': {error}")))
}

fn format_timestamp(value: &str) -> String {
    DateTime::parse_from_rfc3339(value)
        .map(|dt| {
            dt.with_timezone(&Local)
                .format("%Y-%m-%d %H:%M")
                .to_string()
        })
        .unwrap_or_else(|_| value.to_string())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    // ----- D-16: permission-preserving copy guards (Windows) -----

    #[cfg(target_os = "windows")]
    fn run_tool(program: &str, args: &[&std::ffi::OsStr]) -> String {
        let out = std::process::Command::new(program)
            .args(args)
            .output()
            .unwrap_or_else(|e| panic!("{program} must be available for this guard test: {e}"));
        assert!(
            out.status.success(),
            "{program} failed: {}",
            String::from_utf8_lossy(&out.stdout)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn copy_path_preserves_readonly_and_hidden_attributes() {
        use std::os::windows::fs::MetadataExt;
        const HIDDEN: u32 = 0x2;
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src.txt");
        fs::write(&src, b"payload").unwrap();
        let mut perms = fs::metadata(&src).unwrap().permissions();
        perms.set_readonly(true);
        fs::set_permissions(&src, perms).unwrap();
        run_tool("attrib", &["+H".as_ref(), src.as_os_str()]);

        let dest = dir.path().join("out").join("dest.txt");
        copy_path(&src, &dest).unwrap();

        let meta = fs::metadata(&dest).unwrap();
        assert!(meta.permissions().readonly(), "read-only must survive");
        assert_ne!(meta.file_attributes() & HIDDEN, 0, "hidden must survive");
        assert_eq!(fs::read(&dest).unwrap(), b"payload");

        // cleanup: tempdir cannot delete read-only files
        for p in [&src, &dest] {
            run_tool("attrib", &["-R".as_ref(), "-H".as_ref(), p.as_os_str()]);
        }
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn copy_path_does_not_copy_explicit_source_aces() {
        const GUESTS_SID: &str = "*S-1-5-32-546";
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src.txt");
        fs::write(&src, b"payload").unwrap();
        run_tool(
            "icacls",
            &[
                src.as_os_str(),
                "/grant".as_ref(),
                format!("{GUESTS_SID}:R").as_ref(),
            ],
        );
        let src_acl = run_tool("icacls", &[src.as_os_str()]);
        assert!(
            src_acl.contains("Guests") || src_acl.contains("S-1-5-32-546"),
            "marker ACE must be present on the source (test premise): {src_acl}"
        );

        let dest = dir.path().join("out").join("dest.txt");
        copy_path(&src, &dest).unwrap();
        let dest_acl = run_tool("icacls", &[dest.as_os_str()]);
        eprintln!("D-16 measurement\nSOURCE:\n{src_acl}\nDEST:\n{dest_acl}");
        assert!(
            !(dest_acl.contains("Guests") || dest_acl.contains("S-1-5-32-546")),
            "explicit source ACE leaked onto the destination: {dest_acl}"
        );
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn copy_path_over_readonly_destination_outcome_is_pinned() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src.txt");
        let dest = dir.path().join("dest.txt");
        fs::write(&src, b"new").unwrap();
        fs::write(&dest, b"old").unwrap();
        let mut perms = fs::metadata(&dest).unwrap().permissions();
        perms.set_readonly(true);
        fs::set_permissions(&dest, perms).unwrap();

        let result = copy_path(&src, &dest);
        // Pinned current outcome: overwriting a read-only destination fails
        // (access denied) and leaves the old content intact. A silent change
        // in this behaviour must be reviewed.
        assert!(result.is_err(), "overwrite of read-only dest is refused");
        assert_eq!(fs::read(&dest).unwrap(), b"old");

        run_tool("attrib", &["-R".as_ref(), dest.as_os_str()]);
    }

    #[test]
    fn validate_relative_path_rejects_traversal() {
        // REQ-PKGS-02 truth #5: Pack manifest with `..` traversal in `path`
        // field is rejected by validate_relative_path at the input-string
        // layer BEFORE any filesystem syscall.
        assert!(validate_relative_path("foo/../etc/passwd").is_err());
        assert!(validate_relative_path("../sneaky").is_err());
        assert!(validate_relative_path("a/b/../../../etc/passwd").is_err());
        // Mid-token `..` is fine (not a Path component); these must NOT reject:
        assert!(validate_relative_path("foo..bar").is_ok());
        assert!(validate_relative_path("file.bak").is_ok());

        // Confirm the error message names the offending shape.
        let err = validate_relative_path("../sneaky").expect_err("must reject");
        let msg = err.to_string();
        assert!(
            msg.contains("..") || msg.to_lowercase().contains("traversal"),
            "error message should reference the offending shape, got: {msg}"
        );
    }

    #[test]
    fn validate_relative_path_rejects_absolute_path() {
        // REQ-PKGS-02 truth #6: Absolute paths (Unix and Windows drive prefix)
        // rejected. Cross-platform — both shapes must reject regardless of host
        // OS, since the package registry is cross-platform.
        // NB: Path::Component::Prefix only fires on Windows hosts for "C:\foo"
        // shapes; on Unix hosts, "C:\foo" parses as a relative path with a
        // single Normal component "C:\foo". The is_absolute() check covers
        // Unix `/foo` rejection on Unix hosts, and the Prefix component
        // covers Windows drive prefixes on Windows hosts. This test runs on
        // BOTH host shapes and asserts the appropriate rejection contract per
        // host: on the current Windows host, both `/foo` and `C:\foo` reject.
        assert!(validate_relative_path("/foo/bar").is_err());
        assert!(validate_relative_path("/etc/passwd").is_err());

        // Windows-host-only shapes (gated to keep cross-platform CI green):
        #[cfg(windows)]
        {
            assert!(validate_relative_path("C:\\foo\\bar").is_err());
            assert!(validate_relative_path("D:\\Users\\evil").is_err());
            // UNC-style: \\server\share is a Path::Component::Prefix(Verbatim)
            // or Prefix(UNC) on Windows; either way it's a non-relative shape.
            assert!(validate_relative_path("\\\\server\\share").is_err());
        }

        // Relative paths are fine on all hosts:
        assert!(validate_relative_path("plugins/widget.so").is_ok());
        assert!(validate_relative_path("hooks/post-install.sh").is_ok());
    }

    #[test]
    fn validate_path_within_rejects_symlink_escape() {
        // REQ-PKGS-02 truth #7: Defense-in-depth — symlink-traversal where the
        // input string is innocuous but resolves through a symlink to outside
        // staging_root is still rejected by validate_path_within
        // (canonicalize-and-component-compare layer; runs AFTER the bytes are
        // written, on the resolved path).
        let staging = tempfile::tempdir().expect("tempdir");
        let outside = tempfile::tempdir().expect("outside");
        let staging_root = staging.path();
        let outside_target = outside.path();

        // Create a symlink inside staging_root pointing to a path outside.
        let symlink_in_staging = staging_root.join("escape");
        #[cfg(unix)]
        std::os::unix::fs::symlink(outside_target, &symlink_in_staging).expect("create symlink");
        #[cfg(windows)]
        {
            // On Windows, symlink creation requires elevated privilege OR
            // developer mode. Gate via early-return — a privilege-missing
            // host is documented behavior, NOT a skip-as-debt.
            if std::os::windows::fs::symlink_dir(outside_target, &symlink_in_staging).is_err() {
                eprintln!(
                    "skipping symlink test — Windows symlink privilege missing (run as admin or enable developer mode)"
                );
                return;
            }
        }

        // The symlink target (post-resolution) must reject:
        let escape_attempt = symlink_in_staging.join("evil.bin");
        assert!(
            validate_path_within(staging_root, &escape_attempt).is_err(),
            "validate_path_within must reject symlink-resolved path that escapes staging_root"
        );
    }

    #[test]
    fn remove_external_artifacts_preserves_shared_hook_scripts() {
        // PKGS-01 (upstream 9ebad89a): `nono remove` retains hook scripts placed
        // outside the package store via install_dir, because hook scripts are
        // typically shared across multiple packs and removing them would break
        // sibling installations. This is a behavior change from the pre-9ebad89a
        // pattern that unconditionally removed every artifact with an
        // installed_path.
        let tempdir = TempDir::new().unwrap_or_else(|err| panic!("tempdir failed: {err}"));
        let hook_path = tempdir.path().join("nono-hook.sh");
        fs::write(&hook_path, "#!/bin/sh\n").unwrap_or_else(|err| panic!("write failed: {err}"));

        let mut artifacts = BTreeMap::new();
        artifacts.insert(
            "hooks/nono-hook.sh".to_string(),
            LockedArtifact {
                sha256: "abc123".to_string(),
                artifact_type: ArtifactType::Hook,
                installed_path: Some(hook_path.to_string_lossy().into_owned()),
            },
        );

        remove_external_artifacts(&LockedPackage {
            artifacts,
            ..LockedPackage::default()
        });

        assert!(hook_path.exists(), "shared hook script should be retained");
    }

    #[test]
    fn remove_external_artifacts_still_removes_non_hook_files() {
        // Companion to the hook-retention test: every other ArtifactType
        // (Script, Profile, Plugin, ...) still gets cleaned up when the
        // pack is removed. Hook is the ONLY whitelist.
        let tempdir = TempDir::new().unwrap_or_else(|err| panic!("tempdir failed: {err}"));
        let script_path = tempdir.path().join("helper.sh");
        fs::write(&script_path, "#!/bin/sh\n").unwrap_or_else(|err| panic!("write failed: {err}"));

        let mut artifacts = BTreeMap::new();
        artifacts.insert(
            "scripts/helper.sh".to_string(),
            LockedArtifact {
                sha256: "abc123".to_string(),
                artifact_type: ArtifactType::Script,
                installed_path: Some(script_path.to_string_lossy().into_owned()),
            },
        );

        remove_external_artifacts(&LockedPackage {
            artifacts,
            ..LockedPackage::default()
        });

        assert!(!script_path.exists(), "non-hook artifact should be removed");
    }

    #[test]
    fn compare_versions_honors_prerelease_ordering() {
        // PKGS-01 (upstream 9ebad89a): the new semver-backed compare_versions
        // honors prerelease ordering per SemVer 2.0.0 spec — `1.0.0-alpha.1`
        // sorts BEFORE `1.0.0` (the stable release). The previous lossy
        // `parse::<u64>().unwrap_or(0)` shape coerced `1.0.0-alpha.1` to
        // `(1, 0, 0)` and reported them as equal, which silently allowed
        // installing prereleases under min_nono_version constraints.
        let prerelease_vs_stable = compare_versions("1.0.0-alpha.1", "1.0.0")
            .unwrap_or_else(|err| panic!("version compare failed: {err}"));
        let stable_vs_prerelease = compare_versions("1.0.0", "1.0.0-alpha.1")
            .unwrap_or_else(|err| panic!("version compare failed: {err}"));

        assert_eq!(prerelease_vs_stable, Ordering::Less);
        assert_eq!(stable_vs_prerelease, Ordering::Greater);
    }

    // ---------------------------------------------------------------------
    // Phase 123 INTEG-01: caller-class coverage for the containment choke point
    // ---------------------------------------------------------------------

    fn write_test_lock(keys: &[&str]) {
        let mut packages = BTreeMap::new();
        for key in keys {
            packages.insert(
                (*key).to_string(),
                LockedPackage {
                    version: "1.0.0".to_string(),
                    ..Default::default()
                },
            );
        }
        package::write_lockfile(&package::Lockfile {
            lockfile_version: package::LOCKFILE_VERSION,
            registry: "https://registry.example.test".to_string(),
            packages,
        })
        .expect("write lockfile");
    }

    fn remove_args(package_ref: &str) -> RemoveArgs {
        RemoveArgs {
            package_ref: package_ref.to_string(),
            help: None,
        }
    }

    #[test]
    fn update_rejects_traversal_lockfile_key() {
        for key in ["../evil", "acme/.."] {
            crate::test_links::with_pack_env(|_| {
                write_test_lock(&[key]);
                let err = run_update(UpdateArgs {
                    package_ref: None,
                    // Unreachable on purpose: a fixed implementation must
                    // reject the key before any network call.
                    registry: Some("http://127.0.0.1:1".to_string()),
                    dry_run: true,
                    force: false,
                    help: None,
                })
                .expect_err("a traversal lockfile key must fail closed");
                let msg = err.to_string();
                assert!(msg.contains(key), "error must name the key: {msg}");
                assert!(
                    msg.contains("invalid package"),
                    "error must name the rule: {msg}"
                );
            });
        }
    }

    #[test]
    fn staging_dir_rejects_unsafe_namespace() {
        crate::test_links::with_pack_env(|_| {
            for ns in [".staging", "..", "a/b"] {
                assert!(
                    staging_dir_for(ns).is_err(),
                    "staging namespace {ns:?} must be rejected"
                );
            }
            let ok = staging_dir_for("acme").expect("valid namespace");
            let store = package::package_store_dir().expect("store");
            assert!(ok.starts_with(store.join(".staging")));
        });
    }

    #[test]
    fn remove_invalid_named_pack_still_works() {
        crate::test_links::with_pack_env(|_| {
            // `.hidden` is creatable on disk but rejected by the strict grammar.
            let dir = crate::test_links::write_test_pack("acme", ".hidden", None, false);
            std::fs::write(dir.join("marker.txt"), "x").expect("marker");
            write_test_lock(&["acme/.hidden"]);

            run_remove(remove_args("acme/.hidden"))
                .expect("an invalid-named pack must be removable");

            assert!(!dir.exists(), "install dir must be gone");
            let lock = package::read_lockfile().expect("lockfile");
            assert!(!lock.packages.contains_key("acme/.hidden"));
        });
    }

    #[test]
    fn remove_valid_pack_with_underscore_and_dot_works() {
        crate::test_links::with_pack_env(|_| {
            let dir = crate::test_links::write_test_pack("acme", "a_b.c", Some("abc"), false);
            write_test_lock(&["acme/a_b.c"]);
            let profiles = package::profiles_dir().expect("profiles dir");
            std::fs::create_dir_all(&profiles).expect("mkdir profiles");
            let link = profiles.join("a_b.c.json");
            crate::test_links::make_file_link(&link, &dir.join("profiles").join("abc.json"));

            run_remove(remove_args("acme/a_b.c")).expect("a valid pack must be removable");

            assert!(!dir.exists(), "install dir must be gone");
            assert!(
                std::fs::symlink_metadata(&link).is_err(),
                "profile link must be removed"
            );
        });
    }

    #[test]
    fn remove_failure_before_teardown_leaves_install_untouched() {
        crate::test_links::with_pack_env(|_| {
            let dir = crate::test_links::write_test_pack("acme", "widget", None, false);
            std::fs::write(dir.join("marker.txt"), "x").expect("marker");
            let lock_path = package::lockfile_path().expect("lock path");
            std::fs::write(&lock_path, "{ not json").expect("corrupt lockfile");

            run_remove(remove_args("acme/widget")).expect_err("corrupt lockfile is fatal");

            assert!(
                dir.join("marker.txt").exists(),
                "a fatal pre-check must not leave a half-removed pack"
            );
        });
    }

    #[test]
    fn remove_external_artifact_rejects_parent_dir_path() {
        let base = tempfile::tempdir().expect("tempdir");
        std::fs::create_dir(base.path().join("sub")).expect("mkdir sub");
        let victim = base.path().join("victim.txt");
        std::fs::write(&victim, "keep me").expect("victim");
        let traversal = format!("{}/sub/../victim.txt", base.path().display());

        let mut artifacts = BTreeMap::new();
        artifacts.insert(
            "x".to_string(),
            LockedArtifact {
                sha256: String::new(),
                artifact_type: ArtifactType::Instruction,
                installed_path: Some(traversal),
            },
        );
        let pkg = LockedPackage {
            version: "1.0.0".to_string(),
            artifacts,
            ..Default::default()
        };

        let logs = crate::test_links::capture_logs(|| remove_external_artifacts(&pkg));

        assert!(
            victim.exists(),
            "a ParentDir artifact path must not be deleted"
        );
        assert!(logs.contains("WARN"), "a warn must be logged: {logs}");
    }

    #[test]
    fn outdated_pack_ref_rejects_unsafe_lockfile_keys() {
        for bad in [
            "../evil/x",
            "acme/..",
            "acme/.hidden",
            "acme/nul",
            "acme/x@1.0.0",
            "a/b/c",
        ] {
            assert!(
                outdated_pack_ref(bad).is_none(),
                "unsafe key '{bad}' must be skipped"
            );
        }
        let ok = outdated_pack_ref("acme/widget").expect("valid key parses");
        assert_eq!(ok.key(), "acme/widget");
    }

    #[test]
    fn remove_external_artifact_rejects_relative_path() {
        // A relative installed_path would resolve against the process cwd, so
        // it must never be deleted even when it exists and has no `..`.
        let name = format!("nono_relative_artifact_victim_{}.txt", std::process::id());
        let cwd = std::env::current_dir().expect("cwd");
        let victim = cwd.join(&name);
        std::fs::write(&victim, "keep me").expect("victim");

        let mut artifacts = BTreeMap::new();
        artifacts.insert(
            "x".to_string(),
            LockedArtifact {
                sha256: String::new(),
                artifact_type: ArtifactType::Instruction,
                installed_path: Some(name.clone()),
            },
        );
        let pkg = LockedPackage {
            version: "1.0.0".to_string(),
            artifacts,
            ..Default::default()
        };

        let logs = crate::test_links::capture_logs(|| remove_external_artifacts(&pkg));
        let survived = victim.exists();
        let _ = std::fs::remove_file(&victim);

        assert!(survived, "a relative artifact path must not be deleted");
        assert!(logs.contains("WARN"), "a warn must be logged: {logs}");
    }
}
