//! Post-exit interactive review/restore UI for the rollback system
//!
//! Presents the user with a summary of changes made during the session
//! and offers to restore to the initial state.

use crate::theme;
use colored::Colorize;
use nono::undo::{Change, ChangeType, LinkDiff, SnapshotManager, SnapshotManifest};
use nono::Result;
use std::io::{BufRead, IsTerminal, Write};

/// Run the post-exit rollback review UI.
///
/// Shows a change summary and prompts the user to restore or exit.
/// Returns `true` if the user chose to restore.
pub fn review_and_restore(
    manager: &SnapshotManager,
    baseline: &SnapshotManifest,
    changes: &[Change],
) -> Result<bool> {
    let t = theme::current();
    let stdin = std::io::stdin();
    if !stdin.is_terminal() {
        return Ok(false);
    }

    print_change_details(changes);

    eprint!(
        "{} {}",
        theme::fg("nono", t.brand).bold(),
        theme::fg("Restore to initial state? [y/N]: ", t.text)
    );
    std::io::stderr().flush().ok();

    let mut input = String::new();
    stdin
        .lock()
        .read_line(&mut input)
        .map_err(nono::NonoError::Io)?;

    let answer = input.trim().to_lowercase();
    if answer == "y" || answer == "yes" {
        eprintln!(
            "{} {}",
            theme::fg("nono", t.brand).bold(),
            theme::fg("Restoring...", t.text)
        );

        let link_diff = manager.compute_link_diff(baseline)?;
        let applied = manager.restore_to(baseline)?;
        print_link_restore_summary(&link_diff);

        eprintln!(
            "{} Restored {} files.",
            theme::fg("nono", t.brand).bold(),
            applied.len()
        );
        Ok(true)
    } else {
        eprintln!(
            "{} {}",
            theme::fg("nono", t.brand).bold(),
            theme::fg("Exiting without restoring.", t.subtext)
        );
        Ok(false)
    }
}

/// Build the single aggregate line for links the session removed that restore
/// does not recreate. `None` when there is nothing to report.
pub(crate) fn format_link_restore_summary(diff: &LinkDiff) -> Option<String> {
    let n = diff.removed_by_session.len();
    if n == 0 {
        return None;
    }
    Some(format!(
        "{n} link(s) removed during the session were not restored (restore never recreates links)"
    ))
}

/// Print the aggregate link summary (one stderr line, no per-link warning).
pub(crate) fn print_link_restore_summary(diff: &LinkDiff) {
    for link in &diff.removed_by_session {
        tracing::debug!(path = %link.path.display(), "link removed by session, not restored");
    }
    if let Some(line) = format_link_restore_summary(diff) {
        let t = theme::current();
        eprintln!(
            "{} {}",
            theme::fg("nono", t.brand).bold(),
            theme::fg(&line, t.subtext)
        );
    }
}

/// Print details of each change
fn print_change_details(changes: &[Change]) {
    let t = theme::current();
    eprintln!(
        "{} {}",
        theme::fg("nono", t.brand).bold(),
        theme::fg("Changes:", t.text).bold()
    );

    for change in changes {
        let symbol = match change.change_type {
            ChangeType::Created => theme::fg("+", t.green),
            ChangeType::Modified => theme::fg("~", t.yellow),
            ChangeType::Deleted => theme::fg("-", t.red),
            ChangeType::PermissionsChanged => theme::fg("p", t.subtext),
        };

        let label = match change.change_type {
            ChangeType::Created => "created",
            ChangeType::Modified => "modified",
            ChangeType::Deleted => "deleted",
            ChangeType::PermissionsChanged => "permissions",
        };

        let size_info = change
            .size_delta
            .map(|delta| match delta.cmp(&0) {
                std::cmp::Ordering::Greater => format!(" (+{delta} bytes)"),
                std::cmp::Ordering::Less => format!(" ({delta} bytes)"),
                std::cmp::Ordering::Equal => String::new(),
            })
            .unwrap_or_default();

        eprintln!(
            "  {} {} ({}){}",
            symbol,
            change.path.display(),
            theme::fg(label, t.subtext),
            theme::fg(&size_info, t.overlay)
        );
    }
    eprintln!();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn link_entry(name: &str) -> nono::undo::LinkEntry {
        nono::undo::LinkEntry {
            path: std::path::PathBuf::from(name),
            target: Some("t".to_string()),
        }
    }

    #[test]
    fn format_link_restore_summary() {
        assert_eq!(
            super::format_link_restore_summary(&LinkDiff::default()),
            None
        );

        let diff = LinkDiff {
            added_by_session: vec![link_entry("added")],
            removed_by_session: vec![link_entry("a"), link_entry("b")],
        };
        let line = super::format_link_restore_summary(&diff).expect("summary line");
        assert!(line.contains('2'), "line must carry the count: {line}");
        assert!(line.contains("not restored"), "line: {line}");
        assert!(!line.contains('\n'), "single line: {line}");
    }
}
