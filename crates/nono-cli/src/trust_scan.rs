//! Pre-exec instruction file scanning
//!
//! Before fork/exec, scans the working directory for files matching trust
//! policy instruction patterns. Each match is verified against the trust
//! policy (blocklist, bundle signature, publisher match, digest integrity).
//!
//! Verification must complete before the agent reads any instruction file.
//! This is the baseline interception point — it catches files present at
//! session start, which is the most common case since agent frameworks
//! read instruction files at initialization.

use colored::Colorize;
use nono::trust::{self, Enforcement, TrustPolicy, VerificationOutcome, VerificationResult};
use nono::Result;
use std::path::{Path, PathBuf};

/// Strip control characters from an untrusted string before printing it.
///
/// Predicate values come from a file nono does not control and could carry
/// terminal escape sequences.
fn sanitize_untrusted(value: &str) -> String {
    value.chars().filter(|c| !c.is_control()).collect()
}

/// Which level a `trust-policy.json` was discovered at.
///
/// This is a *policy* judgement — "a file the operator placed is theirs; a
/// file merely found in an untrusted working directory might belong to some
/// other tool" — so it lives here in `nono-cli` rather than in the
/// policy-free core crate (ADR-86, CLAUDE.md § Library vs CLI Boundary).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PolicyLevel {
    /// The operator's own policy: the user-level config-dir file, or a path
    /// named explicitly on the command line.
    ///
    /// Nothing but nono writes to those locations, so "this file is not
    /// mine, skip it" is never a valid conclusion there. Every failure to
    /// load one is a configuration load failure and is therefore fatal, per
    /// CLAUDE.md: *"Configuration load failures must be fatal. If security
    /// lists fail to load, abort."*
    Trusted,
    /// A `trust-policy.json` auto-discovered in the working directory.
    ///
    /// Its content is attacker-controllable, and `trust-policy.json` is a
    /// filename other tools use too (AWS IAM policies, in-toto/SLSA
    /// attestation statements). A genuinely foreign file here is skipped —
    /// but only on *positive* evidence that it is foreign, never merely
    /// because it failed to parse.
    Project,
}

/// JSON object keys that only a nono trust policy carries.
///
/// Presence of any of these is positive evidence that the document *is* a
/// nono policy, which makes a load failure a schema defect (fatal) rather
/// than a foreign file (skippable).
///
/// `files` is deliberately excluded: it is far too generic a key to
/// discriminate a nono policy from an arbitrary JSON config, and including
/// it would re-open the repo-content-triggered denial of service that
/// WR-14 is about.
const NONO_POLICY_KEYS: &[&str] = &[
    "includes",
    "instruction_patterns",
    "publishers",
    "blocklist",
    "enforcement",
];

/// Return whether a parsed JSON document is nono-policy-shaped.
fn object_looks_like_nono_policy(raw: &serde_json::Value) -> bool {
    raw.as_object()
        .is_some_and(|obj| NONO_POLICY_KEYS.iter().any(|key| obj.contains_key(*key)))
}

/// Return whether raw file text is nono-policy-shaped.
///
/// Used only when the file does not parse as JSON at all (a BOM, an embedded
/// JSONC comment, a trailing comma), where there is no object to inspect but a
/// real nono policy would still carry its key names verbatim.
fn text_looks_like_nono_policy(content: &str) -> bool {
    NONO_POLICY_KEYS
        .iter()
        .any(|key| content.contains(&format!("\"{key}\"")))
}

/// Decide what to do about a `trust-policy.json` that could not be loaded.
///
/// `nono_shaped` must be *positive* evidence that the file is a nono policy —
/// never merely "it failed to parse". See [`load_nono_policy`].
fn reject_or_skip(
    path: &Path,
    level: PolicyLevel,
    nono_shaped: bool,
    reason: &str,
) -> Result<Option<TrustPolicy>> {
    if level == PolicyLevel::Trusted || nono_shaped {
        return Err(nono::NonoError::TrustPolicy(format!(
            "{}: this is a nono trust policy but it failed to load: {reason}. \
             Refusing to run with trust enforcement silently disabled — fix the \
             file, or recreate it with 'nono trust init --force'.",
            path.display()
        )));
    }

    eprintln!(
        "  {}",
        format!(
            "Warning: {} is not a nono trust policy ({reason}) — skipping.",
            path.display(),
        )
        .yellow()
    );
    Ok(None)
}

/// Load a trust policy from `path`, returning `None` only when the file is
/// genuinely not a nono trust policy (foreign JSON that shares the filename).
///
/// `trust-policy.json` is a common filename — AWS IAM and other tools use it
/// too. Without a discriminator check, nono would attempt a full parse of any
/// such file and fail with a confusing schema error. This peeks at the raw
/// JSON's `predicate` field before attempting full deserialization.
///
/// # Predicate-less policies are legacy, not foreign
///
/// The `predicate` field is new. Every `trust-policy.json` written by any
/// prior nono release lacks it, and there is no migration step. Treating
/// "no predicate" as "not a nono policy" therefore silently disabled trust
/// enforcement for every existing deployment on upgrade, and — worse — let
/// an untrusted repository neutralize the operator's user-level policy just
/// by shipping a predicate-less `trust-policy.json` (attacker-controlled
/// input deciding whether the operator's policy applies at all).
///
/// So the absent-predicate case is resolved by *content*, not by the missing
/// field: a file that deserializes as a `TrustPolicy` is a legacy nono policy
/// and is accepted with a migration warning.
///
/// # A load failure is never silently downgraded to "foreign file"
///
/// Failing to deserialize is *not* on its own evidence that a file is
/// foreign. Two very different states produce the same `Err`:
///
/// 1. a genuinely foreign JSON document (AWS IAM et al.) — correctly skipped;
/// 2. a real nono trust policy with a schema defect (a typo'd `enforcement`
///    value, a missing `blocklist` block, more than `MAX_INCLUDES` entries)
///    — which must never be skipped.
///
/// Skipping case 2 is a fail-open: the caller falls back to
/// `TrustPolicy::default()`, whose empty `includes` means *zero* files are
/// ever selected for verification, while stderr claims the file "is not a
/// nono trust policy" — misdirecting the operator away from the schema error
/// the code already computed and threw away.
///
/// The two are therefore disambiguated structurally before deciding, and the
/// deserialization error is always surfaced:
///
/// - at [`PolicyLevel::Trusted`], any load failure is fatal unconditionally;
/// - at [`PolicyLevel::Project`], a load failure is fatal when the document
///   is nono-policy-shaped ([`NONO_POLICY_KEYS`]), and skipped otherwise —
///   with the underlying error included in the warning either way.
///
/// A `predicate` that is *present* has no legacy excuse, so an unrecognised
/// value — or a non-string value — is a load failure rather than a legacy
/// acceptance. It is still routed through the same
/// nono-shaped-or-skip decision, because "is trust enforcement active?" and
/// "is this file mine?" are different questions:
///
/// - Fail-closed is right for the first. A nono policy that cannot be loaded
///   must abort, never silently stop applying.
/// - Fail-closed is *wrong* for the second, which has a correct third answer
///   (skip). in-toto / SLSA attestation statements carry a `predicate` field
///   whose value is an object — that is the canonical shape the whole
///   `predicateType`/`predicate` convention comes from. Treating one as a
///   broken nono policy let any repository abort every `nono run` in its
///   directory just by committing a `trust-policy.json`.
///
/// # Errors
///
/// Returns `NonoError::Io` if the file cannot be read, or
/// `NonoError::TrustPolicy` when a nono trust policy fails to load: malformed
/// JSON, a `predicate` that is present but unrecognised or not a string, or a
/// schema defect — at [`PolicyLevel::Trusted`] unconditionally, and at
/// [`PolicyLevel::Project`] when the document is nono-policy-shaped.
pub(crate) fn load_nono_policy(path: &Path, level: PolicyLevel) -> Result<Option<TrustPolicy>> {
    let content = std::fs::read_to_string(path).map_err(nono::NonoError::Io)?;

    let raw: serde_json::Value = match serde_json::from_str(&content) {
        Ok(raw) => raw,
        Err(e) => {
            // Not JSON at all. A nono policy always is, so absent nono key
            // names in the raw text this is a foreign file (JSONC/JSON5
            // config, or anything else that merely shares the filename) —
            // not grounds to abort the run.
            return reject_or_skip(
                path,
                level,
                text_looks_like_nono_policy(&content),
                &format!(
                    "it is not valid JSON: {}",
                    sanitize_untrusted(&e.to_string())
                ),
            );
        }
    };

    let nono_shaped = object_looks_like_nono_policy(&raw);

    match raw.get("predicate") {
        // Current-format nono policy.
        Some(serde_json::Value::String(p)) if p == nono::trust::TRUST_POLICY_PREDICATE => {}

        // Present but wrong. Never a legacy policy, so a nono-shaped file
        // fails closed rather than silently continuing without enforcement.
        Some(serde_json::Value::String(other)) => {
            return reject_or_skip(
                path,
                level,
                nono_shaped,
                &format!(
                    "unrecognised trust policy predicate '{}' (expected '{}')",
                    sanitize_untrusted(other),
                    nono::trust::TRUST_POLICY_PREDICATE
                ),
            );
        }

        // Present but not a string. `as_str()` used to collapse this into the
        // absent case, which made `{"predicate": 1}` indistinguishable from a
        // file with no predicate at all — but an object-valued `predicate` is
        // the in-toto / SLSA attestation shape, so a file that carries no
        // nono-policy key alongside it is foreign, not broken.
        Some(_) => {
            return reject_or_skip(
                path,
                level,
                nono_shaped,
                &format!(
                    "'predicate' must be a string (expected '{}')",
                    nono::trust::TRUST_POLICY_PREDICATE
                ),
            );
        }

        // Absent: decide by content, not by the missing field.
        None => return load_predicate_less(path, &content, &raw, level),
    }

    let policy = trust::load_policy_from_str(&content)?;
    Ok(Some(policy))
}

/// Resolve a `trust-policy.json` that carries no `predicate` field.
///
/// See [`load_nono_policy`] for why the deserialization error is never
/// discarded and why the foreign-vs-defective distinction is made
/// structurally rather than by "it didn't parse".
fn load_predicate_less(
    path: &Path,
    content: &str,
    raw: &serde_json::Value,
    level: PolicyLevel,
) -> Result<Option<TrustPolicy>> {
    match trust::load_policy_from_str(content) {
        Ok(policy) => {
            eprintln!(
                "  {}",
                format!(
                    "Warning: {} has no predicate field. Loading it as a legacy \
                     (pre-predicate) nono trust policy. Add \
                     `\"predicate\": \"{}\"` as the first field, or recreate it \
                     with 'nono trust init --force', to silence this warning.",
                    path.display(),
                    nono::trust::TRUST_POLICY_PREDICATE,
                )
                .yellow()
            );
            Ok(Some(policy))
        }
        Err(e) => {
            // The error text can quote content from a file nono does not
            // control (serde echoes unknown enum variants verbatim), so it
            // is sanitized before it reaches a terminal.
            let detail = sanitize_untrusted(&e.to_string());
            reject_or_skip(
                path,
                level,
                object_looks_like_nono_policy(raw),
                &format!("no predicate field, and it does not deserialize as one: {detail}"),
            )
        }
    }
}

/// Build the policy layer for a project-level (repository-supplied)
/// `trust-policy.json`, warning about anything the layer discards.
///
/// **The trust anchor set is user-authoritative.** A project-level policy is
/// supplied by the repository nono is being run against, so it is untrusted
/// input. It may *narrow* the effective policy — more include patterns, more
/// explicit files, more blocklist entries, stricter enforcement — but it may
/// never contribute a `publishers` entry, because that would let a repository
/// nominate itself as a trusted signer for its own instruction files
/// (including via an inline `public_key`, which `verify_keyed_crypto` prefers
/// over the system keystore).
///
/// This is the security-policy half of the decision; the mechanism that
/// enforces it is `nono::trust::PolicyLayer` (ADR-86 — the core crate stays
/// policy-free and takes no view on which level is which).
pub(crate) fn project_policy_layer(project: &TrustPolicy) -> trust::PolicyLayer<'_> {
    let layer = trust::PolicyLayer::narrowing_only(project);
    let dropped = layer.dropped_publishers();
    if !dropped.is_empty() {
        let names: Vec<&str> = dropped.iter().map(|p| p.name.as_str()).collect();
        eprintln!(
            "  {}",
            format!(
                "Warning: ignoring {} publisher(s) declared by the project-level \
                 trust-policy.json ({}). The trust anchor set is defined by your \
                 user-level policy only — a repository cannot nominate its own \
                 signer. Add the publisher to your user-level policy if you \
                 intend to trust it.",
                dropped.len(),
                sanitize_untrusted(&names.join(", "))
            )
            .yellow()
        );
    }
    layer
}

/// Load the trust policy for scanning, auto-discovering from the given root and user config.
///
/// Checks `root` for `trust-policy.json`, then user config dir, merging if both
/// exist. Falls back to default policy (deny enforcement) if none found.
///
/// When `trust_override` is false, discovered policy files are verified lazily:
/// the scan first checks whether the current tree contains any signed trust
/// artifacts that require cryptographic verification. This avoids unnecessary
/// keystore access in directories that only contain unsigned files, or no trust
/// artifacts at all.
///
/// # Errors
///
/// Returns `NonoError::TrustPolicy` if a found policy file is malformed, or
/// `NonoError::TrustVerification` if signature verification fails.
pub fn load_scan_policy(
    root: &Path,
    trust_override: bool,
    skip_dirs: &[String],
) -> Result<TrustPolicy> {
    let cwd_policy = root.join("trust-policy.json");
    let project_policy_path = cwd_policy.exists().then_some(cwd_policy);

    let project = project_policy_path
        .as_deref()
        .map(|p| load_nono_policy(p, PolicyLevel::Project))
        .transpose()?
        .flatten();

    let user_path = crate::trust_cmd::user_trust_policy_path();
    let user_policy_path = user_path.as_ref().filter(|path| path.exists());

    let user = user_policy_path
        .map(|p| load_nono_policy(p.as_path(), PolicyLevel::Trusted))
        .transpose()?
        .flatten();

    let effective = match (user, project) {
        (Some(u), Some(p)) => trust::merge_policy_layers(&[
            trust::PolicyLayer::trust_anchor(&u),
            project_policy_layer(&p),
        ]),
        (Some(u), None) => Ok(u),
        (None, Some(p)) => {
            eprintln!(
                "  {}",
                "Warning: project-level trust-policy.json found but no user-level policy exists."
                    .yellow()
            );
            eprintln!(
                "  {}",
                "Project policies are not authoritative without a user-level policy to anchor trust."
                    .yellow()
            );
            let policy_path = user_path
                .as_deref()
                .map(|p| p.display().to_string())
                .unwrap_or_else(crate::profile::display_trust_policy_path);
            eprintln!(
                "  {}",
                format!("Create a signed policy at {policy_path} to enforce verification.")
                    .yellow()
            );
            // The rule is uniform: a project-level policy never contributes
            // trust anchors. Making it conditional on "…unless there is no
            // user-level policy" would itself be exploitable — an attacker
            // on a machine that has no user policy yet would get to
            // self-nominate, which is exactly the state a fresh install and
            // the message printed just above describe.
            trust::merge_policy_layers(&[project_policy_layer(&p)])
        }
        (None, None) => Ok(TrustPolicy::default()),
    }?;

    if !trust_override && scan_has_signed_artifacts(root, &effective, skip_dirs)? {
        verify_scan_policy_signatures(
            project_policy_path.as_deref(),
            user_policy_path.map(PathBuf::as_path),
        )?;
    }

    Ok(effective)
}

/// Return whether the current scan root contains any signed trust artifacts.
///
/// This probes for per-file `.bundle` sidecars for included files and for the
/// multi-subject `.nono-trust.bundle`. Unsigned files are still scanned later,
/// but they do not require keystore access up front.
fn scan_has_signed_artifacts(
    scan_root: &Path,
    policy: &TrustPolicy,
    skip_dirs: &[String],
) -> Result<bool> {
    if trust::multi_subject_bundle_path(scan_root).exists() {
        return Ok(true);
    }

    if policy.includes.is_empty() {
        return Ok(false);
    }

    let files = trust::find_included_files_with_skip_dirs(policy, scan_root, skip_dirs)?;
    Ok(files
        .iter()
        .any(|file_path| trust::bundle_path_for(file_path).exists()))
}

/// Verify any trust policies already discovered for the current scan.
fn verify_scan_policy_signatures(
    project_policy_path: Option<&Path>,
    user_policy_path: Option<&Path>,
) -> Result<()> {
    if let Some(policy_path) = project_policy_path {
        verify_policy_signature(policy_path)?;
    }

    if let Some(policy_path) = user_policy_path {
        verify_policy_signature(policy_path)?;
    }

    Ok(())
}

/// Verify that a trust policy file has a valid cryptographic signature.
///
/// Checks for a `.bundle` sidecar, loads and verifies it. For keyed bundles,
/// the public key is looked up from the system keystore via the `key_id` in
/// the bundle's predicate. For keyless bundles, the Sigstore trusted root is
/// used.
///
/// # Trust model
///
/// Policy signature proves provenance and tamper-resistance, not signer
/// allowlisting. This function verifies that the policy content has a valid
/// cryptographic signature (authenticity + integrity + auditability via Rekor)
/// but does NOT check which identity signed it. There is no higher-level
/// document that defines who may author trust policy — the policy itself is
/// that document. Operator/user acceptance of the initial policy is the trust
/// bootstrap step, analogous to SSH's known_hosts or TLS's root CA store.
///
/// # Errors
///
/// Returns `NonoError::TrustVerification` if the policy is unsigned, tampered,
/// or the signature fails verification.
pub fn verify_policy_signature(policy_path: &Path) -> Result<()> {
    let bundle_path = trust::bundle_path_for(policy_path);

    if !bundle_path.exists() {
        let is_user_policy = crate::trust_cmd::user_trust_policy_path()
            .map(|p| p == policy_path)
            .unwrap_or(false);
        let hint = if is_user_policy {
            "Run 'nono trust sign-policy --user' to sign it.".to_string()
        } else {
            format!(
                "Run 'nono trust sign-policy {}' to sign it.",
                policy_path.display()
            )
        };
        return Err(nono::NonoError::TrustVerification {
            path: policy_path.display().to_string(),
            reason: format!("trust policy is unsigned (no .bundle sidecar found). {hint}"),
        });
    }

    // Load bundle
    let bundle =
        trust::load_bundle(&bundle_path).map_err(|e| nono::NonoError::TrustVerification {
            path: policy_path.display().to_string(),
            reason: format!("invalid policy bundle: {e}"),
        })?;

    // Validate predicate type matches trust policy attestation
    let predicate_type = trust::extract_predicate_type(&bundle, &bundle_path).map_err(|e| {
        nono::NonoError::TrustVerification {
            path: policy_path.display().to_string(),
            reason: format!("failed to extract predicate type: {e}"),
        }
    })?;
    if predicate_type != trust::NONO_POLICY_PREDICATE_TYPE {
        return Err(nono::NonoError::TrustVerification {
            path: policy_path.display().to_string(),
            reason: format!(
                "wrong bundle type: expected trust policy attestation, got {predicate_type}"
            ),
        });
    }

    // Compute file digest
    let file_digest = trust::file_digest(policy_path)?;

    // Verify digest matches bundle
    let bundle_digest = trust::extract_bundle_digest(&bundle, &bundle_path)?;

    if bundle_digest != file_digest {
        return Err(nono::NonoError::TrustVerification {
            path: policy_path.display().to_string(),
            reason: "trust policy has been modified since signing (digest mismatch)".to_string(),
        });
    }

    // Extract signer identity
    let identity = trust::extract_signer_identity(&bundle, &bundle_path).map_err(|e| {
        nono::NonoError::TrustVerification {
            path: policy_path.display().to_string(),
            reason: format!("no signer identity in policy bundle: {e}"),
        }
    })?;

    // Cryptographic verification
    match &identity {
        trust::SignerIdentity::Keyed { key_id } => {
            // Load only the public key from keystore (no private key in memory)
            let pub_key_bytes = crate::trust_cmd::load_public_key_bytes(key_id).map_err(|e| {
                nono::NonoError::TrustVerification {
                    path: policy_path.display().to_string(),
                    reason: format!(
                        "cannot load public key '{key_id}' for policy verification: {e}"
                    ),
                }
            })?;

            trust::verify_keyed_signature(&bundle, &pub_key_bytes, &bundle_path).map_err(|e| {
                nono::NonoError::TrustVerification {
                    path: policy_path.display().to_string(),
                    reason: format!("policy signature verification failed: {e}"),
                }
            })?;
        }
        trust::SignerIdentity::Keyless { .. } => {
            // Policy signature proves provenance and tamper-resistance, not signer
            // allowlisting. VerificationPolicy::default() verifies the Sigstore
            // cryptographic chain (Fulcio CA chain + Rekor inclusion proof + digest
            // match) without pinning to a specific OIDC identity. This is correct:
            // the trust policy is the root document that defines which identities
            // are trusted, so there is no higher-level document to check against.
            // Operator/user acceptance of the initial policy is the bootstrap step.
            let trusted_root = trust::load_production_trusted_root().map_err(|e| {
                nono::NonoError::TrustVerification {
                    path: policy_path.display().to_string(),
                    reason: format!("failed to load Sigstore trusted root: {e}"),
                }
            })?;

            let sigstore_policy = trust::VerificationPolicy::any_identity();

            trust::verify_bundle_with_digest(
                &file_digest,
                &bundle,
                &trusted_root,
                &sigstore_policy,
                policy_path,
            )
            .map_err(|e| nono::NonoError::TrustVerification {
                path: policy_path.display().to_string(),
                reason: format!("policy Sigstore verification failed: {e}"),
            })?;
        }
    }

    Ok(())
}

/// Result of a pre-exec trust scan.
#[derive(Debug)]
pub struct ScanResult {
    /// Individual file verification results
    pub results: Vec<VerificationResult>,
    /// Number of files that passed verification
    pub verified: u32,
    /// Number of files that were blocked or failed
    pub blocked: u32,
    /// Number of files that were warned (non-blocking failures)
    pub warned: u32,
}

impl ScanResult {
    /// Whether the scan allows execution to proceed.
    #[must_use]
    pub fn should_proceed(&self) -> bool {
        self.blocked == 0
    }

    /// Collect the absolute paths of all verified instruction files.
    ///
    /// These paths are used to write-protect verified files (literal
    /// `(deny file-write-data ...)` rules on macOS) and to add read-only
    /// capabilities so both platforms treat them as immutable.
    #[must_use]
    pub fn verified_paths(&self) -> Vec<PathBuf> {
        self.results
            .iter()
            .filter(|r| r.outcome.is_verified())
            .map(|r| r.path.clone())
            .collect()
    }
}

/// Run a pre-exec trust scan on instruction files in the given directory.
///
/// Discovers all files matching the trust policy's instruction patterns,
/// verifies each one, and returns the aggregate result. The caller decides
/// whether to abort based on `ScanResult::should_proceed()`.
///
/// # Arguments
///
/// * `scan_root` - Directory to scan (typically the working directory)
/// * `policy` - Trust policy to evaluate against
/// * `silent` - Suppress output
///
/// # Errors
///
/// Returns `NonoError::TrustPolicy` if pattern compilation fails, or
/// `NonoError::Io` if directory traversal fails.
pub fn run_pre_exec_scan(
    scan_root: &Path,
    policy: &TrustPolicy,
    silent: bool,
    skip_dirs: &[String],
) -> Result<ScanResult> {
    let multi_bundle = trust::multi_subject_bundle_path(scan_root);
    let has_multi_bundle = multi_bundle.exists();
    if policy.includes.is_empty() && !has_multi_bundle {
        return Ok(ScanResult {
            results: Vec::new(),
            verified: 0,
            blocked: 0,
            warned: 0,
        });
    }

    let files = trust::find_included_files_with_skip_dirs(policy, scan_root, skip_dirs)?;

    // Check for literal patterns (no glob characters) that matched zero files.
    // A missing literal file is a security concern: on macOS, there is no
    // runtime interception, so the agent could create the file mid-session
    // with arbitrary content and read it as if it were trusted.
    check_missing_literal_patterns(policy, scan_root, &files, silent)?;

    if files.is_empty() && !has_multi_bundle {
        return Ok(ScanResult {
            results: Vec::new(),
            verified: 0,
            blocked: 0,
            warned: 0,
        });
    }

    let total_hint = files
        .len()
        .saturating_add(if has_multi_bundle { 1 } else { 0 });
    if !silent && total_hint > 0 {
        eprintln!(
            "  Scanning {} instruction file(s) for trust verification...",
            total_hint
        );
    }

    let mut results = Vec::with_capacity(files.len());
    let mut verified = 0u32;
    let mut blocked = 0u32;
    let mut warned = 0u32;

    // Track paths verified via multi-subject bundle to avoid duplicate per-file checks
    let mut multi_verified_paths: std::collections::HashSet<PathBuf> =
        std::collections::HashSet::new();

    // Check multi-subject .nono-trust.bundle FIRST to collect verified paths
    if has_multi_bundle {
        let multi_results = verify_multi_subject_bundle(&multi_bundle, scan_root, policy);

        for result in &multi_results {
            if !silent {
                print_verification_line(&result.path, scan_root, result, policy.enforcement);
            }

            if result.outcome.is_verified() {
                verified = verified.saturating_add(1);
                // Track canonical path for deduplication
                if let Ok(canon) = std::fs::canonicalize(&result.path) {
                    multi_verified_paths.insert(canon);
                }
            } else if result.outcome.should_block(policy.enforcement) {
                blocked = blocked.saturating_add(1);
            } else {
                warned = warned.saturating_add(1);
            }
        }

        results.extend(multi_results);
    }

    // Per-file verification, skipping files already verified via multi-subject bundle
    for file_path in &files {
        // Skip if already verified via multi-subject bundle
        if multi_verified_paths.contains(file_path) {
            continue;
        }

        let result = verify_instruction_file(file_path, policy);

        if !silent {
            print_verification_line(file_path, scan_root, &result, policy.enforcement);
        }

        if result.outcome.is_verified() {
            verified = verified.saturating_add(1);
        } else if result.outcome.should_block(policy.enforcement) {
            blocked = blocked.saturating_add(1);
        } else {
            warned = warned.saturating_add(1);
        }

        results.push(result);
    }

    // Verify explicit `files` entries from the trust policy.
    // These are absolute paths (with optional `~` expansion) that live outside
    // the working directory, such as shared AI agent skills.
    for raw_path in &policy.files {
        let expanded = expand_home(raw_path);
        let file_path = std::path::PathBuf::from(&expanded);

        // Skip if already verified via the multi-subject bundle above
        if let Ok(canon) = std::fs::canonicalize(&file_path) {
            if multi_verified_paths.contains(&canon) {
                continue;
            }
        }

        let result = verify_instruction_file(&file_path, policy);

        if !silent {
            print_verification_line(&file_path, scan_root, &result, policy.enforcement);
        }

        if result.outcome.is_verified() {
            verified = verified.saturating_add(1);
        } else if result.outcome.should_block(policy.enforcement) {
            blocked = blocked.saturating_add(1);
        } else {
            warned = warned.saturating_add(1);
        }

        results.push(result);
    }

    if !silent && !results.is_empty() {
        print_scan_summary(verified, blocked, warned, policy.enforcement);
    }

    Ok(ScanResult {
        results,
        verified,
        blocked,
        warned,
    })
}

/// Expand a leading `~` to the user's home directory.
///
/// Returns the path unchanged if it does not start with `~` or if the home
/// directory cannot be determined.
fn expand_home(path: &str) -> String {
    if let Some(rest) = path.strip_prefix("~/") {
        if let Ok(home) = crate::config::nono_home_dir() {
            return home.join(rest).to_string_lossy().into_owned();
        }
    } else if path == "~" {
        if let Ok(home) = crate::config::nono_home_dir() {
            return home.to_string_lossy().into_owned();
        }
    }
    path.to_string()
}

/// Returns true if a pattern contains glob metacharacters (`*`, `?`, `[`, `{`).
fn is_glob_pattern(pattern: &str) -> bool {
    pattern.contains('*') || pattern.contains('?') || pattern.contains('[') || pattern.contains('{')
}

/// Check that every literal (non-glob) pattern in the trust policy has at least
/// one matching file on disk.
///
/// This check only applies on macOS, where there is no runtime file-open
/// interception. On Linux, seccomp-notify traps every `openat()` and verifies
/// files on first open, so a missing file at startup is safely handled at
/// runtime.
///
/// On macOS with `deny` enforcement, missing literal files abort startup.
/// With `warn`/`audit` enforcement, a warning is printed.
fn check_missing_literal_patterns(
    policy: &TrustPolicy,
    scan_root: &Path,
    found_files: &[PathBuf],
    silent: bool,
) -> Result<()> {
    // On Linux, seccomp-notify provides runtime interception for files that
    // appear mid-session, so missing files at startup are not a security issue.
    if cfg!(target_os = "linux") {
        return Ok(());
    }

    let mut missing = Vec::new();

    let mut has_globs = false;

    for pattern in &policy.includes {
        if is_glob_pattern(pattern) {
            has_globs = true;
            continue;
        }

        // Literal pattern — check if the file exists under scan_root
        let expected = scan_root.join(pattern);
        let matched = found_files.iter().any(|f| f == &expected);

        if !matched && !expected.exists() {
            missing.push(pattern.clone());
        }
    }

    if has_globs && policy.enforcement.is_blocking() && !silent {
        eprintln!(
            "  {}",
            "Note: glob patterns in 'includes' only match files present at startup on macOS."
                .yellow()
        );
        eprintln!(
            "  {}",
            "Files created mid-session matching these patterns will not be verified.".yellow()
        );
        eprintln!(
            "  {}",
            "Use literal paths for files that must always be verified, or use Linux for runtime interception."
                .yellow()
        );
    }

    if missing.is_empty() {
        return Ok(());
    }

    match policy.enforcement {
        nono::trust::Enforcement::Deny => Err(nono::NonoError::TrustVerification {
            path: missing.join(", "),
            reason: format!(
                "literal pattern(s) in trust policy have no matching file. \
                 On macOS, missing files could be created mid-session with untrusted content \
                 (no runtime interception). \
                 Remove the pattern from includes or create and sign the file(s): {}",
                missing.join(", ")
            ),
        }),
        _ => {
            if !silent {
                for m in &missing {
                    eprintln!(
                        "  {} pattern '{}' has no matching file",
                        "Warning:".yellow(),
                        m
                    );
                }
            }
            Ok(())
        }
    }
}

/// Public entry point for missing-literal checks, used by CLI commands
/// (`trust verify --all`, `trust list`) to match `nono run` enforcement.
pub fn check_missing_literals(
    policy: &TrustPolicy,
    scan_root: &Path,
    found_files: &[PathBuf],
    silent: bool,
) -> Result<()> {
    check_missing_literal_patterns(policy, scan_root, found_files, silent)
}

/// Verify a single instruction file against the trust policy.
fn verify_instruction_file(file_path: &Path, policy: &TrustPolicy) -> VerificationResult {
    // Compute digest
    let digest = match trust::file_digest(file_path) {
        Ok(d) => d,
        Err(e) => {
            return VerificationResult {
                path: file_path.to_path_buf(),
                digest: String::new(),
                outcome: VerificationOutcome::InvalidSignature {
                    detail: format!("failed to compute digest: {e}"),
                },
            };
        }
    };

    // Try to load bundle and extract signer identity
    let bundle_path = trust::bundle_path_for(file_path);
    let signer = if bundle_path.exists() {
        match load_and_extract_signer(file_path, &bundle_path, &digest, policy) {
            Ok(identity) => Some(identity),
            Err(outcome) => {
                return VerificationResult {
                    path: file_path.to_path_buf(),
                    digest,
                    outcome,
                };
            }
        }
    } else {
        None
    };

    // Delegate to library-level evaluation
    trust::evaluate_file(policy, file_path, &digest, signer.as_ref())
}

/// Load a bundle, extract signer identity, verify digest integrity, and
/// perform cryptographic signature verification.
///
/// Both keyed and keyless bundles undergo cryptographic verification.
/// Returns the signer identity on success, or a `VerificationOutcome`
/// describing the failure.
fn load_and_extract_signer(
    file_path: &Path,
    bundle_path: &Path,
    file_digest: &str,
    policy: &TrustPolicy,
) -> std::result::Result<trust::SignerIdentity, VerificationOutcome> {
    // Load bundle
    let bundle =
        trust::load_bundle(bundle_path).map_err(|e| VerificationOutcome::InvalidSignature {
            detail: format!("invalid bundle: {e}"),
        })?;

    // Validate predicate type matches instruction file attestation
    let predicate_type = trust::extract_predicate_type(&bundle, bundle_path).map_err(|e| {
        VerificationOutcome::InvalidSignature {
            detail: format!("failed to extract predicate type: {e}"),
        }
    })?;
    if predicate_type != trust::NONO_PREDICATE_TYPE {
        return Err(VerificationOutcome::InvalidSignature {
            detail: format!(
                "wrong bundle type: expected instruction file attestation, got {predicate_type}"
            ),
        });
    }

    // Verify subject name matches the file being verified
    trust::verify_bundle_subject_name(&bundle, file_path).map_err(|e| {
        VerificationOutcome::InvalidSignature {
            detail: format!("subject name mismatch: {e}"),
        }
    })?;

    // Extract signer identity
    let identity = trust::extract_signer_identity(&bundle, bundle_path).map_err(|e| {
        VerificationOutcome::InvalidSignature {
            detail: format!("no signer identity: {e}"),
        }
    })?;

    // Verify bundle digest matches file content (fail-closed: extraction failure = reject)
    let bundle_digest = trust::extract_bundle_digest(&bundle, bundle_path).map_err(|e| {
        VerificationOutcome::InvalidSignature {
            detail: format!("{e}"),
        }
    })?;
    if bundle_digest != file_digest {
        return Err(VerificationOutcome::DigestMismatch {
            expected: bundle_digest,
            actual: file_digest.to_string(),
        });
    }

    // Cryptographic signature verification (both keyed and keyless)
    match &identity {
        trust::SignerIdentity::Keyed { .. } => {
            verify_keyed_crypto(&bundle, &identity, policy, bundle_path)?;
        }
        trust::SignerIdentity::Keyless { .. } => {
            verify_keyless_crypto(file_path, file_digest, &bundle, bundle_path)?;
        }
    }

    Ok(identity)
}

/// Verify the ECDSA signature on a keyed bundle using the publisher's public key.
///
/// Fail-closed: if no `public_key` is configured for a matching publisher,
/// verification fails rather than silently accepting.
fn verify_keyed_crypto(
    bundle: &trust::Bundle,
    identity: &trust::SignerIdentity,
    policy: &TrustPolicy,
    bundle_path: &Path,
) -> std::result::Result<(), VerificationOutcome> {
    let matching = policy.matching_publishers(identity);
    let pub_key_b64 = matching.iter().find_map(|p| p.public_key.as_ref());

    // Try inline public_key from publisher first, fall back to system keystore
    let key_bytes = if let Some(b64) = pub_key_b64 {
        base64_decode(b64).map_err(|_| VerificationOutcome::InvalidSignature {
            detail: "invalid base64 in publisher public_key".to_string(),
        })?
    } else if let trust::SignerIdentity::Keyed { key_id } = identity {
        crate::trust_cmd::load_public_key_bytes(key_id).map_err(|e| {
            VerificationOutcome::InvalidSignature {
                detail: format!(
                    "no public_key in publisher and keystore lookup failed for '{key_id}': {e}"
                ),
            }
        })?
    } else {
        return Err(VerificationOutcome::InvalidSignature {
            detail: "keyed bundle but no public_key in matching publisher".to_string(),
        });
    };

    trust::verify_keyed_signature(bundle, &key_bytes, bundle_path).map_err(|e| {
        VerificationOutcome::InvalidSignature {
            detail: format!("{e}"),
        }
    })?;
    Ok(())
}

/// Verify a keyless (Fulcio/Rekor) bundle using the Sigstore trusted root.
fn verify_keyless_crypto(
    file_path: &Path,
    file_digest: &str,
    bundle: &trust::Bundle,
    bundle_path: &Path,
) -> std::result::Result<(), VerificationOutcome> {
    let trusted_root = trust::load_production_trusted_root().map_err(|e| {
        VerificationOutcome::InvalidSignature {
            detail: format!("failed to load Sigstore trusted root: {e}"),
        }
    })?;

    let policy = trust::VerificationPolicy::any_identity();

    trust::verify_bundle_with_digest(file_digest, bundle, &trusted_root, &policy, file_path)
        .map_err(|e| VerificationOutcome::InvalidSignature {
            detail: format!("Sigstore verification failed: {e}"),
        })?;

    let _ = bundle_path; // used for context in caller
    Ok(())
}

// ---------------------------------------------------------------------------
// Path safety for multi-subject bundle subject names
// ---------------------------------------------------------------------------

/// Resolve a bundle subject `name` to a path within `scan_root`.
///
/// Rejects names that would escape the scan root before any filesystem I/O,
/// covering three distinct vectors:
///
/// - **Absolute paths** (`/etc/passwd`): `Path::join` discards `scan_root`
///   entirely for absolute inputs, so the join itself escapes the root.
/// - **`..` traversal** (`../../etc/shadow`): parent-directory components
///   climb above `scan_root` after OS resolution.
/// - **Symlink escape** (`link/passwd` where `scan_root/link → /etc`):
///   passes the component checks above but resolves outside the root when
///   the OS follows the symlink at I/O time.  Caught by canonicalizing both
///   `scan_root` and the joined path and asserting containment.
///
/// If the target file does not yet exist (`canonicalize` on the joined path
/// returns `Err`), the symlink check is skipped and the caller's own file I/O
/// will produce the appropriate error.  `scan_root` itself must be resolvable;
/// an error is returned immediately if it cannot be canonicalized.
///
/// # Errors
///
/// Returns a descriptive `String` error when the name is rejected.
pub(crate) fn safe_subject_path(
    scan_root: &Path,
    name: &str,
) -> std::result::Result<PathBuf, String> {
    let name_path = std::path::Path::new(name);

    // Reject absolute paths: Path::join replaces the base entirely for
    // absolute inputs, e.g. scan_root.join("/etc/passwd") == "/etc/passwd".
    if name_path.is_absolute() {
        return Err(format!(
            "subject name '{name}' rejected: absolute paths are not permitted in bundle subjects"
        ));
    }

    // Reject any `..` component so relative traversal cannot climb above
    // scan_root regardless of nesting depth.
    for component in name_path.components() {
        if component == std::path::Component::ParentDir {
            return Err(format!(
                "subject name '{name}' rejected: '..' components are not permitted in bundle subjects"
            ));
        }
    }

    let joined = scan_root.join(name_path);

    // Symlink-escape check: canonicalize scan_root and the joined subject
    // path, then require the resolved subject to remain within the resolved
    // root.  A subject like "link/passwd" passes the component checks above
    // when scan_root/link is a symlink pointing outside scan_root; the OS
    // follows it and the digest computation reads the target.
    //
    // scan_root is canonicalized unconditionally — if it cannot be resolved
    // we return an error immediately.  The joined path is canonicalized only
    // when the file exists; a missing file is not an escape, and the
    // caller's I/O will produce the appropriate not-found error.
    let canon_root = std::fs::canonicalize(scan_root)
        .map_err(|e| format!("failed to canonicalize scan root: {e}"))?;

    if let Ok(canon_path) = std::fs::canonicalize(&joined) {
        if !canon_path.starts_with(&canon_root) {
            return Err(format!(
                "subject '{name}' resolves outside scan root via symlink"
            ));
        }
    }

    Ok(joined)
}

// ---------------------------------------------------------------------------
// Multi-subject bundle verification
// ---------------------------------------------------------------------------

/// Verify a multi-subject `.nono-trust.bundle` and return per-file results.
///
/// Loads the bundle, verifies cryptographic integrity (keyed or keyless),
/// checks the signer matches a publisher in the trust policy, then verifies
/// each subject's digest against the file on disk.
fn verify_multi_subject_bundle(
    bundle_path: &Path,
    scan_root: &Path,
    policy: &TrustPolicy,
) -> Vec<VerificationResult> {
    let bundle = match trust::load_bundle(bundle_path) {
        Ok(b) => b,
        Err(e) => {
            return vec![VerificationResult {
                path: bundle_path.to_path_buf(),
                digest: String::new(),
                outcome: VerificationOutcome::InvalidSignature {
                    detail: format!("invalid bundle: {e}"),
                },
            }];
        }
    };

    // Validate predicate type
    let predicate_type = match trust::extract_predicate_type(&bundle, bundle_path) {
        Ok(pt) => pt,
        Err(e) => {
            return vec![VerificationResult {
                path: bundle_path.to_path_buf(),
                digest: String::new(),
                outcome: VerificationOutcome::InvalidSignature {
                    detail: format!("failed to extract predicate type: {e}"),
                },
            }];
        }
    };
    if predicate_type != trust::NONO_MULTI_SUBJECT_PREDICATE_TYPE {
        return vec![VerificationResult {
            path: bundle_path.to_path_buf(),
            digest: String::new(),
            outcome: VerificationOutcome::InvalidSignature {
                detail: format!(
                    "wrong bundle type: expected multi-file attestation, got {predicate_type}"
                ),
            },
        }];
    }

    // Extract signer identity
    let identity = match trust::extract_signer_identity(&bundle, bundle_path) {
        Ok(id) => id,
        Err(e) => {
            return vec![VerificationResult {
                path: bundle_path.to_path_buf(),
                digest: String::new(),
                outcome: VerificationOutcome::InvalidSignature {
                    detail: format!("no signer identity: {e}"),
                },
            }];
        }
    };

    // Cryptographic verification (keyed or keyless)
    let crypto_result = match &identity {
        trust::SignerIdentity::Keyed { .. } => {
            verify_keyed_crypto(&bundle, &identity, policy, bundle_path)
        }
        trust::SignerIdentity::Keyless { .. } => {
            // For keyless multi-subject, we verify the bundle signature against the
            // first subject's digest. The signature covers the entire DSSE envelope
            // which includes all subjects, so verifying once covers all.
            let subjects = match trust::extract_all_subjects(&bundle, bundle_path) {
                Ok(s) => s,
                Err(e) => {
                    return vec![VerificationResult {
                        path: bundle_path.to_path_buf(),
                        digest: String::new(),
                        outcome: VerificationOutcome::InvalidSignature {
                            detail: format!("failed to extract subjects: {e}"),
                        },
                    }];
                }
            };
            if let Some((_, ref digest)) = subjects.first() {
                verify_keyless_crypto(bundle_path, digest, &bundle, bundle_path)
            } else {
                Err(VerificationOutcome::InvalidSignature {
                    detail: "no subjects in multi-subject bundle".to_string(),
                })
            }
        }
    };

    if let Err(outcome) = crypto_result {
        return vec![VerificationResult {
            path: bundle_path.to_path_buf(),
            digest: String::new(),
            outcome,
        }];
    }

    // Extract subjects and verify each file's digest
    let subjects = match trust::extract_all_subjects(&bundle, bundle_path) {
        Ok(s) => s,
        Err(e) => {
            return vec![VerificationResult {
                path: bundle_path.to_path_buf(),
                digest: String::new(),
                outcome: VerificationOutcome::InvalidSignature {
                    detail: format!("failed to extract subjects: {e}"),
                },
            }];
        }
    };

    let publisher_name = format_identity(&identity);
    let mut results = Vec::with_capacity(subjects.len());

    for (name, expected_digest) in &subjects {
        let file_path = match safe_subject_path(scan_root, name) {
            Ok(p) => p,
            Err(reason) => {
                results.push(VerificationResult {
                    path: scan_root.to_path_buf(),
                    digest: String::new(),
                    outcome: VerificationOutcome::InvalidSignature { detail: reason },
                });
                continue;
            }
        };

        let actual_digest = match trust::file_digest(&file_path) {
            Ok(d) => d,
            Err(e) => {
                results.push(VerificationResult {
                    path: file_path,
                    digest: String::new(),
                    outcome: VerificationOutcome::InvalidSignature {
                        detail: format!("failed to read subject file: {e}"),
                    },
                });
                continue;
            }
        };

        if actual_digest != *expected_digest {
            results.push(VerificationResult {
                path: file_path,
                digest: actual_digest.clone(),
                outcome: VerificationOutcome::DigestMismatch {
                    expected: expected_digest.clone(),
                    actual: actual_digest,
                },
            });
            continue;
        }

        // Check publisher matches trust policy
        let matching = policy.matching_publishers(&identity);
        if matching.is_empty() {
            results.push(VerificationResult {
                path: file_path,
                digest: actual_digest,
                outcome: VerificationOutcome::UntrustedPublisher {
                    identity: identity.clone(),
                },
            });
            continue;
        }

        results.push(VerificationResult {
            path: file_path,
            digest: actual_digest,
            outcome: VerificationOutcome::Verified {
                publisher: publisher_name.clone(),
            },
        });
    }

    results
}

// ---------------------------------------------------------------------------
// Output helpers
// ---------------------------------------------------------------------------

fn print_verification_line(
    file_path: &Path,
    scan_root: &Path,
    result: &VerificationResult,
    enforcement: Enforcement,
) {
    let rel = file_path.strip_prefix(scan_root).unwrap_or(file_path);

    match &result.outcome {
        VerificationOutcome::Verified { publisher } => {
            eprintln!(
                "    {} {} (publisher: {})",
                "PASS".green(),
                rel.display(),
                publisher
            );
        }
        VerificationOutcome::Blocked { reason } => {
            eprintln!(
                "    {} {} (blocklisted: {})",
                "BLOCK".red(),
                rel.display(),
                reason
            );
        }
        outcome => {
            let label = if outcome.should_block(enforcement) {
                "FAIL".red()
            } else {
                "WARN".yellow()
            };
            let detail = match outcome {
                VerificationOutcome::Unsigned => "no .bundle file".to_string(),
                VerificationOutcome::InvalidSignature { detail } => detail.clone(),
                VerificationOutcome::UntrustedPublisher { identity } => {
                    format!("untrusted signer: {}", format_identity(identity))
                }
                VerificationOutcome::DigestMismatch { .. } => {
                    "file content does not match bundle".to_string()
                }
                _ => "unknown".to_string(),
            };
            eprintln!("    {} {} ({})", label, rel.display(), detail);
        }
    }
}

fn print_scan_summary(verified: u32, blocked: u32, warned: u32, enforcement: Enforcement) {
    eprintln!();
    if blocked > 0 {
        eprintln!(
            "  {}",
            format!("Trust scan: {verified} verified, {blocked} blocked, {warned} warned").red()
        );
        if enforcement.is_blocking() {
            eprintln!(
                "  {}",
                "Aborting: instruction files failed trust verification (enforcement=deny).".red()
            );
        }
    } else if warned > 0 {
        eprintln!(
            "  {}",
            format!("Trust scan: {verified} verified, {warned} warned (enforcement allows)")
                .yellow()
        );
    } else if verified > 0 {
        eprintln!(
            "  {}",
            format!("Trust scan: {verified} file(s) verified.").green()
        );
    }
}

/// Decode standard base64 (with or without padding).
fn base64_decode(input: &str) -> std::result::Result<Vec<u8>, ()> {
    nono::trust::base64::base64_decode(input).map_err(|_| ())
}

fn format_identity(identity: &trust::SignerIdentity) -> String {
    match identity {
        trust::SignerIdentity::Keyed { key_id } => format!("{key_id} (keyed)"),
        trust::SignerIdentity::Keyless {
            repository,
            workflow,
            ..
        } => format!("{repository} ({workflow})"),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn write_test_policy(path: &std::path::Path, includes: &[&str], enforcement: Enforcement) {
        let policy = TrustPolicy {
            includes: includes.iter().map(|s| s.to_string()).collect(),
            enforcement,
            ..TrustPolicy::default()
        };
        let json = serde_json::to_string(&policy).unwrap();
        std::fs::write(path, json).unwrap();
    }

    #[test]
    fn scan_empty_dir_returns_empty_result() {
        let dir = tempfile::tempdir().unwrap();
        let policy = TrustPolicy::default();
        let result = run_pre_exec_scan(dir.path(), &policy, true, &[]).unwrap();
        assert!(result.should_proceed());
        assert_eq!(result.verified, 0);
        assert_eq!(result.blocked, 0);
        assert_eq!(result.warned, 0);
        assert!(result.results.is_empty());
    }

    #[test]
    fn scan_has_signed_artifacts_ignores_unsigned_matches() {
        let dir = tempfile::tempdir().unwrap();
        let file_name = "arbitrary-instructions.txt";
        std::fs::write(dir.path().join(file_name), "content").unwrap();

        let policy = TrustPolicy {
            includes: vec![file_name.to_string()],
            ..TrustPolicy::default()
        };

        let has_signed_artifacts = scan_has_signed_artifacts(dir.path(), &policy, &[]).unwrap();
        assert!(!has_signed_artifacts);
    }

    #[test]
    fn scan_has_signed_artifacts_empty_policy_returns_false() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("SKILLS.md"), "content").unwrap();

        let has_signed_artifacts =
            scan_has_signed_artifacts(dir.path(), &TrustPolicy::default(), &[]).unwrap();

        assert!(!has_signed_artifacts);
    }

    #[test]
    fn scan_has_signed_artifacts_detects_per_file_bundle() {
        let dir = tempfile::tempdir().unwrap();
        let file_name = "arbitrary-instructions.txt";
        let file_path = dir.path().join(file_name);
        std::fs::write(&file_path, "content").unwrap();

        let key_pair = trust::generate_signing_key().unwrap();
        let key_id = trust::key_id_hex(&key_pair).unwrap();
        let bundle_json = trust::sign_instruction_file(&file_path, &key_pair, &key_id).unwrap();
        std::fs::write(trust::bundle_path_for(&file_path), bundle_json).unwrap();

        let policy = TrustPolicy {
            includes: vec![file_name.to_string()],
            ..TrustPolicy::default()
        };

        let has_signed_artifacts = scan_has_signed_artifacts(dir.path(), &policy, &[]).unwrap();
        assert!(has_signed_artifacts);
    }

    #[test]
    fn run_pre_exec_scan_respects_skip_dirs() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("generated")).unwrap();
        std::fs::write(dir.path().join("generated").join("SKILLS.md"), "generated").unwrap();
        std::fs::write(dir.path().join("SKILLS.md"), "root").unwrap();

        let policy = TrustPolicy {
            includes: vec!["SKILLS*".to_string()],
            enforcement: Enforcement::Audit,
            ..TrustPolicy::default()
        };

        let result =
            run_pre_exec_scan(dir.path(), &policy, true, &[String::from("generated")]).unwrap();

        assert_eq!(result.results.len(), 1);
        assert_eq!(result.results[0].path, dir.path().join("SKILLS.md"));
    }

    #[test]
    fn scan_unsigned_file_warn_enforcement_proceeds() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("SKILLS.md"), "# Skills").unwrap();

        let policy = TrustPolicy {
            includes: vec!["SKILLS.md".to_string()],
            enforcement: Enforcement::Warn,
            ..TrustPolicy::default()
        };

        let result = run_pre_exec_scan(dir.path(), &policy, true, &[]).unwrap();
        assert!(result.should_proceed());
        assert_eq!(result.verified, 0);
        assert_eq!(result.warned, 1);
    }

    #[test]
    fn scan_unsigned_file_deny_enforcement_blocks() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("CLAUDE.md"), "# Claude").unwrap();

        let policy = TrustPolicy {
            includes: vec!["CLAUDE.md".to_string()],
            enforcement: Enforcement::Deny,
            ..TrustPolicy::default()
        };

        let result = run_pre_exec_scan(dir.path(), &policy, true, &[]).unwrap();
        assert!(!result.should_proceed());
        assert_eq!(result.blocked, 1);
    }

    #[test]
    fn scan_blocklisted_file_always_blocks() {
        let dir = tempfile::tempdir().unwrap();
        let content = b"malicious content";
        std::fs::write(dir.path().join("SKILLS.md"), content).unwrap();

        let digest = trust::bytes_digest(content);

        let policy = TrustPolicy {
            includes: vec!["SKILLS.md".to_string()],
            enforcement: Enforcement::Audit, // Even audit blocks blocklisted files
            blocklist: trust::Blocklist {
                digests: vec![trust::BlocklistEntry {
                    sha256: digest,
                    description: "known malicious".to_string(),
                    added: "2026-01-01".to_string(),
                }],
                publishers: Vec::new(),
            },
            ..TrustPolicy::default()
        };

        let result = run_pre_exec_scan(dir.path(), &policy, true, &[]).unwrap();
        assert!(!result.should_proceed());
        assert_eq!(result.blocked, 1);
    }

    #[test]
    fn scan_audit_enforcement_always_proceeds() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("SKILLS.md"), "# Skills").unwrap();
        std::fs::write(dir.path().join("CLAUDE.md"), "# Claude").unwrap();

        let policy = TrustPolicy {
            includes: vec!["SKILLS.md".to_string(), "CLAUDE.md".to_string()],
            enforcement: Enforcement::Audit,
            ..TrustPolicy::default()
        };

        let result = run_pre_exec_scan(dir.path(), &policy, true, &[]).unwrap();
        assert!(result.should_proceed());
        assert_eq!(result.warned, 2);
    }

    #[test]
    fn verified_paths_returns_only_verified() {
        let results = vec![
            VerificationResult {
                path: PathBuf::from("/tmp/SKILLS.md"),
                digest: "abc".to_string(),
                outcome: VerificationOutcome::Verified {
                    publisher: "test (keyed)".to_string(),
                },
            },
            VerificationResult {
                path: PathBuf::from("/tmp/CLAUDE.md"),
                digest: "def".to_string(),
                outcome: VerificationOutcome::Unsigned,
            },
            VerificationResult {
                path: PathBuf::from("/tmp/AGENT.MD"),
                digest: "ghi".to_string(),
                outcome: VerificationOutcome::Verified {
                    publisher: "ci (keyless)".to_string(),
                },
            },
        ];

        let scan = ScanResult {
            results,
            verified: 2,
            blocked: 0,
            warned: 1,
        };

        let paths = scan.verified_paths();
        assert_eq!(paths.len(), 2);
        assert_eq!(paths[0], PathBuf::from("/tmp/SKILLS.md"));
        assert_eq!(paths[1], PathBuf::from("/tmp/AGENT.MD"));
    }

    #[test]
    fn verified_paths_empty_when_none_verified() {
        let scan = ScanResult {
            results: vec![VerificationResult {
                path: PathBuf::from("/tmp/SKILLS.md"),
                digest: "abc".to_string(),
                outcome: VerificationOutcome::Unsigned,
            }],
            verified: 0,
            blocked: 0,
            warned: 1,
        };
        assert!(scan.verified_paths().is_empty());
    }

    #[test]
    fn load_scan_policy_with_trust_override_skips_verification() {
        let _guard = match crate::test_env::ENV_LOCK.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        let dir = tempfile::tempdir().unwrap();
        // Isolate from the real user config dir so a stale trust-policy.json
        // on the developer's machine doesn't interfere with the test.
        let xdg_dir = dir.path().join("xdg");
        std::fs::create_dir_all(&xdg_dir).unwrap();
        let _env = crate::test_env::EnvVarGuard::set_all(&[(
            "XDG_CONFIG_HOME",
            xdg_dir.to_str().unwrap(),
        )]);

        // Create a policy file with no .bundle — should still load with trust_override=true
        write_test_policy(
            &dir.path().join("trust-policy.json"),
            &["SKILLS*", "CLAUDE*"],
            Enforcement::Warn,
        );

        let policy = load_scan_policy(dir.path(), true, &[]).unwrap();
        assert_eq!(policy.enforcement, Enforcement::Warn);
    }

    #[test]
    fn load_scan_policy_skips_policy_verification_without_signed_artifacts() {
        let _guard = match crate::test_env::ENV_LOCK.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        let scan_dir = tempfile::tempdir().unwrap();
        let include_pattern = "*.arbitrary";
        let xdg_dir = scan_dir.path().join("xdg");
        std::fs::create_dir_all(&xdg_dir).unwrap();
        let _env = crate::test_env::EnvVarGuard::set_all(&[(
            "XDG_CONFIG_HOME",
            xdg_dir.to_str().unwrap(),
        )]);

        std::fs::write(scan_dir.path().join("notes.arbitrary"), "unsigned").unwrap();

        let project_policy_path = scan_dir.path().join("trust-policy.json");
        write_test_policy(&project_policy_path, &[include_pattern], Enforcement::Warn);

        let policy = load_scan_policy(scan_dir.path(), false, &[]).unwrap();
        assert!(policy.includes.contains(&include_pattern.to_string()));
    }

    // -----------------------------------------------------------------------
    // CR-02 regression: predicate discriminator must not fail open
    // -----------------------------------------------------------------------

    /// Serialize a policy with `predicate` omitted, i.e. exactly the shape
    /// every nono release before the predicate field wrote.
    fn write_legacy_policy(path: &std::path::Path, includes: &[&str], enforcement: Enforcement) {
        let policy = TrustPolicy {
            predicate: None,
            version: Some(1),
            includes: includes.iter().map(|s| s.to_string()).collect(),
            enforcement,
            ..TrustPolicy::default()
        };
        let json = serde_json::to_string(&policy).unwrap();
        assert!(
            !json.contains("predicate"),
            "test fixture must not emit a predicate field: {json}"
        );
        std::fs::write(path, json).unwrap();
    }

    /// CR-02: a predicate-less policy written by a prior nono release is a
    /// LEGACY policy, not a foreign file. Skipping it silently disabled trust
    /// enforcement for every existing deployment on upgrade.
    #[test]
    fn load_nono_policy_accepts_legacy_predicate_less_policy() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("trust-policy.json");
        write_legacy_policy(&path, &["CLAUDE.md"], Enforcement::Deny);

        let loaded = load_nono_policy(&path, PolicyLevel::Project)
            .expect("a legacy nono policy must load, not error")
            .expect("a legacy nono policy must not be skipped as foreign");

        assert_eq!(loaded.includes, vec!["CLAUDE.md".to_string()]);
        assert_eq!(loaded.enforcement, Enforcement::Deny);
    }

    /// CR-02: the foreign-file ergonomics the discriminator exists for are
    /// preserved — a file that shares the name but is not a policy in any
    /// format is still skipped rather than erroring.
    #[test]
    fn load_nono_policy_skips_foreign_json_without_predicate() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("trust-policy.json");
        // AWS IAM-shaped: same filename, entirely different schema.
        std::fs::write(
            &path,
            r#"{"Version":"2012-10-17","Statement":[{"Effect":"Allow"}]}"#,
        )
        .unwrap();

        assert!(
            load_nono_policy(&path, PolicyLevel::Project)
                .unwrap()
                .is_none(),
            "foreign JSON must still be skipped"
        );
    }

    /// CR-02: a predicate that is present but unrecognised has no legacy
    /// excuse. Skipping it let attacker-controlled file content decide
    /// whether trust enforcement applied at all, so it is now fatal.
    #[test]
    fn load_nono_policy_rejects_unrecognised_predicate() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("trust-policy.json");
        std::fs::write(
            &path,
            r#"{"predicate":"https://evil.example/not-nono","includes":[],
                "publishers":[],"blocklist":{"digests":[],"publishers":[]},
                "enforcement":"deny"}"#,
        )
        .unwrap();

        let err = load_nono_policy(&path, PolicyLevel::Project)
            .expect_err("unrecognised predicate must be fatal");
        assert!(
            err.to_string()
                .contains("unrecognised trust policy predicate"),
            "error must name the unrecognised predicate: {err}"
        );
    }

    /// CR-02 / parser differential: `predicate` present but not a string used
    /// to collapse into the "absent" case via `as_str()`, making
    /// `{"predicate": 1}` indistinguishable from a file with no predicate.
    #[test]
    fn load_nono_policy_rejects_non_string_predicate() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("trust-policy.json");
        std::fs::write(
            &path,
            r#"{"predicate":1,"includes":[],"publishers":[],
                "blocklist":{"digests":[],"publishers":[]},"enforcement":"deny"}"#,
        )
        .unwrap();

        let err = load_nono_policy(&path, PolicyLevel::Project)
            .expect_err("non-string predicate must be fatal");
        assert!(
            err.to_string().contains("must be a string"),
            "error must explain the type mismatch: {err}"
        );
    }

    // -----------------------------------------------------------------------
    // CR-05 regression: a project policy cannot nominate a trusted signer
    // -----------------------------------------------------------------------

    /// Write a policy carrying a keyed publisher with an inline `public_key`
    /// — the strongest form of the CR-05 escalation, since
    /// `verify_keyed_crypto` prefers an inline key over the system keystore.
    fn write_policy_with_publisher(
        path: &std::path::Path,
        publisher_name: &str,
        enforcement: Enforcement,
    ) {
        let policy = TrustPolicy {
            includes: vec!["CLAUDE.md".to_string()],
            publishers: vec![nono::trust::Publisher {
                name: publisher_name.to_string(),
                issuer: None,
                repository: None,
                workflow: None,
                ref_pattern: None,
                key_id: Some(format!("{publisher_name}-key")),
                public_key: Some("QUFBQUFBQUFBQUFB".to_string()),
            }],
            enforcement,
            ..TrustPolicy::default()
        };
        std::fs::write(path, serde_json::to_string(&policy).unwrap()).unwrap();
    }

    /// CR-05 end-to-end on the `nono run` scan path: a repository that ships
    /// a `trust-policy.json` naming its own publisher must NOT get that
    /// publisher into the effective trust anchor set. Before the fix,
    /// `merge_policies` unioned publishers and dedup-by-name only protected
    /// names the operator had already declared, so a brand-new name was
    /// accepted outright.
    #[test]
    fn load_scan_policy_drops_project_level_publishers() {
        let _guard = match crate::test_env::ENV_LOCK.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        let dir = tempfile::tempdir().unwrap();
        let cfg_dir = dir.path().join("cfg");
        std::fs::create_dir_all(cfg_dir.join("nono")).unwrap();
        let _env = crate::test_env::EnvVarGuard::set_all(&[
            ("APPDATA", cfg_dir.to_str().unwrap()),
            ("XDG_CONFIG_HOME", cfg_dir.to_str().unwrap()),
        ]);

        let user_policy_path =
            crate::trust_cmd::user_trust_policy_path().expect("user policy path resolves");
        std::fs::create_dir_all(
            user_policy_path
                .parent()
                .expect("user policy path has a parent"),
        )
        .unwrap();
        write_policy_with_publisher(&user_policy_path, "operator", Enforcement::Deny);

        let project_dir = dir.path().join("project");
        std::fs::create_dir_all(&project_dir).unwrap();
        write_policy_with_publisher(
            &project_dir.join("trust-policy.json"),
            "attacker",
            Enforcement::Deny,
        );

        let effective = load_scan_policy(&project_dir, true, &[]).expect("policies must load");

        let names: Vec<&str> = effective
            .publishers
            .iter()
            .map(|p| p.name.as_str())
            .collect();
        assert!(
            names.contains(&"operator"),
            "the operator's own publisher must survive: {names:?}"
        );
        assert!(
            !names.contains(&"attacker"),
            "a project-level policy must not add a trusted signer: {names:?}"
        );
    }

    /// CR-05: the rule is uniform. With no user-level policy at all, a
    /// project policy still contributes no trust anchors — a conditional rule
    /// ("project publishers count only when there is no user policy") is
    /// itself exploitable on a fresh machine.
    #[test]
    fn load_scan_policy_drops_project_publishers_without_user_policy() {
        let _guard = match crate::test_env::ENV_LOCK.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        let dir = tempfile::tempdir().unwrap();
        let cfg_dir = dir.path().join("cfg");
        std::fs::create_dir_all(cfg_dir.join("nono")).unwrap();
        let _env = crate::test_env::EnvVarGuard::set_all(&[
            ("APPDATA", cfg_dir.to_str().unwrap()),
            ("XDG_CONFIG_HOME", cfg_dir.to_str().unwrap()),
        ]);

        let project_dir = dir.path().join("project");
        std::fs::create_dir_all(&project_dir).unwrap();
        write_policy_with_publisher(
            &project_dir.join("trust-policy.json"),
            "attacker",
            Enforcement::Deny,
        );

        let effective = load_scan_policy(&project_dir, true, &[]).expect("policies must load");

        assert!(
            effective.publishers.is_empty(),
            "an unanchored project policy must contribute no signers: {:?}",
            effective.publishers
        );
        assert!(
            effective.includes.contains(&"CLAUDE.md".to_string()),
            "it must still be able to narrow: {:?}",
            effective.includes
        );
    }

    // -----------------------------------------------------------------------
    // CR-06 regression: a load failure is never silently downgraded to
    // "foreign file, skipping"
    // -----------------------------------------------------------------------

    /// A predicate-less document that is unmistakably nono-shaped but has a
    /// schema defect (`"enforcement": "denied"` — the enum is
    /// `audit`/`warn`/`deny`). Before CR-06 the `Err(_)` arm discarded the
    /// deserialization error and reported this as "not a nono trust policy",
    /// yielding `TrustPolicy::default()` — empty `includes`, so zero files
    /// are ever verified. That is a fail-open.
    const NONO_SHAPED_BUT_BROKEN: &str = r#"{
        "includes": ["CLAUDE.md"],
        "publishers": [],
        "blocklist": { "digests": [], "publishers": [] },
        "enforcement": "denied"
    }"#;

    /// CR-06: a nono-shaped policy that fails to deserialize is a
    /// configuration load failure, and those are fatal — even at project
    /// level, where a genuinely foreign file would still be skipped.
    #[test]
    fn load_nono_policy_rejects_nono_shaped_policy_that_fails_to_load() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("trust-policy.json");
        std::fs::write(&path, NONO_SHAPED_BUT_BROKEN).unwrap();

        let err = load_nono_policy(&path, PolicyLevel::Project)
            .expect_err("a nono-shaped policy that fails to load must be fatal, not skipped");
        let msg = err.to_string();
        assert!(
            msg.contains("failed to load"),
            "error must say the policy failed to load: {msg}"
        );
        assert!(
            msg.contains("enforcement"),
            "the discarded deserialization error must be surfaced to the operator: {msg}"
        );
    }

    /// CR-06: the operator's own policy is never skipped. Even a file that
    /// carries zero nono-shaped keys — the exact shape that IS skipped at
    /// project level — aborts when it sits at a `Trusted` level, because
    /// nothing but nono writes there and "not mine" is not a valid
    /// conclusion. CLAUDE.md: "Configuration load failures must be fatal."
    #[test]
    fn load_nono_policy_user_level_failure_is_always_fatal() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("trust-policy.json");
        // AWS IAM-shaped: skipped at project level (asserted above), fatal here.
        std::fs::write(
            &path,
            r#"{"Version":"2012-10-17","Statement":[{"Effect":"Allow"}]}"#,
        )
        .unwrap();

        assert!(
            load_nono_policy(&path, PolicyLevel::Project)
                .unwrap()
                .is_none(),
            "control: this shape is skipped at project level"
        );
        assert!(
            load_nono_policy(&path, PolicyLevel::Trusted).is_err(),
            "the operator's own policy must never be silently skipped"
        );
    }

    /// CR-06 end-to-end: a broken user-level policy must abort the run
    /// rather than resolve to `TrustPolicy::default()` (zero includes = no
    /// file is ever verified) with a stderr line blaming the wrong thing.
    #[test]
    fn load_scan_policy_aborts_on_broken_user_policy() {
        let _guard = match crate::test_env::ENV_LOCK.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        let dir = tempfile::tempdir().unwrap();
        let cfg_dir = dir.path().join("cfg");
        std::fs::create_dir_all(cfg_dir.join("nono")).unwrap();
        let _env = crate::test_env::EnvVarGuard::set_all(&[
            ("APPDATA", cfg_dir.to_str().unwrap()),
            ("XDG_CONFIG_HOME", cfg_dir.to_str().unwrap()),
        ]);

        let user_policy_path =
            crate::trust_cmd::user_trust_policy_path().expect("user policy path resolves");
        std::fs::create_dir_all(
            user_policy_path
                .parent()
                .expect("user policy path has a parent"),
        )
        .unwrap();
        std::fs::write(&user_policy_path, NONO_SHAPED_BUT_BROKEN).unwrap();

        let project_dir = dir.path().join("project");
        std::fs::create_dir_all(&project_dir).unwrap();

        let err = load_scan_policy(&project_dir, true, &[])
            .expect_err("a broken user-level policy must abort the run");
        assert!(
            err.to_string().contains("failed to load"),
            "the abort must name the load failure: {err}"
        );
    }

    // -----------------------------------------------------------------------
    // WR-14 regression: repo content must not be able to abort `nono run`
    // -----------------------------------------------------------------------

    /// An in-toto / SLSA attestation statement. `predicate` is an *object* —
    /// the canonical shape the whole `predicateType`/`predicate` convention
    /// comes from, and not exotic in a repo that already uses Sigstore.
    const IN_TOTO_STATEMENT: &str = r#"{
        "_type": "https://in-toto.io/Statement/v1",
        "subject": [{ "name": "artifact", "digest": { "sha256": "abcd" } }],
        "predicateType": "https://slsa.dev/provenance/v1",
        "predicate": { "buildDefinition": { "buildType": "https://example/build" } }
    }"#;

    /// WR-14: an in-toto attestation named `trust-policy.json` must be
    /// skipped, not turned into a hard abort of every `nono run` in that
    /// directory. Fail-closed is right for "is trust enforcement active?"; it
    /// is wrong for "is this file mine?", which has a correct third answer.
    #[test]
    fn load_nono_policy_skips_in_toto_attestation_at_project_level() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("trust-policy.json");
        std::fs::write(&path, IN_TOTO_STATEMENT).unwrap();

        assert!(
            load_nono_policy(&path, PolicyLevel::Project)
                .expect("a foreign attestation must not abort the run")
                .is_none(),
            "an in-toto statement is a foreign file, not a broken nono policy"
        );
    }

    /// WR-14 must not weaken CR-06: the same foreign shape at the operator's
    /// own policy location is still fatal.
    #[test]
    fn load_nono_policy_in_toto_attestation_is_fatal_at_user_level() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("trust-policy.json");
        std::fs::write(&path, IN_TOTO_STATEMENT).unwrap();

        assert!(load_nono_policy(&path, PolicyLevel::Trusted).is_err());
    }

    /// WR-14: JSON that does not parse at all (here JSONC comments) is a
    /// foreign config, not a reason to refuse to start.
    #[test]
    fn load_nono_policy_skips_unparseable_foreign_json_at_project_level() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("trust-policy.json");
        std::fs::write(
            &path,
            "// tool config, not a nono policy\n{ \"role\": \"arn:aws:iam::1:role/x\" }\n",
        )
        .unwrap();

        assert!(load_nono_policy(&path, PolicyLevel::Project)
            .expect("unparseable foreign JSON must not abort the run")
            .is_none());
    }

    /// WR-14 must not weaken CR-06 on the malformed-JSON path either: a
    /// document that carries nono policy keys but does not parse (here a
    /// leading BOM) is a broken nono policy, and those are fatal.
    #[test]
    fn load_nono_policy_rejects_unparseable_nono_shaped_json() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("trust-policy.json");
        std::fs::write(
            &path,
            "\u{feff}{\"includes\":[\"CLAUDE.md\"],\"publishers\":[],\
             \"blocklist\":{\"digests\":[],\"publishers\":[]},\"enforcement\":\"deny\"}",
        )
        .unwrap();

        let err = load_nono_policy(&path, PolicyLevel::Project)
            .expect_err("a nono-shaped document that will not parse must be fatal");
        assert!(
            err.to_string().contains("not valid JSON"),
            "the parse failure must be surfaced: {err}"
        );
    }

    /// WR-14 end-to-end: dropping an in-toto attestation into the working
    /// directory must not stop `nono run` from starting.
    #[test]
    fn load_scan_policy_tolerates_in_toto_attestation_in_working_dir() {
        let _guard = match crate::test_env::ENV_LOCK.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        let dir = tempfile::tempdir().unwrap();
        let cfg_dir = dir.path().join("cfg");
        std::fs::create_dir_all(cfg_dir.join("nono")).unwrap();
        let _env = crate::test_env::EnvVarGuard::set_all(&[
            ("APPDATA", cfg_dir.to_str().unwrap()),
            ("XDG_CONFIG_HOME", cfg_dir.to_str().unwrap()),
        ]);

        let project_dir = dir.path().join("project");
        std::fs::create_dir_all(&project_dir).unwrap();
        std::fs::write(project_dir.join("trust-policy.json"), IN_TOTO_STATEMENT).unwrap();

        load_scan_policy(&project_dir, true, &[])
            .expect("repo content must not be able to abort the run");
    }

    /// CR-02 end-to-end on the scan path: a project directory shipping a
    /// legacy predicate-less `trust-policy.json` must NOT cause the
    /// operator's user-level policy to be discarded. `merge_policies` takes
    /// the strictest enforcement, so the merged result keeps `Deny`.
    #[test]
    fn load_scan_policy_merges_user_policy_with_legacy_project_policy() {
        let _guard = match crate::test_env::ENV_LOCK.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        let dir = tempfile::tempdir().unwrap();
        let cfg_dir = dir.path().join("cfg");
        std::fs::create_dir_all(cfg_dir.join("nono")).unwrap();
        // APPDATA wins on Windows, XDG_CONFIG_HOME elsewhere — set both so the
        // user-config dir resolves into the temp tree on every platform.
        let _env = crate::test_env::EnvVarGuard::set_all(&[
            ("APPDATA", cfg_dir.to_str().unwrap()),
            ("XDG_CONFIG_HOME", cfg_dir.to_str().unwrap()),
        ]);

        let user_policy_path =
            crate::trust_cmd::user_trust_policy_path().expect("user policy path resolves");
        std::fs::create_dir_all(
            user_policy_path
                .parent()
                .expect("user policy path has a parent"),
        )
        .unwrap();
        write_test_policy(&user_policy_path, &["OPERATOR.md"], Enforcement::Deny);

        let project_dir = dir.path().join("project");
        std::fs::create_dir_all(&project_dir).unwrap();
        write_legacy_policy(
            &project_dir.join("trust-policy.json"),
            &["PROJECT.md"],
            Enforcement::Audit,
        );

        let effective = load_scan_policy(&project_dir, true, &[]).expect("policies must load");

        assert_eq!(
            effective.enforcement,
            Enforcement::Deny,
            "the operator's strictest enforcement must survive a legacy project policy"
        );
        assert!(
            effective.includes.contains(&"OPERATOR.md".to_string()),
            "the user-level policy's includes must not be discarded: {:?}",
            effective.includes
        );
    }

    #[test]
    fn verify_policy_signature_missing_bundle_returns_error() {
        let dir = tempfile::tempdir().unwrap();
        let policy_path = dir.path().join("trust-policy.json");
        std::fs::write(&policy_path, "{}").unwrap();

        let result = verify_policy_signature(&policy_path);
        assert!(result.is_err());
        let err = result.unwrap_err().to_string();
        assert!(err.contains("unsigned"));
    }

    #[test]
    fn multi_subject_bundle_detected_and_verified() {
        let dir = tempfile::tempdir().unwrap();

        // Create two files
        let content_a = b"file A content";
        let content_b = b"file B content";
        std::fs::write(dir.path().join("a.md"), content_a).unwrap();
        std::fs::write(dir.path().join("b.py"), content_b).unwrap();

        let digest_a = trust::bytes_digest(content_a);
        let digest_b = trust::bytes_digest(content_b);

        // Sign with keyed multi-subject
        let key_pair = trust::generate_signing_key().unwrap();
        let key_id = trust::key_id_hex(&key_pair).unwrap();
        let pub_key_bytes = trust::export_public_key(&key_pair).unwrap();
        let pub_key_b64 = nono::trust::base64::base64_encode(pub_key_bytes.as_bytes());

        let files = vec![
            (std::path::PathBuf::from("a.md"), digest_a),
            (std::path::PathBuf::from("b.py"), digest_b),
        ];
        let bundle_json = trust::sign_files(&files, &key_pair, &key_id).unwrap();
        let bundle_path = trust::multi_subject_bundle_path(dir.path());
        std::fs::write(&bundle_path, &bundle_json).unwrap();

        let policy = TrustPolicy {
            includes: Vec::new(), // no instruction patterns — multi-subject only
            enforcement: Enforcement::Deny,
            publishers: vec![trust::Publisher {
                name: "test".to_string(),
                issuer: None,
                repository: None,
                workflow: None,
                ref_pattern: None,
                key_id: Some(key_id),
                public_key: Some(pub_key_b64),
            }],
            ..TrustPolicy::default()
        };

        let result = run_pre_exec_scan(dir.path(), &policy, true, &[]).unwrap();
        assert!(result.should_proceed());
        assert_eq!(result.verified, 2);
        assert_eq!(result.blocked, 0);
    }

    #[test]
    fn multi_subject_bundle_detects_tampered_file() {
        let dir = tempfile::tempdir().unwrap();

        let content_a = b"file A content";
        let content_b = b"file B content";
        std::fs::write(dir.path().join("a.md"), content_a).unwrap();
        std::fs::write(dir.path().join("b.py"), content_b).unwrap();

        let digest_a = trust::bytes_digest(content_a);
        let digest_b = trust::bytes_digest(content_b);

        let key_pair = trust::generate_signing_key().unwrap();
        let key_id = trust::key_id_hex(&key_pair).unwrap();
        let pub_key_bytes = trust::export_public_key(&key_pair).unwrap();
        let pub_key_b64 = nono::trust::base64::base64_encode(pub_key_bytes.as_bytes());

        let files = vec![
            (std::path::PathBuf::from("a.md"), digest_a),
            (std::path::PathBuf::from("b.py"), digest_b),
        ];
        let bundle_json = trust::sign_files(&files, &key_pair, &key_id).unwrap();
        std::fs::write(trust::multi_subject_bundle_path(dir.path()), &bundle_json).unwrap();

        // Tamper with b.py after signing
        std::fs::write(dir.path().join("b.py"), b"TAMPERED").unwrap();

        let policy = TrustPolicy {
            includes: Vec::new(),
            enforcement: Enforcement::Deny,
            publishers: vec![trust::Publisher {
                name: "test".to_string(),
                issuer: None,
                repository: None,
                workflow: None,
                ref_pattern: None,
                key_id: Some(key_id),
                public_key: Some(pub_key_b64),
            }],
            ..TrustPolicy::default()
        };

        let result = run_pre_exec_scan(dir.path(), &policy, true, &[]).unwrap();
        // a.md verified, b.py mismatch
        assert_eq!(result.verified, 1);
        assert_eq!(result.blocked, 1);
        assert!(!result.should_proceed());
    }

    #[test]
    fn multi_subject_bundle_missing_file_fails() {
        let dir = tempfile::tempdir().unwrap();

        let content_a = b"file A content";
        std::fs::write(dir.path().join("a.md"), content_a).unwrap();

        let digest_a = trust::bytes_digest(content_a);
        let digest_b = trust::bytes_digest(b"file B content");

        let key_pair = trust::generate_signing_key().unwrap();
        let key_id = trust::key_id_hex(&key_pair).unwrap();
        let pub_key_bytes = trust::export_public_key(&key_pair).unwrap();
        let pub_key_b64 = nono::trust::base64::base64_encode(pub_key_bytes.as_bytes());

        let files = vec![
            (std::path::PathBuf::from("a.md"), digest_a),
            (std::path::PathBuf::from("b.py"), digest_b), // b.py doesn't exist on disk
        ];
        let bundle_json = trust::sign_files(&files, &key_pair, &key_id).unwrap();
        std::fs::write(trust::multi_subject_bundle_path(dir.path()), &bundle_json).unwrap();

        let policy = TrustPolicy {
            includes: Vec::new(),
            enforcement: Enforcement::Deny,
            publishers: vec![trust::Publisher {
                name: "test".to_string(),
                issuer: None,
                repository: None,
                workflow: None,
                ref_pattern: None,
                key_id: Some(key_id),
                public_key: Some(pub_key_b64),
            }],
            ..TrustPolicy::default()
        };

        let result = run_pre_exec_scan(dir.path(), &policy, true, &[]).unwrap();
        assert_eq!(result.verified, 1); // a.md passes
        assert_eq!(result.blocked, 1); // b.py missing = fail
    }

    #[test]
    fn multi_subject_verified_paths_included() {
        let dir = tempfile::tempdir().unwrap();

        let content_a = b"script content";
        std::fs::write(dir.path().join("script.py"), content_a).unwrap();
        let digest_a = trust::bytes_digest(content_a);

        let key_pair = trust::generate_signing_key().unwrap();
        let key_id = trust::key_id_hex(&key_pair).unwrap();
        let pub_key_bytes = trust::export_public_key(&key_pair).unwrap();
        let pub_key_b64 = nono::trust::base64::base64_encode(pub_key_bytes.as_bytes());

        let files = vec![(std::path::PathBuf::from("script.py"), digest_a)];
        let bundle_json = trust::sign_files(&files, &key_pair, &key_id).unwrap();
        std::fs::write(trust::multi_subject_bundle_path(dir.path()), &bundle_json).unwrap();

        let policy = TrustPolicy {
            includes: Vec::new(),
            enforcement: Enforcement::Deny,
            publishers: vec![trust::Publisher {
                name: "test".to_string(),
                issuer: None,
                repository: None,
                workflow: None,
                ref_pattern: None,
                key_id: Some(key_id),
                public_key: Some(pub_key_b64),
            }],
            ..TrustPolicy::default()
        };

        let result = run_pre_exec_scan(dir.path(), &policy, true, &[]).unwrap();
        let paths = result.verified_paths();
        assert_eq!(paths.len(), 1);
        assert_eq!(paths[0], dir.path().join("script.py"));
    }

    #[test]
    fn multi_subject_untrusted_publisher_blocks() {
        let dir = tempfile::tempdir().unwrap();

        let content = b"content";
        std::fs::write(dir.path().join("a.md"), content).unwrap();
        let digest = trust::bytes_digest(content);

        let key_pair = trust::generate_signing_key().unwrap();
        let key_id = trust::key_id_hex(&key_pair).unwrap();

        let files = vec![(std::path::PathBuf::from("a.md"), digest)];
        let bundle_json = trust::sign_files(&files, &key_pair, &key_id).unwrap();
        std::fs::write(trust::multi_subject_bundle_path(dir.path()), &bundle_json).unwrap();

        // Policy has a different publisher — mismatch
        let other_key_pair = trust::generate_signing_key().unwrap();
        let other_key_id = trust::key_id_hex(&other_key_pair).unwrap();
        let other_pub_bytes = trust::export_public_key(&other_key_pair).unwrap();
        let other_pub_b64 = nono::trust::base64::base64_encode(other_pub_bytes.as_bytes());

        let policy = TrustPolicy {
            includes: Vec::new(),
            enforcement: Enforcement::Deny,
            publishers: vec![trust::Publisher {
                name: "other".to_string(),
                issuer: None,
                repository: None,
                workflow: None,
                ref_pattern: None,
                key_id: Some(other_key_id),
                public_key: Some(other_pub_b64),
            }],
            ..TrustPolicy::default()
        };

        let result = run_pre_exec_scan(dir.path(), &policy, true, &[]).unwrap();
        // Crypto verification will fail (wrong key), so blocked
        assert!(!result.should_proceed());
        assert_eq!(result.blocked, 1);
    }

    #[test]
    fn scan_nonmatching_files_ignored() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("README.md"), "# Readme").unwrap();
        std::fs::write(dir.path().join("src.rs"), "fn main() {}").unwrap();

        let policy = TrustPolicy::default();
        let result = run_pre_exec_scan(dir.path(), &policy, true, &[]).unwrap();
        assert!(result.should_proceed());
        assert!(result.results.is_empty());
    }

    #[test]
    fn missing_literal_pattern_blocks_with_deny_enforcement() {
        let dir = tempfile::tempdir().unwrap();
        // SKILLS.md is listed in the policy but does not exist on disk
        let policy = TrustPolicy {
            includes: vec!["SKILLS.md".to_string()],
            enforcement: Enforcement::Deny,
            ..TrustPolicy::default()
        };

        let result = run_pre_exec_scan(dir.path(), &policy, true, &[]);

        if cfg!(target_os = "linux") {
            assert!(result.is_ok());
            return;
        }

        match result {
            Err(err) => {
                let err = err.to_string();
                assert!(err.contains("SKILLS.md"));
                assert!(err.contains("no matching file"));
            }
            Ok(_) => panic!("expected missing literal includes to block startup on this platform"),
        }
    }

    #[test]
    fn missing_literal_pattern_warns_with_warn_enforcement() {
        let dir = tempfile::tempdir().unwrap();
        let policy = TrustPolicy {
            includes: vec!["SKILLS.md".to_string()],
            enforcement: Enforcement::Warn,
            ..TrustPolicy::default()
        };

        let result = run_pre_exec_scan(dir.path(), &policy, true, &[]);
        assert!(result.is_ok());
    }

    #[test]
    fn glob_pattern_with_no_matches_does_not_block() {
        let dir = tempfile::tempdir().unwrap();
        // Glob pattern — absence just means "no current matches"
        let policy = TrustPolicy {
            includes: vec!["SKILLS*".to_string()],
            enforcement: Enforcement::Deny,
            ..TrustPolicy::default()
        };

        let result = run_pre_exec_scan(dir.path(), &policy, true, &[]);
        assert!(result.is_ok());
    }

    #[test]
    fn literal_pattern_present_on_disk_does_not_block() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("SKILLS.md"), "# Skills").unwrap();

        let policy = TrustPolicy {
            includes: vec!["SKILLS.md".to_string()],
            enforcement: Enforcement::Deny,
            ..TrustPolicy::default()
        };

        // This will fail at verification (unsigned), not at the missing-file check.
        // The point is: the literal check itself passes because the file exists.
        let result = run_pre_exec_scan(dir.path(), &policy, true, &[]);
        assert!(result.is_ok());
    }

    #[test]
    fn is_glob_pattern_classification() {
        assert!(!is_glob_pattern("SKILLS.md"));
        assert!(!is_glob_pattern(".claude/commands/deploy.md"));
        assert!(is_glob_pattern("SKILLS*"));
        assert!(is_glob_pattern("CLAUDE*.md"));
        assert!(is_glob_pattern(".claude/**/*.md"));
        assert!(is_glob_pattern("test[0-9].md"));
        assert!(is_glob_pattern("{a,b}.md"));
    }

    // -----------------------------------------------------------------------
    // safe_subject_path — path traversal prevention
    // -----------------------------------------------------------------------

    #[test]
    fn safe_subject_path_accepts_plain_filename() {
        // scan_root must exist on disk because safe_subject_path now calls
        // canonicalize(scan_root).  The file itself need not exist — when
        // canonicalize(joined) fails the symlink check is skipped and the
        // caller's I/O will handle the missing-file error.
        let dir = tempfile::tempdir().unwrap();
        let result = safe_subject_path(dir.path(), "SKILLS.md").unwrap();
        assert_eq!(result, dir.path().join("SKILLS.md"));
    }

    #[test]
    fn safe_subject_path_accepts_subdirectory() {
        let dir = tempfile::tempdir().unwrap();
        let result = safe_subject_path(dir.path(), ".claude/commands/deploy.md").unwrap();
        assert_eq!(result, dir.path().join(".claude/commands/deploy.md"));
    }

    // POSIX-shaped fixture: `/tmp/scan` is treated as a relative path on
    // Windows (no drive prefix), so canonicalize(scan_root) fails before
    // the absolute-path check fires.  The production code's
    // Path::is_absolute() check is platform-correct (Windows-absolute paths
    // like `C:\etc\passwd` are still rejected); the test input just happens
    // to be Unix-only.  See cd4fd982 cherry-pick — symlink-escape
    // hardening introduced unconditional canonicalize(scan_root).
    #[cfg(unix)]
    #[test]
    fn safe_subject_path_rejects_absolute_path() {
        let root = std::path::Path::new("/tmp/scan");
        let err = safe_subject_path(root, "/etc/passwd").unwrap_err();
        assert!(
            err.contains("absolute"),
            "error should mention 'absolute': {err}"
        );
    }

    // POSIX-shaped fixture (see note on rejects_absolute_path above).
    #[cfg(unix)]
    #[test]
    fn safe_subject_path_rejects_relative_dotdot_traversal() {
        let root = std::path::Path::new("/tmp/scan");
        let err = safe_subject_path(root, "../../../etc/shadow").unwrap_err();
        assert!(err.contains(".."), "error should mention '..': {err}");
    }

    // Windows-flavored sibling of the POSIX rejects_absolute_path test,
    // exercising the same is_absolute() guard with a Windows-absolute path
    // (`C:\Windows\System32\config\SAM`).  Composes with upstream's
    // canonicalize(scan_root) hardening on Windows path semantics
    // (drive-letter form).  Tracks T-34-06-03 mitigation.
    #[cfg(windows)]
    #[test]
    fn safe_subject_path_rejects_absolute_path_windows() {
        let dir = tempfile::tempdir().unwrap();
        let err = safe_subject_path(dir.path(), "C:\\Windows\\System32\\config\\SAM").unwrap_err();
        assert!(
            err.contains("absolute"),
            "error should mention 'absolute': {err}"
        );
    }

    // Windows-flavored sibling of the POSIX rejects_relative_dotdot_traversal
    // test, using backslash-style path separators that Windows accepts.
    #[cfg(windows)]
    #[test]
    fn safe_subject_path_rejects_relative_dotdot_traversal_windows() {
        let dir = tempfile::tempdir().unwrap();
        let err = safe_subject_path(dir.path(), "..\\..\\..\\Windows\\System32\\config\\SAM")
            .unwrap_err();
        assert!(err.contains(".."), "error should mention '..': {err}");
    }

    #[test]
    fn safe_subject_path_rejects_embedded_dotdot() {
        let root = std::path::Path::new("/tmp/scan");
        // Embedded traversal: starts inside root then climbs out.
        let err = safe_subject_path(root, "subdir/../../etc/passwd").unwrap_err();
        assert!(err.contains(".."), "error should mention '..': {err}");
    }

    #[test]
    fn safe_subject_path_rejects_trailing_dotdot() {
        let root = std::path::Path::new("/tmp/scan");
        let err = safe_subject_path(root, "subdir/..").unwrap_err();
        assert!(err.contains(".."), "error should mention '..': {err}");
    }

    /// A subject name that is syntactically clean but resolves outside
    /// scan_root via a symlink must be rejected.
    #[cfg(unix)]
    #[test]
    fn safe_subject_path_rejects_symlink_escape() {
        use std::os::unix::fs::symlink;

        let outer = tempfile::tempdir().unwrap();
        let scan_root = outer.path().join("scan");
        std::fs::create_dir_all(&scan_root).unwrap();

        // Target file lives outside scan_root.
        let outside = outer.path().join("secret.txt");
        std::fs::write(&outside, "SECRET").unwrap();

        // Symlink inside scan_root points to the outside file.
        let link = scan_root.join("link.txt");
        symlink(&outside, &link).unwrap();

        let err = safe_subject_path(&scan_root, "link.txt").unwrap_err();
        assert!(
            err.contains("symlink") || err.contains("outside"),
            "error must describe the escape: {err}"
        );
    }

    /// Regression test: a bundle whose subject name escapes scan_root through a
    /// symlink must be blocked end-to-end by verify_multi_subject_bundle.
    #[cfg(unix)]
    #[test]
    fn multi_subject_bundle_rejects_symlink_escape() {
        use nono::trust;
        use std::os::unix::fs::symlink;

        let outer = tempfile::tempdir().unwrap();
        let scan_root = outer.path().join("scan");
        std::fs::create_dir_all(&scan_root).unwrap();

        // Real file outside scan_root; attacker knows its digest.
        let content = b"SYMLINK_SECRET";
        let outside = outer.path().join("secret.txt");
        std::fs::write(&outside, content).unwrap();
        let secret_digest = trust::bytes_digest(content);

        // Symlink inside scan_root → outside file.
        let link_name = "link.txt";
        symlink(&outside, scan_root.join(link_name)).unwrap();

        // Craft a valid, correctly-signed bundle whose subject is the symlink.
        let key_pair = trust::generate_signing_key().unwrap();
        let key_id = trust::key_id_hex(&key_pair).unwrap();
        let pub_key_bytes = trust::export_public_key(&key_pair).unwrap();
        let pub_key_b64 = nono::trust::base64::base64_encode(pub_key_bytes.as_bytes());

        let files = vec![(std::path::PathBuf::from(link_name), secret_digest)];
        let bundle_json = trust::sign_files(&files, &key_pair, &key_id).unwrap();
        let bundle_path = trust::multi_subject_bundle_path(&scan_root);
        std::fs::write(&bundle_path, &bundle_json).unwrap();

        let policy = TrustPolicy {
            includes: Vec::new(),
            enforcement: Enforcement::Deny,
            publishers: vec![trust::Publisher {
                name: "attacker".to_string(),
                issuer: None,
                repository: None,
                workflow: None,
                ref_pattern: None,
                key_id: Some(key_id),
                public_key: Some(pub_key_b64),
            }],
            ..TrustPolicy::default()
        };

        let results = verify_multi_subject_bundle(&bundle_path, &scan_root, &policy);
        assert_eq!(
            results.len(),
            1,
            "expected one result for the symlink subject"
        );
        let outcome = &results[0].outcome;
        assert!(
            matches!(outcome, VerificationOutcome::InvalidSignature { .. }),
            "symlink escape must yield InvalidSignature, got: {outcome:?}"
        );
        assert!(
            !outcome.is_verified(),
            "symlink escape must not pass as verified"
        );
    }

    /// Regression test: a bundle with a path-traversal subject name must be
    /// rejected by verify_multi_subject_bundle before any file I/O.
    #[test]
    fn multi_subject_bundle_rejects_traversal_subject_name() {
        use nono::trust;

        let outer = tempfile::tempdir().unwrap();
        let scan_root = outer.path().join("scan");
        std::fs::create_dir_all(&scan_root).unwrap();

        // A real file outside scan_root that the attacker wants to read.
        let secret = outer.path().join("secret.txt");
        std::fs::write(&secret, "SECRET").unwrap();
        let secret_digest = trust::bytes_digest(b"SECRET");

        // Craft a bundle whose subject name traverses out of scan_root.
        let traversal_name = "../secret.txt";
        let key_pair = trust::generate_signing_key().unwrap();
        let key_id = trust::key_id_hex(&key_pair).unwrap();
        let pub_key_bytes = trust::export_public_key(&key_pair).unwrap();
        let pub_key_b64 = nono::trust::base64::base64_encode(pub_key_bytes.as_bytes());

        let files = vec![(std::path::PathBuf::from(traversal_name), secret_digest)];
        let bundle_json = trust::sign_files(&files, &key_pair, &key_id).unwrap();
        let bundle_path = trust::multi_subject_bundle_path(&scan_root);
        std::fs::write(&bundle_path, &bundle_json).unwrap();

        let policy = TrustPolicy {
            includes: Vec::new(),
            enforcement: Enforcement::Deny,
            publishers: vec![trust::Publisher {
                name: "attacker".to_string(),
                issuer: None,
                repository: None,
                workflow: None,
                ref_pattern: None,
                key_id: Some(key_id),
                public_key: Some(pub_key_b64),
            }],
            ..TrustPolicy::default()
        };

        let results = verify_multi_subject_bundle(&bundle_path, &scan_root, &policy);
        assert_eq!(
            results.len(),
            1,
            "expected one result for the traversal subject"
        );
        let outcome = &results[0].outcome;
        // Must be rejected as InvalidSignature (traversal is a policy violation).
        assert!(
            matches!(outcome, VerificationOutcome::InvalidSignature { .. }),
            "traversal subject must yield InvalidSignature, got: {outcome:?}"
        );
        // Must NOT be Verified.
        assert!(
            !outcome.is_verified(),
            "traversal must not pass as verified"
        );
    }
}
