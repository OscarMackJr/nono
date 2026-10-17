//! Rollback preflight: detect large unexcluded directories before baseline creation.
//!
//! Detection uses two strategies:
//! 1. **Name-based** — immediate children matching known heavy names (.git, target, etc.)
//! 2. **Size-based** — any immediate-child directory exceeding 10,000 files
//!
//! After detection, a bounded walk estimates total scope for the notice message.
//!
//! The preflight is advisory. The library walk budget (Layer 2) provides the hard
//! enforcement at walk time.

use nono::undo::{is_link_or_reparse, ExclusionFilter};
use std::path::PathBuf;
use std::time::{Duration, Instant};
use walkdir::WalkDir;

/// Well-known directory names that are typically very large and fully regenerable.
const KNOWN_HEAVY_DIRS: &[(&str, &str)] = &[
    (".git", "VCS internals"),
    ("target", "build artifacts"),
    ("node_modules", "dependencies"),
    ("__pycache__", "Python bytecode cache"),
    (".venv", "Python virtual environment"),
    (".tox", "tox environments"),
    ("dist", "distribution artifacts"),
    ("build", "build output"),
    (".next", "Next.js build"),
    (".nuxt", "Nuxt.js build"),
    (".gradle", "Gradle cache"),
    (".cache", "cache directory"),
];

/// File count threshold for size-based auto-exclusion of unknown directories.
const SIZE_THRESHOLD: usize = 10_000;

/// Maximum wall-clock time to spend counting files in a single directory.
const SIZE_CHECK_TIME_CAP: Duration = Duration::from_secs(1);

/// Maximum total wall-clock time for all size-based directory checks combined.
/// Prevents unbounded latency when a project has many immediate subdirectories.
const SIZE_CHECK_TOTAL_CAP: Duration = Duration::from_secs(5);

/// Maximum entries to visit during bounded walk (Phase 2).
const PROBE_ENTRY_CAP: usize = 5_000;

/// Maximum wall-clock time for bounded walk (Phase 2).
const PROBE_TIME_CAP: Duration = Duration::from_secs(2);

/// Result of the preflight scan.
pub(crate) struct PreflightResult {
    /// Heavy directories found that are NOT covered by the exclusion filter.
    pub heavy_dirs: Vec<HeavyDir>,
    /// Lower-bound file count from bounded walk (only populated if heavy dirs found).
    pub probe_file_count: usize,
    /// Whether the probe was capped before completion.
    pub probe_capped: bool,
    /// Wall-clock time of the probe.
    pub probe_duration: Duration,
}

/// A detected heavy directory.
pub(crate) struct HeavyDir {
    /// Full path to the directory.
    pub path: PathBuf,
    /// Directory name (e.g. "target").
    pub name: String,
    /// Human-readable description (e.g. "build artifacts").
    pub description: String,
}

impl PreflightResult {
    /// Whether this result warrants a warning or prompt.
    pub fn needs_warning(&self) -> bool {
        !self.heavy_dirs.is_empty()
    }
}

/// Run the preflight scan on tracked paths against the exclusion filter.
///
/// Phase 1 checks immediate children for known heavy directory names that are
/// not already excluded. If none are found, returns early with an empty result.
/// Phase 2 performs a bounded walk to estimate total file count.
///
/// `extra_skip_dirs` are user-supplied names treated like built-in heavy dirs.
pub(crate) fn run_preflight(
    tracked_paths: &[PathBuf],
    exclusion: &ExclusionFilter,
    extra_skip_dirs: &[String],
) -> PreflightResult {
    // Phase 1: sentinel check
    let heavy_dirs = detect_heavy_dirs(tracked_paths, exclusion, extra_skip_dirs);

    if heavy_dirs.is_empty() {
        return PreflightResult {
            heavy_dirs,
            probe_file_count: 0,
            probe_capped: false,
            probe_duration: Duration::ZERO,
        };
    }

    // Phase 2: bounded walk to estimate scope
    let start = Instant::now();
    let mut file_count: usize = 0;
    let mut capped = false;

    'outer: for tracked in tracked_paths {
        // Same rule as the snapshot walker: a missing or link root counts as
        // zero, links inside are never counted or descended.
        for _entry in regular_files(tracked, exclusion) {
            file_count = file_count.saturating_add(1);

            if file_count >= PROBE_ENTRY_CAP || start.elapsed() >= PROBE_TIME_CAP {
                capped = true;
                break 'outer;
            }
        }
    }

    PreflightResult {
        heavy_dirs,
        probe_file_count: file_count,
        probe_capped: capped,
        probe_duration: start.elapsed(),
    }
}

/// Phase 1: check immediate children of tracked dirs for known heavy names
/// and size-based detection of unknown large directories.
fn detect_heavy_dirs(
    tracked_paths: &[PathBuf],
    exclusion: &ExclusionFilter,
    extra_skip_dirs: &[String],
) -> Vec<HeavyDir> {
    let mut found = Vec::new();
    let mut size_check_candidates = Vec::new();

    for tracked in tracked_paths {
        // Root must be a real directory: missing, file and link roots are skipped
        // (a link root is never read through).
        match std::fs::symlink_metadata(tracked) {
            Ok(meta) if meta.is_dir() && !is_link_or_reparse(&meta) => {}
            _ => continue,
        }

        let entries = match std::fs::read_dir(tracked) {
            Ok(e) => e,
            Err(_) => continue,
        };

        for entry in entries.filter_map(|e| e.ok()) {
            let path = entry.path();
            // lstat-class metadata: a link or reparse candidate is skipped.
            match entry.metadata() {
                Ok(meta) if meta.is_dir() && !is_link_or_reparse(&meta) => {}
                _ => continue,
            }

            let Some(name_str) = path
                .file_name()
                .and_then(|n| n.to_str())
                .map(|s| s.to_string())
            else {
                continue;
            };

            // Skip already-excluded directories
            if exclusion.is_excluded(&path) {
                continue;
            }

            // Check if this is a known heavy directory by name
            if let Some((_, description)) = KNOWN_HEAVY_DIRS.iter().find(|(n, _)| *n == name_str) {
                found.push(HeavyDir {
                    path,
                    name: name_str,
                    description: (*description).to_string(),
                });
            } else if extra_skip_dirs.iter().any(|dir| dir == &name_str) {
                found.push(HeavyDir {
                    path,
                    name: name_str,
                    description: "user-defined skip directory".to_string(),
                });
            } else {
                // Not a known name — candidate for size-based check
                size_check_candidates.push((path, name_str));
            }
        }
    }

    // Size-based detection: bounded walk of unknown directories.
    // Global time cap prevents unbounded latency on projects with many subdirs.
    let size_check_start = Instant::now();
    for (path, name_str) in size_check_candidates {
        if size_check_start.elapsed() >= SIZE_CHECK_TOTAL_CAP {
            break;
        }
        if exceeds_file_threshold(&path, exclusion) {
            found.push(HeavyDir {
                path,
                name: name_str,
                description: format!("large directory (>{SIZE_THRESHOLD} files)"),
            });
        }
    }

    // Deduplicate by name (multiple tracked paths could contain same dir name)
    found.sort_by(|a, b| a.name.cmp(&b.name));
    found.dedup_by(|a, b| a.name == b.name);
    found
}

/// Check if a directory exceeds the file count threshold via bounded walk.
/// Returns true if the directory contains more than `SIZE_THRESHOLD` files,
/// or if the time cap is hit before counting completes (assumes large).
///
/// Applies the exclusion filter to skip already-excluded subtrees, ensuring
/// the count reflects the effective snapshot scope.
fn exceeds_file_threshold(path: &std::path::Path, exclusion: &ExclusionFilter) -> bool {
    let start = Instant::now();
    let count = count_files(path, exclusion, SIZE_THRESHOLD, SIZE_CHECK_TIME_CAP);
    if count > SIZE_THRESHOLD {
        return true;
    }
    if start.elapsed() >= SIZE_CHECK_TIME_CAP {
        // Time cap hit before we finished counting — treat as large
        return count > SIZE_THRESHOLD / 2;
    }
    false
}

/// Count regular files under `path`, stopping once the count exceeds `limit`
/// or `time_cap` elapses.
fn count_files(
    path: &std::path::Path,
    exclusion: &ExclusionFilter,
    limit: usize,
    time_cap: Duration,
) -> usize {
    let start = Instant::now();
    let mut count: usize = 0;

    for _entry in regular_files(path, exclusion) {
        count = count.saturating_add(1);
        if count > limit || start.elapsed() >= time_cap {
            break;
        }
    }

    count
}

/// True when the entry is a symlink, junction or other reparse point, judged
/// from lstat-class metadata. Fails closed: unreadable metadata counts as a link.
fn entry_is_link(entry: &walkdir::DirEntry) -> bool {
    entry
        .metadata()
        .map(|m| is_link_or_reparse(&m))
        .unwrap_or(true)
}

/// Iterate the regular files under `root` using the snapshot walker's link
/// rule (`nono::undo::is_link_or_reparse`): a missing or link root yields
/// nothing, a regular-file root yields itself, and links inside are neither
/// yielded nor descended.
fn regular_files<'a>(
    root: &std::path::Path,
    exclusion: &'a ExclusionFilter,
) -> impl Iterator<Item = walkdir::DirEntry> + 'a {
    let root_ok = std::fs::symlink_metadata(root)
        .map(|m| !is_link_or_reparse(&m))
        .unwrap_or(false);
    root_ok
        .then(|| {
            WalkDir::new(root)
                .follow_links(false)
                .into_iter()
                .filter_entry(move |e| !entry_is_link(e) && !exclusion.is_excluded(e.path()))
                .filter_map(|e| e.ok())
                .filter(|e| e.file_type().is_file())
        })
        .into_iter()
        .flatten()
}

/// Print a one-line auto-exclude notice to stderr.
///
/// This is the default behavior: auto-exclude heavy dirs and transparently
/// tell the user what happened. No prompt, no blocking.
///
/// `excluded` contains only the dirs that were actually auto-excluded (after
/// `--rollback-include` filtering). `result` provides the probe metrics.
pub(crate) fn print_auto_exclude_notice(excluded: &[&HeavyDir], result: &PreflightResult) {
    let names: Vec<String> = excluded
        .iter()
        .map(|d| format!("{} ({})", d.path.display(), d.description))
        .collect();
    let file_info = if result.probe_capped {
        format!(">{} files", result.probe_file_count)
    } else {
        format!("~{} files", result.probe_file_count)
    };
    eprintln!(
        "  [nono] Rollback: auto-excluded {} [{}] in {:.1}s. \
         Use --rollback-include <name> or --rollback-all to include.",
        names.join(", "),
        file_info,
        result.probe_duration.as_secs_f64(),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use nono::undo::ExclusionConfig;

    fn make_filter(patterns: Vec<&str>) -> ExclusionFilter {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let config = ExclusionConfig {
            use_gitignore: false,
            exclude_patterns: patterns.into_iter().map(String::from).collect(),
            exclude_globs: Vec::new(),
            force_include: Vec::new(),
        };
        ExclusionFilter::new(config, dir.path()).expect("filter")
    }

    #[test]
    fn preflight_result_fields() {
        let result = PreflightResult {
            heavy_dirs: vec![
                HeavyDir {
                    path: PathBuf::from("/a/target"),
                    name: "target".to_string(),
                    description: "build artifacts".to_string(),
                },
                HeavyDir {
                    path: PathBuf::from("/a/node_modules"),
                    name: "node_modules".to_string(),
                    description: "dependencies".to_string(),
                },
            ],
            probe_file_count: 5000,
            probe_capped: true,
            probe_duration: Duration::from_millis(800),
        };

        let names: Vec<&str> = result.heavy_dirs.iter().map(|d| d.name.as_str()).collect();
        assert_eq!(names, vec!["target", "node_modules"]);
        assert!(result.needs_warning());
        assert_eq!(result.probe_file_count, 5000);
        assert!(result.probe_capped);
        assert_eq!(result.probe_duration, Duration::from_millis(800));
    }

    #[test]
    fn empty_result_does_not_need_warning() {
        let result = PreflightResult {
            heavy_dirs: vec![],
            probe_file_count: 0,
            probe_capped: false,
            probe_duration: Duration::ZERO,
        };

        assert!(!result.needs_warning());
        assert_eq!(result.probe_file_count, 0);
        assert!(!result.probe_capped);
    }

    #[test]
    fn heavy_dir_fields_accessible() {
        let hd = HeavyDir {
            path: PathBuf::from("/project/target"),
            name: "target".to_string(),
            description: "build artifacts".to_string(),
        };
        assert_eq!(hd.path, PathBuf::from("/project/target"));
        assert_eq!(hd.description, "build artifacts");
    }

    #[test]
    fn detect_heavy_dirs_finds_known_names() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let tracked = dir.path().join("project");
        std::fs::create_dir_all(tracked.join("target")).expect("create target");
        std::fs::create_dir_all(tracked.join("node_modules")).expect("create node_modules");
        std::fs::create_dir_all(tracked.join("src")).expect("create src");

        let filter = make_filter(vec![]);
        let heavy = detect_heavy_dirs(&[tracked], &filter, &[]);

        let names: Vec<&str> = heavy.iter().map(|d| d.name.as_str()).collect();
        assert!(names.contains(&"target"), "Should detect target/");
        assert!(
            names.contains(&"node_modules"),
            "Should detect node_modules/"
        );
        assert!(!names.contains(&"src"), "src/ is not a known heavy dir");
    }

    #[test]
    fn detect_heavy_dirs_skips_already_excluded() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let tracked = dir.path().join("project");
        std::fs::create_dir_all(tracked.join("target")).expect("create target");
        std::fs::create_dir_all(tracked.join("node_modules")).expect("create node_modules");

        // Pre-exclude target
        let filter = make_filter(vec!["target"]);
        let heavy = detect_heavy_dirs(&[tracked], &filter, &[]);

        let names: Vec<&str> = heavy.iter().map(|d| d.name.as_str()).collect();
        assert!(
            !names.contains(&"target"),
            "Already-excluded target should not appear"
        );
        assert!(
            names.contains(&"node_modules"),
            "node_modules should appear"
        );
    }

    #[test]
    fn preflight_empty_tracked_dir_no_warning() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let tracked = dir.path().join("empty_project");
        std::fs::create_dir_all(&tracked).expect("create empty dir");

        let filter = make_filter(vec![]);
        let result = run_preflight(&[tracked], &filter, &[]);

        assert!(!result.needs_warning());
    }

    #[test]
    fn preflight_nonexistent_path_no_warning() {
        let filter = make_filter(vec![]);
        let result = run_preflight(&[PathBuf::from("/nonexistent/path/xyz")], &filter, &[]);

        assert!(!result.needs_warning());
        assert_eq!(result.probe_file_count, 0);
    }

    // ---- Phase 123 INTEG-03 (D-10): preflight agrees with the snapshot link rule ----

    use crate::test_links::{assert_is_link, make_dir_link, make_file_link};

    /// Build `<root>/project` with `node_modules/{a,b,c}.txt` (3 regular files;
    /// the heavy-name sentinel also makes `run_preflight` reach its file-count
    /// path) plus an outside dir holding 4 files.
    fn link_tree() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let tracked = dir.path().join("project");
        std::fs::create_dir_all(tracked.join("node_modules")).expect("node_modules");
        for n in ["a.txt", "b.txt", "c.txt"] {
            std::fs::write(tracked.join("node_modules").join(n), b"x").expect("write");
        }
        let outside = dir.path().join("outside");
        std::fs::create_dir_all(&outside).expect("outside");
        for n in ["o1", "o2", "o3", "o4"] {
            std::fs::write(outside.join(n), b"secret").expect("write outside");
        }
        (dir, tracked, outside)
    }

    #[test]
    fn heavy_dirs_ignores_linked_child() {
        let (_dir, tracked, outside) = link_tree();
        // `dist` is a known heavy name but is a link to an outside directory.
        let linked = tracked.join("dist");
        make_dir_link(&linked, &outside);
        assert_is_link(&linked);

        let filter = make_filter(vec![]);
        let heavy = detect_heavy_dirs(&[tracked], &filter, &[]);
        let names: Vec<&str> = heavy.iter().map(|d| d.name.as_str()).collect();
        assert!(names.contains(&"node_modules"), "control: real heavy dir");
        assert!(
            !names.contains(&"dist"),
            "a linked child must not be reported as a heavy dir: {names:?}"
        );
    }

    #[test]
    fn file_threshold_ignores_links() {
        let (_dir, tracked, outside) = link_tree();
        let file_link = tracked.join("filelink.txt");
        make_file_link(&file_link, &outside.join("o1"));
        let dir_link = tracked.join("dirlink");
        make_dir_link(&dir_link, &outside);
        // A link back to the root: a cycle if followed.
        let cycle = tracked.join("cycle");
        make_dir_link(&cycle, &tracked);
        for l in [&file_link, &dir_link, &cycle] {
            assert_is_link(l);
        }

        let filter = make_filter(vec![]);
        let n = count_files(&tracked, &filter, usize::MAX, Duration::from_secs(10));
        assert_eq!(n, 3, "only the 3 regular files may be counted");
    }

    #[test]
    fn tracked_root_link_counts_zero() {
        let (dir, tracked, outside) = link_tree();
        let filter = make_filter(vec![]);

        // Control: the real root counts its files.
        let control = run_preflight(std::slice::from_ref(&tracked), &filter, &[]);
        assert!(control.probe_file_count > 0, "control must count files");

        // A link whose target holds a heavy dir with files.
        std::fs::create_dir_all(outside.join("node_modules")).expect("outside nm");
        std::fs::write(outside.join("node_modules").join("z"), b"z").expect("write");
        let root_link = dir.path().join("rootlink");
        make_dir_link(&root_link, &outside);
        assert_is_link(&root_link);

        let result = run_preflight(&[root_link], &filter, &[]);
        assert_eq!(
            result.probe_file_count, 0,
            "a link given as the tracked root counts as zero"
        );
    }

    #[test]
    fn heavy_dirs_ignores_link_root() {
        let (dir, _tracked, outside) = link_tree();
        // The link target holds a known heavy dir; the link root must not be read.
        std::fs::create_dir_all(outside.join("node_modules")).expect("outside nm");
        std::fs::write(outside.join("node_modules").join("z"), b"z").expect("write");
        let root_link = dir.path().join("rootlink");
        make_dir_link(&root_link, &outside);
        assert_is_link(&root_link);

        let filter = make_filter(vec![]);
        let heavy = detect_heavy_dirs(&[root_link], &filter, &[]);
        assert!(
            heavy.is_empty(),
            "a link given as the tracked root was read: {:?}",
            heavy.iter().map(|d| d.name.as_str()).collect::<Vec<_>>()
        );
    }

    #[test]
    fn phase2_count_skips_link_root_among_tracked_roots() {
        // Phase 2 only runs when some root has a heavy dir; a second tracked
        // root that is a link must still count as zero (not be walked).
        let (dir, tracked, outside) = link_tree();
        let filter = make_filter(vec![]);
        let control = run_preflight(std::slice::from_ref(&tracked), &filter, &[]);
        assert!(control.probe_file_count > 0, "control must count files");

        let root_link = dir.path().join("rootlink");
        make_dir_link(&root_link, &outside);
        assert_is_link(&root_link);

        let result = run_preflight(&[tracked, root_link], &filter, &[]);
        assert_eq!(
            result.probe_file_count, control.probe_file_count,
            "a link root among the tracked roots must add nothing to the count"
        );
    }

    #[test]
    fn preflight_count_matches_snapshot_manifest() {
        use nono::undo::{SnapshotManager, WalkBudget};
        let (dir, tracked, outside) = link_tree();
        let file_link = tracked.join("filelink.txt");
        make_file_link(&file_link, &outside.join("o1"));
        let dir_link = tracked.join("dirlink");
        make_dir_link(&dir_link, &outside);
        assert_is_link(&file_link);
        assert_is_link(&dir_link);

        let filter = make_filter(vec![]);
        let result = run_preflight(std::slice::from_ref(&tracked), &filter, &[]);
        assert!(result.needs_warning(), "node_modules triggers the probe");

        let session_dir = dir.path().join("session");
        std::fs::create_dir_all(&session_dir).expect("session dir");
        let mut manager = SnapshotManager::new(
            session_dir,
            vec![tracked.clone()],
            make_filter(vec![]),
            WalkBudget::default(),
        )
        .expect("manager");
        let manifest = manager.create_baseline().expect("baseline");

        assert_eq!(
            manifest.files.len(),
            3,
            "snapshot captures regular files only"
        );
        assert_eq!(
            result.probe_file_count,
            manifest.files.len(),
            "preflight and snapshot walker must apply the same link rule"
        );
    }
}
