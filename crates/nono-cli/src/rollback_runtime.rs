use crate::audit_attestation::{write_audit_attestation, AuditSigner};
use crate::audit_integrity::AuditRecorder;
use crate::launch_runtime::{rollback_base_exclusions, RollbackLaunchOptions};
use crate::{config, output, rollback_preflight, rollback_session, rollback_ui};
use nono::undo::{ExecutableIdentity, RollbackStatus};
use nono::{AccessMode, CapabilitySet, NonoError, Result};
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Mutex;
use tracing::warn;

pub(crate) struct AuditState {
    pub(crate) session_id: String,
    /// Audit-side directory: `<audit_root>/<id>/`. Always populated when
    /// `--audit-integrity` is requested (per Phase 27.2 D-27.2-01). The
    /// signed audit-attestation bundle and the audit-events ledger always
    /// land under this path so they outlive `rm -rf <rollback_root>/<id>/`.
    pub(crate) session_dir: PathBuf,
    /// Rollback-side directory: `<rollback_root>/<id>/`. `Some` only when
    /// `--rollback` is active. Snapshot artifacts (`changes/`, `snapshots/`,
    /// `session.json`) land here, preserving the pre-Phase-27.2 snapshot
    /// storage layout while `session_dir` is repointed to the audit root
    /// for the bundle-target migration (D-27.2-01).
    pub(crate) rollback_dir: Option<PathBuf>,
}

pub(crate) type RollbackRuntimeState = (
    nono::undo::SnapshotManager,
    nono::undo::SnapshotManifest,
    Vec<PathBuf>,
    HashSet<PathBuf>,
);

/// Lightweight snapshot state for audit-only sessions (no rollback).
///
/// Captures pre-execution merkle root so the audit trail includes a
/// cryptographic commitment to filesystem state even when rollback
/// restore is not enabled.
pub(crate) struct AuditSnapshotState {
    pub(crate) manager: nono::undo::SnapshotManager,
    pub(crate) baseline_root: nono::undo::ContentHash,
    pub(crate) tracked_paths: Vec<PathBuf>,
}

pub(crate) struct RollbackExitContext<'a> {
    pub(crate) audit_state: Option<&'a AuditState>,
    pub(crate) rollback_state: Option<RollbackRuntimeState>,
    /// The rollback status recorded at session start (from `initialize_rollback_state`).
    pub(crate) rollback_status: RollbackStatus,
    pub(crate) audit_recorder: Option<&'a Mutex<AuditRecorder>>,
    /// Upstream 4ec61c29: lightweight pre/post Merkle root capture for
    /// audit-only sessions. When `Some`, `finalize_supervised_exit`
    /// recomputes the root post-execution and stores both roots in
    /// `SessionMetadata.merkle_roots` for tamper-evidence (no full
    /// snapshot storage overhead).
    pub(crate) audit_snapshot_state: Option<AuditSnapshotState>,
    pub(crate) audit_tracked_paths: Vec<PathBuf>,
    pub(crate) supervisor_network_audit_events:
        Option<&'a Mutex<Vec<nono::undo::NetworkAuditEvent>>>,
    pub(crate) audit_integrity_enabled: bool,
    pub(crate) proxy_handle: Option<&'a nono_proxy::server::ProxyHandle>,
    pub(crate) executable_identity: Option<&'a ExecutableIdentity>,
    pub(crate) audit_signer: Option<&'a AuditSigner>,
    pub(crate) redaction_policy: &'a nono::ScrubPolicy,
    pub(crate) started: &'a str,
    pub(crate) ended: &'a str,
    pub(crate) command: &'a [String],
    pub(crate) exit_code: i32,
    pub(crate) silent: bool,
    pub(crate) rollback_prompt_disabled: bool,
}

fn rollback_vcs_exclusions() -> Vec<String> {
    [".git", ".hg", ".svn"]
        .iter()
        .map(|entry| String::from(*entry))
        .collect()
}

/// The size facts `plan_size_pruning` needs about one session.
#[derive(Debug, Clone, Copy)]
pub(crate) struct SessionSizeView {
    pub disk_size: u64,
    pub unreadable: u64,
    pub is_alive: bool,
}

/// Outcome of the size-based retention decision.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum SizePrunePlan {
    /// Total is known and within the limit.
    NotNeeded,
    /// The size cannot be trusted (unreadable entries): delete nothing.
    Unknown { unreadable: u64 },
    /// Indices (into the newest-first input) to delete, oldest first.
    Prune(Vec<usize>),
}

/// Decide which sessions size-based retention may delete (D-12).
///
/// A size that includes unreadable entries is only a lower bound, and deleting
/// against a lower bound over-prunes (each removed session's under-counted size
/// is subtracted from the running total, so the loop keeps going). So if the
/// total, or any deletion candidate, has unreadable entries the answer is
/// `Unknown` and nothing is selected. Arithmetic saturates.
fn plan_size_pruning(
    total: &crate::state_paths::DirSize,
    max_bytes: u64,
    sessions_newest_first: &[SessionSizeView],
) -> SizePrunePlan {
    let candidate_unreadable = sessions_newest_first
        .iter()
        .filter(|s| !s.is_alive)
        .fold(0u64, |acc, s| acc.saturating_add(s.unreadable));
    let unreadable = total.unreadable.saturating_add(candidate_unreadable);
    if unreadable > 0 {
        return SizePrunePlan::Unknown { unreadable };
    }
    if total.bytes <= max_bytes {
        return SizePrunePlan::NotNeeded;
    }

    let mut current = total.bytes;
    let mut selected = Vec::new();
    for (idx, session) in sessions_newest_first.iter().enumerate().rev() {
        if current <= max_bytes {
            break;
        }
        if session.is_alive {
            continue;
        }
        current = current.saturating_sub(session.disk_size);
        selected.push(idx);
    }
    SizePrunePlan::Prune(selected)
}

fn enforce_rollback_limits(silent: bool) {
    let config = match config::user::load_user_config() {
        Ok(Some(config)) => config,
        Ok(None) => config::user::UserConfig::default(),
        Err(e) => {
            tracing::warn!("Failed to load user config for rollback limits: {e}");
            return;
        }
    };

    let sessions = match rollback_session::discover_sessions() {
        Ok(sessions) => sessions,
        Err(e) => {
            tracing::warn!("Failed to discover sessions for limit enforcement: {e}");
            return;
        }
    };

    if sessions.is_empty() {
        return;
    }

    let max_sessions = config.rollback.max_sessions;
    let storage_bytes_f64 =
        (config.rollback.max_storage_gb.max(0.0) * 1024.0 * 1024.0 * 1024.0).min(u64::MAX as f64);
    let max_storage_bytes = storage_bytes_f64 as u64;

    let completed: Vec<&rollback_session::SessionInfo> = sessions
        .iter()
        .filter(|session| !session.is_alive)
        .collect();

    let mut pruned = 0usize;
    let mut pruned_bytes = 0u64;

    if completed.len() > max_sessions {
        for session in &completed[max_sessions..] {
            if let Err(e) = rollback_session::remove_session(&session.dir) {
                tracing::warn!(
                    "Failed to prune session {}: {e}",
                    session.metadata.session_id
                );
            } else {
                pruned = pruned.saturating_add(1);
                pruned_bytes = pruned_bytes.saturating_add(session.disk_size);
            }
        }
    }

    let total = match rollback_session::total_storage_bytes() {
        Ok(total) => total,
        Err(_) => return,
    };

    if total.bytes > max_storage_bytes || total.unreadable > 0 {
        let remaining = match rollback_session::discover_sessions() {
            Ok(sessions) => sessions,
            Err(_) => return,
        };
        let views: Vec<SessionSizeView> = remaining
            .iter()
            .map(|s| SessionSizeView {
                disk_size: s.disk_size,
                unreadable: s.disk_size_unreadable,
                is_alive: s.is_alive,
            })
            .collect();

        match plan_size_pruning(&total, max_storage_bytes, &views) {
            SizePrunePlan::NotNeeded => {}
            SizePrunePlan::Unknown { unreadable } => {
                tracing::warn!(
                    "Rollback storage size unknown ({unreadable} unreadable entries); \
                     size-based pruning skipped"
                );
                if !silent {
                    eprintln!(
                        "  [nono] Rollback storage size unknown ({unreadable} unreadable \
                         entries); size-based pruning skipped."
                    );
                }
            }
            SizePrunePlan::Prune(indices) => {
                for idx in indices {
                    let Some(session) = remaining.get(idx) else {
                        continue;
                    };
                    if let Err(e) = rollback_session::remove_session(&session.dir) {
                        tracing::warn!(
                            "Failed to prune session {}: {e}",
                            session.metadata.session_id
                        );
                    } else {
                        pruned = pruned.saturating_add(1);
                        pruned_bytes = pruned_bytes.saturating_add(session.disk_size);
                    }
                }
            }
        }
    }

    if pruned > 0 && !silent {
        eprintln!(
            "  Auto-pruned {} old session(s) (freed {})",
            pruned,
            rollback_session::format_bytes(pruned_bytes),
        );
    }
}

pub(crate) fn create_audit_state(
    rollback_requested: bool,
    rollback_disabled: bool,
    audit_disabled: bool,
    rollback_destination: Option<&PathBuf>,
) -> Result<Option<AuditState>> {
    if audit_disabled {
        return Ok(None);
    }
    // Audit is ON by default for every supervised session (upstream #269): a
    // plain `nono run` creates an audit session under the XDG state audit root
    // (audit_session::ensure_audit_session_dir); `--no-audit` (audit_disabled,
    // above) is the sole opt-out. `--audit-integrity` adds the Merkle ledger +
    // attestation bundle and `--rollback` adds the snapshot root, but neither is
    // required to create the session.
    //
    // (Removed the prior Plan 22-05a "minimal scope" gate
    // `if !rollback_active && !audit_integrity_requested { return Ok(None) }`,
    // which only created a session for --rollback/--audit-integrity runs — a
    // fork divergence from the documented default-on behavior that left plain
    // `nono run` with no audit session. See test_audit.sh Tests 1-4 and debug
    // session plain-run-audit-no-session.)
    let rollback_active = rollback_requested && !rollback_disabled;

    let session_id = format!(
        "{}-{}",
        chrono::Local::now().format("%Y%m%d-%H%M%S"),
        std::process::id()
    );

    // Phase 27.2 D-27.2-01 (Option A): the audit attestation bundle ALWAYS
    // lands at <audit_root>/<id>/audit-attestation.bundle regardless of
    // --rollback. This closes the non-repudiation hole where
    // `rm -rf <rollback>/<id>/` would delete the bundle along with the
    // snapshot. Snapshot files (changes/, snapshots/, session.json) continue
    // to live under <rollback>/<id>/ when --rollback is set; only the
    // bundle (and the audit-events ledger that the bundle signs) move.
    // ADR: docs/architecture/audit-bundle-target.md (supersedes Plan 22-05a
    // Decision 5 "for backward compatibility" dual-location rationale).
    let session_dir = crate::audit_session::ensure_audit_session_dir(&session_id)?;

    // When --rollback is active, ALSO create <rollback_root>/<id>/ for the
    // SnapshotManager (which stores `changes/`, `snapshots/`, `session.json`
    // under its `session_dir` argument). The created path is exposed via
    // AuditState.rollback_dir; it is NOT bound to session_dir and is NOT
    // the attestation-bundle target.
    //
    // Deviation note (Plan 27.2-02 Rule 1): the plan's interfaces block
    // claimed snapshot creation uses a separate variable (not
    // AuditState.session_dir). At execution time, two SnapshotManager::new
    // call sites (initialize_rollback_state, initialize_audit_snapshots)
    // were found to consume audit_state.session_dir for snapshot-storage
    // root. Naively repointing session_dir to the audit dir would have
    // moved snapshot artifacts under <audit_root>/<id>/ — violating the
    // must_have "snapshot files continue to land under <rollback_root>/<id>/".
    // CONTEXT § Claude's Discretion permits this minimal-diff: expose the
    // rollback path as AuditState.rollback_dir and route the rollback-active
    // SnapshotManager call site through it.
    // BL-02 fix (27.2-REVIEW): the canonical rollback root differs from
    // `nono_home_dir().join(".nono").join("rollbacks")` on Windows
    // production (`%LOCALAPPDATA%\nono\rollbacks` vs
    // `%USERPROFILE%\.nono\rollbacks`). Route through
    // `ensure_rollback_session_dir`, which uses `rollback_session::rollback_root()`
    // — the same helper that `discover_sessions` / `nono rollback list` /
    // `restore` consult — so combo sessions stay visible to the rollback
    // commands.
    let rollback_dir = if rollback_active {
        let dir =
            crate::audit_session::ensure_rollback_session_dir(&session_id, rollback_destination)?;
        Some(dir)
    } else {
        None
    };

    Ok(Some(AuditState {
        session_id,
        session_dir,
        rollback_dir,
    }))
}

pub(crate) fn warn_if_rollback_flags_ignored(rollback: &RollbackLaunchOptions, silent: bool) {
    if !rollback.disabled {
        return;
    }

    let has_rollback_flags = rollback.track_all
        || !rollback.include.is_empty()
        || !rollback.exclude_patterns.is_empty()
        || !rollback.exclude_globs.is_empty();
    if has_rollback_flags {
        warn!(
            "--no-rollback is active; rollback flags \
             (--rollback-all, --rollback-include, --rollback-exclude) \
             have no effect"
        );
        if !silent {
            eprintln!(
                "  [nono] Warning: --no-rollback is active; \
                 rollback customization flags have no effect."
            );
        }
    }
}

/// Derive snapshot tracked paths from capabilities: user-granted writable
/// directories. Upstream 9db06336 split the derivation in two — these
/// snapshot paths are the strictly-writable subset used for filesystem
/// hashing and rollback snapshots.
///
/// (Plan 22-05a Task 8: kept the existing `derive_tracked_paths` name as
/// the legacy alias so the Task 3 callsite in `initialize_audit_snapshots`
/// keeps working without refactor; new audit-broader callers use
/// `derive_audit_tracked_paths` below.)
fn derive_tracked_paths(caps: &CapabilitySet) -> Vec<PathBuf> {
    caps.fs_capabilities()
        .iter()
        .filter(|cap| {
            !cap.is_file
                && matches!(cap.access, AccessMode::Write | AccessMode::ReadWrite)
                && matches!(cap.source, nono::CapabilitySource::User)
        })
        .map(|cap| cap.resolved.clone())
        .collect()
}

/// Derive audit tracked paths from capabilities: user-granted directories
/// (writable AND read-only). Upstream 9db06336 introduced this broader
/// selector so `audit list` can group sessions by scope rather than by
/// the strictly-writable subset that rollback uses.
#[allow(dead_code)]
pub(crate) fn derive_audit_tracked_paths(caps: &CapabilitySet) -> Vec<PathBuf> {
    caps.fs_capabilities()
        .iter()
        .filter(|cap| !cap.is_file && cap.source.is_user_intent())
        .map(|cap| cap.resolved.clone())
        .collect()
}

/// Initialize lightweight audit snapshots for merkle root computation.
///
/// When rollback is not requested but audit is active, this captures a
/// pre-execution merkle root so the audit trail includes a cryptographic
/// commitment to filesystem state.
pub(crate) fn initialize_audit_snapshots(
    caps: &CapabilitySet,
    audit_state: &AuditState,
) -> Result<Option<AuditSnapshotState>> {
    let tracked_paths = derive_tracked_paths(caps);
    if tracked_paths.is_empty() {
        return Ok(None);
    }

    let exclusion_config = nono::undo::ExclusionConfig {
        use_gitignore: true,
        exclude_patterns: rollback_vcs_exclusions(),
        exclude_globs: Vec::new(),
        force_include: Vec::new(),
    };
    let gitignore_root = tracked_paths
        .first()
        .cloned()
        .unwrap_or_else(|| PathBuf::from("."));
    let exclusion = nono::undo::ExclusionFilter::new(exclusion_config, &gitignore_root)?;

    let manager = nono::undo::SnapshotManager::new(
        audit_state.session_dir.clone(),
        tracked_paths.clone(),
        exclusion,
        nono::undo::WalkBudget::default(),
    )?;

    let baseline_root = manager.compute_merkle_root()?;

    Ok(Some(AuditSnapshotState {
        manager,
        baseline_root,
        tracked_paths,
    }))
}

/// Initialize rollback state for a supervised session.
///
/// Returns `Ok((Some(state), RollbackStatus::Available))` on success, or
/// `Ok((None, RollbackStatus::Skipped | RollbackStatus::FailedWarningOnly))` with a
/// warning emitted to stderr if baseline snapshot capture fails (D-04: failure-warning-only).
/// Callers must record the returned `RollbackStatus` in `SessionMetadata`.
///
/// # Decision alignment
///
/// - D-01: Uses the existing Merkle-tree rollback engine.
/// - D-02: Snapshots all granted write-capable paths for the session scope.
/// - D-03: Soft-limit warnings remain visible and do not turn fatal.
/// - D-04: Snapshot initialization failures warn and execution continues.
pub(crate) fn initialize_rollback_state(
    rollback: &RollbackLaunchOptions,
    caps: &CapabilitySet,
    audit_state: Option<&AuditState>,
    silent: bool,
) -> Result<(Option<RollbackRuntimeState>, RollbackStatus)> {
    if !rollback.requested || rollback.disabled {
        return Ok((None, RollbackStatus::Skipped));
    }

    enforce_rollback_limits(silent);

    let Some(audit_state) = audit_state else {
        return Ok((None, RollbackStatus::Skipped));
    };

    let tracked_paths = derive_tracked_paths(caps);

    if tracked_paths.is_empty() {
        return Ok((None, RollbackStatus::Skipped));
    }

    let mut patterns = if rollback.track_all {
        rollback_vcs_exclusions()
    } else {
        rollback_base_exclusions()
    };
    patterns.extend(rollback.exclude_patterns.iter().cloned());
    patterns.sort_unstable();
    patterns.dedup();
    let base_patterns = patterns.clone();
    let exclusion_config = nono::undo::ExclusionConfig {
        use_gitignore: true,
        exclude_patterns: patterns,
        exclude_globs: rollback.exclude_globs.clone(),
        force_include: rollback.include.clone(),
    };
    let gitignore_root = tracked_paths
        .first()
        .cloned()
        .unwrap_or_else(|| PathBuf::from("."));
    let mut exclusion = match nono::undo::ExclusionFilter::new(exclusion_config, &gitignore_root) {
        Ok(e) => e,
        Err(e) => {
            let reason = format!("exclusion filter init failed: {e}");
            warn!("Rollback unavailable: {reason}");
            if !silent {
                eprintln!(
                    "  [nono] Warning: rollback unavailable for this session ({reason}). \
                     Execution will continue without snapshot capability."
                );
            }
            return Ok((None, RollbackStatus::FailedWarningOnly { reason }));
        }
    };

    if !rollback.track_all {
        let preflight_result =
            rollback_preflight::run_preflight(&tracked_paths, &exclusion, &rollback.skip_dirs);

        if preflight_result.needs_warning() {
            let auto_excluded: Vec<&rollback_preflight::HeavyDir> = preflight_result
                .heavy_dirs
                .iter()
                .filter(|dir| !rollback.include.contains(&dir.name))
                .collect();

            if !auto_excluded.is_empty() {
                let excluded_names: Vec<String> =
                    auto_excluded.iter().map(|dir| dir.name.clone()).collect();
                let mut all_patterns = base_patterns.clone();
                all_patterns.extend(excluded_names);
                all_patterns.sort_unstable();
                all_patterns.dedup();
                let updated_config = nono::undo::ExclusionConfig {
                    use_gitignore: true,
                    exclude_patterns: all_patterns,
                    exclude_globs: rollback.exclude_globs.clone(),
                    force_include: rollback.include.clone(),
                };
                exclusion = match nono::undo::ExclusionFilter::new(updated_config, &gitignore_root)
                {
                    Ok(e) => e,
                    Err(e) => {
                        let reason = format!("exclusion filter update failed: {e}");
                        warn!("Rollback unavailable: {reason}");
                        if !silent {
                            eprintln!(
                                "  [nono] Warning: rollback unavailable for this session ({reason}). \
                                 Execution will continue without snapshot capability."
                            );
                        }
                        return Ok((None, RollbackStatus::FailedWarningOnly { reason }));
                    }
                };

                if !silent {
                    rollback_preflight::print_auto_exclude_notice(
                        &auto_excluded,
                        &preflight_result,
                    );
                }
            }
        }
    }

    // D-04: snapshot manager init failure → warning-only, execution continues.
    //
    // Phase 27.2 D-27.2-01: snapshot artifacts (`changes/`, `snapshots/`,
    // `session.json`) MUST land at `<rollback_root>/<id>/` so the audit
    // attestation bundle's relocation to `<audit_root>/<id>/` does not also
    // move snapshot storage. `audit_state.rollback_dir` is `Some` whenever
    // `initialize_rollback_state` reaches this point: the early-return at
    // `if !rollback.requested || rollback.disabled` gates rollback-inactive
    // callers out, and `create_audit_state` populates `rollback_dir` under
    // the same condition (`rollback_active`). The `unwrap_or_else` fallback
    // to `session_dir` is a defense-in-depth failsafe; under correct gating
    // it never fires.
    let snapshot_session_dir = audit_state
        .rollback_dir
        .clone()
        .unwrap_or_else(|| audit_state.session_dir.clone());
    let mut manager = match nono::undo::SnapshotManager::new(
        snapshot_session_dir,
        tracked_paths.clone(),
        exclusion,
        nono::undo::WalkBudget::default(),
    ) {
        Ok(m) => m,
        Err(e) => {
            let reason = format!("snapshot manager init failed: {e}");
            warn!("Rollback unavailable: {reason}");
            if !silent {
                eprintln!(
                    "  [nono] Warning: rollback unavailable for this session ({reason}). \
                     Execution will continue without snapshot capability."
                );
            }
            return Ok((None, RollbackStatus::FailedWarningOnly { reason }));
        }
    };

    // D-04: baseline capture failure → warning-only, execution continues.
    match manager.create_baseline() {
        Ok(baseline) => {
            let atomic_temp_before = manager.collect_atomic_temp_files();
            output::print_rollback_tracking(&tracked_paths, silent);
            Ok((
                Some((manager, baseline, tracked_paths, atomic_temp_before)),
                RollbackStatus::Available,
            ))
        }
        Err(e) => {
            let reason = format!("{e}");
            warn!("Rollback baseline capture failed: {reason}. Continuing without rollback.");
            if !silent {
                eprintln!(
                    "  [nono] Warning: rollback baseline capture failed ({reason}). \
                     Execution will continue; rollback will not be available for this session."
                );
            }
            Ok((None, RollbackStatus::FailedWarningOnly { reason }))
        }
    }
}

/// Error variant carrying partial restore results.
///
/// Used to surface which files could not be restored (e.g., locked on Windows)
/// without claiming full rollback success.
#[derive(Debug)]
pub(crate) struct PartialRestoreError {
    /// Changes that were applied successfully.
    pub applied: Vec<nono::undo::Change>,
    /// Per-file errors (path → error message).
    pub failures: Vec<(PathBuf, String)>,
}

impl std::fmt::Display for PartialRestoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "partial rollback: {} file(s) applied, {} file(s) failed",
            self.applied.len(),
            self.failures.len()
        )?;
        for (path, reason) in &self.failures {
            write!(f, "\n  {} — {}", path.display(), reason)?;
        }
        Ok(())
    }
}

impl std::error::Error for PartialRestoreError {}

impl From<PartialRestoreError> for NonoError {
    fn from(e: PartialRestoreError) -> Self {
        NonoError::Snapshot(e.to_string())
    }
}

/// Which part of supervised-session finalization failed (WR-02).
///
/// The stage selects the user-facing line, so a rollback snapshot failure is
/// never reported as "audit finalization failed", and a rollback failure no
/// longer stops the audit session record from being written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FinalizeStage {
    /// The audit ledger, the audit attestation, or the audit session metadata
    /// could not be written: the session is unrecorded.
    Audit,
    /// The final rollback snapshot could not be taken: this session's changes
    /// cannot be rolled back.
    RollbackSnapshot,
    /// The rollback session metadata could not be saved (no audit recording
    /// is active for this session).
    RollbackMetadata,
}

impl FinalizeStage {
    /// The label printed after `nono: ` on the finalization-failure line.
    #[must_use]
    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::Audit => "audit finalization failed, session unrecorded",
            Self::RollbackSnapshot => {
                "rollback snapshot failed, changes from this session cannot be rolled back"
            }
            Self::RollbackMetadata => {
                "rollback session metadata not saved, this session cannot be rolled back"
            }
        }
    }
}

/// One failed finalization step.
#[derive(Debug)]
pub(crate) struct FinalizeError {
    pub(crate) stage: FinalizeStage,
    pub(crate) error: NonoError,
}

impl FinalizeError {
    pub(crate) fn new(stage: FinalizeStage, error: NonoError) -> Self {
        Self { stage, error }
    }
}

/// Every failed finalization step, in the order they happened. Never empty.
pub(crate) type FinalizeFailures = Vec<FinalizeError>;

pub(crate) fn finalize_supervised_exit(
    ctx: RollbackExitContext<'_>,
) -> std::result::Result<(), FinalizeFailures> {
    let RollbackExitContext {
        audit_state,
        rollback_state,
        rollback_status,
        audit_recorder,
        audit_snapshot_state,
        audit_tracked_paths,
        supervisor_network_audit_events,
        audit_integrity_enabled,
        proxy_handle,
        executable_identity,
        audit_signer,
        redaction_policy,
        started,
        ended,
        command,
        exit_code,
        silent,
        rollback_prompt_disabled,
    } = ctx;

    let audit = |e: NonoError| vec![FinalizeError::new(FinalizeStage::Audit, e)];
    // Session metadata carries the audit summary whenever audit recording is
    // active; without it, it is rollback bookkeeping only.
    let metadata_stage = if audit_state.is_some() || audit_recorder.is_some() {
        FinalizeStage::Audit
    } else {
        FinalizeStage::RollbackMetadata
    };
    let metadata = |e: NonoError| vec![FinalizeError::new(metadata_stage, e)];

    let mut network_events = proxy_handle.map_or_else(
        Vec::new,
        nono_proxy::server::ProxyHandle::drain_audit_events,
    );
    if let Some(events_mutex) = supervisor_network_audit_events {
        let mut supervisor_events = events_mutex.lock().map_err(|_| {
            metadata(NonoError::Snapshot(
                "Network audit event lock poisoned".to_string(),
            ))
        })?;
        network_events.extend(supervisor_events.drain(..));
    }
    let (audit_event_count, audit_integrity_summary) = if let Some(recorder_mutex) = audit_recorder
    {
        let mut recorder = recorder_mutex.lock().map_err(|_| {
            audit(NonoError::Snapshot(
                "Audit recorder lock poisoned".to_string(),
            ))
        })?;
        recorder
            .record_session_ended(ended.to_string(), exit_code)
            .map_err(audit)?;
        let integrity = if audit_integrity_enabled {
            recorder.finalize()
        } else {
            None
        };
        (recorder.event_count(), integrity)
    } else {
        (0, None)
    };

    // Scrub command argv before persisting to session metadata (upstream 6472011).
    let scrubbed_command = nono::scrub_argv_with_policy(command, redaction_policy);
    let mut audit_saved = false;
    // A failed final rollback snapshot must not stop the audit record from
    // being written: it is reported on its own line, and the audit-only path
    // below records the session with rollback marked unavailable.
    let mut rollback_failure: Option<FinalizeError> = None;
    let mut rollback_status = rollback_status;

    if let Some((mut manager, baseline, tracked_paths, atomic_temp_before)) = rollback_state {
        match manager.create_incremental(&baseline) {
            Ok((final_manifest, changes)) => {
                let merkle_roots = vec![baseline.merkle_root, final_manifest.merkle_root];

                let mut meta = nono::undo::SessionMetadata {
                    session_id: audit_state
                        .map(|state| state.session_id.clone())
                        .unwrap_or_default(),
                    started: started.to_string(),
                    ended: Some(ended.to_string()),
                    command: scrubbed_command.clone(),
                    executable_identity: executable_identity.cloned(),
                    tracked_paths,
                    snapshot_count: manager.snapshot_count(),
                    exit_code: Some(exit_code),
                    merkle_roots,
                    network_events: std::mem::take(&mut network_events),
                    audit_event_count,
                    audit_integrity: audit_integrity_summary.clone(),
                    audit_attestation: None,
                    rollback_status: RollbackStatus::Available,
                };
                // Upstream 6ecade2e (AUD-02): sign after metadata is built so the
                // bundle covers the full session context via write_audit_attestation.
                if let (Some(signer), Some(state)) = (audit_signer, audit_state) {
                    meta.audit_attestation = Some(
                        write_audit_attestation(
                            &state.session_dir,
                            &meta,
                            signer,
                            redaction_policy,
                        )
                        .map_err(audit)?,
                    );
                }
                manager.save_session_metadata(&meta).map_err(metadata)?;
                audit_saved = true;

                // BL-01 fix (27.2-REVIEW): when rollback snapshots live at a
                // different dir from audit-attestation bundles, mirror session.json
                // to the audit dir so `audit_session::load_session` finds combo
                // sessions by their audit-side ID. The audit-only branch below
                // already writes to `audit_state.session_dir` directly; this branch
                // covers the `--rollback --audit-integrity` combo case.
                if let Some(state) = audit_state {
                    if state.rollback_dir.is_some() {
                        nono::undo::SnapshotManager::write_session_metadata(
                            &state.session_dir,
                            &meta,
                        )
                        .map_err(audit)?;
                    }
                }

                if !changes.is_empty() {
                    output::print_rollback_session_summary(&changes, silent);

                    if !rollback_prompt_disabled && !silent {
                        let _ = rollback_ui::review_and_restore(&manager, &baseline, &changes);
                    }
                }

                let _ = manager.cleanup_new_atomic_temp_files(&atomic_temp_before);
            }
            Err(e) => {
                rollback_status = RollbackStatus::FailedWarningOnly {
                    reason: format!("final rollback snapshot failed: {e}"),
                };
                rollback_failure = Some(FinalizeError::new(FinalizeStage::RollbackSnapshot, e));
            }
        }
    }

    // Audit-only path: no rollback snapshots, but still compute pre/post
    // merkle roots for tamper-evidence when audit snapshot state is
    // available (upstream 4ec61c29). The audit-integrity ledger summary is
    // populated alongside via `audit_event_count` / `audit_integrity_summary`.
    // Also taken when the final rollback snapshot failed, so the audit record
    // survives a rollback failure.
    let mut audit_failure: Option<FinalizeError> = None;
    if !audit_saved {
        if let Some(audit_state) = audit_state {
            let written = (|| -> Result<()> {
                let (merkle_roots, tracked_paths) = match audit_snapshot_state {
                    Some(snap) => {
                        let final_root = snap.manager.compute_merkle_root()?;
                        (vec![snap.baseline_root, final_root], snap.tracked_paths)
                    }
                    None => (Vec::new(), audit_tracked_paths),
                };
                let mut meta = nono::undo::SessionMetadata {
                    session_id: audit_state.session_id.clone(),
                    started: started.to_string(),
                    ended: Some(ended.to_string()),
                    command: scrubbed_command,
                    executable_identity: executable_identity.cloned(),
                    tracked_paths,
                    snapshot_count: 0,
                    exit_code: Some(exit_code),
                    merkle_roots,
                    network_events,
                    audit_event_count,
                    audit_integrity: audit_integrity_summary,
                    audit_attestation: None,
                    rollback_status,
                };
                // Upstream 6ecade2e (AUD-02): sign after metadata is built.
                if let Some(signer) = audit_signer {
                    meta.audit_attestation = Some(write_audit_attestation(
                        &audit_state.session_dir,
                        &meta,
                        signer,
                        redaction_policy,
                    )?);
                }
                nono::undo::SnapshotManager::write_session_metadata(&audit_state.session_dir, &meta)
            })();
            if let Err(e) = written {
                audit_failure = Some(FinalizeError::new(FinalizeStage::Audit, e));
            }
        }
    }

    let failures: FinalizeFailures = rollback_failure.into_iter().chain(audit_failure).collect();
    if failures.is_empty() {
        Ok(())
    } else {
        Err(failures)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state_paths::DirSize;
    use crate::test_env::{lock_env, EnvVarGuard};

    const GIB: u64 = 1024 * 1024 * 1024;

    fn view(disk_size: u64, unreadable: u64, is_alive: bool) -> SessionSizeView {
        SessionSizeView {
            disk_size,
            unreadable,
            is_alive,
        }
    }

    #[test]
    fn auto_prune_skips_size_pruning_when_size_unknown() {
        let total = DirSize {
            bytes: 10 * GIB,
            unreadable: 2,
        };
        let sessions = [view(5 * GIB, 0, false), view(5 * GIB, 0, false)];
        let plan = plan_size_pruning(&total, GIB, &sessions);
        assert_eq!(plan, SizePrunePlan::Unknown { unreadable: 2 });
    }

    #[test]
    fn auto_prune_prunes_oldest_when_size_known() {
        let total = DirSize {
            bytes: 10 * GIB,
            unreadable: 0,
        };
        // newest first: [0] alive, [1] done, [2] done, [3] done (oldest)
        let sessions = [
            view(4 * GIB, 0, true),
            view(2 * GIB, 0, false),
            view(2 * GIB, 0, false),
            view(2 * GIB, 0, false),
        ];
        // 10 -> need <= 5: remove oldest (3) -> 8, then 2 -> 6, then 1 -> 4.
        let plan = plan_size_pruning(&total, 5 * GIB, &sessions);
        assert_eq!(plan, SizePrunePlan::Prune(vec![3, 2, 1]));
        // Within limit: nothing to do.
        assert_eq!(
            plan_size_pruning(&total, 20 * GIB, &sessions),
            SizePrunePlan::NotNeeded
        );
    }

    #[test]
    fn auto_prune_limit_is_inclusive() {
        let total = DirSize {
            bytes: 10 * GIB,
            unreadable: 0,
        };
        let sessions = [
            view(4 * GIB, 0, true),
            view(2 * GIB, 0, false),
            view(2 * GIB, 0, false),
            view(2 * GIB, 0, false),
        ];
        // A total exactly at the limit needs no pruning.
        assert_eq!(
            plan_size_pruning(&total, 10 * GIB, &sessions),
            SizePrunePlan::NotNeeded
        );
        // 10 -> 8 -> 6: reaching exactly the limit stops the selection.
        assert_eq!(
            plan_size_pruning(&total, 6 * GIB, &sessions),
            SizePrunePlan::Prune(vec![3, 2])
        );
    }

    #[test]
    fn auto_prune_never_selects_a_session_with_unreadable_entries_to_satisfy_size() {
        let total = DirSize {
            bytes: 10 * GIB,
            unreadable: 0,
        };
        let sessions = [view(5 * GIB, 0, false), view(5 * GIB, 1, false)];
        let plan = plan_size_pruning(&total, GIB, &sessions);
        assert_eq!(plan, SizePrunePlan::Unknown { unreadable: 1 });
    }

    #[test]
    fn plain_run_creates_audit_session_default_on_no_audit_opts_out() {
        // #269 default-on audit: a plain supervised run (no --no-audit, no
        // --rollback, no --audit-integrity) MUST create an audit session under
        // the XDG state audit root; --no-audit is the sole opt-out. Guards
        // create_audit_state against the Plan 22-05a "minimal scope" gate that
        // only created a session for --rollback/--audit-integrity runs (debug
        // session plain-run-audit-no-session).
        let _env_lock = lock_env();
        let state_home = tempfile::tempdir().expect("tempdir");
        let _env = EnvVarGuard::set_all(&[(
            "XDG_STATE_HOME",
            state_home.path().to_str().expect("state home path"),
        )]);

        let audit_root = crate::state_paths::audit_root().expect("audit_root");

        // Plain run → audit session under the XDG audit root, no rollback dir.
        let state = create_audit_state(false, false, false, None)
            .expect("create_audit_state ok")
            .expect("plain run must create an audit session (default-on audit)");
        assert!(
            state.session_dir.starts_with(&audit_root),
            "plain-run session_dir {:?} must live under the XDG state audit root {:?}",
            state.session_dir,
            audit_root
        );
        assert!(
            state.rollback_dir.is_none(),
            "plain run (no --rollback) must not create a rollback dir"
        );

        // --no-audit → no session.
        assert!(
            create_audit_state(false, false, true, None)
                .expect("create_audit_state ok")
                .is_none(),
            "--no-audit must be the sole opt-out (no audit session)"
        );
    }

    #[test]
    fn partial_restore_error_display_names_failed_paths() {
        let err = PartialRestoreError {
            applied: vec![],
            failures: vec![(
                PathBuf::from("C:/project/locked.txt"),
                "The process cannot access the file because it is being used by another process"
                    .to_string(),
            )],
        };
        let msg = err.to_string();
        assert!(
            msg.contains("locked.txt"),
            "Error message should name the locked path, got: {msg}"
        );
        assert!(
            msg.contains("partial rollback"),
            "Error message should describe partial rollback, got: {msg}"
        );
    }

    #[test]
    fn partial_restore_error_counts() {
        let err = PartialRestoreError {
            applied: vec![],
            failures: vec![
                (PathBuf::from("a.txt"), "locked".to_string()),
                (PathBuf::from("b.txt"), "locked".to_string()),
            ],
        };
        let msg = err.to_string();
        assert!(
            msg.contains("2 file(s) failed"),
            "Should count 2 failures, got: {msg}"
        );
    }

    #[test]
    fn partial_restore_error_converts_to_nono_error() {
        let err = PartialRestoreError {
            applied: vec![],
            failures: vec![(PathBuf::from("x.txt"), "locked".to_string())],
        };
        let nono_err: NonoError = err.into();
        assert!(nono_err.to_string().contains("partial rollback"));
    }

    #[test]
    fn rollback_status_skipped_when_rollback_disabled() {
        // When rollback is not requested, status should be Skipped.
        let status = RollbackStatus::Skipped;
        assert!(!status.is_available());
        assert_eq!(status.display_label(), "audit-only");
    }

    #[test]
    fn rollback_status_failed_warning_only_records_reason() {
        let reason = "baseline capture failed: disk full".to_string();
        let status = RollbackStatus::FailedWarningOnly {
            reason: reason.clone(),
        };
        assert!(!status.is_available());
        assert_eq!(status.display_label(), "audit-only (capture failed)");

        // Verify serde round-trip preserves reason
        let json = serde_json::to_string(&status).expect("serialize");
        let parsed: RollbackStatus = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(parsed, status);
    }
}
