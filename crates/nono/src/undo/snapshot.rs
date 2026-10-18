//! Snapshot manager for capturing and restoring filesystem state
//!
//! Orchestrates the object store, exclusion filter, and Merkle tree to
//! create baseline snapshots, detect incremental changes, and restore
//! to a previous state.

use crate::error::{NonoError, Result};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use walkdir::WalkDir;

use super::exclusion::ExclusionFilter;
use super::link::{is_link_or_reparse, open_regular_nofollow, read_link_entry};
use super::merkle::MerkleTree;
use super::object_store::ObjectStore;
use super::types::{
    Change, ChangeType, ContentHash, FileState, LinkDiff, LinkEntry, SessionMetadata,
    SnapshotManifest,
};

/// Budget limits for directory walks during snapshot operations.
///
/// Provides a safety net against runaway walks when tracked directories contain
/// unexpectedly large subtrees (e.g. `node_modules/`, `target/`). When either
/// limit is exceeded, the walk returns an error instead of continuing indefinitely.
///
/// A limit of `0` means unlimited for that dimension.
pub struct WalkBudget {
    /// Maximum entries (files + dirs) to visit. 0 = unlimited.
    pub max_entries: usize,
    /// Maximum total bytes (sum of file sizes via metadata). 0 = unlimited.
    pub max_bytes: u64,
}

impl Default for WalkBudget {
    fn default() -> Self {
        Self {
            max_entries: 300_000,
            max_bytes: 2 * 1024 * 1024 * 1024, // 2 GiB
        }
    }
}

/// Manages snapshots for an undo session.
///
/// Coordinates the object store, exclusion filter, and Merkle tree to
/// capture filesystem state, detect changes, and restore files.
///
/// When multiple tracked paths are used, each root can have its own
/// exclusion filter (and thus its own `.gitignore` context). Use
/// [`new_per_root`](Self::new_per_root) to supply per-root filters.
pub struct SnapshotManager {
    session_dir: PathBuf,
    tracked_paths: Vec<PathBuf>,
    /// Per-root exclusion filters keyed by root path.
    /// When a file is walked under a tracked root, the filter for that
    /// root is used. This preserves `.gitignore` semantics: rules are
    /// interpreted relative to the directory they came from.
    exclusions: HashMap<PathBuf, ExclusionFilter>,
    object_store: ObjectStore,
    snapshot_count: u32,
    budget: WalkBudget,
}

impl SnapshotManager {
    /// Create a new snapshot manager with a single exclusion filter for all roots.
    ///
    /// Creates `snapshots/` and `changes/` subdirectories. The provided
    /// filter is used for all tracked paths.
    pub fn new(
        session_dir: PathBuf,
        tracked_paths: Vec<PathBuf>,
        exclusion: ExclusionFilter,
        budget: WalkBudget,
    ) -> Result<Self> {
        // Pair every tracked path with a clone of the same filter
        let exclusions: HashMap<PathBuf, ExclusionFilter> = tracked_paths
            .iter()
            .map(|p| (p.clone(), exclusion.clone()))
            .collect();
        Self::init(session_dir, tracked_paths, exclusions, budget)
    }

    /// Create a new snapshot manager with per-root exclusion filters.
    ///
    /// Each `(root, filter)` pair associates a tracked path with its own
    /// exclusion filter. This preserves `.gitignore` semantics: rules from
    /// each root's `.gitignore` are interpreted relative to that root.
    ///
    /// The `roots` parameter defines both the tracked paths and their filters.
    pub fn new_per_root(
        session_dir: PathBuf,
        roots: Vec<(PathBuf, ExclusionFilter)>,
        budget: WalkBudget,
    ) -> Result<Self> {
        let tracked_paths: Vec<PathBuf> = roots.iter().map(|(p, _)| p.clone()).collect();
        let exclusions: HashMap<PathBuf, ExclusionFilter> = roots.into_iter().collect();
        Self::init(session_dir, tracked_paths, exclusions, budget)
    }

    /// Shared initialization for both constructors.
    fn init(
        session_dir: PathBuf,
        tracked_paths: Vec<PathBuf>,
        exclusions: HashMap<PathBuf, ExclusionFilter>,
        budget: WalkBudget,
    ) -> Result<Self> {
        let snapshots_dir = session_dir.join("snapshots");
        let changes_dir = session_dir.join("changes");

        fs::create_dir_all(&snapshots_dir).map_err(|e| {
            NonoError::Snapshot(format!(
                "Failed to create snapshots directory {}: {}",
                snapshots_dir.display(),
                e
            ))
        })?;
        fs::create_dir_all(&changes_dir).map_err(|e| {
            NonoError::Snapshot(format!(
                "Failed to create changes directory {}: {}",
                changes_dir.display(),
                e
            ))
        })?;

        let object_store = ObjectStore::new(session_dir.clone())?;

        Ok(Self {
            session_dir,
            tracked_paths,
            exclusions,
            object_store,
            snapshot_count: 0,
            budget,
        })
    }

    /// Create a baseline snapshot (snapshot 0) of all tracked paths.
    ///
    /// Walks all tracked directories, applies exclusion filter, hashes and
    /// stores each file, builds the manifest with Merkle root, and writes
    /// it atomically to `snapshots/000.json`.
    pub fn create_baseline(&mut self) -> Result<SnapshotManifest> {
        let WalkResult {
            files,
            links,
            unreadable,
        } = self.walk_and_store()?;
        let merkle = MerkleTree::from_manifest(&files)?;

        let manifest = SnapshotManifest {
            number: 0,
            timestamp: now_epoch_secs(),
            parent: None,
            files,
            merkle_root: *merkle.root(),
            links,
            unreadable,
        };

        self.save_manifest(&manifest)?;
        self.snapshot_count = 1;

        Ok(manifest)
    }

    /// Create an incremental snapshot by comparing current state to previous.
    ///
    /// Uses mtime/size as a fast check to skip unchanged files, then hashes
    /// changed files. Detects created, modified, and deleted files.
    pub fn create_incremental(
        &mut self,
        previous: &SnapshotManifest,
    ) -> Result<(SnapshotManifest, Vec<Change>)> {
        let WalkResult {
            files: current_files,
            links,
            unreadable,
        } = self.walk_and_store()?;
        let changes = compute_changes(&previous.files, &current_files);
        let merkle = MerkleTree::from_manifest(&current_files)?;

        let number = previous.number.saturating_add(1);
        let manifest = SnapshotManifest {
            number,
            timestamp: now_epoch_secs(),
            parent: Some(previous.number),
            files: current_files,
            merkle_root: *merkle.root(),
            links,
            unreadable,
        };

        self.save_manifest(&manifest)?;

        // Save changes list
        if !changes.is_empty() {
            let changes_path = self
                .session_dir
                .join("changes")
                .join(format!("{number:03}.json"));
            let json = serde_json::to_string_pretty(&changes)
                .map_err(|e| NonoError::Snapshot(format!("Failed to serialize changes: {e}")))?;
            atomic_write(&changes_path, json.as_bytes())?;
        }

        self.snapshot_count = number.saturating_add(1);

        Ok((manifest, changes))
    }

    /// Compute what `restore_to` would change without actually restoring.
    ///
    /// Compares the current filesystem state against the manifest and returns
    /// the list of changes that would be applied. Useful for dry-run previews.
    pub fn compute_restore_diff(&self, manifest: &SnapshotManifest) -> Result<Vec<Change>> {
        self.validate_manifest_paths(manifest)?;
        let current_files = self.walk_current()?.files;
        let mut changes = Vec::new();

        for (path, state) in &manifest.files {
            let needs_restore = match current_files.get(path) {
                Some(current) => current.hash != state.hash,
                None => true,
            };

            if needs_restore {
                let change_type = if current_files.contains_key(path) {
                    ChangeType::Modified
                } else {
                    ChangeType::Created
                };

                changes.push(Change {
                    path: path.clone(),
                    change_type,
                    size_delta: None,
                    old_hash: current_files.get(path).map(|s| s.hash),
                    new_hash: Some(state.hash),
                });
            }
        }

        for (path, state) in &current_files {
            if !manifest.files.contains_key(path) && !under_unreadable(manifest, path) {
                changes.push(Change {
                    path: path.clone(),
                    change_type: ChangeType::Deleted,
                    size_delta: None,
                    old_hash: Some(state.hash),
                    new_hash: None,
                });
            }
        }

        changes.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(changes)
    }

    /// Restore filesystem to the state captured by the given manifest.
    ///
    /// For each file in the manifest: restores content from object store
    /// via atomic temp+rename. Deletes files that exist on disk but aren't
    /// in the manifest. Returns the list of changes applied.
    ///
    /// All manifest paths are validated to be within tracked directories
    /// before any writes occur.
    ///
    /// # Partial failures
    ///
    /// Per-file errors (e.g., locked files on Windows) are aggregated rather
    /// than aborting the restore. If any files could not be restored, the
    /// function returns `Err(NonoError::PartialRestore { .. })` with the list
    /// of applied changes and a summary of the failures. The `applied` count
    /// lets callers surface exactly which files are stuck without claiming full
    /// rollback success.
    pub fn restore_to(&self, manifest: &SnapshotManifest) -> Result<Vec<Change>> {
        self.validate_manifest_paths(manifest)?;
        let WalkResult {
            files: current_files,
            links: current_links,
            ..
        } = self.walk_current()?;
        let mut applied_changes = Vec::new();
        let mut restore_failures: Vec<(std::path::PathBuf, String)> = Vec::new();

        for (path, state) in &manifest.files {
            let needs_restore = match current_files.get(path) {
                Some(current) => current.hash != state.hash,
                None => true,
            };

            if needs_restore {
                self.validate_restore_target(path)?;
            }
        }

        // Unlink links the session created BEFORE any file is restored (CR-01).
        //
        // A tracked regular file that the session replaced with a link (or that
        // Windows turned into a cloud placeholder) is absent from
        // `current_files` but present in `current_links`. Removing the link
        // first frees the path, so the restore loop below writes a fresh regular
        // file into it. Doing this AFTER the restore deleted the file that had
        // just been restored. Links the session deleted are NOT recreated;
        // `compute_link_diff` reports them to the caller.
        let known: HashSet<&Path> = manifest.links.iter().map(|l| l.path.as_path()).collect();
        for link in &current_links {
            if known.contains(link.path.as_path()) {
                continue;
            }
            // A tracked root that became a link is the user's own path, not a
            // session artifact: never unlink it.
            if self.tracked_paths.iter().any(|t| t == &link.path) {
                tracing::warn!(
                    "Tracked root {} is now a link; leaving it in place",
                    link.path.display()
                );
                continue;
            }
            if let Err(e) = self.validate_restore_target(&link.path) {
                restore_failures.push((link.path.clone(), e.to_string()));
                continue;
            }
            // Re-check, immediately before removal, that the entry is STILL a
            // link. The walk result is a snapshot; never remove a path that has
            // since become a regular file or directory.
            match fs::symlink_metadata(&link.path) {
                Ok(meta) if is_link_or_reparse(&meta) => {
                    // Remove only the link itself: `remove_file` for file links
                    // and Unix symlinks, `remove_dir` (empty-only, never
                    // recursive) for Windows directory junctions/symlinks.
                    // Never `remove_dir_all`.
                    let result =
                        fs::remove_file(&link.path).or_else(|_| fs::remove_dir(&link.path));
                    if let Err(e) = result {
                        restore_failures
                            .push((link.path.clone(), format!("Failed to unlink: {e}")));
                    }
                }
                Ok(_) => {
                    tracing::warn!(
                        "{} is no longer a link; not unlinking it",
                        link.path.display()
                    );
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => {
                    restore_failures.push((
                        link.path.clone(),
                        format!("Failed to inspect link before unlinking: {e}"),
                    ));
                }
            }
        }

        // Restore files from manifest
        for (path, state) in &manifest.files {
            let needs_restore = match current_files.get(path) {
                Some(current) => current.hash != state.hash,
                None => true, // File was deleted, need to recreate
            };

            if needs_restore {
                // Ensure parent directory exists
                if let Some(parent) = path.parent() {
                    if let Err(e) = fs::create_dir_all(parent) {
                        restore_failures.push((
                            path.clone(),
                            format!("Failed to create directory {}: {e}", parent.display()),
                        ));
                        continue;
                    }
                }

                if let Err(e) = self.object_store.retrieve_to(&state.hash, path) {
                    // Collect per-file failures so locked files on Windows are
                    // surfaced explicitly rather than aborting the restore.
                    restore_failures.push((path.clone(), e.to_string()));
                    continue;
                }

                // Restore permissions (mask out setuid/setgid/sticky bits)
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let perms = fs::Permissions::from_mode(state.permissions & 0o0777);
                    if let Err(e) = fs::set_permissions(path, perms) {
                        tracing::warn!("Failed to set permissions on {}: {}", path.display(), e);
                    }
                }

                let change_type = if current_files.contains_key(path) {
                    ChangeType::Modified
                } else {
                    ChangeType::Created
                };

                applied_changes.push(Change {
                    path: path.clone(),
                    change_type,
                    size_delta: None,
                    old_hash: current_files.get(path).map(|s| s.hash),
                    new_hash: Some(state.hash),
                });
            }
        }

        // Delete files not in the manifest (created during session)
        for path in current_files.keys() {
            if !manifest.files.contains_key(path) {
                // WR-07: the snapshot could not read this subtree, so the file
                // may predate the session. Never delete it; report it instead.
                if under_unreadable(manifest, path) {
                    restore_failures.push((
                        path.clone(),
                        "not removed: the snapshot could not read this location, \
                         so the file may predate the session"
                            .to_string(),
                    ));
                    continue;
                }
                if let Err(e) = fs::remove_file(path) {
                    tracing::warn!("Failed to remove {}: {}", path.display(), e);
                } else {
                    applied_changes.push(Change {
                        path: path.clone(),
                        change_type: ChangeType::Deleted,
                        size_delta: None,
                        old_hash: current_files.get(path).map(|s| s.hash),
                        new_hash: None,
                    });
                }
            }
        }

        if restore_failures.is_empty() {
            Ok(applied_changes)
        } else {
            // Build a concise summary listing the first few locked paths.
            // Cap at 3 entries to keep the error message readable.
            let summary_entries: Vec<String> = restore_failures
                .iter()
                .take(3)
                .map(|(p, reason)| format!("{}: {reason}", p.display()))
                .collect();
            let mut summary = summary_entries.join("; ");
            if restore_failures.len() > 3 {
                summary.push_str(&format!(
                    " ... and {} more",
                    restore_failures.len().saturating_sub(3)
                ));
            }
            Err(NonoError::PartialRestore {
                applied: applied_changes.len(),
                failed: restore_failures.len(),
                summary,
            })
        }
    }

    /// Collect files that match the atomic temp-file pattern used by editors/tools.
    ///
    /// These files are typically named `<name>.tmp.<pid>.<timestamp>` and may be
    /// left behind when interrupted. The undo flow uses this baseline set so we
    /// can remove only files created during the session.
    #[must_use]
    pub fn collect_atomic_temp_files(&self) -> HashSet<PathBuf> {
        let mut files = HashSet::new();
        let mut entries_visited: usize = 0;
        // Links and unreadable entries found by the scan are not needed here;
        // neither is ever a cleanup candidate.
        let mut links = Vec::new();
        let mut unreadable = Vec::new();

        for tracked in &self.tracked_paths {
            let exclusion = self.filter_for_root(tracked);

            let flow = walk_tracked(
                tracked,
                exclusion,
                &mut links,
                &mut unreadable,
                |path, meta, is_link| {
                    entries_visited = entries_visited.saturating_add(1);
                    if self.budget.max_entries > 0 && entries_visited > self.budget.max_entries {
                        tracing::warn!(
                            "Atomic temp file scan capped at {} entries (budget limit)",
                            entries_visited
                        );
                        return Ok(ControlFlow::Break(()));
                    }
                    if !is_link && meta.is_file() && has_atomic_temp_suffix(path) {
                        files.insert(path.to_path_buf());
                    }
                    Ok(ControlFlow::Continue(()))
                },
            );
            // The callback never returns Err; a Break is the budget cap.
            if matches!(flow, Ok(ControlFlow::Break(())) | Err(_)) {
                return files;
            }
        }

        files
    }

    /// Remove newly-created atomic temp files after a session completes.
    ///
    /// `existing` should come from `collect_atomic_temp_files()` before command
    /// execution. Files that existed before the session are preserved.
    pub fn cleanup_new_atomic_temp_files(&self, existing: &HashSet<PathBuf>) -> usize {
        let mut removed = 0usize;

        for path in self.collect_atomic_temp_files() {
            if existing.contains(&path) {
                continue;
            }

            match fs::remove_file(&path) {
                Ok(()) => removed = removed.saturating_add(1),
                Err(e) => tracing::warn!("Failed to remove temp file {}: {}", path.display(), e),
            }
        }

        removed
    }

    /// Load a manifest from disk by snapshot number.
    pub fn load_manifest(&self, number: u32) -> Result<SnapshotManifest> {
        let path = self
            .session_dir
            .join("snapshots")
            .join(format!("{number:03}.json"));
        let content = fs::read_to_string(&path).map_err(|e| {
            NonoError::Snapshot(format!("Failed to read manifest {}: {e}", path.display()))
        })?;
        serde_json::from_str(&content).map_err(|e| {
            NonoError::Snapshot(format!("Failed to parse manifest {}: {e}", path.display()))
        })
    }

    /// Save session metadata to `session.json`.
    pub fn save_session_metadata(&self, meta: &SessionMetadata) -> Result<()> {
        let path = self.session_dir.join("session.json");
        let json = serde_json::to_string_pretty(meta).map_err(|e| {
            NonoError::Snapshot(format!("Failed to serialize session metadata: {e}"))
        })?;
        atomic_write(&path, json.as_bytes())
    }

    /// Report links that differ between `manifest` and the live tree.
    ///
    /// Uses the same link-aware walk as the snapshot. `removed_by_session`
    /// lists links the manifest recorded that are gone now; restore never
    /// recreates them (Windows symlink creation needs a privilege and reparse
    /// placeholders cannot be recreated), so the caller must surface them.
    pub fn compute_link_diff(&self, manifest: &SnapshotManifest) -> Result<LinkDiff> {
        let current = self.walk_current()?.links;
        let before: HashSet<&Path> = manifest.links.iter().map(|l| l.path.as_path()).collect();
        let now: HashSet<&Path> = current.iter().map(|l| l.path.as_path()).collect();

        let mut added_by_session: Vec<LinkEntry> = current
            .iter()
            .filter(|l| !before.contains(l.path.as_path()))
            .cloned()
            .collect();
        let mut removed_by_session: Vec<LinkEntry> = manifest
            .links
            .iter()
            .filter(|l| !now.contains(l.path.as_path()))
            .cloned()
            .collect();
        added_by_session.sort_by(|a, b| a.path.cmp(&b.path));
        removed_by_session.sort_by(|a, b| a.path.cmp(&b.path));

        Ok(LinkDiff {
            added_by_session,
            removed_by_session,
        })
    }

    /// Compute the Merkle root of the current filesystem state without
    /// storing objects or writing manifests.
    ///
    /// Walks all tracked paths, applies the exclusion filter, hashes each
    /// file, and returns the Merkle root. This is useful for audit-only
    /// sessions that need a cryptographic commitment to filesystem state
    /// without the overhead of full snapshot storage.
    pub fn compute_merkle_root(&self) -> Result<ContentHash> {
        let files = self.walk_current()?.files;
        let merkle = MerkleTree::from_manifest(&files)?;
        Ok(*merkle.root())
    }

    /// Get the number of snapshots taken in this session.
    #[must_use]
    pub fn snapshot_count(&self) -> u32 {
        self.snapshot_count
    }

    /// Write session metadata to a session directory without requiring a
    /// `SnapshotManager` instance. Used for audit-only sessions where no
    /// rollback snapshots are taken.
    pub fn write_session_metadata(session_dir: &Path, meta: &SessionMetadata) -> Result<()> {
        let path = session_dir.join("session.json");
        let json = serde_json::to_string_pretty(meta).map_err(|e| {
            NonoError::Snapshot(format!("Failed to serialize session metadata: {e}"))
        })?;
        atomic_write(&path, json.as_bytes())
    }

    /// Load session metadata from a session directory.
    ///
    /// Does not require tracked paths or exclusion filter — reads `session.json`
    /// directly. Useful for session discovery and browsing.
    pub fn load_session_metadata(session_dir: &Path) -> Result<SessionMetadata> {
        let path = session_dir.join("session.json");
        let content = fs::read_to_string(&path).map_err(|e| {
            NonoError::SessionNotFound(format!(
                "Failed to read session metadata {}: {e}",
                path.display()
            ))
        })?;
        serde_json::from_str(&content).map_err(|e| {
            NonoError::Snapshot(format!(
                "Failed to parse session metadata {}: {e}",
                path.display()
            ))
        })
    }

    /// Load a snapshot manifest from a session directory by number.
    ///
    /// Does not require a full `SnapshotManager` — reads directly from disk.
    pub fn load_manifest_from(session_dir: &Path, number: u32) -> Result<SnapshotManifest> {
        let path = session_dir
            .join("snapshots")
            .join(format!("{number:03}.json"));
        let content = fs::read_to_string(&path).map_err(|e| {
            NonoError::Snapshot(format!("Failed to read manifest {}: {e}", path.display()))
        })?;
        serde_json::from_str(&content).map_err(|e| {
            NonoError::Snapshot(format!("Failed to parse manifest {}: {e}", path.display()))
        })
    }

    /// Load a change record from a session directory by snapshot number.
    ///
    /// Returns `Ok(vec![])` if the change file doesn't exist (baseline or no changes).
    pub fn load_changes_from(session_dir: &Path, number: u32) -> Result<Vec<Change>> {
        let path = session_dir
            .join("changes")
            .join(format!("{number:03}.json"));
        if !path.exists() {
            return Ok(Vec::new());
        }
        let content = fs::read_to_string(&path).map_err(|e| {
            NonoError::Snapshot(format!("Failed to read changes {}: {e}", path.display()))
        })?;
        serde_json::from_str(&content).map_err(|e| {
            NonoError::Snapshot(format!("Failed to parse changes {}: {e}", path.display()))
        })
    }

    /// Validate that all paths in a manifest are within the tracked directories.
    ///
    /// Two-step validation:
    /// 1. Reject paths containing `..` (parent directory) components. Without this,
    ///    a tampered manifest could include paths like `/tracked/dir/../../etc/passwd`
    ///    which pass `Path::starts_with("/tracked")` (component-wise prefix match)
    ///    but resolve to locations outside the tracked directory on the filesystem.
    /// 2. Verify each path is a descendant of at least one tracked directory
    ///    (checked via `Path::starts_with`, component-wise comparison).
    fn validate_manifest_paths(&self, manifest: &SnapshotManifest) -> Result<()> {
        for path in manifest.files.keys() {
            // Reject parent-directory traversal components to prevent path escape.
            if path
                .components()
                .any(|c| matches!(c, std::path::Component::ParentDir))
            {
                return Err(NonoError::Snapshot(format!(
                    "Manifest contains path with parent directory traversal: {}",
                    path.display()
                )));
            }

            let within_tracked = self
                .tracked_paths
                .iter()
                .any(|tracked| path.starts_with(tracked));
            if !within_tracked {
                return Err(NonoError::Snapshot(format!(
                    "Manifest contains path outside tracked directories: {}",
                    path.display()
                )));
            }
        }
        Ok(())
    }

    /// Validate the live filesystem path that restore will write through.
    ///
    /// Manifest validation is lexical: it proves stored paths are under tracked
    /// roots, but it cannot see symlinks created after the snapshot. Restore
    /// runs outside the sandbox, so every existing parent component at or below
    /// the tracked root must be a real directory before `create_dir_all`,
    /// temp-file creation, rename, or chmod touches the path.
    ///
    /// **Residual race window:** this check runs lexically against
    /// `symlink_metadata` and is followed by `create_dir_all` / atomic
    /// rename / `set_permissions` non-atomically. A local attacker with
    /// write access inside the tracked tree CAN race the validation by
    /// swapping a directory for a symlink between this function returning
    /// `Ok(())` and the write. Full closure requires `O_NOFOLLOW` and
    /// fd-relative ops (`openat`, `mkdirat`, `renameat`, `fchmodat`);
    /// tracked as follow-up
    /// `.planning/todos/pending/44-validate-restore-target-fd-relative-hardening.md`.
    /// Phase 44 WR-01 P43 (REQ-REVIEW-FU-01 D-44-B4) ships this doc note
    /// only — the body is unchanged. The threat model accepts the
    /// residual risk for v2.6 because closure is a substantial
    /// cross-platform refactor (Linux nix `*at` syscalls + macOS `*at`
    /// syscalls + Windows NtCreateFile-or-equivalent).
    fn validate_restore_target(&self, path: &Path) -> Result<()> {
        let tracked = self
            .tracked_paths
            .iter()
            .filter(|tracked| path.starts_with(tracked))
            .max_by_key(|tracked| tracked.components().count())
            .ok_or_else(|| {
                NonoError::Snapshot(format!(
                    "Manifest contains path outside tracked directories: {}",
                    path.display()
                ))
            })?;

        let parent = path.parent().ok_or_else(|| {
            NonoError::Snapshot(format!("Restore target has no parent: {}", path.display()))
        })?;

        if tracked == path {
            return Ok(());
        }

        match fs::symlink_metadata(tracked) {
            Ok(meta) => {
                if is_link_or_reparse(&meta) {
                    return Err(NonoError::Snapshot(format!(
                        "Refusing to restore through symlinked tracked path: {}",
                        tracked.display()
                    )));
                }
                if !meta.is_dir() {
                    return Err(NonoError::Snapshot(format!(
                        "Tracked restore root is not a directory: {}",
                        tracked.display()
                    )));
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => {
                return Err(NonoError::Snapshot(format!(
                    "Failed to inspect tracked path {} before restore: {e}",
                    tracked.display()
                )));
            }
        }

        let relative_parent = parent.strip_prefix(tracked).map_err(|_| {
            NonoError::Snapshot(format!(
                "Restore target parent {} is outside tracked root {}",
                parent.display(),
                tracked.display()
            ))
        })?;

        let mut current = tracked.clone();
        for component in relative_parent.components() {
            match component {
                std::path::Component::CurDir => continue,
                std::path::Component::Normal(name) => current.push(name),
                _ => {
                    return Err(NonoError::Snapshot(format!(
                        "Restore target contains unsupported path component: {}",
                        path.display()
                    )));
                }
            }

            match fs::symlink_metadata(&current) {
                Ok(meta) => {
                    if is_link_or_reparse(&meta) {
                        return Err(NonoError::Snapshot(format!(
                            "Refusing to restore through symlinked directory: {}",
                            current.display()
                        )));
                    }
                    if !meta.is_dir() {
                        return Err(NonoError::Snapshot(format!(
                            "Restore parent component is not a directory: {}",
                            current.display()
                        )));
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
                Err(e) => {
                    return Err(NonoError::Snapshot(format!(
                        "Failed to inspect restore parent {}: {e}",
                        current.display()
                    )));
                }
            }
        }

        Ok(())
    }

    /// Walk tracked paths and store all non-excluded files in the object store.
    ///
    /// Permission errors on individual files are logged and skipped rather than
    /// failing the entire snapshot. This handles files with restrictive permissions
    /// (e.g., credential databases, lock files) that exist in tracked directories.
    ///
    /// Uses `filter_entry()` to prune entire excluded subtrees at directory-entry
    /// time, preventing descent into directories like `.git/` or `target/`.
    /// Enforces the walk budget to prevent runaway walks.
    /// Look up the exclusion filter for a given tracked root.
    fn filter_for_root(&self, tracked: &Path) -> &ExclusionFilter {
        self.exclusions.get(tracked).expect(
            "Internal error: no exclusion filter found for tracked root. \
             This indicates a bug where tracked_paths and exclusions are out of sync.",
        )
    }

    fn walk_and_store(&self) -> Result<WalkResult> {
        let mut files = HashMap::new();
        let mut links = Vec::new();
        let mut unreadable = Vec::new();
        let mut unreadable_files = Vec::new();
        let mut entries_visited: usize = 0;
        let mut total_bytes: u64 = 0;

        for tracked in &self.tracked_paths {
            let exclusion = self.filter_for_root(tracked);

            let _ = walk_tracked(
                tracked,
                exclusion,
                &mut links,
                &mut unreadable,
                |path, meta, is_link| {
                    entries_visited = entries_visited.saturating_add(1);
                    self.check_budget(entries_visited, total_bytes)?;
                    if is_link || !meta.is_file() {
                        return Ok(ControlFlow::Continue(()));
                    }

                    // Pre-check file size against budget before expensive hash+store.
                    // `meta` is lstat-class metadata from the walk.
                    let file_size = meta.len();
                    if self.budget.max_bytes > 0
                        && total_bytes.saturating_add(file_size) > self.budget.max_bytes
                    {
                        return Err(NonoError::Snapshot(format!(
                            "Rollback budget exceeded: {} bytes tracked (limit: {} bytes). \
                         Consider adding exclusion patterns for large directories, \
                         or disable rollback with --no-rollback.",
                            total_bytes.saturating_add(file_size),
                            self.budget.max_bytes
                        )));
                    }

                    match self.hash_and_store_file(path) {
                        Ok(state) => {
                            total_bytes = total_bytes.saturating_add(state.size);
                            self.check_budget(entries_visited, total_bytes)?;
                            files.insert(path.to_path_buf(), state);
                        }
                        Err(e) => {
                            tracing::warn!("Skipping unreadable file {}: {}", path.display(), e);
                            // WR-07: recorded so restore never deletes it.
                            unreadable_files.push(path.to_path_buf());
                        }
                    }
                    Ok(ControlFlow::Continue(()))
                },
            )?;
        }

        links.sort_by(|a, b| a.path.cmp(&b.path));
        unreadable.extend(unreadable_files);
        unreadable.sort();
        unreadable.dedup();
        Ok(WalkResult {
            files,
            links,
            unreadable,
        })
    }

    /// Walk tracked paths to get current file states without storing.
    ///
    /// Uses the same link-aware walk as `walk_and_store` and enforces the walk budget.
    fn walk_current(&self) -> Result<WalkResult> {
        let mut files = HashMap::new();
        let mut links = Vec::new();
        let mut unreadable = Vec::new();
        let mut entries_visited: usize = 0;
        let mut total_bytes: u64 = 0;

        for tracked in &self.tracked_paths {
            let exclusion = self.filter_for_root(tracked);

            let _ = walk_tracked(
                tracked,
                exclusion,
                &mut links,
                &mut unreadable,
                |path, meta, is_link| {
                    entries_visited = entries_visited.saturating_add(1);
                    self.check_budget(entries_visited, total_bytes)?;
                    if is_link || !meta.is_file() {
                        return Ok(ControlFlow::Continue(()));
                    }

                    if let Ok(state) = file_state_from_metadata(path) {
                        total_bytes = total_bytes.saturating_add(state.size);
                        self.check_budget(entries_visited, total_bytes)?;
                        files.insert(path.to_path_buf(), state);
                    }
                    Ok(ControlFlow::Continue(()))
                },
            )?;
        }

        links.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(WalkResult {
            files,
            links,
            unreadable,
        })
    }

    /// Hash a file, store it in the object store, and return its FileState.
    ///
    /// Both the content read (`store_file`) and the metadata re-read refuse a
    /// link: the walk's type test is advisory, this is the enforcing check.
    fn hash_and_store_file(&self, path: &Path) -> Result<FileState> {
        let hash = self.object_store.store_file(path)?;
        let metadata = fs::symlink_metadata(path).map_err(|e| {
            NonoError::Snapshot(format!(
                "Failed to read metadata for {}: {e}",
                path.display()
            ))
        })?;
        if is_link_or_reparse(&metadata) {
            return Err(NonoError::Snapshot(format!(
                "Refusing to record link or reparse point as a file: {}",
                path.display()
            )));
        }

        Ok(FileState {
            hash,
            size: metadata.len(),
            mtime: metadata_mtime(&metadata),
            permissions: metadata_mode(&metadata),
        })
    }

    /// Check whether walk counters exceed the configured budget.
    ///
    /// A limit of `0` means unlimited for that dimension.
    fn check_budget(&self, entries: usize, bytes: u64) -> Result<()> {
        if self.budget.max_entries > 0 && entries > self.budget.max_entries {
            return Err(NonoError::Snapshot(format!(
                "Rollback budget exceeded: visited {} entries (limit: {}). \
                 Consider adding exclusion patterns for large directories, \
                 or disable rollback with --no-rollback.",
                entries, self.budget.max_entries
            )));
        }
        if self.budget.max_bytes > 0 && bytes > self.budget.max_bytes {
            return Err(NonoError::Snapshot(format!(
                "Rollback budget exceeded: {} bytes tracked (limit: {} bytes). \
                 Consider adding exclusion patterns for large directories, \
                 or disable rollback with --no-rollback.",
                bytes, self.budget.max_bytes
            )));
        }
        Ok(())
    }

    /// Write a manifest to the snapshots directory atomically.
    fn save_manifest(&self, manifest: &SnapshotManifest) -> Result<()> {
        let path = self
            .session_dir
            .join("snapshots")
            .join(format!("{:03}.json", manifest.number));
        let json = serde_json::to_string_pretty(manifest)
            .map_err(|e| NonoError::Snapshot(format!("Failed to serialize manifest: {e}")))?;
        atomic_write(&path, json.as_bytes())
    }
}

/// Result of a link-aware walk: regular files plus the links that were
/// recorded instead of read.
struct WalkResult {
    files: HashMap<PathBuf, FileState>,
    links: Vec<LinkEntry>,
    /// Paths the walk could not read (WR-07); see `SnapshotManifest::unreadable`.
    unreadable: Vec<PathBuf>,
}

/// True when `path` is at or below a location `manifest` could not read
/// (component-wise `Path::starts_with`, never a string prefix).
fn under_unreadable(manifest: &SnapshotManifest, path: &Path) -> bool {
    manifest.unreadable.iter().any(|u| path.starts_with(u))
}

/// Walk one tracked root without ever reading or descending through a link.
///
/// This is the single traversal used by every snapshot walk (baseline,
/// current-state, atomic-temp scan and thereby cleanup). Rules (D-10/D-11):
///
/// - The root is vetted with `symlink_metadata` BEFORE `WalkDir::new`, because
///   walkdir follows a link given as the root. A link or reparse-point root is
///   recorded and skipped; a missing root is skipped.
/// - Every entry is classified from lstat-class metadata (`DirEntry::metadata`
///   under `follow_links(false)`), never from `Path::is_file()`, which follows
///   links. A link or reparse point is recorded in `links`, its subtree is
///   pruned, and `visit` is told `is_link = true`.
/// - `visit(path, meta, is_link)` is called for every non-excluded entry
///   (directories included, so budgets count them). `Break` stops the walk.
fn walk_tracked<F>(
    tracked: &Path,
    exclusion: &ExclusionFilter,
    links: &mut Vec<LinkEntry>,
    unreadable: &mut Vec<PathBuf>,
    mut visit: F,
) -> Result<ControlFlow<()>>
where
    F: FnMut(&Path, &fs::Metadata, bool) -> Result<ControlFlow<()>>,
{
    let root_meta = match fs::symlink_metadata(tracked) {
        Ok(meta) => meta,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok(ControlFlow::Continue(()));
        }
        Err(e) => {
            tracing::warn!(
                "Skipping unreadable tracked root {}: {}",
                tracked.display(),
                e
            );
            unreadable.push(tracked.to_path_buf());
            return Ok(ControlFlow::Continue(()));
        }
    };

    if is_link_or_reparse(&root_meta) {
        tracing::debug!("Tracked root is a link, not walked: {}", tracked.display());
        links.push(read_link_entry(tracked));
        return visit(tracked, &root_meta, true);
    }

    if !root_meta.is_dir() {
        if exclusion.is_excluded(tracked) {
            return Ok(ControlFlow::Continue(()));
        }
        return visit(tracked, &root_meta, false);
    }

    let mut walker = WalkDir::new(tracked).follow_links(false).into_iter();
    loop {
        let entry = match walker.next() {
            None => break,
            Some(Err(e)) => {
                // WR-07: never drop an unreadable entry silently. Without a
                // path the error cannot be localized, so the whole root is
                // treated as unreadable.
                let at = e.path().unwrap_or(tracked).to_path_buf();
                tracing::warn!("Skipping unreadable entry {}: {}", at.display(), e);
                unreadable.push(at);
                continue;
            }
            Some(Ok(entry)) => entry,
        };

        if exclusion.is_excluded(entry.path()) {
            if entry.file_type().is_dir() {
                walker.skip_current_dir();
            }
            continue;
        }

        // lstat-class under follow_links(false). An unreadable entry is
        // skipped but recorded (WR-07), and its subtree is not descended.
        let meta = match entry.metadata() {
            Ok(meta) => meta,
            Err(e) => {
                tracing::warn!(
                    "Skipping entry with unreadable metadata {}: {}",
                    entry.path().display(),
                    e
                );
                unreadable.push(entry.path().to_path_buf());
                if entry.file_type().is_dir() {
                    walker.skip_current_dir();
                }
                continue;
            }
        };

        if is_link_or_reparse(&meta) {
            tracing::debug!("Not following link: {}", entry.path().display());
            links.push(read_link_entry(entry.path()));
            // A non-symlink reparse directory would otherwise be descended.
            if entry.file_type().is_dir() {
                walker.skip_current_dir();
            }
            if let ControlFlow::Break(()) = visit(entry.path(), &meta, true)? {
                return Ok(ControlFlow::Break(()));
            }
            continue;
        }

        if let ControlFlow::Break(()) = visit(entry.path(), &meta, false)? {
            return Ok(ControlFlow::Break(()));
        }
    }

    Ok(ControlFlow::Continue(()))
}

/// Compute changes between two snapshot file maps.
fn compute_changes(
    previous: &HashMap<PathBuf, FileState>,
    current: &HashMap<PathBuf, FileState>,
) -> Vec<Change> {
    let mut changes = Vec::new();

    // Check for modified and deleted files
    for (path, prev_state) in previous {
        match current.get(path) {
            Some(curr_state) => {
                if prev_state.hash != curr_state.hash {
                    let size_delta = i64::try_from(curr_state.size).ok().and_then(|curr| {
                        i64::try_from(prev_state.size)
                            .ok()
                            .map(|prev| curr.saturating_sub(prev))
                    });
                    changes.push(Change {
                        path: path.clone(),
                        change_type: ChangeType::Modified,
                        size_delta,
                        old_hash: Some(prev_state.hash),
                        new_hash: Some(curr_state.hash),
                    });
                } else if prev_state.permissions != curr_state.permissions {
                    changes.push(Change {
                        path: path.clone(),
                        change_type: ChangeType::PermissionsChanged,
                        size_delta: Some(0),
                        old_hash: Some(prev_state.hash),
                        new_hash: Some(curr_state.hash),
                    });
                }
            }
            None => {
                changes.push(Change {
                    path: path.clone(),
                    change_type: ChangeType::Deleted,
                    size_delta: i64::try_from(prev_state.size)
                        .ok()
                        .map(|s| s.saturating_neg()),
                    old_hash: Some(prev_state.hash),
                    new_hash: None,
                });
            }
        }
    }

    // Check for created files
    for (path, curr_state) in current {
        if !previous.contains_key(path) {
            changes.push(Change {
                path: path.clone(),
                change_type: ChangeType::Created,
                size_delta: i64::try_from(curr_state.size).ok(),
                old_hash: None,
                new_hash: Some(curr_state.hash),
            });
        }
    }

    // Sort for deterministic output
    changes.sort_by(|a, b| a.path.cmp(&b.path));
    changes
}

/// Get file state from metadata (hash is zeroed - used for walk_current where
/// we only need to track which files exist for deletion during restore).
fn file_state_from_metadata(path: &Path) -> Result<FileState> {
    use sha2::{Digest, Sha256};
    use std::io::Read;

    // Refuses a link; metadata comes from the same handle as the content.
    let mut file = open_regular_nofollow(path)?;
    let mut content = Vec::new();
    file.read_to_end(&mut content)
        .map_err(|e| NonoError::Snapshot(format!("Failed to read {}: {e}", path.display())))?;
    let hash_bytes: [u8; 32] = Sha256::digest(&content).into();

    let metadata = file.metadata().map_err(|e| {
        NonoError::Snapshot(format!(
            "Failed to read metadata for {}: {e}",
            path.display()
        ))
    })?;

    Ok(FileState {
        hash: super::types::ContentHash::from_bytes(hash_bytes),
        size: metadata.len(),
        mtime: metadata_mtime(&metadata),
        permissions: metadata_mode(&metadata),
    })
}

#[cfg(unix)]
fn metadata_mtime(metadata: &fs::Metadata) -> i64 {
    use std::os::unix::fs::MetadataExt;
    metadata.mtime()
}

#[cfg(not(unix))]
fn metadata_mtime(metadata: &fs::Metadata) -> i64 {
    metadata
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

#[cfg(unix)]
fn metadata_mode(metadata: &fs::Metadata) -> u32 {
    use std::os::unix::fs::MetadataExt;
    metadata.mode()
}

#[cfg(not(unix))]
fn metadata_mode(_metadata: &fs::Metadata) -> u32 {
    0
}

/// Write content to a file atomically via temp file + rename.
fn atomic_write(path: &Path, content: &[u8]) -> Result<()> {
    let parent = path.parent().ok_or_else(|| {
        NonoError::Snapshot(format!("Path has no parent directory: {}", path.display()))
    })?;

    let temp_path = parent.join(format!(
        ".tmp-{}-{}",
        std::process::id(),
        super::object_store::random_u32()
    ));

    let write_result = (|| -> Result<()> {
        let mut file = fs::File::create(&temp_path).map_err(|e| {
            NonoError::Snapshot(format!(
                "Failed to create temp file {}: {e}",
                temp_path.display()
            ))
        })?;
        use std::io::Write;
        file.write_all(content).map_err(|e| {
            NonoError::Snapshot(format!(
                "Failed to write temp file {}: {e}",
                temp_path.display()
            ))
        })?;
        file.sync_all().map_err(|e| {
            NonoError::Snapshot(format!(
                "Failed to sync temp file {}: {e}",
                temp_path.display()
            ))
        })?;
        Ok(())
    })();

    if let Err(e) = write_result {
        let _ = fs::remove_file(&temp_path);
        return Err(e);
    }

    super::object_store::replace_file(&temp_path, path).map_err(|e| {
        let _ = fs::remove_file(&temp_path);
        NonoError::Snapshot(format!(
            "Failed to replace {} with {}: {e}",
            temp_path.display(),
            path.display()
        ))
    })
}

/// Get the current time as Unix epoch seconds.
fn now_epoch_secs() -> String {
    use std::time::SystemTime;
    let duration = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default();
    format!("{}", duration.as_secs())
}

/// Match files named like `<name>.tmp.<pid>.<timestamp>`.
fn has_atomic_temp_suffix(path: &Path) -> bool {
    let Some(filename) = path.file_name().and_then(|f| f.to_str()) else {
        return false;
    };

    let Some((base, tail)) = filename.rsplit_once(".tmp.") else {
        return false;
    };
    if base.is_empty() {
        return false;
    }

    let Some((pid, ts)) = tail.split_once('.') else {
        return false;
    };

    !pid.is_empty()
        && !ts.is_empty()
        && pid.bytes().all(|b| b.is_ascii_digit())
        && ts.bytes().all(|b| b.is_ascii_digit())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::undo::exclusion::ExclusionConfig;
    use crate::undo::types::{ContentHash, RollbackStatus};
    use tempfile::TempDir;

    fn setup_test_dir() -> (TempDir, PathBuf) {
        let dir = TempDir::new().expect("tempdir");
        let tracked = dir.path().join("project");
        fs::create_dir_all(&tracked).expect("create project dir");
        fs::write(tracked.join("file1.txt"), b"hello world").expect("write file1");
        fs::write(tracked.join("file2.txt"), b"goodbye world").expect("write file2");
        (dir, tracked)
    }

    fn make_manager(session_dir: &Path, tracked: &Path) -> SnapshotManager {
        let config = ExclusionConfig {
            use_gitignore: false,
            exclude_patterns: Vec::new(),
            exclude_globs: Vec::new(),
            force_include: Vec::new(),
        };
        let filter = ExclusionFilter::new(config, tracked).expect("filter");
        SnapshotManager::new(
            session_dir.to_path_buf(),
            vec![tracked.to_path_buf()],
            filter,
            WalkBudget::default(),
        )
        .expect("manager")
    }

    #[test]
    fn baseline_captures_all_files() {
        let (dir, tracked) = setup_test_dir();
        let session_dir = dir.path().join("session");
        fs::create_dir_all(&session_dir).expect("create session dir");

        let mut manager = make_manager(&session_dir, &tracked);
        let manifest = manager.create_baseline().expect("baseline");

        assert_eq!(manifest.number, 0);
        assert!(manifest.parent.is_none());
        assert_eq!(manifest.files.len(), 2);
        assert!(manifest.files.contains_key(&tracked.join("file1.txt")));
        assert!(manifest.files.contains_key(&tracked.join("file2.txt")));
    }

    #[test]
    fn incremental_detects_modification() {
        let (dir, tracked) = setup_test_dir();
        let session_dir = dir.path().join("session");
        fs::create_dir_all(&session_dir).expect("create session dir");

        let mut manager = make_manager(&session_dir, &tracked);
        let baseline = manager.create_baseline().expect("baseline");

        // Modify a file
        fs::write(tracked.join("file1.txt"), b"modified content").expect("modify");

        let (manifest, changes) = manager.create_incremental(&baseline).expect("incremental");

        assert_eq!(manifest.number, 1);
        assert_eq!(manifest.parent, Some(0));
        assert!(!changes.is_empty());

        let modified = changes
            .iter()
            .find(|c| c.path == tracked.join("file1.txt"))
            .expect("should find modified file");
        assert_eq!(modified.change_type, ChangeType::Modified);
    }

    #[test]
    fn incremental_detects_creation() {
        let (dir, tracked) = setup_test_dir();
        let session_dir = dir.path().join("session");
        fs::create_dir_all(&session_dir).expect("create session dir");

        let mut manager = make_manager(&session_dir, &tracked);
        let baseline = manager.create_baseline().expect("baseline");

        // Create a new file
        fs::write(tracked.join("new_file.txt"), b"new content").expect("create");

        let (_manifest, changes) = manager.create_incremental(&baseline).expect("incremental");

        let created = changes
            .iter()
            .find(|c| c.path == tracked.join("new_file.txt"))
            .expect("should find created file");
        assert_eq!(created.change_type, ChangeType::Created);
    }

    #[test]
    fn incremental_detects_deletion() {
        let (dir, tracked) = setup_test_dir();
        let session_dir = dir.path().join("session");
        fs::create_dir_all(&session_dir).expect("create session dir");

        let mut manager = make_manager(&session_dir, &tracked);
        let baseline = manager.create_baseline().expect("baseline");

        // Delete a file
        fs::remove_file(tracked.join("file2.txt")).expect("delete");

        let (_manifest, changes) = manager.create_incremental(&baseline).expect("incremental");

        let deleted = changes
            .iter()
            .find(|c| c.path == tracked.join("file2.txt"))
            .expect("should find deleted file");
        assert_eq!(deleted.change_type, ChangeType::Deleted);
    }

    #[test]
    fn restore_reverts_to_baseline() {
        let (dir, tracked) = setup_test_dir();
        let session_dir = dir.path().join("session");
        fs::create_dir_all(&session_dir).expect("create session dir");

        let mut manager = make_manager(&session_dir, &tracked);
        let baseline = manager.create_baseline().expect("baseline");

        // Make changes: modify one file, create another, delete one
        fs::write(tracked.join("file1.txt"), b"modified").expect("modify");
        fs::write(tracked.join("new.txt"), b"new file").expect("create");
        fs::remove_file(tracked.join("file2.txt")).expect("delete");

        // Restore to baseline
        let applied = manager.restore_to(&baseline).expect("restore");
        assert!(!applied.is_empty());

        // Verify: file1 should be back to original
        let content = fs::read_to_string(tracked.join("file1.txt")).expect("read file1");
        assert_eq!(content, "hello world");

        // file2 should be recreated
        let content = fs::read_to_string(tracked.join("file2.txt")).expect("read file2");
        assert_eq!(content, "goodbye world");

        // new.txt should be deleted
        assert!(!tracked.join("new.txt").exists());
    }

    /// Verify that restore_to returns a PartialRestore error when a file cannot
    /// be restored (e.g., read-only target or locked file), and that the error
    /// message names the failing path.
    ///
    /// On Unix, we make the parent directory read-only after snapshotting so that
    /// the rename of the temp file cannot be completed. On Windows this simulates
    /// the ERROR_SHARING_VIOLATION scenario (e.g., a file held open exclusively).
    #[test]
    #[cfg(unix)]
    fn restore_partial_failure_names_locked_path() {
        use std::os::unix::fs::PermissionsExt;

        let (dir, tracked) = setup_test_dir();
        let session_dir = dir.path().join("session");
        fs::create_dir_all(&session_dir).expect("create session dir");

        let mut manager = make_manager(&session_dir, &tracked);
        let baseline = manager.create_baseline().expect("baseline");

        // Modify the file so restore will attempt to overwrite it.
        let locked_file = tracked.join("file1.txt");
        fs::write(&locked_file, b"modified content").expect("modify file1");

        // Make the *directory* read-only so rename of the temp file fails.
        let original_perms = fs::metadata(&tracked).expect("metadata").permissions();
        fs::set_permissions(&tracked, fs::Permissions::from_mode(0o555))
            .expect("make dir read-only");

        let result = manager.restore_to(&baseline);

        // Restore permissions so TempDir cleanup can remove the dir.
        let _ = fs::set_permissions(&tracked, original_perms);

        // The restore should have failed with a PartialRestore error.
        match result {
            Err(NonoError::PartialRestore {
                failed, summary, ..
            }) => {
                assert!(failed > 0, "Expected at least one failure");
                assert!(
                    summary.contains("file1.txt"),
                    "PartialRestore summary should name the locked file, got: {summary}"
                );
            }
            Err(other) => {
                panic!("Expected PartialRestore error, got: {other}");
            }
            Ok(_) => {
                // If the OS somehow allowed the write (running as root), skip assertion.
                // This is not a test failure — root bypasses permission checks.
            }
        }
    }

    #[test]
    #[cfg(unix)]
    fn restore_rejects_symlinked_parent_directory() {
        let dir = TempDir::new().expect("tempdir");
        let tracked = dir.path().join("project");
        let outside = dir.path().join("outside");
        fs::create_dir_all(tracked.join("subdir")).expect("create tracked subdir");
        fs::create_dir_all(&outside).expect("create outside dir");
        fs::write(tracked.join("subdir/config.txt"), b"ORIGINAL").expect("write tracked file");
        fs::write(outside.join("config.txt"), b"SHOULD_NOT_CHANGE").expect("write outside file");

        let session_dir = dir.path().join("session");
        fs::create_dir_all(&session_dir).expect("create session dir");

        let mut manager = make_manager(&session_dir, &tracked);
        let baseline = manager.create_baseline().expect("baseline");

        fs::remove_dir_all(tracked.join("subdir")).expect("remove tracked subdir");
        std::os::unix::fs::symlink(&outside, tracked.join("subdir")).expect("create symlink");

        let result = manager.restore_to(&baseline);
        assert!(result.is_err());
        let err_msg = result
            .expect_err("restore should reject symlink")
            .to_string();
        assert!(
            err_msg.contains("symlinked directory"),
            "Expected symlink rejection, got: {err_msg}"
        );

        let outside_content =
            fs::read_to_string(outside.join("config.txt")).expect("read outside file");
        assert_eq!(outside_content, "SHOULD_NOT_CHANGE");
    }

    #[test]
    #[cfg(unix)]
    fn restore_rejects_symlink_before_create_dir_all() {
        let dir = TempDir::new().expect("tempdir");
        let tracked = dir.path().join("project");
        let outside = dir.path().join("outside");
        fs::create_dir_all(tracked.join("subdir/deep/nested")).expect("create tracked nested dir");
        fs::create_dir_all(&outside).expect("create outside dir");
        fs::write(tracked.join("subdir/deep/nested/config.txt"), b"ORIGINAL")
            .expect("write nested tracked file");

        let session_dir = dir.path().join("session");
        fs::create_dir_all(&session_dir).expect("create session dir");

        let mut manager = make_manager(&session_dir, &tracked);
        let baseline = manager.create_baseline().expect("baseline");

        fs::remove_dir_all(tracked.join("subdir")).expect("remove tracked subdir");
        std::os::unix::fs::symlink(&outside, tracked.join("subdir")).expect("create symlink");

        let result = manager.restore_to(&baseline);
        assert!(result.is_err());
        assert!(
            !outside.join("deep").exists(),
            "restore must not create directories through a symlink"
        );
    }

    #[test]
    fn merkle_root_differs_between_snapshots() {
        let (dir, tracked) = setup_test_dir();
        let session_dir = dir.path().join("session");
        fs::create_dir_all(&session_dir).expect("create session dir");

        let mut manager = make_manager(&session_dir, &tracked);
        let baseline = manager.create_baseline().expect("baseline");

        // Modify a file
        fs::write(tracked.join("file1.txt"), b"changed").expect("modify");

        let (incremental, _) = manager.create_incremental(&baseline).expect("incremental");

        // Merkle roots should differ
        assert_ne!(baseline.merkle_root, incremental.merkle_root);
    }

    #[test]
    fn compute_merkle_root_matches_baseline() {
        let (dir, tracked) = setup_test_dir();
        let session_dir = dir.path().join("session");
        fs::create_dir_all(&session_dir).expect("create session dir");

        // compute_merkle_root uses walk_current (no storage), while
        // create_baseline uses walk_and_store. Both should produce the
        // same merkle root for the same filesystem state.
        let manager = make_manager(&session_dir, &tracked);
        let root_before = manager.compute_merkle_root().expect("compute root");

        let mut manager = make_manager(&session_dir, &tracked);
        let baseline = manager.create_baseline().expect("baseline");

        assert_eq!(root_before, baseline.merkle_root);
    }

    #[test]
    fn compute_merkle_root_changes_after_modification() {
        let (dir, tracked) = setup_test_dir();
        let session_dir = dir.path().join("session");
        fs::create_dir_all(&session_dir).expect("create session dir");

        let manager = make_manager(&session_dir, &tracked);
        let root_before = manager.compute_merkle_root().expect("compute root before");

        fs::write(tracked.join("file1.txt"), b"changed content").expect("modify");

        let root_after = manager.compute_merkle_root().expect("compute root after");
        assert_ne!(root_before, root_after);
    }

    #[test]
    fn manifest_roundtrip_via_disk() {
        let (dir, tracked) = setup_test_dir();
        let session_dir = dir.path().join("session");
        fs::create_dir_all(&session_dir).expect("create session dir");

        let mut manager = make_manager(&session_dir, &tracked);
        let baseline = manager.create_baseline().expect("baseline");

        let loaded = manager.load_manifest(0).expect("load");
        assert_eq!(loaded.number, baseline.number);
        assert_eq!(loaded.files.len(), baseline.files.len());
        assert_eq!(loaded.merkle_root, baseline.merkle_root);
    }

    #[test]
    fn session_metadata_save() {
        let (dir, tracked) = setup_test_dir();
        let session_dir = dir.path().join("session");
        fs::create_dir_all(&session_dir).expect("create session dir");

        let mut manager = make_manager(&session_dir, &tracked);
        let baseline = manager.create_baseline().expect("baseline");

        let meta = SessionMetadata {
            session_id: "test-session".to_string(),
            started: "2025-01-01T00:00:00Z".to_string(),
            ended: Some("2025-01-01T00:01:00Z".to_string()),
            command: vec!["bash".to_string(), "-c".to_string(), "echo hi".to_string()],
            executable_identity: None,
            tracked_paths: vec![tracked.to_path_buf()],
            snapshot_count: 2,
            exit_code: Some(0),
            merkle_roots: vec![baseline.merkle_root],
            network_events: vec![],
            audit_event_count: 0,
            audit_integrity: None,
            audit_attestation: None,
            rollback_status: RollbackStatus::Available,
        };

        manager.save_session_metadata(&meta).expect("save metadata");

        let content =
            fs::read_to_string(session_dir.join("session.json")).expect("read session.json");
        let loaded: SessionMetadata = serde_json::from_str(&content).expect("parse session.json");
        assert_eq!(loaded.session_id, "test-session");
        assert_eq!(loaded.merkle_roots.len(), 1);
    }

    #[test]
    fn compute_restore_diff_shows_changes_without_modifying_disk() {
        let (dir, tracked) = setup_test_dir();
        let session_dir = dir.path().join("session");
        fs::create_dir_all(&session_dir).expect("create session dir");

        let mut manager = make_manager(&session_dir, &tracked);
        let baseline = manager.create_baseline().expect("baseline");

        // Make changes
        fs::write(tracked.join("file1.txt"), b"modified").expect("modify");
        fs::write(tracked.join("new.txt"), b"new file").expect("create");
        fs::remove_file(tracked.join("file2.txt")).expect("delete");

        // Compute diff without restoring
        let diff = manager.compute_restore_diff(&baseline).expect("diff");
        assert!(!diff.is_empty());

        // Files should NOT be restored — disk state unchanged
        let content = fs::read_to_string(tracked.join("file1.txt")).expect("read");
        assert_eq!(content, "modified");
        assert!(tracked.join("new.txt").exists());
        assert!(!tracked.join("file2.txt").exists());
    }

    #[test]
    fn load_session_metadata_static() {
        let (dir, tracked) = setup_test_dir();
        let session_dir = dir.path().join("session");
        fs::create_dir_all(&session_dir).expect("create session dir");

        let mut manager = make_manager(&session_dir, &tracked);
        let baseline = manager.create_baseline().expect("baseline");

        let meta = SessionMetadata {
            session_id: "static-load-test".to_string(),
            started: "2025-01-01T00:00:00Z".to_string(),
            ended: None,
            command: vec!["test".to_string()],
            executable_identity: None,
            tracked_paths: vec![tracked.to_path_buf()],
            snapshot_count: 1,
            exit_code: None,
            merkle_roots: vec![baseline.merkle_root],
            network_events: vec![],
            audit_event_count: 0,
            audit_integrity: None,
            audit_attestation: None,
            rollback_status: RollbackStatus::Available,
        };
        manager.save_session_metadata(&meta).expect("save");

        // Load without a SnapshotManager
        let loaded = SnapshotManager::load_session_metadata(&session_dir).expect("load");
        assert_eq!(loaded.session_id, "static-load-test");
    }

    #[test]
    fn load_session_metadata_defaults_network_events_for_legacy_json() {
        let (dir, tracked) = setup_test_dir();
        let session_dir = dir.path().join("session");
        fs::create_dir_all(&session_dir).expect("create session dir");

        let mut manager = make_manager(&session_dir, &tracked);
        let baseline = manager.create_baseline().expect("baseline");

        let legacy = serde_json::json!({
            "session_id": "legacy-session",
            "started": "2025-01-01T00:00:00Z",
            "ended": null,
            "command": ["test"],
            "tracked_paths": [tracked],
            "snapshot_count": 1,
            "exit_code": 0,
            "merkle_roots": [baseline.merkle_root.to_string()],
        });
        fs::write(
            session_dir.join("session.json"),
            serde_json::to_vec_pretty(&legacy).expect("serialize legacy metadata"),
        )
        .expect("write session metadata");

        let loaded = SnapshotManager::load_session_metadata(&session_dir).expect("load");
        assert!(loaded.network_events.is_empty());
    }

    #[test]
    fn load_manifest_and_changes_static() {
        let (dir, tracked) = setup_test_dir();
        let session_dir = dir.path().join("session");
        fs::create_dir_all(&session_dir).expect("create session dir");

        let mut manager = make_manager(&session_dir, &tracked);
        let baseline = manager.create_baseline().expect("baseline");

        // Modify and create incremental
        fs::write(tracked.join("file1.txt"), b"modified").expect("modify");
        let (_incr, _changes) = manager.create_incremental(&baseline).expect("incremental");

        // Load via static methods
        let manifest = SnapshotManager::load_manifest_from(&session_dir, 0).expect("load manifest");
        assert_eq!(manifest.number, 0);

        let changes = SnapshotManager::load_changes_from(&session_dir, 1).expect("load changes");
        assert!(!changes.is_empty());

        // Baseline has no change file
        let baseline_changes =
            SnapshotManager::load_changes_from(&session_dir, 0).expect("load baseline changes");
        assert!(baseline_changes.is_empty());
    }

    #[test]
    fn validate_manifest_rejects_parent_dir_traversal() {
        let (dir, tracked) = setup_test_dir();
        let session_dir = dir.path().join("session");
        fs::create_dir_all(&session_dir).expect("create session dir");

        let manager = make_manager(&session_dir, &tracked);

        // Craft a manifest with a path containing ".." that passes starts_with
        // but would resolve outside the tracked directory.
        let mut files = HashMap::new();
        let evil_path = tracked
            .join("subdir")
            .join("..")
            .join("..")
            .join("etc")
            .join("passwd");
        files.insert(
            evil_path,
            FileState {
                hash: ContentHash::from_bytes([0xde; 32]),
                size: 100,
                mtime: 0,
                permissions: 0o644,
            },
        );

        let manifest = SnapshotManifest {
            number: 0,
            parent: None,
            files,
            merkle_root: ContentHash::from_bytes([0; 32]),
            timestamp: "2025-01-01T00:00:00Z".to_string(),
            links: Vec::new(),
            unreadable: Vec::new(),
        };

        let result = manager.validate_manifest_paths(&manifest);
        assert!(result.is_err());
        let err_msg = result.expect_err("should reject").to_string();
        assert!(
            err_msg.contains("parent directory traversal"),
            "Expected traversal error, got: {err_msg}"
        );
    }

    #[test]
    fn validate_manifest_rejects_path_outside_tracked() {
        let (dir, tracked) = setup_test_dir();
        let session_dir = dir.path().join("session");
        fs::create_dir_all(&session_dir).expect("create session dir");

        let manager = make_manager(&session_dir, &tracked);

        let mut files = HashMap::new();
        files.insert(
            PathBuf::from("/tmp/not-tracked/secret.txt"),
            FileState {
                hash: ContentHash::from_bytes([0xde; 32]),
                size: 50,
                mtime: 0,
                permissions: 0o644,
            },
        );

        let manifest = SnapshotManifest {
            number: 0,
            parent: None,
            files,
            merkle_root: ContentHash::from_bytes([0; 32]),
            timestamp: "2025-01-01T00:00:00Z".to_string(),
            links: Vec::new(),
            unreadable: Vec::new(),
        };

        let result = manager.validate_manifest_paths(&manifest);
        assert!(result.is_err());
        let err_msg = result.expect_err("should reject").to_string();
        assert!(
            err_msg.contains("outside tracked directories"),
            "Expected outside-tracked error, got: {err_msg}"
        );
    }

    #[test]
    fn validate_manifest_accepts_valid_paths() {
        let (dir, tracked) = setup_test_dir();
        let session_dir = dir.path().join("session");
        fs::create_dir_all(&session_dir).expect("create session dir");

        let mut manager = make_manager(&session_dir, &tracked);
        let baseline = manager.create_baseline().expect("baseline");

        // A real baseline manifest should pass validation.
        let result = manager.validate_manifest_paths(&baseline);
        assert!(result.is_ok());
    }

    #[test]
    fn cleanup_new_atomic_temp_files_removes_only_new_files() {
        let (dir, tracked) = setup_test_dir();
        let session_dir = dir.path().join("session");
        fs::create_dir_all(&session_dir).expect("create session dir");
        let manager = make_manager(&session_dir, &tracked);

        let preexisting = tracked.join("preexisting.txt.tmp.100.200");
        fs::write(&preexisting, b"old temp").expect("write preexisting temp");
        let before = manager.collect_atomic_temp_files();

        let new_temp = tracked.join("new.txt.tmp.300.400");
        fs::write(&new_temp, b"new temp").expect("write new temp");
        let not_atomic = tracked.join("kept.tmp");
        fs::write(&not_atomic, b"keep").expect("write non-atomic temp");

        let removed = manager.cleanup_new_atomic_temp_files(&before);
        assert_eq!(removed, 1);
        assert!(preexisting.exists());
        assert!(!new_temp.exists());
        assert!(not_atomic.exists());
    }

    fn make_manager_with_budget(
        session_dir: &Path,
        tracked: &Path,
        budget: WalkBudget,
    ) -> SnapshotManager {
        let config = ExclusionConfig {
            use_gitignore: false,
            exclude_patterns: Vec::new(),
            exclude_globs: Vec::new(),
            force_include: Vec::new(),
        };
        let filter = ExclusionFilter::new(config, tracked).expect("filter");
        SnapshotManager::new(
            session_dir.to_path_buf(),
            vec![tracked.to_path_buf()],
            filter,
            budget,
        )
        .expect("manager")
    }

    #[test]
    fn walk_budget_entry_limit_exceeded() {
        let (dir, tracked) = setup_test_dir();
        let session_dir = dir.path().join("session");
        fs::create_dir_all(&session_dir).expect("create session dir");

        // Budget of 1 entry but dir has 2 files + dir itself = exceeds
        let mut manager = make_manager_with_budget(
            &session_dir,
            &tracked,
            WalkBudget {
                max_entries: 1,
                max_bytes: 0,
            },
        );

        let result = manager.create_baseline();
        let Err(err) = result else {
            panic!("expected budget error, got Ok");
        };
        let err_msg = format!("{err}");
        assert!(
            err_msg.contains("budget exceeded"),
            "Expected budget error, got: {err_msg}"
        );
    }

    #[test]
    fn walk_budget_byte_limit_exceeded() {
        let (dir, tracked) = setup_test_dir();
        let session_dir = dir.path().join("session");
        fs::create_dir_all(&session_dir).expect("create session dir");

        // Budget of 1 byte but files have content
        let mut manager = make_manager_with_budget(
            &session_dir,
            &tracked,
            WalkBudget {
                max_entries: 0,
                max_bytes: 1,
            },
        );

        let result = manager.create_baseline();
        let Err(err) = result else {
            panic!("expected budget error, got Ok");
        };
        let err_msg = format!("{err}");
        assert!(
            err_msg.contains("budget exceeded") || err_msg.contains("bytes tracked"),
            "Expected budget error, got: {err_msg}"
        );
    }

    #[test]
    fn budget_checked_for_tracked_files() {
        let dir = TempDir::new().expect("tempdir");
        let tracked_file = dir.path().join("bigfile.txt");
        fs::write(&tracked_file, b"some content here").expect("write file");

        let session_dir = dir.path().join("session");
        fs::create_dir_all(&session_dir).expect("create session dir");

        let config = ExclusionConfig {
            use_gitignore: false,
            exclude_patterns: Vec::new(),
            exclude_globs: Vec::new(),
            force_include: Vec::new(),
        };
        let filter = ExclusionFilter::new(config, dir.path()).expect("filter");

        // Budget of 1 byte — the tracked file exceeds it
        let mut manager = SnapshotManager::new(
            session_dir,
            vec![tracked_file],
            filter,
            WalkBudget {
                max_entries: 0,
                max_bytes: 1,
            },
        )
        .expect("manager");

        let result = manager.create_baseline();
        let Err(err) = result else {
            panic!("expected budget error, got Ok");
        };
        let err_msg = format!("{err}");
        assert!(
            err_msg.contains("budget exceeded") || err_msg.contains("bytes tracked"),
            "Expected budget error for tracked file, got: {err_msg}"
        );
    }

    #[test]
    fn collect_atomic_temp_prunes_excluded_dirs() {
        let dir = TempDir::new().expect("tempdir");
        let tracked = dir.path().join("project");
        fs::create_dir_all(tracked.join("excluded_dir")).expect("create excluded dir");
        fs::write(
            tracked.join("excluded_dir/file.txt.tmp.100.200"),
            b"temp in excluded",
        )
        .expect("write excluded temp");
        fs::write(tracked.join("visible.txt.tmp.100.200"), b"temp visible")
            .expect("write visible temp");

        let session_dir = dir.path().join("session");
        fs::create_dir_all(&session_dir).expect("create session dir");

        let config = ExclusionConfig {
            use_gitignore: false,
            exclude_patterns: vec!["excluded_dir".to_string()],
            exclude_globs: Vec::new(),
            force_include: Vec::new(),
        };
        let filter = ExclusionFilter::new(config, &tracked).expect("filter");
        let manager = SnapshotManager::new(
            session_dir,
            vec![tracked.clone()],
            filter,
            WalkBudget::default(),
        )
        .expect("manager");

        let temps = manager.collect_atomic_temp_files();
        // Should find the visible temp but not the one in excluded_dir
        assert!(temps.contains(&tracked.join("visible.txt.tmp.100.200")));
        assert!(!temps.contains(&tracked.join("excluded_dir/file.txt.tmp.100.200")));
    }

    #[test]
    fn collect_atomic_temp_respects_budget() {
        let dir = TempDir::new().expect("tempdir");
        let tracked = dir.path().join("project");
        fs::create_dir_all(&tracked).expect("create tracked");

        // Create many files so the budget is hit
        for i in 0..10 {
            fs::write(tracked.join(format!("file{i}.txt.tmp.100.200")), b"temp")
                .expect("write temp");
        }

        let session_dir = dir.path().join("session");
        fs::create_dir_all(&session_dir).expect("create session dir");

        let config = ExclusionConfig {
            use_gitignore: false,
            exclude_patterns: Vec::new(),
            exclude_globs: Vec::new(),
            force_include: Vec::new(),
        };
        let filter = ExclusionFilter::new(config, &tracked).expect("filter");
        let manager = SnapshotManager::new(
            session_dir,
            vec![tracked],
            filter,
            WalkBudget {
                max_entries: 3, // Very low budget
                max_bytes: 0,
            },
        )
        .expect("manager");

        let temps = manager.collect_atomic_temp_files();
        // Should have fewer than 10 due to budget cap
        assert!(
            temps.len() < 10,
            "Expected budget cap, got {} temps",
            temps.len()
        );
    }

    // ---- Phase 123 INTEG-03: links and reparse points ----

    use crate::undo::link::fixtures::{assert_is_link, make_dir_link, make_file_link};

    const MARKER: &[u8] = b"PHASE123-OUTSIDE-SECRET-MARKER";

    fn marker_hash() -> ContentHash {
        use sha2::{Digest, Sha256};
        let bytes: [u8; 32] = Sha256::digest(MARKER).into();
        ContentHash::from_bytes(bytes)
    }

    /// Layout: <dir>/project (tracked, one real file), <dir>/outside (holds
    /// `secret.txt` with MARKER and, for atomic-temp tests, `x.tmp.1.2`).
    fn link_layout() -> (TempDir, PathBuf, PathBuf, PathBuf) {
        let (dir, tracked) = setup_test_dir();
        let outside = dir.path().join("outside");
        fs::create_dir_all(&outside).expect("outside dir");
        fs::write(outside.join("secret.txt"), MARKER).expect("secret");
        fs::write(outside.join("x.tmp.1.2"), MARKER).expect("outside temp");
        let session_dir = dir.path().join("session");
        fs::create_dir_all(&session_dir).expect("session dir");
        (dir, tracked, outside, session_dir)
    }

    fn assert_marker_absent(manager: &SnapshotManager) {
        assert!(
            !manager.object_store.has_object(&marker_hash()),
            "content behind a link was copied into the object store"
        );
    }

    #[test]
    fn walk_does_not_read_through_file_symlink_baseline() {
        let (_dir, tracked, outside, session_dir) = link_layout();
        let link = tracked.join("evil-link.txt");
        make_file_link(&link, &outside.join("secret.txt"));
        assert_is_link(&link);

        let mut manager = make_manager(&session_dir, &tracked);
        let manifest = manager.create_baseline().expect("baseline");
        assert!(!manifest.files.contains_key(&link), "link listed as a file");
        assert_marker_absent(&manager);
    }

    #[test]
    fn walk_does_not_read_through_file_symlink_current() {
        let (_dir, tracked, outside, session_dir) = link_layout();
        let mut manager = make_manager(&session_dir, &tracked);
        let baseline = manager.create_baseline().expect("baseline");

        let link = tracked.join("evil-link.txt");
        make_file_link(&link, &outside.join("secret.txt"));
        assert_is_link(&link);

        let changes = manager.compute_restore_diff(&baseline).expect("diff");
        assert!(
            !changes.iter().any(|c| c.path == link),
            "walk_current listed a link as a file: {changes:?}"
        );
        let (manifest, incr) = manager.create_incremental(&baseline).expect("incr");
        assert!(!manifest.files.contains_key(&link));
        assert!(!incr.iter().any(|c| c.path == link));
        assert_marker_absent(&manager);
    }

    #[test]
    fn walk_does_not_read_through_file_symlink_atomic_temp() {
        let (_dir, tracked, outside, session_dir) = link_layout();
        let link = tracked.join("evil.tmp.123.456");
        make_file_link(&link, &outside.join("secret.txt"));
        assert_is_link(&link);

        let manager = make_manager(&session_dir, &tracked);
        let temps = manager.collect_atomic_temp_files();
        assert!(
            !temps.contains(&link),
            "atomic temp scan followed a link: {temps:?}"
        );
    }

    #[test]
    fn junction_inside_root_not_traversed_baseline() {
        let (_dir, tracked, outside, session_dir) = link_layout();
        let link = tracked.join("dirlink");
        make_dir_link(&link, &outside);
        assert_is_link(&link);

        let mut manager = make_manager(&session_dir, &tracked);
        let manifest = manager.create_baseline().expect("baseline");
        assert!(
            !manifest.files.keys().any(|p| p.starts_with(&link)),
            "walk descended through a directory link: {:?}",
            manifest.files.keys().collect::<Vec<_>>()
        );
        assert!(
            manifest.links.iter().any(|l| l.path == link),
            "directory link not recorded in manifest.links"
        );
        assert_marker_absent(&manager);
    }

    #[test]
    fn junction_inside_root_not_traversed_current() {
        let (_dir, tracked, outside, session_dir) = link_layout();
        let mut manager = make_manager(&session_dir, &tracked);
        let baseline = manager.create_baseline().expect("baseline");

        let link = tracked.join("dirlink");
        make_dir_link(&link, &outside);
        assert_is_link(&link);

        let changes = manager.compute_restore_diff(&baseline).expect("diff");
        assert!(
            !changes.iter().any(|c| c.path.starts_with(&link)),
            "walk_current descended through a directory link: {changes:?}"
        );
        let (manifest, _) = manager.create_incremental(&baseline).expect("incr");
        assert!(
            manifest.links.iter().any(|l| l.path == link),
            "incremental manifest did not record the new directory link"
        );
    }

    #[test]
    fn junction_as_tracked_root_is_skipped_baseline() {
        let (dir, _tracked, outside, session_dir) = link_layout();
        let root = dir.path().join("rootlink");
        make_dir_link(&root, &outside);
        assert_is_link(&root);

        let mut manager = make_manager(&session_dir, &root);
        let manifest = manager.create_baseline().expect("baseline");
        assert!(
            manifest.files.is_empty(),
            "link given as tracked root was walked: {:?}",
            manifest.files.keys().collect::<Vec<_>>()
        );
        assert_marker_absent(&manager);
    }

    #[test]
    fn tracked_root_link_is_recorded_in_manifest_links() {
        let (dir, _tracked, outside, session_dir) = link_layout();
        let root = dir.path().join("rootlink");
        make_dir_link(&root, &outside);
        assert_is_link(&root);

        let mut manager = make_manager(&session_dir, &root);
        let manifest = manager.create_baseline().expect("baseline");
        assert!(
            manifest.links.iter().any(|l| l.path == root),
            "a link given as tracked root must be recorded, not silently dropped: {:?}",
            manifest.links
        );
    }

    #[test]
    fn file_state_from_metadata_refuses_a_link() {
        let (_dir, tracked, outside, _session_dir) = link_layout();
        let real = tracked.join("real.txt");
        fs::write(&real, b"real content").expect("real file");
        assert!(
            file_state_from_metadata(&real).is_ok(),
            "control: regular file"
        );

        let link = tracked.join("evil-link.txt");
        make_file_link(&link, &outside.join("secret.txt"));
        assert_is_link(&link);
        assert!(
            file_state_from_metadata(&link).is_err(),
            "file_state_from_metadata read through a link"
        );
    }

    #[test]
    fn junction_as_tracked_root_is_skipped_current() {
        let (dir, _tracked, outside, session_dir) = link_layout();
        let root = dir.path().join("rootlink");
        make_dir_link(&root, &outside);
        assert_is_link(&root);

        let manager = make_manager(&session_dir, &root);
        let empty = SnapshotManifest {
            number: 0,
            timestamp: "2025-01-01T00:00:00Z".to_string(),
            parent: None,
            files: HashMap::new(),
            merkle_root: ContentHash::from_bytes([0; 32]),
            links: Vec::new(),
            unreadable: Vec::new(),
        };
        let changes = manager.compute_restore_diff(&empty).expect("diff");
        assert!(
            changes.is_empty(),
            "walk_current walked a link given as tracked root: {changes:?}"
        );
    }

    #[test]
    fn junction_as_tracked_root_is_skipped_atomic_temp() {
        let (dir, _tracked, outside, session_dir) = link_layout();
        let root = dir.path().join("rootlink");
        make_dir_link(&root, &outside);
        assert_is_link(&root);

        let manager = make_manager(&session_dir, &root);
        let temps = manager.collect_atomic_temp_files();
        assert!(
            temps.is_empty(),
            "atomic temp scan walked a link given as tracked root: {temps:?}"
        );
    }

    #[test]
    fn manifest_records_link_entry() {
        let (_dir, tracked, outside, session_dir) = link_layout();
        let link = tracked.join("filelink.txt");
        make_file_link(&link, &outside.join("secret.txt"));

        let mut manager = make_manager(&session_dir, &tracked);
        let manifest = manager.create_baseline().expect("baseline");
        let entry = manifest
            .links
            .iter()
            .find(|l| l.path == link)
            .expect("link recorded in manifest.links");
        assert!(entry.target.is_some(), "symlink target string recorded");
    }

    #[test]
    fn old_manifest_without_links_deserializes() {
        let json = format!(
            r#"{{"number":0,"timestamp":"1","parent":null,"files":{{}},"merkle_root":"{}"}}"#,
            ContentHash::from_bytes([0; 32])
        );
        let parsed: SnapshotManifest = serde_json::from_str(&json).expect("old manifest parses");
        assert!(parsed.links.is_empty());
    }

    #[test]
    fn restore_unlinks_session_created_link() {
        let (_dir, tracked, outside, session_dir) = link_layout();
        let mut manager = make_manager(&session_dir, &tracked);
        let baseline = manager.create_baseline().expect("baseline");

        let file_link = tracked.join("evil-file-link.txt");
        make_file_link(&file_link, &outside.join("secret.txt"));
        let dir_link = tracked.join("evil-dir-link");
        make_dir_link(&dir_link, &outside);

        manager.restore_to(&baseline).expect("restore");

        assert!(
            fs::symlink_metadata(&file_link).is_err(),
            "session-created file link survived restore"
        );
        assert!(
            fs::symlink_metadata(&dir_link).is_err(),
            "session-created directory link survived restore"
        );
        // Only the links are removed; their targets are untouched.
        assert_eq!(
            fs::read(outside.join("secret.txt")).expect("target intact"),
            MARKER
        );
        assert!(outside.join("x.tmp.1.2").exists());
    }

    /// Denies directory listing on `dir` for the current user until dropped.
    struct DenyListing(PathBuf);

    impl DenyListing {
        fn new(dir: &Path) -> Self {
            #[cfg(windows)]
            {
                let user = std::env::var("USERNAME").expect("USERNAME is set");
                let root = std::env::var_os("SystemRoot").expect("SystemRoot is set");
                let icacls = Path::new(&root).join("System32").join("icacls.exe");
                let out = std::process::Command::new(icacls)
                    .arg(dir)
                    .arg("/deny")
                    .arg(format!("{user}:(RD)"))
                    .output()
                    .expect("spawn icacls");
                assert!(
                    out.status.success(),
                    "icacls /deny failed: {}{}",
                    String::from_utf8_lossy(&out.stdout),
                    String::from_utf8_lossy(&out.stderr)
                );
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(dir, fs::Permissions::from_mode(0o000)).expect("chmod 000");
            }
            Self(dir.to_path_buf())
        }
    }

    impl Drop for DenyListing {
        fn drop(&mut self) {
            #[cfg(windows)]
            {
                if let (Ok(user), Some(root)) =
                    (std::env::var("USERNAME"), std::env::var_os("SystemRoot"))
                {
                    let icacls = Path::new(&root).join("System32").join("icacls.exe");
                    let _ = std::process::Command::new(icacls)
                        .arg(&self.0)
                        .arg("/remove:d")
                        .arg(user)
                        .output();
                }
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = fs::set_permissions(&self.0, fs::Permissions::from_mode(0o755));
            }
        }
    }

    /// WR-07: a subtree the baseline could not read is absent from
    /// `manifest.files`; restore must not treat its files as "created during
    /// the session" and delete them once the subtree is readable again.
    #[test]
    fn restore_never_deletes_files_the_baseline_could_not_read() {
        let (dir, tracked) = setup_test_dir();
        let session_dir = dir.path().join("session");
        fs::create_dir_all(&session_dir).expect("session dir");
        let locked = tracked.join("locked");
        fs::create_dir_all(&locked).expect("locked dir");
        let precious = locked.join("precious.txt");
        fs::write(&precious, b"pre-existing user data").expect("precious");

        let mut manager = make_manager(&session_dir, &tracked);
        let baseline = {
            let _deny = DenyListing::new(&locked);
            assert!(
                fs::read_dir(&locked).is_err(),
                "precondition: the directory must be unreadable (running as root?)"
            );
            manager.create_baseline().expect("baseline")
        };
        assert!(
            !baseline.files.contains_key(&precious),
            "precondition: the baseline could not read the file"
        );
        assert!(fs::read_dir(&locked).is_ok(), "access restored");

        let diff = manager.compute_restore_diff(&baseline).expect("diff");
        assert!(
            !diff
                .iter()
                .any(|c| c.path == precious && c.change_type == ChangeType::Deleted),
            "restore preview would delete a file the baseline could not read: {diff:?}"
        );

        let result = manager.restore_to(&baseline);
        assert!(
            precious.exists(),
            "restore deleted a file the baseline could not read (result: {result:?})"
        );
        assert!(
            matches!(&result, Err(NonoError::PartialRestore { .. })),
            "the skipped deletion must be reported, got: {result:?}"
        );
    }

    #[test]
    fn restore_recreates_a_tracked_file_the_session_replaced_with_a_link() {
        // CR-01: a baseline regular file replaced by a link during the session
        // must come back as a regular file with its baseline content. Before the
        // fix the restore wrote the file and the later unlink step deleted it.
        let (_dir, tracked, outside, session_dir) = link_layout();
        let mut manager = make_manager(&session_dir, &tracked);
        let baseline = manager.create_baseline().expect("baseline");

        let file1 = tracked.join("file1.txt");
        fs::remove_file(&file1).expect("remove file1");
        make_file_link(&file1, &outside.join("secret.txt"));
        let file2 = tracked.join("file2.txt");
        fs::remove_file(&file2).expect("remove file2");
        make_dir_link(&file2, &outside);

        let result = manager.restore_to(&baseline);

        for (path, expected) in [
            (&file1, b"hello world".as_slice()),
            (&file2, b"goodbye world".as_slice()),
        ] {
            let meta = fs::symlink_metadata(path);
            assert!(
                meta.is_ok(),
                "{} is missing after restore (restore result: {result:?})",
                path.display()
            );
            let meta = meta.expect("checked above");
            assert!(
                !is_link_or_reparse(&meta) && meta.is_file(),
                "{} is not a regular file after restore (restore result: {result:?})",
                path.display()
            );
            assert_eq!(fs::read(path).expect("read restored"), expected);
        }
        assert!(result.is_ok(), "restore reported failure: {result:?}");
        // The link targets outside the tracked tree are untouched.
        assert_eq!(
            fs::read(outside.join("secret.txt")).expect("target intact"),
            MARKER
        );
        assert!(outside.join("x.tmp.1.2").exists());
    }

    #[test]
    fn restore_never_unlinks_a_tracked_root_that_became_a_link() {
        let (dir, tracked, outside, session_dir) = link_layout();
        // Root is a plain file at baseline time; swap it for a link afterwards.
        let root = dir.path().join("rootfile.txt");
        fs::write(&root, b"root").expect("root file");
        let mut manager = make_manager(&session_dir, &root);
        let baseline = manager.create_baseline().expect("baseline");
        fs::remove_file(&root).expect("remove root");
        make_file_link(&root, &outside.join("secret.txt"));

        manager.restore_to(&baseline).expect("restore");
        assert!(
            fs::symlink_metadata(&root).is_ok(),
            "restore unlinked a tracked root"
        );
        let _ = tracked;
    }

    #[test]
    fn compute_link_diff_reports_link_removed_by_session() {
        let (_dir, tracked, outside, session_dir) = link_layout();
        let link = tracked.join("filelink.txt");
        make_file_link(&link, &outside.join("secret.txt"));

        let mut manager = make_manager(&session_dir, &tracked);
        let baseline = manager.create_baseline().expect("baseline");
        assert!(baseline.links.iter().any(|l| l.path == link));

        fs::remove_file(&link).expect("session deletes link");
        let diff = manager.compute_link_diff(&baseline).expect("link diff");
        assert!(
            diff.removed_by_session.iter().any(|l| l.path == link),
            "deleted link not reported: {diff:?}"
        );
        assert!(diff.added_by_session.is_empty());

        manager.restore_to(&baseline).expect("restore");
        assert!(
            fs::symlink_metadata(&link).is_err(),
            "restore must not recreate a deleted link"
        );
    }

    #[test]
    fn compute_link_diff_reports_link_added_by_session() {
        let (_dir, tracked, outside, session_dir) = link_layout();
        let mut manager = make_manager(&session_dir, &tracked);
        let baseline = manager.create_baseline().expect("baseline");

        let link = tracked.join("added-link.txt");
        make_file_link(&link, &outside.join("secret.txt"));
        let diff = manager.compute_link_diff(&baseline).expect("link diff");
        assert!(
            diff.added_by_session.iter().any(|l| l.path == link),
            "added link not reported: {diff:?}"
        );
    }

    #[test]
    fn restore_does_not_follow_link_when_unlinking() {
        let (_dir, tracked, outside, session_dir) = link_layout();
        let manager = make_manager(&session_dir, &tracked);
        let dir_link = tracked.join("dirlink");
        make_dir_link(&dir_link, &outside);

        // A path whose parent is a link must be refused.
        let err = manager
            .validate_restore_target(&dir_link.join("secret.txt"))
            .expect_err("symlinked parent must be refused");
        assert!(err.to_string().contains("symlinked"), "got: {err}");
    }

    #[test]
    fn restore_target_refuses_a_tracked_root_swapped_for_a_link() {
        let (dir, tracked, outside, session_dir) = link_layout();
        let manager = make_manager(&session_dir, &tracked);
        // The tracked root is replaced by a link to an outside directory.
        let moved = dir.path().join("project-moved");
        fs::rename(&tracked, &moved).expect("move tracked root away");
        make_dir_link(&tracked, &outside);
        assert_is_link(&tracked);

        let err = manager
            .validate_restore_target(&tracked.join("file1.txt"))
            .expect_err("a tracked root that is now a link must be refused");
        assert!(
            err.to_string().contains("symlinked tracked path"),
            "got: {err}"
        );
    }

    #[test]
    fn merkle_root_ignores_links() {
        let (_dir, tracked, outside, session_dir) = link_layout();
        let mut manager = make_manager(&session_dir, &tracked);
        let before = manager.create_baseline().expect("baseline");

        let link = tracked.join("filelink.txt");
        make_file_link(&link, &outside.join("secret.txt"));
        let session2 = session_dir.join("s2");
        fs::create_dir_all(&session2).expect("s2");
        let mut manager2 = make_manager(&session2, &tracked);
        let after = manager2.create_baseline().expect("baseline 2");

        assert!(after.links.iter().any(|l| l.path == link), "link recorded");
        assert_eq!(
            before.merkle_root, after.merkle_root,
            "links must not contribute to the content Merkle root"
        );
    }
}
