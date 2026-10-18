use crate::cli::SandboxArgs;
use crate::{hooks, package, profile};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};

pub(crate) struct PreparedProfile {
    pub(crate) loaded_profile: Option<profile::Profile>,
    pub(crate) capability_elevation: bool,
    #[cfg(target_os = "linux")]
    pub(crate) wsl2_proxy_policy: profile::Wsl2ProxyPolicy,
    #[cfg(target_os = "linux")]
    pub(crate) af_unix_mediation: profile::LinuxAfUnixMediation,
    pub(crate) workdir_access: Option<profile::WorkdirAccess>,
    pub(crate) rollback_exclude_patterns: Vec<String>,
    pub(crate) rollback_exclude_globs: Vec<String>,
    pub(crate) network_profile: Option<String>,
    pub(crate) allow_domain: Vec<crate::profile::AllowDomainEntry>,
    /// Raw `deny_domain` entries from `profile.network.deny_domain`.
    pub(crate) deny_domain: Vec<String>,
    /// Raw `no_proxy` entries from `profile.network.no_proxy`. Profile-only
    /// (no `--no-proxy` CLI flag exists) — carried straight through to
    /// `EffectiveProxySettings`/`ProxyLaunchOptions` for the D-06 overlap
    /// validators in `proxy_runtime.rs`.
    pub(crate) no_proxy: Vec<String>,
    pub(crate) credentials: Vec<String>,
    pub(crate) custom_credentials: HashMap<String, profile::CustomCredentialDef>,
    pub(crate) upstream_proxy: Option<String>,
    pub(crate) upstream_bypass: Vec<String>,
    pub(crate) listen_ports: Vec<u16>,
    pub(crate) open_url_origins: Vec<String>,
    pub(crate) open_url_allow_localhost: bool,
    pub(crate) allow_launch_services: bool,
    pub(crate) bypass_protection_paths: Vec<PathBuf>,
    pub(crate) ignored_denial_paths: Vec<PathBuf>,
    pub(crate) suppressed_system_service_operations: Vec<String>,
    /// Plan 34-08a Task 3 (D-20 manual replay of upstream `1b412a7`):
    /// allow-list of environment variable names from `profile.environment.allow_vars`.
    /// `None` means inherit-all (default upstream behaviour); `Some([])`
    /// means strip all (fail-closed). Wired to the Unix execution path via
    /// `ExecConfig.allowed_env_vars`. Windows execution path uses the
    /// separate `exec_strategy_windows` module and does not consume this
    /// field; full Windows env-filter wiring tracked for a future plan
    /// (P34-DEFER-08a-1 if needed).
    pub(crate) allowed_env_vars: Option<Vec<String>>,
    /// Plan 34-08a Task 4 (D-20 replay of v0.52.0 `3657c935`): operator-
    /// controlled deny-list of environment variable names from
    /// `profile.environment.deny_vars`. `None` means no deny filter active.
    /// Wired to the Unix execution path via `ExecConfig.denied_env_vars`.
    pub(crate) denied_env_vars: Option<Vec<String>>,
    /// Expanded `environment.set_vars` entries (key, expanded-value). `None`
    /// when the profile has no `set_vars`. Values are expanded with
    /// [`profile::expand_vars`] at prepare time.
    pub(crate) set_vars: Option<Vec<(String, String)>>,
}

fn install_profile_hooks(profile_name: Option<&str>, profile: &profile::Profile, silent: bool) {
    if profile.hooks.hooks.is_empty() {
        return;
    }

    match hooks::install_profile_hooks(profile_name, &profile.hooks.hooks) {
        Ok(results) => {
            for (target, result) in results {
                match result {
                    hooks::HookInstallResult::Installed => {
                        if !silent {
                            eprintln!("  Installing {} hook to ~/.claude/hooks/", target);
                        }
                    }
                    hooks::HookInstallResult::Updated => {
                        if !silent {
                            eprintln!("  Updating {} hook (new version available)", target);
                        }
                    }
                    hooks::HookInstallResult::AlreadyInstalled
                    | hooks::HookInstallResult::Skipped => {}
                }
            }
        }
        Err(e) => {
            tracing::warn!("Failed to install profile hooks: {}", e);
            if !silent {
                eprintln!("  Warning: Failed to install hooks: {}", e);
            }
        }
    }
}

/// Verify that all packs declared in the profile are installed and intact.
///
/// For each pack:
/// 1. Check the pack directory exists
/// 2. Verify artifact SHA-256 digests against the lockfile
/// 3. Re-verify Sigstore bundles from the stored `.nono-trust.bundle` file
///    and check signer identity against the lockfile pin.
pub(crate) fn verify_profile_packs(
    packs: &[String],
    profile: &profile::Profile,
) -> crate::Result<()> {
    if let Some(hook) = [&profile.session_hooks.before, &profile.session_hooks.after]
        .into_iter()
        .flatten()
        .find(|hook| {
            hook.source_pack
                .as_ref()
                .is_some_and(|sp| !packs.contains(&sp.key()))
        })
    {
        // This indicates an internal logic error where the Profile was parsed, but the source_pack
        // the session hook references is not present in packs to check
        return Err(nono::NonoError::PackageInstall(format!(
            "session_hook {} unexpectedly is not part of the packs to verify",
            hook.script.display()
        )));
    }

    if packs.is_empty() {
        return Ok(());
    }

    let lockfile = package::read_lockfile()?;

    for pack_ref in packs {
        let parts: Vec<&str> = pack_ref.splitn(2, '/').collect();
        if parts.len() != 2 {
            return Err(nono::NonoError::PackageInstall(format!(
                "invalid pack reference '{}': expected <namespace>/<name>",
                pack_ref
            )));
        }
        let (namespace, name) = (parts[0], parts[1]);

        let install_dir = package::package_install_dir(namespace, name).map_err(|e| {
            nono::NonoError::PackageInstall(format!("invalid pack reference '{pack_ref}': {e}"))
        })?;
        if !install_dir.exists() {
            tracing::warn!(
                "Pack '{}' declared by profile but not installed. \
                 Install it with: nono pull {}",
                pack_ref,
                pack_ref
            );
            continue;
        }

        // D-20 replay of db073750 (C4): require a lockfile entry — missing entry
        // means the package was installed without proper metadata tracking.
        // Fail hard so users know to reinstall rather than silently skipping.
        let locked_pkg = lockfile.packages.get(pack_ref).ok_or_else(|| {
            nono::NonoError::PackageVerification {
                package: pack_ref.clone(),
                reason: format!(
                    "pack '{}' has no lockfile entry - reinstall with: nono pull {} --force",
                    pack_ref, pack_ref
                ),
            }
        })?;

        // WR-02: read the install layout (installer's key -> path mapping) once;
        // the same manifest bytes are trust-verified by verify_pack_trust below.
        let layout = read_pack_layout(pack_ref, &install_dir, locked_pkg)?;

        // Verify that session hook scripts attributed to this pack are the
        // installed location of a locked artifact (installer mapping). A hook
        // script that exists on disk but is not a locked artifact was never
        // attested by Sigstore — reject it.
        for script_path in [&profile.session_hooks.before, &profile.session_hooks.after]
            .into_iter()
            .flatten()
            .filter(|hook| {
                hook.source_pack
                    .as_ref()
                    .is_some_and(|sp| sp.key() == *pack_ref)
            })
            .map(|hook| hook.script.as_path())
        {
            let relative_path = script_path
                .strip_prefix(&install_dir)
                .map_err(|_| {
                    nono::NonoError::PackageInstall(format!(
                        "session_hook with path {} is not within the pack",
                        script_path.display()
                    ))
                })?
                .to_str()
                .ok_or_else(|| {
                    nono::NonoError::PackageInstall("Invalid script_path characters".to_string())
                })?;
            if !layout.is_locked_install_path(Path::new(relative_path)) {
                return Err(nono::NonoError::PackageInstall(format!(
                    "session_hook with path {} is not a declared artifact in the pack lockfile",
                    script_path.display()
                )));
            }
        }

        verify_pack_trust(pack_ref, &install_dir, locked_pkg, &layout)?;
    }

    Ok(())
}

/// Install layout of a pack, derived from its own `package.json` with the
/// installer's mapping (WR-02).
///
/// The lockfile key and the trust-bundle `artifact` of an artifact are its
/// download filename (the manifest `path`), while the installer places it at a
/// type-derived path (`profiles/<install_as>.json`, `instructions/<file>`,
/// `groups.json`, ...). The verifier must locate files the same way, so the
/// mapping is computed with the installer's own
/// [`crate::package_cmd::installed_artifact_relative_path`], never re-derived.
///
/// `manifest_bytes` are the exact bytes the mapping was parsed from; the
/// trust-bundle pass Sigstore-verifies these same bytes for the `package.json`
/// entry, so the mapping is only trusted once the manifest it came from is.
pub(crate) struct PackLayout {
    manifest_bytes: Vec<u8>,
    /// Lockfile key -> install-relative path. Always contains `package.json`.
    paths: BTreeMap<String, PathBuf>,
    /// Lockfile key of the pack's Groups artifact, if the manifest declares one.
    groups_key: Option<String>,
}

impl PackLayout {
    /// Lockfile key of the manifest-declared Groups artifact, if any.
    pub(crate) fn groups_key(&self) -> Option<&str> {
        self.groups_key.as_deref()
    }

    fn installed_path(&self, artifact_name: &str) -> Option<&Path> {
        self.paths.get(artifact_name).map(PathBuf::as_path)
    }

    /// Is `relative` (component-equal) the install path of a pack artifact
    /// other than the manifest itself? Every such artifact is a lockfile
    /// artifact (enforced by [`read_pack_layout`]).
    fn is_locked_install_path(&self, relative: &Path) -> bool {
        self.paths.iter().any(|(key, path)| {
            key != PACKAGE_MANIFEST_ARTIFACT && path.components().eq(relative.components())
        })
    }
}

/// Read `package.json` once and map every artifact key to its install path.
///
/// Fails closed when the manifest is missing or unparseable, when the
/// installer's mapping rejects an artifact (or two artifacts collide), when a
/// lockfile artifact is not declared by the manifest (unmapped), or when a
/// manifest artifact is absent from the lockfile (it would be loadable but
/// never hash-checked).
pub(crate) fn read_pack_layout(
    pack_ref: &str,
    install_dir: &Path,
    locked_pkg: &package::LockedPackage,
) -> crate::Result<PackLayout> {
    let verification_error = |reason: String| nono::NonoError::PackageVerification {
        package: pack_ref.to_string(),
        reason,
    };
    let manifest_path = install_dir.join(PACKAGE_MANIFEST_ARTIFACT);
    let manifest_bytes = std::fs::read(&manifest_path).map_err(|e| {
        verification_error(format!(
            "pack '{}' manifest {} could not be read ({}) - reinstall with: nono pull {} --force",
            pack_ref, PACKAGE_MANIFEST_ARTIFACT, e, pack_ref
        ))
    })?;
    let manifest: package::PackageManifest =
        serde_json::from_slice(&manifest_bytes).map_err(|e| {
            verification_error(format!(
                "pack '{}' manifest {} is not valid ({}) - reinstall with: nono pull {} --force",
                pack_ref, PACKAGE_MANIFEST_ARTIFACT, e, pack_ref
            ))
        })?;
    crate::package_cmd::validate_manifest_install_paths(&manifest).map_err(|e| {
        verification_error(format!(
            "pack '{}' manifest has an invalid install layout ({}) - reinstall with: nono pull {} --force",
            pack_ref, e, pack_ref
        ))
    })?;

    let mut paths: BTreeMap<String, PathBuf> = BTreeMap::new();
    paths.insert(
        PACKAGE_MANIFEST_ARTIFACT.to_string(),
        PathBuf::from(PACKAGE_MANIFEST_ARTIFACT),
    );
    let mut groups_key = None;
    for artifact in &manifest.artifacts {
        let relative = crate::package_cmd::installed_artifact_relative_path(artifact)
            .map_err(|e| {
                verification_error(format!(
                    "pack '{}' manifest artifact '{}' has no valid install path ({}) - reinstall with: nono pull {} --force",
                    pack_ref, artifact.path, e, pack_ref
                ))
            })?;
        if paths
            .insert(artifact.path.clone(), PathBuf::from(relative))
            .is_some()
        {
            return Err(verification_error(format!(
                "pack '{}' manifest declares artifact '{}' more than once - reinstall with: nono pull {} --force",
                pack_ref, artifact.path, pack_ref
            )));
        }
        if !locked_pkg.artifacts.contains_key(&artifact.path) {
            return Err(verification_error(format!(
                "pack '{}' manifest artifact '{}' is not in the lockfile - reinstall with: nono pull {} --force",
                pack_ref, artifact.path, pack_ref
            )));
        }
        if artifact.artifact_type == package::ArtifactType::Groups {
            groups_key = Some(artifact.path.clone());
        }
    }
    for locked_name in locked_pkg.artifacts.keys() {
        if !paths.contains_key(locked_name) {
            return Err(verification_error(format!(
                "lockfile artifact '{}' is not declared by the manifest of pack '{}' - reinstall with: nono pull {} --force",
                locked_name, pack_ref, pack_ref
            )));
        }
    }
    Ok(PackLayout {
        manifest_bytes,
        paths,
        groups_key,
    })
}

/// Verify an installed pack's artifacts end to end against `layout` (from
/// [`read_pack_layout`], whose manifest bytes are the ones verified here): the
/// stored trust bundle and signer pin must exist, then SHA-256 of every locked
/// artifact (at its installer-mapped path) against the lockfile, then the
/// stored Sigstore bundles with the coverage invariant and signer pin.
///
/// Shared entry point for every loader that reads files out of a pack install
/// directory (profile packs and pack policy groups): nothing is loaded from the
/// pack unless this returns `Ok`.
#[must_use = "a pack must not be loaded unless trust verification succeeded"]
pub(crate) fn verify_pack_trust(
    pack_ref: &str,
    install_dir: &Path,
    locked_pkg: &package::LockedPackage,
    layout: &PackLayout,
) -> crate::Result<()> {
    let bundle_path = require_pack_bundle(pack_ref, install_dir)?;
    let pinned_signer = require_signer_pin(pack_ref, locked_pkg)?;
    verify_locked_artifact_hashes(pack_ref, install_dir, locked_pkg, layout)?;
    verify_stored_bundles(
        install_dir,
        &bundle_path,
        pack_ref,
        Some(pinned_signer),
        &locked_pkg.artifacts,
        layout,
    )
}

/// Check each locked artifact exists at its installer-mapped path in
/// `install_dir` and matches its lockfile SHA-256.
fn verify_locked_artifact_hashes(
    pack_ref: &str,
    install_dir: &Path,
    locked_pkg: &package::LockedPackage,
    layout: &PackLayout,
) -> crate::Result<()> {
    for (artifact_name, locked_artifact) in &locked_pkg.artifacts {
        let relative = layout.installed_path(artifact_name).ok_or_else(|| {
            nono::NonoError::PackageVerification {
                package: pack_ref.to_string(),
                reason: format!(
                    "lockfile artifact '{}' has no install path in pack '{}' - reinstall with: nono pull {} --force",
                    artifact_name, pack_ref, pack_ref
                ),
            }
        })?;
        let artifact_path = install_dir.join(relative);
        if !artifact_path.exists() {
            return Err(nono::NonoError::PackageInstall(format!(
                "pack '{}' is missing artifact '{}'. Reinstall with: nono pull {} --force",
                pack_ref, artifact_name, pack_ref
            )));
        }

        let bytes = std::fs::read(&artifact_path).map_err(|e| {
            nono::NonoError::PackageInstall(format!(
                "failed to read artifact '{}' in pack '{}': {}",
                artifact_name, pack_ref, e
            ))
        })?;
        let digest = Sha256::digest(&bytes);
        let hash = digest
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>();
        if hash != locked_artifact.sha256 {
            return Err(nono::NonoError::PackageInstall(format!(
                "pack '{}' artifact '{}' has been tampered with.\n\
                 Expected: {}\n\
                 Found:    {}\n\
                 Reinstall with: nono pull {} --force",
                pack_ref, artifact_name, locked_artifact.sha256, hash, pack_ref
            )));
        }
    }
    Ok(())
}

/// D-20 replay of db073750 (C4): require a .nono-trust.bundle — if the
/// bundle is missing the pack cannot be re-verified and the install is
/// considered corrupted. Fail hard so users know to reinstall.
fn require_pack_bundle(pack_ref: &str, install_dir: &Path) -> crate::Result<PathBuf> {
    let bundle_path = install_dir.join(".nono-trust.bundle");
    if !bundle_path.exists() {
        return Err(nono::NonoError::PackageVerification {
            package: pack_ref.to_string(),
            reason: format!(
                "pack '{}' is missing .nono-trust.bundle - reinstall with: nono pull {} --force",
                pack_ref, pack_ref
            ),
        });
    }
    Ok(bundle_path)
}

/// Require the lockfile signer pin for the pack.
fn require_signer_pin<'a>(
    pack_ref: &str,
    locked_pkg: &'a package::LockedPackage,
) -> crate::Result<&'a str> {
    locked_pkg
        .provenance
        .as_ref()
        .map(|p| p.signer_identity.as_str())
        .ok_or_else(|| nono::NonoError::PackageVerification {
            package: pack_ref.to_string(),
            reason: format!(
                "pack '{}' has no signer identity in the lockfile - reinstall with: nono pull {} --force",
                pack_ref, pack_ref
            ),
        })
}

/// Bundle entry name for the pack manifest, which the lockfile does not list.
const PACKAGE_MANIFEST_ARTIFACT: &str = "package.json";

fn canonical_signer(uri: &str) -> &str {
    uri.rsplit_once('@').map_or(uri, |(prefix, _)| prefix)
}

/// Re-verify each artifact's Sigstore bundle from the stored trust bundle file.
///
/// Runs in two phases. The first phase is a non-crypto pre-pass over ALL entries
/// (name set, coverage, path safety, existence, binding, digests) and completes
/// before any bundle is parsed or verified, so the outcome never depends on entry
/// order. The second phase performs the Sigstore verification on the bytes read
/// in the first phase, so the hashed file and the signer-checked file are one read
/// of one path.
fn verify_stored_bundles(
    install_dir: &Path,
    bundle_path: &Path,
    pack_ref: &str,
    pinned_signer: Option<&str>,
    locked_artifacts: &BTreeMap<String, package::LockedArtifact>,
    layout: &PackLayout,
) -> crate::Result<()> {
    let verification_error = |reason: String| nono::NonoError::PackageVerification {
        package: pack_ref.to_string(),
        reason,
    };

    let bundle_content = std::fs::read_to_string(bundle_path).map_err(|e| {
        nono::NonoError::PackageInstall(format!(
            "failed to read trust bundle for pack '{}': {}",
            pack_ref, e
        ))
    })?;

    let entries: Vec<serde_json::Value> = serde_json::from_str(&bundle_content).map_err(|e| {
        nono::NonoError::PackageInstall(format!(
            "failed to parse trust bundle for pack '{}': {}",
            pack_ref, e
        ))
    })?;

    // Pre-pass 1: the bundle and the lockfile must describe the same artifact set.
    let mut seen: BTreeSet<&str> = BTreeSet::new();
    for entry in &entries {
        let artifact_name = entry
            .get("artifact")
            .and_then(|v| v.as_str())
            .ok_or_else(|| {
                nono::NonoError::PackageInstall(format!(
                    "trust bundle entry missing 'artifact' field in pack '{}'",
                    pack_ref
                ))
            })?;
        if !seen.insert(artifact_name) {
            return Err(verification_error(format!(
                "duplicate trust bundle entry for '{}' - reinstall with: nono pull {} --force",
                artifact_name, pack_ref
            )));
        }
        if artifact_name != PACKAGE_MANIFEST_ARTIFACT
            && !locked_artifacts.contains_key(artifact_name)
        {
            return Err(verification_error(format!(
                "trust bundle entry for '{}' is not in the lockfile - reinstall with: nono pull {} --force",
                artifact_name, pack_ref
            )));
        }
    }
    for locked_name in locked_artifacts.keys() {
        if !seen.contains(locked_name.as_str()) {
            return Err(verification_error(format!(
                "no trust bundle entry for '{}' - reinstall with: nono pull {} --force",
                locked_name, pack_ref
            )));
        }
    }
    if !seen.contains(PACKAGE_MANIFEST_ARTIFACT) {
        return Err(verification_error(format!(
            "no trust bundle entry for '{}' - reinstall with: nono pull {} --force",
            PACKAGE_MANIFEST_ARTIFACT, pack_ref
        )));
    }

    // Pre-pass 2: per-entry path, binding and digest checks; keep the bytes read.
    struct Checked<'a> {
        artifact_name: &'a str,
        bundle_value: &'a serde_json::Value,
        expected_digest: &'a str,
        artifact_bytes: Vec<u8>,
    }
    let mut checked: Vec<Checked<'_>> = Vec::with_capacity(entries.len());
    for entry in &entries {
        let artifact_name = entry
            .get("artifact")
            .and_then(|v| v.as_str())
            .ok_or_else(|| {
                nono::NonoError::PackageInstall(format!(
                    "trust bundle entry missing 'artifact' field in pack '{}'",
                    pack_ref
                ))
            })?;

        // Resolve the installed path from the bundle entry, falling back to
        // the artifact filename for backwards compatibility with bundles
        // produced before the installed_path field was added (D-32-15).
        let installed_path = entry
            .get("installed_path")
            .and_then(|v| v.as_str())
            .unwrap_or(artifact_name);

        let bundle_value = entry.get("bundle").ok_or_else(|| {
            nono::NonoError::PackageInstall(format!(
                "trust bundle entry missing 'bundle' field for '{}' in pack '{}'",
                artifact_name, pack_ref
            ))
        })?;

        // Require the digest field so we can verify the stored artifact
        // matches the bundle's recorded digest (stricter than verify_bundle_subject_name).
        let expected_digest = entry
            .get("digest")
            .and_then(|v| v.as_str())
            .ok_or_else(|| {
                nono::NonoError::PackageInstall(format!(
                    "trust bundle entry missing 'digest' field for '{}' in pack '{}'",
                    artifact_name, pack_ref
                ))
            })?;

        // Validate installed_path before using it to locate the artifact on
        // disk (defense-in-depth against path traversal in attacker-crafted bundles).
        let safe_installed_path =
            validate_bundle_relative_path(installed_path, artifact_name, pack_ref)?;
        let artifact_path = install_dir.join(safe_installed_path);
        if !artifact_path.exists() {
            return Err(verification_error(format!(
                "trust bundle entry for '{}' points at a missing path ('{}') - reinstall with: nono pull {} --force",
                artifact_name, installed_path, pack_ref
            )));
        }

        // The file that is hashed and signer-checked is the file the
        // installer placed for this artifact (WR-02): installed_path must be
        // component-equal to the installer's mapping of the artifact key, as
        // read from the manifest. An unmapped artifact fails closed.
        let expected_path = layout.installed_path(artifact_name).ok_or_else(|| {
            verification_error(format!(
                "trust bundle entry for '{}' has no install path in the pack manifest - reinstall with: nono pull {} --force",
                artifact_name, pack_ref
            ))
        })?;
        if !safe_installed_path
            .components()
            .eq(expected_path.components())
        {
            return Err(verification_error(format!(
                "trust bundle entry for '{}' has installed_path '{}' which does not match artifact install location - reinstall with: nono pull {} --force",
                artifact_name, installed_path, pack_ref
            )));
        }

        // The manifest is verified from the exact bytes its layout was parsed
        // from (one read), not from a re-read of package.json.
        let artifact_bytes = if artifact_name == PACKAGE_MANIFEST_ARTIFACT {
            layout.manifest_bytes.clone()
        } else {
            std::fs::read(&artifact_path).map_err(|e| {
                nono::NonoError::PackageInstall(format!(
                    "failed to read '{}' for bundle verification in pack '{}': {}",
                    artifact_name, pack_ref, e
                ))
            })?
        };
        let actual_digest = Sha256::digest(&artifact_bytes)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>();
        if actual_digest != expected_digest {
            return Err(verification_error(format!(
                "trust bundle digest for '{}' does not match the installed file - reinstall with: nono pull {} --force",
                artifact_name, pack_ref
            )));
        }
        if let Some(locked) = locked_artifacts.get(artifact_name) {
            if actual_digest != locked.sha256 {
                return Err(verification_error(format!(
                    "installed file for '{}' does not match the lockfile digest - reinstall with: nono pull {} --force",
                    artifact_name, pack_ref
                )));
            }
        }

        checked.push(Checked {
            artifact_name,
            bundle_value,
            expected_digest,
            artifact_bytes,
        });
    }

    let trusted_root = nono::trust::load_production_trusted_root()?;
    let policy = nono::trust::VerificationPolicy::any_identity();

    for item in &checked {
        let artifact_name = item.artifact_name;
        let bundle_json = serde_json::to_string(item.bundle_value).map_err(|e| {
            nono::NonoError::PackageInstall(format!(
                "failed to serialize bundle for '{}' in pack '{}': {}",
                artifact_name, pack_ref, e
            ))
        })?;

        let bundle = nono::trust::load_bundle_from_str(
            &bundle_json,
            Path::new(&format!("{}.bundle", artifact_name)),
        )?;

        // Verify that the bundle's subjects contain the expected artifact name
        // and sha256 digest (more precise than verify_bundle_subject_name which
        // only checks the name, not the digest value).
        let subjects = nono::trust::extract_all_subjects(
            &bundle,
            Path::new(&format!("{}.bundle", artifact_name)),
        )?;
        if !subjects
            .iter()
            .any(|(name, digest)| name == artifact_name && digest == item.expected_digest)
        {
            return Err(nono::NonoError::PackageInstall(format!(
                "trust bundle for '{}' in pack '{}' does not contain the expected subject digest",
                artifact_name, pack_ref
            )));
        }
        nono::trust::verify_bundle(
            &item.artifact_bytes,
            &bundle,
            &trusted_root,
            &policy,
            Path::new(artifact_name),
        )
        .map_err(|e| {
            nono::NonoError::PackageInstall(format!(
                "Sigstore verification failed for '{}' in pack '{}': {}\n\
                 Reinstall with: nono pull {} --force",
                artifact_name, pack_ref, e, pack_ref
            ))
        })?;

        // Check the verified signer identity against the lockfile pin.
        // All artifacts in a pack share the same signer, so we check on each
        // entry and fail fast on any mismatch.
        if let Some(pinned) = pinned_signer {
            let identity = nono::trust::extract_signer_identity(&bundle, Path::new(artifact_name))?;
            let verified_uri = match &identity {
                nono::trust::SignerIdentity::Keyless {
                    repository,
                    workflow,
                    git_ref,
                    ..
                } => format!("https://github.com/{repository}/{workflow}@{git_ref}"),
                nono::trust::SignerIdentity::Keyed { key_id } => {
                    format!("keyed:{key_id}")
                }
            };
            // Strip @<git_ref> for canonical comparison — we pin repo+workflow,
            // not the specific tag that triggered each release.
            if canonical_signer(verified_uri.as_str()) != canonical_signer(pinned) {
                return Err(nono::NonoError::PackageVerification {
                    package: pack_ref.to_string(),
                    reason: format!(
                        "signer identity mismatch for '{}': bundle was signed by '{}' \
                         but lockfile pins '{}'. Reinstall with: nono pull {} --force",
                        artifact_name, verified_uri, pinned, pack_ref
                    ),
                });
            }
        }
    }

    Ok(())
}

/// Validate that `installed_path` from a `.nono-trust.bundle` entry is safe
/// to use as a path relative to the package install directory.
///
/// Rejects empty strings, absolute paths, and any path component that is not
/// `Component::Normal` (i.e., `..`, `.`, root `/`, Windows drive prefixes).
/// This is defense-in-depth against attacker-crafted bundle files with unsafe
/// `installed_path` values (T-48-08-01; CLAUDE.md § Path Handling).
///
/// Uses path-component comparison per CLAUDE.md § Common Footguns #1 (never
/// string `starts_with()`).
fn validate_bundle_relative_path<'a>(
    installed_path: &'a str,
    artifact_name: &str,
    pack_ref: &str,
) -> crate::Result<&'a Path> {
    let path = Path::new(installed_path);
    if installed_path.is_empty() || path.is_absolute() {
        return Err(nono::NonoError::PackageInstall(format!(
            "trust bundle entry for '{}' in pack '{}' has unsafe installed_path '{}'",
            artifact_name, pack_ref, installed_path
        )));
    }
    for component in path.components() {
        match component {
            std::path::Component::Normal(_) => {}
            _ => {
                return Err(nono::NonoError::PackageInstall(format!(
                    "trust bundle entry for '{}' in pack '{}' has unsafe installed_path '{}'",
                    artifact_name, pack_ref, installed_path
                )));
            }
        }
    }
    Ok(path)
}

fn expand_bypass_protection_path(path: &Path, workdir: &Path) -> PathBuf {
    let path_str = path.to_string_lossy();
    let expanded = profile::expand_vars(&path_str, workdir).unwrap_or_else(|_| path.to_path_buf());
    if expanded.exists() {
        expanded.canonicalize().unwrap_or(expanded)
    } else {
        expanded
    }
}

fn collect_bypass_protection_paths(
    loaded_profile: Option<&profile::Profile>,
    cli_bypass_protection: &[PathBuf],
    workdir: &Path,
) -> Vec<PathBuf> {
    let mut paths: Vec<PathBuf> = loaded_profile
        .map(|profile| {
            profile
                .policy
                .bypass_protection
                .iter()
                .filter_map(|template| {
                    profile::expand_vars(template, workdir)
                        .ok()
                        .map(|expanded| {
                            if expanded.exists() {
                                expanded.canonicalize().unwrap_or(expanded)
                            } else {
                                expanded
                            }
                        })
                })
                .collect()
        })
        .unwrap_or_default();

    for path in cli_bypass_protection {
        let canonical = expand_bypass_protection_path(path, workdir);
        if !paths.contains(&canonical) {
            paths.push(canonical);
        }
    }

    paths
}

/// Plan 35-02 (REQ-PORT-CLOSURE-06 / P34-DEFER-09-1): cherry-pick of
/// upstream `bdf183e9` (v0.44.0) — pre-create `~/.config/nono/profiles/`
/// BEFORE the caller (sandbox_prepare.rs:298 → Sandbox::apply →
/// landlock::restrict_self) locks the filesystem ruleset. Landlock is
/// strictly allow-list and requires the parent directory of any
/// granted child path to exist at ruleset-apply time, even when the
/// child path is explicitly granted write. Without this pre-create,
/// first-run `nono run` on a clean install (with `~/.config/nono/`
/// missing) produces a confusing `No such file or directory` error
/// pointing at the profiles path.
///
/// macOS and Windows are compile-time no-ops (Seatbelt and Windows
/// Job-Object sandbox have no equivalent restriction).
#[cfg(target_os = "linux")]
fn pre_create_landlock_profiles_dir() -> crate::Result<()> {
    let dir = crate::config::user_profiles_dir()?;
    std::fs::create_dir_all(&dir).map_err(nono::NonoError::Io)?;
    Ok(())
}

/// Pre-create the profile-drafts directory if missing. Cross-platform
/// (unlike the Linux-only `pre_create_landlock_profiles_dir`). Best-effort:
/// non-fatal if the create fails (the actual create happens in setup_profiles).
/// Phase 36.5 D-36.5-B1.
fn pre_create_drafts_dir() {
    if let Ok(drafts_dir) = crate::package::profile_drafts_dir() {
        let _ = std::fs::create_dir_all(&drafts_dir);
    }
}

/// Expand the values of `environment.set_vars` using the same variable
/// substitution as profile paths (`$HOME`, `~`, `$WORKDIR`, `$TMPDIR`,
/// `$XDG_*`, `$NONO_PACKAGES`). Keys are preserved verbatim. Returns `None`
/// when the profile has no `set_vars`. Expansion errors are fatal so a
/// misconfigured value never silently reaches the child.
fn expand_profile_set_vars(
    loaded_profile: Option<&profile::Profile>,
    workdir: &Path,
) -> crate::Result<Option<Vec<(String, String)>>> {
    let Some(env_config) = loaded_profile.and_then(|profile| profile.environment.as_ref()) else {
        return Ok(None);
    };
    if env_config.set_vars.is_empty() {
        return Ok(None);
    }

    // Sort keys for deterministic ordering (HashMap iteration order is random).
    let mut keys: Vec<&String> = env_config.set_vars.keys().collect();
    keys.sort();

    let mut expanded = Vec::with_capacity(keys.len());
    for key in keys {
        let Some(value) = env_config.set_vars.get(key) else {
            continue;
        };
        let expanded_value = profile::expand_vars(value, workdir)?
            .to_string_lossy()
            .into_owned();
        expanded.push((key.clone(), expanded_value));
    }
    Ok(Some(expanded))
}

/// Convert a `Vec<[u16; 2]>` profile-schema range list into the `(u16, u16)`
/// tuple shape `nono::capability::merge_port_ranges` expects.
fn to_range_tuples(ranges: &[[u16; 2]]) -> Vec<(u16, u16)> {
    ranges.iter().map(|&[start, end]| (start, end)).collect()
}

/// PROF-03 (110-04): validate `open_port_range`/`listen_port_range` at
/// profile-prepare time, before any sandbox capability is constructed
/// (T-110-10 / T-110-11).
///
/// 1. Rejects any `[start, end]` entry (in either field) where `start > end`.
/// 2. On macOS only, re-checks the combined `open_port_range` +
///    `listen_port_range` port count against
///    `nono::capability::MACOS_PORT_RANGE_LIMIT` — a deliberate
///    defense-in-depth duplicate of the sandbox-layer check in
///    `nono::sandbox::macos::generate_profile`, giving an earlier, clearer
///    error before the sandbox layer is even reached.
fn validate_port_ranges(profile: &profile::Profile) -> crate::Result<()> {
    for (label, ranges) in [
        ("open_port_range", &profile.network.open_port_range),
        ("listen_port_range", &profile.network.listen_port_range),
    ] {
        for &[start, end] in ranges {
            if start > end {
                return Err(nono::NonoError::ProfileParse(format!(
                    "{label} entry [{start}, {end}] is invalid: start must be <= end"
                )));
            }
        }
    }

    #[cfg(target_os = "macos")]
    check_macos_port_range_cap(profile)?;

    Ok(())
}

/// Pure, platform-independent helper (unit-testable on every host) backing
/// the macOS-only cumulative cap pre-check in [`validate_port_ranges`]. Only
/// invoked in production code under `#[cfg(target_os = "macos")]` — Linux
/// has no such restriction (D-05) — but kept callable under `#[cfg(test)]`
/// on every platform so the "exceeds the macOS limit" error path has direct
/// unit coverage regardless of which OS runs the test suite.
#[cfg(any(target_os = "macos", test))]
fn check_macos_port_range_cap(profile: &profile::Profile) -> crate::Result<()> {
    let merged_open =
        nono::capability::merge_port_ranges(&to_range_tuples(&profile.network.open_port_range));
    let merged_listen =
        nono::capability::merge_port_ranges(&to_range_tuples(&profile.network.listen_port_range));
    let total_range_ports: u32 = merged_open
        .iter()
        .chain(merged_listen.iter())
        .map(|&(s, e)| (e as u32).saturating_sub(s as u32).saturating_add(1))
        .fold(0u32, |acc, n| acc.saturating_add(n));
    if total_range_ports > nono::capability::MACOS_PORT_RANGE_LIMIT {
        return Err(nono::NonoError::ProfileParse(format!(
            "combined open_port_range + listen_port_range ranges expand to {} unique \
             ports, which exceeds the macOS limit of {} (sandbox_init crashes above \
             ~17,770 rules); use smaller or fewer ranges",
            total_range_ports,
            nono::capability::MACOS_PORT_RANGE_LIMIT
        )));
    }
    Ok(())
}

/// Build the discrete `listen_ports` carry-through for `PreparedProfile`:
/// the existing discrete `network.listen_port` values, plus every port
/// unrolled from each merged `network.listen_port_range` entry.
///
/// `open_port_range` does NOT get this treatment — it flows to
/// `CapabilitySet.localhost_port_ranges()` via `capability_ext.rs` instead
/// (plan 110-05's scope), matching upstream's own design where only
/// `open_port_range` reaches `CapabilitySet` as a range (confirmed via
/// `git show d5803b99 -- crates/nono-cli/src/profile_runtime.rs`).
fn build_listen_ports(profile: &profile::Profile) -> crate::Result<Vec<u16>> {
    let mut ports = profile.network.listen_port.clone();
    let merged_ranges =
        nono::capability::merge_port_ranges(&to_range_tuples(&profile.network.listen_port_range));
    for (start, end) in merged_ranges {
        if start == 0 {
            return Err(nono::NonoError::ConfigParse(
                "listen_port_range entry starting at 0 is invalid; port 0 has no defined \
                 meaning in a range"
                    .to_string(),
            ));
        }
        ports.extend(start..=end);
    }
    Ok(ports)
}

/// Validate `environment.allow_vars` / `deny_vars` patterns at profile-prepare
/// time (Phase 123 D-02). A malformed pattern (empty, or containing `=`, NUL
/// or whitespace) is fatal and names the offending pattern, so a bad filter
/// can never silently admit or deny everything. Uses the same validator as
/// the clap `--env-allow` / `--env-deny` value parser.
fn validate_profile_env_patterns(profile: &profile::Profile) -> crate::Result<()> {
    if let Some(env_config) = profile.environment.as_ref() {
        for (field, patterns) in [
            ("allow_vars", &env_config.allow_vars),
            ("deny_vars", &env_config.deny_vars),
        ] {
            if let Some(err) = crate::exec_strategy::validate_env_var_patterns(patterns, field) {
                return Err(nono::NonoError::ProfileParse(err));
            }
        }
    }
    Ok(())
}

/// Prepare the profile-derived configuration for sandbox execution.
///
/// Phase 37 D-12: takes a [`profile::ResolveContext`] so callers in the
/// `nono run` / `nono wrap` handlers can honor `--no-auto-pull`. Sites that
/// don't care about auto-pull suppression supply
/// `&profile::ResolveContext::default()` (or go through the
/// [`crate::sandbox_prepare::prepare_sandbox`] legacy wrapper, which does so
/// automatically).
pub(crate) fn prepare_profile_with_context(
    args: &SandboxArgs,
    silent: bool,
    workdir: &Path,
    resolve_ctx: &profile::ResolveContext,
) -> crate::Result<PreparedProfile> {
    #[cfg(target_os = "linux")]
    pre_create_landlock_profiles_dir()?;

    // Phase 36.5: pre-create profile-drafts dir cross-platform (D-36.5-B1).
    pre_create_drafts_dir();

    let loaded_profile = if let Some(ref profile_name) = args.profile {
        let profile = profile::load_profile_with_context(profile_name, resolve_ctx)?;
        // Phase 36.5: enforce package status (e.g., refuse load if installed
        // pack is yanked). Mitigates T-36.5-06 (registry-spoof — RegistryClient
        // routes through resolve_registry_url allowlist) and provides the
        // upstream's ActionRequired second-callsite for yanked packs.
        // Advisory-only by default; strict via NONO_REQUIRE_PACK_STATUS=1.
        crate::package_status::enforce_for_active_profile(Some(profile_name.as_str()), silent)?;
        // If the profile was addressed by pack ref (e.g. --profile always-further/hermes),
        // ensure that pack is verified even if the profile JSON doesn't list it in `packs`.
        // Pack refs are injected into profile.packs at load time for every
        // pack-store resolution — both direct registry refs and name/alias
        // paths — so no post-hoc lookup is needed here.
        let mut packs_to_verify = profile.packs.clone();

        // For direct registry refs the pack key may not yet be in packs if
        // load_registry_profile found the pack installed but the profile JSON
        // predates the injection convention. Guard with a fallback.
        if profile::is_registry_ref(profile_name) {
            let key = profile_name
                .as_str()
                .split_once('@')
                .map_or(profile_name.as_str(), |(p, _)| p)
                .to_string();
            if !packs_to_verify.contains(&key) {
                packs_to_verify.push(key);
            }
        }

        // `--dry-run` resolves the profile and prints the capabilities it
        // *would* apply, then exits without ever building the sandbox or
        // executing the target command (see command_runtime::run_command).
        // Pack verification (lockfile digest + signed trust bundle) gates the
        // execution of pack-shipped code; a preview executes nothing, so it is
        // not a verification boundary. Skipping it here keeps `--dry-run`
        // usable to inspect a pack's profile before a managed `nono pull`
        // completes. A real run still hits verify_profile_packs below and is
        // rejected if unverified.
        //
        // WR-05: this is NOT a recovery path for packs with broken metadata.
        // Any installed pack that ships `groups.json` is fully trust-verified
        // on EVERY invocation, `--dry-run` included, because pack groups are
        // policy merged by `policy::load_embedded_policy` ->
        // `load_package_groups` (fail closed). Such a pack with a missing
        // trust bundle or lockfile entry aborts `--dry-run` too; the remedy
        // is `nono pull <pack> --force`.
        if args.dry_run {
            if !packs_to_verify.is_empty() && !silent {
                eprintln!(
                    "  Skipping pack verification on --dry-run ({} pack(s)); a real run verifies them",
                    packs_to_verify.len()
                );
            }
        } else {
            verify_profile_packs(&packs_to_verify, &profile)?;

            if !packs_to_verify.is_empty() && !silent {
                eprintln!("  Verified {} pack(s)", packs_to_verify.len());
            }
        }
        install_profile_hooks(Some(profile_name.as_str()), &profile, silent);
        Some(profile)
    } else {
        None
    };

    // PROF-03 (110-04): validate open_port_range/listen_port_range at
    // profile-prepare time, before any sandbox capability is constructed.
    // This gives operators a clear, early parse-time error instead of a
    // late sandbox-apply-time failure (T-110-10 / T-110-11).
    if let Some(profile) = loaded_profile.as_ref() {
        validate_port_ranges(profile)?;
        validate_profile_env_patterns(profile)?;
    }

    Ok(PreparedProfile {
        capability_elevation: loaded_profile
            .as_ref()
            .and_then(|profile| profile.security.capability_elevation)
            .unwrap_or(false),
        #[cfg(target_os = "linux")]
        wsl2_proxy_policy: loaded_profile
            .as_ref()
            .and_then(|profile| profile.security.wsl2_proxy_policy)
            .unwrap_or_default(),
        #[cfg(target_os = "linux")]
        af_unix_mediation: loaded_profile
            .as_ref()
            .and_then(|profile| profile.linux.af_unix_mediation)
            .unwrap_or_default(),
        workdir_access: loaded_profile
            .as_ref()
            .map(|profile| profile.workdir.access.clone()),
        rollback_exclude_patterns: loaded_profile
            .as_ref()
            .map(|profile| profile.rollback.exclude_patterns.clone())
            .unwrap_or_default(),
        rollback_exclude_globs: loaded_profile
            .as_ref()
            .map(|profile| profile.rollback.exclude_globs.clone())
            .unwrap_or_default(),
        network_profile: loaded_profile.as_ref().and_then(|profile| {
            profile
                .network
                .resolved_network_profile()
                .map(|value| value.to_string())
        }),
        allow_domain: loaded_profile
            .as_ref()
            .map(|profile| profile.network.allow_domain.clone())
            .unwrap_or_default(),
        deny_domain: loaded_profile
            .as_ref()
            .map(|profile| profile.network.deny_domain.clone())
            .unwrap_or_default(),
        no_proxy: loaded_profile
            .as_ref()
            .map(|profile| profile.network.no_proxy.clone())
            .unwrap_or_default(),
        credentials: loaded_profile
            .as_ref()
            .and_then(|profile| profile.network.credentials.clone())
            .unwrap_or_default(),
        custom_credentials: loaded_profile
            .as_ref()
            .map(|profile| profile.network.custom_credentials.clone())
            .unwrap_or_default(),
        upstream_proxy: loaded_profile
            .as_ref()
            .and_then(|profile| profile.network.upstream_proxy.clone()),
        upstream_bypass: loaded_profile
            .as_ref()
            .map(|profile| profile.network.upstream_bypass.clone())
            .unwrap_or_default(),
        listen_ports: match loaded_profile.as_ref() {
            Some(profile) => build_listen_ports(profile)?,
            None => Vec::new(),
        },
        open_url_origins: loaded_profile
            .as_ref()
            .and_then(|profile| profile.open_urls.as_ref())
            .map(|open_urls| open_urls.allow_origins.clone())
            .unwrap_or_default(),
        open_url_allow_localhost: loaded_profile
            .as_ref()
            .and_then(|profile| profile.open_urls.as_ref())
            .map(|open_urls| open_urls.allow_localhost)
            .unwrap_or(false),
        allow_launch_services: loaded_profile
            .as_ref()
            .and_then(|profile| profile.allow_launch_services)
            .unwrap_or(false),
        bypass_protection_paths: collect_bypass_protection_paths(
            loaded_profile.as_ref(),
            &args.bypass_protection,
            workdir,
        ),
        // cc21229f (C3) adaptation: upstream `collect_ignored_denial_paths` accepts
        // a CLI `suppress_save_prompt` slice (not in fork's SandboxArgs yet).
        // Replicate the profile-only path inline. `profile_save_runtime` is
        // cfg-gated to non-Windows, so use `PathBuf::from` on Windows
        // (no sandbox enforcement difference — this field only affects UX).
        ignored_denial_paths: {
            #[cfg(not(target_os = "windows"))]
            let paths = loaded_profile
                .as_ref()
                .map(|profile| {
                    profile
                        .filesystem
                        .suppress_save_prompt
                        .iter()
                        .map(|raw| crate::profile_save_runtime::canonicalize_suppress_path(raw))
                        .collect()
                })
                .unwrap_or_default();
            #[cfg(target_os = "windows")]
            let paths: Vec<PathBuf> = Vec::new();
            paths
        },
        suppressed_system_service_operations: loaded_profile
            .as_ref()
            .map(|profile| profile.diagnostics.suppress_system_services.clone())
            .unwrap_or_default(),
        // Plan 34-08a Task 3 (D-20 manual replay of upstream `1b412a7`):
        // surface `profile.environment.allow_vars` as a runtime allow-list.
        // Plan 34-08a Task 5 (D-20 replay of v0.52.0 `780965d7`): preserve
        // fail-closed semantics for empty allow_vars. An empty `allow_vars`
        // list returns `Some([])` (strip all inherited vars) rather than
        // `None` (no filtering). Profiles that set env_credentials but omit
        // allow_vars would otherwise silently inherit every parent env var.
        //
        // Phase 41 Plan 09 (REQ-CI-01 SC#4 gap closure + WR-06 close-out):
        // Delegates to the canonical
        // `crate::exec_strategy::validate_env_var_patterns` re-export
        // (declared at `exec_strategy.rs:50`). The previously local copy
        // was retained on the (incorrect) assumption that calling into
        // `exec_strategy::*` would reach across the
        // `exec_strategy_windows/` module boundary — but
        // `exec_strategy/env_sanitization.rs` lives in `exec_strategy/`
        // (platform-agnostic), not `exec_strategy_windows/` (Windows-only),
        // so D-34-E1 is not implicated. CI run 25972316892 surfaced the
        // local copy as the canonical fn's only-on-Windows live caller,
        // making the canonical fn dead-code on Linux/macOS. Folding the
        // duplicate into a delegate call (a) clears the dead-code lint and
        // (b) closes WR-06 (drift risk from byte-identical local copy).
        allowed_env_vars: loaded_profile.as_ref().and_then(|profile| {
            profile.environment.as_ref().map(|env_config| {
                // Patterns already validated fatally (D-02) by
                // `validate_profile_env_patterns` before this point.
                env_config.allow_vars.clone()
            })
        }),
        denied_env_vars: loaded_profile.as_ref().and_then(|profile| {
            profile.environment.as_ref().and_then(|env_config| {
                if env_config.deny_vars.is_empty() {
                    return None;
                }
                Some(env_config.deny_vars.clone())
            })
        }),
        set_vars: expand_profile_set_vars(loaded_profile.as_ref(), workdir)?,
        loaded_profile,
    })
}

#[cfg(test)]
mod tests {
    use crate::profile::{EnvironmentConfig, Profile};

    /// RAII guard that saves and restores an environment variable.
    ///
    /// Required per CLAUDE.md § "Environment variables in tests": tests that
    /// modify `HOME`, `XDG_CONFIG_HOME`, or other env vars MUST save and
    /// restore the original value, because Rust runs unit tests in parallel
    /// within the same process.
    #[cfg(target_os = "linux")]
    struct EnvGuard {
        key: String,
        prior: Option<std::ffi::OsString>,
    }

    #[allow(clippy::disallowed_methods)]
    // EnvGuard IS the Drop-restore primitive — same role as
    // crate::test_env::EnvVarGuard. Lint applies to consumers.
    #[cfg(target_os = "linux")]
    impl EnvGuard {
        fn set(key: &str, value: &std::path::Path) -> Self {
            let prior = std::env::var_os(key);
            // SAFETY per CLAUDE.md: set_var is sound in single-threaded test
            // setup; the Drop impl unwinds the change before parallel tests
            // resume. The modified window is as short as possible.
            std::env::set_var(key, value);
            Self {
                key: key.to_string(),
                prior,
            }
        }
    }

    #[allow(clippy::disallowed_methods)] // Restoring env vars is the other half of the safe wrapper.
    #[cfg(target_os = "linux")]
    impl Drop for EnvGuard {
        fn drop(&mut self) {
            match self.prior.take() {
                Some(val) => std::env::set_var(&self.key, val),
                None => std::env::remove_var(&self.key),
            }
        }
    }

    /// Plan 35-02 (REQ-PORT-CLOSURE-06): regression test locking the
    /// idempotent + first-run-creates-dir invariant for the Landlock
    /// pre-create hunk. Runs in CI Linux lane (D-35-D3); compile-time
    /// no-op on Windows/macOS.
    ///
    /// Verifies:
    /// 1. Calling `pre_create_landlock_profiles_dir()` creates
    ///    `<XDG_CONFIG_HOME>/nono/profiles/` on a clean fixture.
    /// 2. A second call succeeds without error (idempotency via
    ///    `std::fs::create_dir_all`).
    #[cfg(target_os = "linux")]
    #[test]
    fn test_pre_create_landlock_profiles_dir_idempotent() {
        // WR-03 fix (REVIEW.md): acquire the process-wide env lock BEFORE
        // mutating XDG_CONFIG_HOME so parallel tests don't read the tempdir
        // value during the modified window. EnvGuard::Drop restores on the
        // way out, but other tests reading XDG_CONFIG_HOME during this
        // test's runtime would still see the tempdir value without this
        // lock. Matches the convention in policy.rs / profile_save_runtime
        // tests per CLAUDE.md § Environment variables in tests.
        let _env_lock = crate::test_env::lock_env();
        let tmp = tempfile::TempDir::new().expect("create tempdir");
        let _xdg_guard = EnvGuard::set("XDG_CONFIG_HOME", tmp.path());

        // First call — creates <tmp>/nono/profiles/
        super::pre_create_landlock_profiles_dir()
            .expect("first pre-create call must succeed on clean fixture");
        let expected = tmp.path().join("nono").join("profiles");
        assert!(
            expected.is_dir(),
            "Expected profiles dir at {} after first pre-create call",
            expected.display(),
        );

        // Second call — idempotent (create_dir_all succeeds on existing dir)
        super::pre_create_landlock_profiles_dir()
            .expect("second pre-create call must succeed (idempotent on existing dir)");
        assert!(
            expected.is_dir(),
            "Profiles dir should still exist after second call",
        );
    }

    #[test]
    fn malformed_env_patterns_are_fatal_at_profile_prepare() {
        for (field_allow, bad) in [(true, "A B"), (false, "A=B"), (true, ""), (false, "X Y*")] {
            let patterns = vec![bad.to_string()];
            let env = if field_allow {
                EnvironmentConfig {
                    allow_vars: patterns,
                    deny_vars: vec![],
                    set_vars: Default::default(),
                }
            } else {
                EnvironmentConfig {
                    allow_vars: vec![],
                    deny_vars: patterns,
                    set_vars: Default::default(),
                }
            };
            let profile = Profile {
                environment: Some(env),
                ..Default::default()
            };
            let err = super::validate_profile_env_patterns(&profile)
                .expect_err("malformed env pattern must be fatal");
            let msg = err.to_string();
            assert!(msg.contains(bad), "{msg}");
        }
        let ok = Profile {
            environment: Some(EnvironmentConfig {
                allow_vars: vec!["*_TOKEN".into(), "A*B*C".into()],
                deny_vars: vec!["AWS_*_KEY".into()],
                set_vars: Default::default(),
            }),
            ..Default::default()
        };
        assert!(super::validate_profile_env_patterns(&ok).is_ok());
    }

    /// Wiring guard (source scan; the prepare path needs a full profile
    /// resolution to run): malformed env allow/deny patterns are validated,
    /// fatally, before the prepared profile is built.
    #[test]
    fn prepare_validates_profile_env_patterns_fatally() {
        let source = include_str!("profile_runtime.rs");
        let prod = source.split("mod tests {").next().unwrap_or(source);
        let collapsed: String = prod.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(
            collapsed.contains(
                "validate_port_ranges(profile)?; validate_profile_env_patterns(profile)?;"
            ),
            "prepare must propagate validate_profile_env_patterns with `?`"
        );
    }

    /// Plan 34-08a Task 5 regression test (v0.52.0 `780965d7`):
    /// an `EnvironmentConfig` with empty `allow_vars` MUST surface as
    /// `Some(vec![])` (strip-all / fail-closed) rather than `None`
    /// (no filter / inherit-all). This is the security invariant that
    /// `3657c935` regressed and `780965d7` restored.
    ///
    /// Direct-tests the closure shape used in `prepare_profile`:
    /// `profile.environment.as_ref().map(|cfg| cfg.allow_vars.clone())`.
    #[test]
    fn empty_allow_vars_fails_closed() {
        let profile = Profile {
            environment: Some(EnvironmentConfig {
                allow_vars: vec![],
                deny_vars: vec![],
                set_vars: Default::default(),
            }),
            ..Default::default()
        };
        let allowed: Option<Vec<String>> = profile
            .environment
            .as_ref()
            .map(|env_config| env_config.allow_vars.clone());
        // Must be Some(vec![]) -- strip all -- NOT None.
        assert_eq!(allowed, Some(Vec::<String>::new()));
        assert!(
            allowed.as_ref().is_some_and(|v| v.is_empty()),
            "empty allow_vars must surface as Some(vec![]), not None"
        );
    }

    /// Companion: no `environment` block at all -> None (inherit-all).
    /// Distinguishes "absent" (None) from "explicit empty" (Some([])).
    #[test]
    fn absent_environment_block_returns_none() {
        let profile = Profile {
            environment: None,
            ..Default::default()
        };
        let allowed: Option<Vec<String>> = profile
            .environment
            .as_ref()
            .map(|env_config| env_config.allow_vars.clone());
        assert_eq!(allowed, None);
    }

    // -------------------------------------------------------------------------
    // D-20 replay of db073750 (C4): verify_profile_packs strict lockfile + bundle checks
    // -------------------------------------------------------------------------

    fn with_config_env<F, R>(f: F) -> R
    where
        F: FnOnce(&std::path::Path) -> R,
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
        // On Windows, APPDATA takes priority over XDG_CONFIG_HOME in
        // `resolve_user_config_dir`. Set both so the test works cross-platform.
        let _env = crate::test_env::EnvVarGuard::set_all(&[
            ("XDG_CONFIG_HOME", config_str),
            ("APPDATA", config_str),
        ]);
        f(&config_dir)
    }

    #[test]
    #[cfg(not(target_os = "windows"))]
    fn expand_profile_set_vars_expands_home() {
        use super::expand_profile_set_vars;
        use std::path::Path;

        let _guard = match crate::test_env::ENV_LOCK.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        let _env = crate::test_env::EnvVarGuard::set_all(&[("HOME", "/home/tester")]);

        let mut profile = Profile::default();
        let mut set_vars = std::collections::HashMap::new();
        set_vars.insert("RUST_LOG".to_string(), "debug".to_string());
        set_vars.insert("CFG".to_string(), "$HOME/.config".to_string());
        profile.environment = Some(EnvironmentConfig {
            allow_vars: vec![],
            deny_vars: vec![],
            set_vars,
        });

        let workdir = Path::new("/tmp/work");
        let expanded = expand_profile_set_vars(Some(&profile), workdir)
            .expect("expansion should succeed")
            .expect("set_vars should be present");

        // Keys are sorted for determinism: CFG before RUST_LOG.
        assert_eq!(
            expanded,
            vec![
                ("CFG".to_string(), "/home/tester/.config".to_string()),
                ("RUST_LOG".to_string(), "debug".to_string()),
            ]
        );
    }

    #[test]
    fn expand_profile_set_vars_none_when_absent() {
        use super::expand_profile_set_vars;
        use std::path::Path;

        let profile = Profile::default();
        let result = expand_profile_set_vars(Some(&profile), Path::new("/tmp/work"))
            .expect("expansion should succeed");
        assert!(result.is_none());
    }

    fn create_pack_dir(
        config_dir: &std::path::Path,
        namespace: &str,
        name: &str,
    ) -> std::path::PathBuf {
        let install_dir = config_dir
            .join("nono")
            .join("packages")
            .join(namespace)
            .join(name);
        std::fs::create_dir_all(&install_dir).expect("failed to create pack dir");
        install_dir
    }

    fn write_lockfile_with_artifact(pack_ref: &str, artifact_name: &str, artifact_bytes: &[u8]) {
        use sha2::Digest as _;
        let digest = sha2::Sha256::digest(artifact_bytes);
        let sha256 = digest
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>();

        let mut artifacts = std::collections::BTreeMap::new();
        artifacts.insert(
            artifact_name.to_string(),
            crate::package::LockedArtifact {
                sha256,
                artifact_type: crate::package::ArtifactType::Profile,
                installed_path: None,
            },
        );

        let mut packages = std::collections::BTreeMap::new();
        packages.insert(
            pack_ref.to_string(),
            crate::package::LockedPackage {
                version: "1.0.0".to_string(),
                installed_at: "2026-01-01T00:00:00Z".to_string(),
                pinned: false,
                provenance: Some(crate::package::PackageProvenance {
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

        let lockfile = crate::package::Lockfile {
            lockfile_version: crate::package::LOCKFILE_VERSION,
            registry: "https://registry.example.test".to_string(),
            packages,
        };
        crate::package::write_lockfile(&lockfile).expect("failed to write lockfile");
    }

    /// D-20 replay of db073750 (C4): a pack directory that exists but has no
    /// lockfile entry must now be a hard PackageVerification error rather than
    /// a soft "not installed" continue.
    #[test]
    fn verify_profile_packs_requires_lockfile_entry_for_installed_pack() {
        let result = with_config_env(|config_dir| {
            create_pack_dir(config_dir, "acme", "widget");
            super::verify_profile_packs(&["acme/widget".to_string()], &Profile::default())
        });

        let err = result.expect_err("installed pack without lockfile entry must fail verification");
        assert!(
            err.to_string().contains("no lockfile entry"),
            "unexpected error: {err}"
        );
    }

    /// D-20 replay of db073750 (C4): a pack with a lockfile entry but no
    /// .nono-trust.bundle must be a hard PackageVerification error.
    #[test]
    fn verify_profile_packs_requires_trust_bundle_for_locked_pack() {
        let result = with_config_env(|config_dir| {
            let install_dir = create_pack_dir(config_dir, "acme", "widget");
            let artifact_bytes = manifest_json(&[]);
            std::fs::write(install_dir.join("package.json"), &artifact_bytes)
                .expect("failed to write package artifact");
            write_lockfile_with_artifact("acme/widget", "package.json", &artifact_bytes);

            super::verify_profile_packs(&["acme/widget".to_string()], &Profile::default())
        });

        let err = result.expect_err("locked pack without trust bundle must fail verification");
        assert!(
            err.to_string().contains("missing .nono-trust.bundle"),
            "unexpected error: {err}"
        );
    }

    // -------------------------------------------------------------------------
    // Pack trust: coverage invariant, same-file binding, no silent skips.
    // Every bundle entry uses `"bundle": {}` so no case reaches Sigstore.
    // -------------------------------------------------------------------------

    fn sha256_hex(bytes: &[u8]) -> String {
        use sha2::Digest as _;
        sha2::Sha256::digest(bytes)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>()
    }

    /// Lockfile writer for several artifacts (name, bytes), with a signer pin.
    fn write_lockfile_with_artifacts(pack_ref: &str, artifacts_in: &[(&str, &[u8])]) {
        let mut artifacts = std::collections::BTreeMap::new();
        for (name, bytes) in artifacts_in {
            artifacts.insert(
                (*name).to_string(),
                crate::package::LockedArtifact {
                    sha256: sha256_hex(bytes),
                    artifact_type: crate::package::ArtifactType::Profile,
                    installed_path: None,
                },
            );
        }
        let mut packages = std::collections::BTreeMap::new();
        packages.insert(
            pack_ref.to_string(),
            crate::package::LockedPackage {
                version: "1.0.0".to_string(),
                installed_at: "2026-01-01T00:00:00Z".to_string(),
                pinned: false,
                provenance: Some(crate::package::PackageProvenance {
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
        let lockfile = crate::package::Lockfile {
            lockfile_version: crate::package::LOCKFILE_VERSION,
            registry: "https://registry.example.test".to_string(),
            packages,
        };
        crate::package::write_lockfile(&lockfile).expect("failed to write lockfile");
    }

    /// One trust bundle entry with a placeholder bundle body.
    fn bundle_entry(artifact: &str, installed_path: &str, digest: &str) -> serde_json::Value {
        serde_json::json!({
            "artifact": artifact,
            "installed_path": installed_path,
            "digest": digest,
            "bundle": {},
        })
    }

    /// Entry whose installed_path equals the artifact key and whose digest is correct.
    fn good_entry(artifact: &str, bytes: &[u8]) -> serde_json::Value {
        bundle_entry(artifact, artifact, &sha256_hex(bytes))
    }

    /// Build a pack: `files` are written to disk, `locked` go in the lockfile,
    /// `entries` become `.nono-trust.bundle`. Runs the public entry point.
    fn run_pack_trust(
        files: &[(&str, &[u8])],
        locked: &[(&str, &[u8])],
        entries: Vec<serde_json::Value>,
    ) -> crate::Result<()> {
        run_pack_trust_with_hook(files, locked, entries, None)
    }

    /// [`run_pack_trust`] with an optional `before` session hook attributed to
    /// the pack, at `hook_rel` inside the install directory.
    fn run_pack_trust_with_hook(
        files: &[(&str, &[u8])],
        locked: &[(&str, &[u8])],
        entries: Vec<serde_json::Value>,
        hook_rel: Option<&str>,
    ) -> crate::Result<()> {
        with_config_env(|config_dir| {
            let install_dir = create_pack_dir(config_dir, "acme", "widget");
            for (name, bytes) in files {
                let p = install_dir.join(name);
                if let Some(parent) = p.parent() {
                    std::fs::create_dir_all(parent).expect("failed to create parent dir");
                }
                std::fs::write(&p, bytes).expect("failed to write artifact");
            }
            write_lockfile_with_artifacts("acme/widget", locked);
            std::fs::write(
                install_dir.join(".nono-trust.bundle"),
                serde_json::to_string(&entries).expect("failed to serialize bundle"),
            )
            .expect("failed to write trust bundle");
            let mut profile = Profile::default();
            if let Some(rel) = hook_rel {
                profile.session_hooks.before = Some(crate::profile::SessionHook {
                    script: install_dir.join(rel),
                    timeout_secs: None,
                    sha256: None,
                    source_pack: Some(crate::package::PackageRef {
                        namespace: "acme".to_string(),
                        name: "widget".to_string(),
                        version: None,
                    }),
                });
            }
            super::verify_profile_packs(&["acme/widget".to_string()], &profile)
        })
    }

    const HOOK: &[u8] = b"#!/bin/sh\necho before\n";

    /// Manifest for hook artifacts whose manifest path already equals the
    /// installer's path (`hooks/<file>`), plus `profiles/<n>.json` profiles.
    fn pkg_for(keys: &[&str]) -> Vec<u8> {
        let specs: Vec<(&str, &str, Option<&str>)> = keys
            .iter()
            .map(|k| {
                if let Some(stem) = k
                    .strip_prefix("profiles/")
                    .and_then(|r| r.strip_suffix(".json"))
                {
                    (*k, "profile", Some(stem))
                } else {
                    assert!(k.starts_with("hooks/"), "unsupported fixture key {k}");
                    (*k, "hook", None)
                }
            })
            .collect();
        manifest_json(&specs)
    }

    #[test]
    fn verify_stored_bundles_rejects_entry_with_unresolvable_installed_path() {
        let pkg = pkg_for(&["hooks/before.sh"]);
        let err = run_pack_trust(
            &[("package.json", pkg.as_slice()), ("hooks/before.sh", HOOK)],
            &[("hooks/before.sh", HOOK)],
            vec![
                good_entry("package.json", &pkg),
                bundle_entry(
                    "hooks/before.sh",
                    "hooks/does-not-exist.sh",
                    &sha256_hex(HOOK),
                ),
            ],
        )
        .expect_err("entry with unresolvable installed_path must fail");
        let text = err.to_string();
        assert!(text.contains("points at a missing path"), "got: {text}");
        assert!(text.contains("--force"), "got: {text}");
    }

    #[test]
    fn verify_stored_bundles_rejects_empty_bundle_for_locked_artifacts() {
        let pkg = pkg_for(&["hooks/before.sh"]);
        let err = run_pack_trust(
            &[("package.json", pkg.as_slice()), ("hooks/before.sh", HOOK)],
            &[("hooks/before.sh", HOOK)],
            vec![],
        )
        .expect_err("empty bundle must fail");
        assert!(
            err.to_string()
                .contains("no trust bundle entry for 'hooks/before.sh'"),
            "got: {err}"
        );
    }

    #[test]
    fn verify_stored_bundles_rejects_locked_artifact_without_bundle_entry() {
        let pkg = pkg_for(&["hooks/a.sh", "hooks/b.sh"]);
        let err = run_pack_trust(
            &[
                ("package.json", pkg.as_slice()),
                ("hooks/a.sh", b"a"),
                ("hooks/b.sh", b"b"),
            ],
            &[("hooks/a.sh", b"a"), ("hooks/b.sh", b"b")],
            vec![
                good_entry("package.json", &pkg),
                good_entry("hooks/a.sh", b"a"),
            ],
        )
        .expect_err("uncovered locked artifact must fail");
        assert!(
            err.to_string()
                .contains("no trust bundle entry for 'hooks/b.sh'"),
            "got: {err}"
        );
    }

    #[test]
    fn verify_stored_bundles_rejects_duplicate_bundle_entries() {
        let pkg = pkg_for(&["hooks/a.sh"]);
        let err = run_pack_trust(
            &[("package.json", pkg.as_slice()), ("hooks/a.sh", b"a")],
            &[("hooks/a.sh", b"a")],
            vec![
                good_entry("package.json", &pkg),
                good_entry("hooks/a.sh", b"a"),
                good_entry("hooks/a.sh", b"a"),
            ],
        )
        .expect_err("duplicate entries must fail");
        assert!(err.to_string().contains("duplicate"), "got: {err}");
    }

    #[test]
    fn verify_stored_bundles_rejects_entry_not_in_lockfile() {
        let pkg = pkg_for(&[]);
        let err = run_pack_trust(
            &[("package.json", pkg.as_slice()), ("hooks/extra.sh", HOOK)],
            &[],
            vec![
                good_entry("package.json", &pkg),
                good_entry("hooks/extra.sh", HOOK),
            ],
        )
        .expect_err("entry outside the lockfile must fail");
        let text = err.to_string();
        assert!(text.contains("not in the lockfile"), "got: {text}");
        assert!(text.contains("nono pull"), "got: {text}");
        assert!(text.contains("--force"), "got: {text}");
    }

    #[test]
    fn verify_stored_bundles_rejects_installed_path_that_differs_from_artifact() {
        let pkg = pkg_for(&["profiles/a.json"]);
        let err = run_pack_trust(
            &[
                ("package.json", pkg.as_slice()),
                ("profiles/a.json", b"aaa"),
                ("profiles/b.json", b"bbb"),
            ],
            &[("profiles/a.json", b"aaa")],
            vec![
                good_entry("package.json", &pkg),
                bundle_entry("profiles/a.json", "profiles/b.json", &sha256_hex(b"bbb")),
            ],
        )
        .expect_err("installed_path differing from the installer's path must fail");
        assert!(
            err.to_string().contains("does not match artifact"),
            "got: {err}"
        );
    }

    #[test]
    fn verify_stored_bundles_rejects_entry_digest_that_differs_from_file_bytes() {
        let pkg = pkg_for(&["hooks/a.sh"]);
        let err = run_pack_trust(
            &[("package.json", pkg.as_slice()), ("hooks/a.sh", b"a")],
            &[("hooks/a.sh", b"a")],
            vec![
                good_entry("package.json", &pkg),
                bundle_entry("hooks/a.sh", "hooks/a.sh", &sha256_hex(b"other bytes")),
            ],
        )
        .expect_err("entry digest differing from file bytes must fail");
        assert!(err.to_string().contains("digest"), "got: {err}");
    }

    /// `package.json` is also locked here, so the lockfile-coverage check is
    /// the one that requires its bundle entry.
    #[test]
    fn verify_stored_bundles_requires_package_json_entry() {
        let pkg = pkg_for(&["hooks/a.sh"]);
        let err = run_pack_trust(
            &[("package.json", pkg.as_slice()), ("hooks/a.sh", b"a")],
            &[("package.json", pkg.as_slice()), ("hooks/a.sh", b"a")],
            vec![good_entry("hooks/a.sh", b"a")],
        )
        .expect_err("bundle without a package.json entry must fail");
        let text = err.to_string();
        assert!(text.contains("package.json"), "got: {text}");
        assert!(text.contains("--force"), "got: {text}");
    }

    /// The manifest is not a lockfile artifact, so only the explicit manifest
    /// check (not the lockfile-coverage check) can require its bundle entry.
    #[test]
    fn verify_stored_bundles_requires_package_json_entry_when_unlocked() {
        let pkg = pkg_for(&["hooks/a.sh"]);
        let err = run_pack_trust(
            &[("package.json", pkg.as_slice()), ("hooks/a.sh", b"a")],
            &[("hooks/a.sh", b"a")],
            vec![good_entry("hooks/a.sh", b"a")],
        )
        .expect_err("bundle without a package.json entry must fail even when unlocked");
        let text = err.to_string();
        assert!(
            text.contains("no trust bundle entry for 'package.json'"),
            "got: {text}"
        );
    }

    /// The pre-pass compares the installed file with the lockfile digest itself,
    /// independent of the caller's earlier artifact hashing.
    #[test]
    fn verify_stored_bundles_rejects_file_that_differs_from_lockfile_digest() {
        let dir = tempfile::tempdir().expect("tempdir");
        let pkg = pkg_for(&["hooks/a.sh"]);
        std::fs::create_dir_all(dir.path().join("hooks")).expect("create hooks dir");
        std::fs::write(dir.path().join("hooks/a.sh"), b"a").expect("write artifact");
        let bundle_path = dir.path().join(".nono-trust.bundle");
        std::fs::write(
            &bundle_path,
            serde_json::to_string(&vec![
                good_entry("package.json", &pkg),
                good_entry("hooks/a.sh", b"a"),
            ])
            .expect("serialize"),
        )
        .expect("write bundle");
        std::fs::write(dir.path().join("package.json"), &pkg).expect("write manifest");
        let mut locked_pkg = crate::package::LockedPackage::default();
        locked_pkg.artifacts.insert(
            "hooks/a.sh".to_string(),
            crate::package::LockedArtifact {
                sha256: sha256_hex(b"different"),
                artifact_type: crate::package::ArtifactType::Hook,
                installed_path: None,
            },
        );
        let layout = super::read_pack_layout("acme/widget", dir.path(), &locked_pkg)
            .expect("installer-shaped layout");
        let err = super::verify_stored_bundles(
            dir.path(),
            &bundle_path,
            "acme/widget",
            None,
            &locked_pkg.artifacts,
            &layout,
        )
        .expect_err("file differing from the lockfile digest must fail");
        assert!(
            err.to_string()
                .contains("does not match the lockfile digest"),
            "got: {err}"
        );
    }

    /// Ordering guard: validation of installed_path precedes the existence check.
    #[test]
    fn verify_stored_bundles_rejects_unsafe_installed_path_before_existence_check() {
        let pkg = pkg_for(&["hooks/a.sh"]);
        let err = run_pack_trust(
            &[("package.json", pkg.as_slice()), ("hooks/a.sh", b"a")],
            &[("hooks/a.sh", b"a")],
            vec![
                bundle_entry("hooks/a.sh", "../escape", &sha256_hex(b"a")),
                good_entry("package.json", &pkg),
            ],
        )
        .expect_err("unsafe installed_path must fail");
        assert!(
            err.to_string().contains("unsafe installed_path"),
            "got: {err}"
        );
    }

    /// The bad entry is listed last; earlier entries must not mask it.
    #[test]
    fn verify_stored_bundles_rejects_bad_entry_listed_last() {
        let pkg = pkg_for(&["hooks/a.sh"]);
        let err = run_pack_trust(
            &[
                ("package.json", pkg.as_slice()),
                ("hooks/a.sh", b"a"),
                ("hooks/extra.sh", HOOK),
            ],
            &[("hooks/a.sh", b"a")],
            vec![
                good_entry("package.json", &pkg),
                good_entry("hooks/a.sh", b"a"),
                good_entry("hooks/extra.sh", HOOK),
            ],
        )
        .expect_err("bad entry listed last must still fail before any bundle parse");
        assert!(
            err.to_string().contains("not in the lockfile"),
            "got: {err}"
        );
    }

    // -------------------------------------------------------------------------
    // WR-02: the verifier locates artifacts with the installer's mapping.
    // -------------------------------------------------------------------------

    /// package.json declaring `artifacts` as (manifest path, type, install_as).
    fn manifest_json(artifacts: &[(&str, &str, Option<&str>)]) -> Vec<u8> {
        let arts: Vec<serde_json::Value> = artifacts
            .iter()
            .map(|(path, ty, install_as)| {
                let mut v = serde_json::json!({ "type": ty, "path": path });
                if let Some(n) = install_as {
                    v["install_as"] = serde_json::json!(n);
                }
                v
            })
            .collect();
        serde_json::to_vec(&serde_json::json!({
            "schema_version": 1,
            "name": "widget",
            "artifacts": arts,
        }))
        .expect("serialize manifest")
    }

    /// Error text of every non-crypto pre-pass rejection. A pack laid out the
    /// way the installer lays it out must get past all of them.
    const PRE_PASS_PHRASES: &[&str] = &[
        "missing artifact",
        "tampered",
        "points at a missing path",
        "does not match",
        "not in the lockfile",
        "no trust bundle entry",
        "not declared",
        "no install path",
        "unsafe installed_path",
        "duplicate",
        "manifest",
    ];

    /// Installer-shaped pack whose lockfile keys differ from the install paths
    /// (profile `claude.json` -> `profiles/claude.json`, instruction
    /// `CLAUDE.md` -> `instructions/CLAUDE.md`, hook `src/before.sh` ->
    /// `hooks/before.sh`). With `bundle: {}` stubbed it must clear every
    /// non-crypto check and fail only at the Sigstore stage.
    #[test]
    fn verify_pack_trust_follows_installer_layout_when_key_differs_from_path() {
        let pkg = manifest_json(&[
            ("claude.json", "profile", Some("claude")),
            ("CLAUDE.md", "instruction", None),
            ("src/before.sh", "hook", None),
        ]);
        // The fixture's install paths are the installer's own output.
        let manifest: crate::package::PackageManifest =
            serde_json::from_slice(&pkg).expect("parse manifest");
        let installed: Vec<String> = manifest
            .artifacts
            .iter()
            .map(|a| {
                crate::package_cmd::installed_artifact_relative_path(a).expect("installer path")
            })
            .collect();
        assert_eq!(
            installed,
            [
                "profiles/claude.json",
                "instructions/CLAUDE.md",
                "hooks/before.sh"
            ]
        );
        let profile: &[u8] = br#"{"meta":{"name":"claude"}}"#;
        let instr: &[u8] = b"# instructions\n";
        let err = run_pack_trust(
            &[
                ("package.json", pkg.as_slice()),
                ("profiles/claude.json", profile),
                ("instructions/CLAUDE.md", instr),
                ("hooks/before.sh", HOOK),
            ],
            &[
                ("claude.json", profile),
                ("CLAUDE.md", instr),
                ("src/before.sh", HOOK),
            ],
            vec![
                good_entry("package.json", pkg.as_slice()),
                bundle_entry("claude.json", "profiles/claude.json", &sha256_hex(profile)),
                bundle_entry("CLAUDE.md", "instructions/CLAUDE.md", &sha256_hex(instr)),
                bundle_entry("src/before.sh", "hooks/before.sh", &sha256_hex(HOOK)),
            ],
        )
        .expect_err("stub bundles cannot pass Sigstore");
        let text = err.to_string();
        for phrase in PRE_PASS_PHRASES {
            assert!(
                !text.contains(phrase),
                "installer-shaped pack was rejected by a non-crypto check ({phrase}): {text}"
            );
        }
    }

    /// A lockfile artifact the manifest does not declare has no installer
    /// mapping and must fail closed.
    #[test]
    fn verify_pack_trust_rejects_lockfile_artifact_not_in_manifest() {
        let pkg = manifest_json(&[("hooks/a.sh", "hook", None)]);
        let err = run_pack_trust(
            &[
                ("package.json", pkg.as_slice()),
                ("hooks/a.sh", b"a"),
                ("hooks/b.sh", b"b"),
            ],
            &[("hooks/a.sh", b"a"), ("hooks/b.sh", b"b")],
            vec![
                good_entry("package.json", pkg.as_slice()),
                good_entry("hooks/a.sh", b"a"),
                good_entry("hooks/b.sh", b"b"),
            ],
        )
        .expect_err("unmapped lockfile artifact must fail");
        let text = err.to_string();
        assert!(text.contains("not declared"), "got: {text}");
        assert!(text.contains("--force"), "got: {text}");
    }

    /// A manifest artifact absent from the lockfile would be loadable without
    /// ever being hash-checked; it must fail closed.
    #[test]
    fn verify_pack_trust_rejects_manifest_artifact_not_in_lockfile() {
        let pkg = manifest_json(&[
            ("hooks/a.sh", "hook", None),
            ("p.json", "profile", Some("p")),
        ]);
        let err = run_pack_trust(
            &[
                ("package.json", pkg.as_slice()),
                ("hooks/a.sh", b"a"),
                ("profiles/p.json", b"{}"),
            ],
            &[("hooks/a.sh", b"a")],
            vec![
                good_entry("package.json", pkg.as_slice()),
                good_entry("hooks/a.sh", b"a"),
            ],
        )
        .expect_err("manifest artifact outside the lockfile must fail");
        let text = err.to_string();
        assert!(
            text.contains("manifest artifact 'p.json' is not in the lockfile"),
            "got: {text}"
        );
    }

    /// WR-02: a pack session hook is accepted when its script is the
    /// installer's location of a locked artifact, even when the lockfile key
    /// (manifest path) differs from that location.
    #[test]
    fn verify_profile_packs_session_hook_uses_installer_path() {
        let pkg = manifest_json(&[("src/before.sh", "hook", None)]);
        let err = run_pack_trust_with_hook(
            &[("package.json", pkg.as_slice()), ("hooks/before.sh", HOOK)],
            &[("src/before.sh", HOOK)],
            vec![
                good_entry("package.json", &pkg),
                bundle_entry("src/before.sh", "hooks/before.sh", &sha256_hex(HOOK)),
            ],
            Some("hooks/before.sh"),
        )
        .expect_err("stub bundles cannot pass Sigstore");
        let text = err.to_string();
        assert!(!text.contains("not a declared artifact"), "got: {text}");
        for phrase in PRE_PASS_PHRASES {
            assert!(
                !text.contains(phrase),
                "non-crypto rejection ({phrase}): {text}"
            );
        }
    }

    /// A pack session hook that is not the installed location of any locked
    /// artifact is rejected before any trust verification.
    #[test]
    fn verify_profile_packs_rejects_undeclared_session_hook() {
        let pkg = manifest_json(&[("src/before.sh", "hook", None)]);
        let err = run_pack_trust_with_hook(
            &[
                ("package.json", pkg.as_slice()),
                ("hooks/before.sh", HOOK),
                ("hooks/rogue.sh", HOOK),
            ],
            &[("src/before.sh", HOOK)],
            vec![
                good_entry("package.json", &pkg),
                bundle_entry("src/before.sh", "hooks/before.sh", &sha256_hex(HOOK)),
            ],
            Some("hooks/rogue.sh"),
        )
        .expect_err("undeclared session hook must fail");
        assert!(
            err.to_string().contains("not a declared artifact"),
            "got: {err}"
        );
    }

    /// PROF-03 (110-04): a reversed `open_port_range` entry (`start > end`)
    /// is rejected by `validate_port_ranges` with an error naming
    /// "open_port_range" and "start must be <= end".
    #[test]
    fn validate_port_ranges_rejects_reversed_open_port_range() {
        let profile = Profile {
            network: crate::profile::NetworkConfig {
                open_port_range: vec![[100, 50]],
                ..crate::profile::NetworkConfig::default()
            },
            ..Profile::default()
        };
        let err = super::validate_port_ranges(&profile)
            .expect_err("reversed open_port_range must be rejected");
        let msg = err.to_string();
        assert!(msg.contains("open_port_range"), "unexpected error: {msg}");
        assert!(
            msg.contains("start must be <= end"),
            "unexpected error: {msg}"
        );
    }

    /// Same as above, for `listen_port_range`.
    #[test]
    fn validate_port_ranges_rejects_reversed_listen_port_range() {
        let profile = Profile {
            network: crate::profile::NetworkConfig {
                listen_port_range: vec![[9000, 8000]],
                ..crate::profile::NetworkConfig::default()
            },
            ..Profile::default()
        };
        let err = super::validate_port_ranges(&profile)
            .expect_err("reversed listen_port_range must be rejected");
        let msg = err.to_string();
        assert!(msg.contains("listen_port_range"), "unexpected error: {msg}");
        assert!(
            msg.contains("start must be <= end"),
            "unexpected error: {msg}"
        );
    }

    /// PROF-03 / T-110-11: a profile whose combined `open_port_range` +
    /// `listen_port_range` port count exceeds
    /// `nono::capability::MACOS_PORT_RANGE_LIMIT` is rejected by the
    /// macOS-only cumulative cap pre-check. Exercised directly (not gated
    /// to `#[cfg(target_os = "macos")]`) via the platform-independent
    /// `check_macos_port_range_cap` helper, per the plan's own allowance for
    /// "an OS-independent test exercising the pre-check function directly".
    #[test]
    fn check_macos_port_range_cap_rejects_over_limit_combined_ranges() {
        // A single range whose port count exceeds MACOS_PORT_RANGE_LIMIT
        // (16,384): 0..=65535 is the full u16 space, i.e. 65,536 ports.
        let profile = Profile {
            network: crate::profile::NetworkConfig {
                open_port_range: vec![[0, 65535]],
                ..crate::profile::NetworkConfig::default()
            },
            ..Profile::default()
        };
        let err = super::check_macos_port_range_cap(&profile)
            .expect_err("over-limit combined port range must be rejected");
        assert!(
            err.to_string().contains("exceeds the macOS limit"),
            "unexpected error: {err}"
        );
    }

    /// A profile whose combined ranges stay AT the limit (exactly
    /// `MACOS_PORT_RANGE_LIMIT` ports) is accepted (boundary case, not
    /// off-by-one rejected).
    #[test]
    fn check_macos_port_range_cap_accepts_exactly_at_limit() {
        let limit_minus_one = (nono::capability::MACOS_PORT_RANGE_LIMIT - 1) as u16;
        let profile = Profile {
            network: crate::profile::NetworkConfig {
                open_port_range: vec![[0, limit_minus_one]],
                ..crate::profile::NetworkConfig::default()
            },
            ..Profile::default()
        };
        super::check_macos_port_range_cap(&profile)
            .expect("exactly-at-limit combined port range must be accepted");
    }

    /// PROF-03: `PreparedProfile.listen_ports` contains every port unrolled
    /// from a `listen_port_range` entry (e.g. 9000..=9002 all present),
    /// alongside any discrete `listen_port` values already present.
    #[test]
    fn build_listen_ports_unrolls_range_alongside_discrete_ports() {
        let profile = Profile {
            network: crate::profile::NetworkConfig {
                listen_port: vec![4000],
                listen_port_range: vec![[9000, 9002]],
                ..crate::profile::NetworkConfig::default()
            },
            ..Profile::default()
        };
        let ports = super::build_listen_ports(&profile).expect("must build listen_ports");
        assert!(ports.contains(&4000), "discrete listen_port must survive");
        assert!(ports.contains(&9000));
        assert!(ports.contains(&9001));
        assert!(ports.contains(&9002));
    }

    /// PROF-03: a `listen_port_range` entry starting at 0 is rejected — port
    /// 0 has no defined meaning in a range (unlike the discrete `open_port`
    /// field, where 0 means macOS `localhost:*` wildcard).
    #[test]
    fn build_listen_ports_rejects_range_starting_at_zero() {
        let profile = Profile {
            network: crate::profile::NetworkConfig {
                listen_port_range: vec![[0, 10]],
                ..crate::profile::NetworkConfig::default()
            },
            ..Profile::default()
        };
        let err = super::build_listen_ports(&profile)
            .expect_err("listen_port_range starting at 0 must be rejected");
        assert!(
            err.to_string().contains("starting at 0"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn verify_profile_packs_rejects_traversal_pack_ref_naming_pack_and_rule() {
        crate::test_links::with_pack_env(|_| {
            for bad in ["../evil", "/x", "acme/.."] {
                let err = super::verify_profile_packs(&[bad.to_string()], &Profile::default())
                    .expect_err("a traversal pack ref must fail closed");
                let msg = err.to_string();
                assert!(msg.contains(bad), "must name the pack {bad:?}: {msg}");
                assert!(
                    msg.contains("invalid package") || msg.contains("invalid pack reference"),
                    "must name the rule: {msg}"
                );
            }
        });
    }
}
