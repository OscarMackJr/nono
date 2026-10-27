//! `nono receipt list | show | verify` (D-10) — the read side of the
//! per-session enforcement receipt sink built by Plan 118-05 (`nono.exe` /
//! `nono-agentd.exe`, `receipt_sink.rs`) and Plan 118-06
//! (`nono-shell-broker.exe`, its own hand-rolled writer).
//!
//! # Cross-platform command surface, Windows-only data (D-18)
//!
//! This module (and `crate::cli::ReceiptCommands`/`ReceiptArgs`/etc.) is
//! reachable and compiles on every target — mirroring the identical
//! `AuditCommands` precedent (D-10). The receipt SINK itself
//! (`crate::receipt_sink`) is Windows-only (gated at its `mod` declaration
//! in `main.rs`), so every function in this file that would need to touch
//! it is split into a `#[cfg(target_os = "windows")]` real implementation
//! and a `#[cfg(not(target_os = "windows"))]` counterpart that behaves
//! exactly as D-18 describes: "the underlying data is empty/absent on
//! non-Windows." `list` reports zero receipts; `show`/`verify` report "no
//! receipt segment found" — the SAME error path a real Windows host takes
//! for a session id that was never written, just reached by a different
//! route. No behavior is invented for non-Windows; nothing here ever
//! constructs an `EnforcementReceipt` off this platform.
//!
//! # ONE deserializer reads BOTH writers' output
//!
//! `receipt_sink::ReceiptRecord` (nono.exe/nono-agentd.exe) and the
//! broker's hand-rolled `BrokerReceiptRecord` (118-06) are field-for-field
//! identical on the wire: `sequence`/`prev_head`/`leaf_hash`/`chain_head`/
//! `receipt`, same types, same serde names — confirmed by 118-06's own
//! SUMMARY. [`ReceiptRecord`] below is this module's OWN copy of that
//! shape (the two writer-side structs are private to their own crates/
//! modules and cannot be imported directly), and it is the one and only
//! parser this file uses for every segment, from either writer.
//!
//! # D-15: two independent segment files per broker-arm session
//!
//! A broker-arm launch produces TWO receipts, correlated by session id but
//! written by two different processes into two differently-NAMED files in
//! the SAME sink directory: `<session_id>.jsonl` (`nono.exe`'s own
//! `EntryPath::DirectCli` receipt for `broker.exe` itself) and
//! `<session_id>.broker.jsonl` (`nono-shell-broker.exe`'s own
//! `EntryPath::Broker` receipt for the real confined grandchild). The two
//! never collide on one file (see `nono-shell-broker`'s
//! `BrokerReceiptWriter::new` doc), so `show`/`verify` on a session id look
//! for BOTH names and treat each as an independently verifiable segment —
//! D-15's own words: "no cross-process lock ... each segment verifies
//! independently."
//!
//! # D-25: keyless — tamper-evident only, never an authorship claim
//!
//! [`cmd_verify`]'s recompute-and-compare proves "nobody edited this
//! without leaving a hash mismatch." It does NOT prove, and this module
//! never states or implies, "only the key holder/an authorized party could
//! have produced this receipt" — the chain is keyless SHA-256
//! (`crates/nono/src/receipt_chain.rs`), and the sink's ACL (D-08), not the
//! hash, is what bounds who could have written it. Every human-readable
//! and JSON verify-result string in this file is worded to that exact,
//! narrower claim (T-118-28).
//!
//! # Plan 126.1-62 (R5-B-WR-03): provenance and expected segments (Windows)
//!
//! A segment's name proves nothing (any local user may add a file to the
//! sink), so on Windows verify also checks, through the handle it reads the
//! bytes from, that each segment is the protected chain-file shape, that the
//! broker segment has the primary's writer, and that the session's segments
//! are exactly the ones its own launch arm produces: a broker segment is
//! expected only when the last primary record is `Ran` through the broker,
//! and an expected one that is absent fails. Pre-plan-45 segments get a
//! distinct LEGACY verdict. This checks the file's owner/DACL and the
//! session's writer, not an identity outside the sink.

use crate::cli::{
    ReceiptArgs, ReceiptCommands, ReceiptListArgs, ReceiptShowArgs, ReceiptVerifyArgs,
};
use crate::theme;
use colored::Colorize;
use nono::undo::ContentHash;
use nono::{
    hash_receipt_chain, hash_receipt_event, EnforcementReceipt, LayerAttestationStatus, NonoError,
    Result,
};
#[cfg(target_os = "windows")]
use nono::{SessionOutcome, TokenArm};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Prefix used for all receipt command output — matches
/// `audit_commands.rs::prefix`'s shape exactly.
fn prefix() -> colored::ColoredString {
    let t = theme::current();
    theme::fg("nono", t.brand).bold()
}

/// One JSONL line's envelope. See this module's doc for why this ONE
/// struct reads both writers' on-disk output.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct ReceiptRecord {
    sequence: u64,
    prev_head: Option<ContentHash>,
    leaf_hash: ContentHash,
    chain_head: ContentHash,
    receipt: EnforcementReceipt,
}

/// Which of the two D-15 segment-file naming conventions a [`SegmentFile`]
/// was discovered under.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum SegmentKind {
    /// `<session_id>.jsonl` — `nono.exe`/`nono-agentd.exe` (`receipt_sink.rs`).
    Primary,
    /// `<session_id>.broker.jsonl` — `nono-shell-broker.exe`'s own writer.
    Broker,
}

impl SegmentKind {
    fn label(self) -> &'static str {
        match self {
            SegmentKind::Primary => "primary",
            SegmentKind::Broker => "broker",
        }
    }
}

/// One discovered segment file: which session it belongs to, which writer
/// convention named it, and its path.
#[derive(Debug, Clone)]
struct SegmentFile {
    session_id: String,
    kind: SegmentKind,
    path: PathBuf,
}

/// Dispatch to the appropriate receipt subcommand — mirrors
/// `audit_commands.rs::run_audit`'s structure exactly (D-10).
pub fn run_receipt(args: ReceiptArgs) -> Result<()> {
    match args.command {
        ReceiptCommands::List(args) => cmd_list(args),
        ReceiptCommands::Show(args) => cmd_show(args),
        ReceiptCommands::Verify(args) => cmd_verify(args),
    }
}

// ---------------------------------------------------------------------------
// Platform seam (D-18): ONE real implementation on Windows, a sentinel path
// everywhere else so the SAME downstream "no segments found" code path
// handles both — see this module's doc.
// ---------------------------------------------------------------------------

// Phase 118 review CR-04: `receipt_sink::resolve_sink_dir` is now fallible
// (a redirected/untrustworthy `%PROGRAMDATA%` is rejected, fail-closed) — the
// non-Windows sentinel below is widened to match so both arms of this D-18
// seam keep returning the SAME `Result<PathBuf>` shape and every downstream
// call site (`cmd_list`/`cmd_show`/`cmd_verify`) handles both platforms with
// one `?`.
#[cfg(target_os = "windows")]
fn sink_dir() -> Result<PathBuf> {
    crate::receipt_sink::resolve_sink_dir()
}

/// No receipt sink exists on this platform (D-18): Linux Landlock and
/// macOS Seatbelt have no layer registry to attest, so nothing in this
/// crate ever constructs an [`EnforcementReceipt`] here. Resolves to a path
/// that structurally cannot exist (never the current directory, never a
/// real filesystem location a `nono receipt` invocation could accidentally
/// read), so `discover_segments`/`segments_for_session` degrade uniformly
/// to "found nothing" via the same `NotFound` path a real, empty Windows
/// sink directory would take. Always `Ok` — there is no real resolution to
/// fail on this platform.
#[cfg(not(target_os = "windows"))]
fn sink_dir() -> Result<PathBuf> {
    Ok(PathBuf::from(
        "/nono-receipts-unsupported-on-this-platform/D-18",
    ))
}

/// A one-line reminder that receipts are Windows-only (D-18), printed once
/// per invocation on non-Windows so an operator does not read an ordinary
/// "session not found" as "receipts might exist here, I just picked the
/// wrong id." A no-op on Windows.
#[cfg(not(target_os = "windows"))]
fn note_non_windows_platform() {
    eprintln!(
        "{} note: enforcement receipts are Windows-only (D-18) — no receipt sink exists on \
         this platform.",
        prefix()
    );
}

#[cfg(target_os = "windows")]
fn note_non_windows_platform() {}

/// Validate `session_id` is filename-safe (reuses
/// `receipt_sink::validate_session_id_for_filename`'s exact rule, D-05/
/// CLAUDE.md path security) and resolve it to `<sink_dir>/<session_id>.jsonl`
/// — the "primary" segment name. Windows-only because
/// `receipt_sink::session_file_path` lives in the Windows-gated
/// `receipt_sink` module; the non-Windows arm applies the identical
/// character-class check locally (duplicated, not reused, since the module
/// it would borrow from does not exist in this compilation) so a malformed
/// `session_id` is rejected identically on every platform.
#[cfg(target_os = "windows")]
fn validated_primary_path(session_id: &str, dir: &Path) -> Result<PathBuf> {
    crate::receipt_sink::session_file_path(session_id, dir)
}

#[cfg(not(target_os = "windows"))]
fn validated_primary_path(session_id: &str, dir: &Path) -> Result<PathBuf> {
    validate_session_id_shape(session_id)?;
    Ok(dir.join(format!("{session_id}.jsonl")))
}

/// Non-Windows-only mirror of `receipt_sink::validate_session_id_for_filename`
/// — see [`validated_primary_path`]'s doc for why this is a deliberate,
/// small duplication rather than a cross-platform shared call.
#[cfg(not(target_os = "windows"))]
fn validate_session_id_shape(session_id: &str) -> Result<()> {
    if session_id.is_empty()
        || !session_id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err(NonoError::Snapshot(format!(
            "receipt: session_id is not safe for use as a filename: {session_id:?}"
        )));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Segment discovery
// ---------------------------------------------------------------------------

/// Enumerate every `*.jsonl` file directly under `dir`, classifying each by
/// [`SegmentKind`] from its filename suffix. A missing directory (no
/// receipt has ever been written yet, or D-18's non-Windows sentinel path)
/// is NOT an error — it yields zero segments, matching
/// `audit_commands::cmd_list`'s "no sessions found" precedent.
fn discover_segments(dir: &Path) -> Result<Vec<SegmentFile>> {
    let mut out = Vec::new();
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(out),
        Err(e) => {
            return Err(NonoError::Snapshot(format!(
                "receipt: failed to read sink directory {}: {e}",
                dir.display()
            )))
        }
    };
    for entry in entries {
        let entry = entry.map_err(|e| {
            NonoError::Snapshot(format!(
                "receipt: failed to enumerate sink directory {}: {e}",
                dir.display()
            ))
        })?;
        let path = entry.path();
        #[cfg(not(target_os = "windows"))]
        if !path.is_file() {
            continue;
        }
        // Plan 126.1-90 (R7-B-IN-04): the no-follow probe verify uses; a
        // link or directory under a segment name is listed (as FOREIGN by
        // its row), never followed.
        #[cfg(target_os = "windows")]
        if probe_segment_path(dir, &path).is_none() {
            continue;
        }
        let Some(file_name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if let Some(session_id) = file_name.strip_suffix(".broker.jsonl") {
            out.push(SegmentFile {
                session_id: session_id.to_string(),
                kind: SegmentKind::Broker,
                path: path.clone(),
            });
        } else if let Some(session_id) = file_name.strip_suffix(".jsonl") {
            out.push(SegmentFile {
                session_id: session_id.to_string(),
                kind: SegmentKind::Primary,
                path: path.clone(),
            });
        }
    }
    Ok(out)
}

/// Resolve both possible D-15 segment paths for `session_id` (validating it
/// is filename-safe first) and return the ones that actually exist as
/// files — zero, one, or two.
///
/// Off Windows only (and its cross-platform test): `Path::is_file` follows a
/// link, so the Windows commands use the no-follow probe
/// (`probe_session_segments`, plan 126.1-90).
#[cfg(any(not(target_os = "windows"), test))]
fn segments_for_session(dir: &Path, session_id: &str) -> Result<Vec<SegmentFile>> {
    let mut out = Vec::new();
    let primary_path = validated_primary_path(session_id, dir)?;
    if primary_path.is_file() {
        out.push(SegmentFile {
            session_id: session_id.to_string(),
            kind: SegmentKind::Primary,
            path: primary_path,
        });
    }
    let broker_path = dir.join(format!("{session_id}.broker.jsonl"));
    if broker_path.is_file() {
        out.push(SegmentFile {
            session_id: session_id.to_string(),
            kind: SegmentKind::Broker,
            path: broker_path,
        });
    }
    Ok(out)
}

/// The fixed foreign reason for a segment name that is a reparse point (a
/// junction or a symbolic link): never followed.
#[cfg(target_os = "windows")]
const SEGMENT_REPARSE_REASON: &str = "the segment is a reparse point";

/// The fixed foreign reason for a segment name that is a directory.
#[cfg(target_os = "windows")]
const SEGMENT_DIRECTORY_REASON: &str = "the segment is a directory, not a regular file";

/// What the no-follow existence probe found at one segment name (plan
/// 126.1-90, R7-B-WR-01).
#[cfg(target_os = "windows")]
#[derive(Debug, Clone)]
enum SegmentProbe {
    /// A regular file: read it through [`read_segment_with_provenance`].
    Present,
    /// A reparse point or a directory: present, never followed, never read.
    Refused(&'static str),
    /// The probe itself failed (not `NotFound`): present, unreadable.
    Unprobeable(String),
}

/// Probe both D-15 segment names of `session_id` under `dir` WITHOUT
/// following a link (plan 126.1-90, R7-B-WR-01): each name is opened with
/// [`nono::open_file_no_follow`] (`FILE_READ_ATTRIBUTES` only), `NotFound`
/// means absent, and a reparse point or a directory is reported as a refused
/// segment, never followed. `Path::is_file` (which follows links) is not used
/// on Windows.
///
/// # Errors
///
/// `Err` when `session_id` is not filename-safe.
#[cfg(target_os = "windows")]
fn probe_session_segments(
    dir: &Path,
    session_id: &str,
) -> Result<Vec<(SegmentFile, SegmentProbe)>> {
    let primary_path = validated_primary_path(session_id, dir)?;
    let broker_path = dir.join(format!("{session_id}.broker.jsonl"));
    let mut out = Vec::new();
    for (kind, path) in [
        (SegmentKind::Primary, primary_path),
        (SegmentKind::Broker, broker_path),
    ] {
        let Some(probe) = probe_segment_path(dir, &path) else {
            continue;
        };
        out.push((
            SegmentFile {
                session_id: session_id.to_string(),
                kind,
                path,
            },
            probe,
        ));
    }
    Ok(out)
}

/// The no-follow existence probe of ONE segment path under `dir` (plan
/// 126.1-90): `None` when absent (`NotFound`), else what was found. Used by
/// verify, show and list alike.
#[cfg(target_os = "windows")]
fn probe_segment_path(dir: &Path, path: &Path) -> Option<SegmentProbe> {
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_READ_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE,
    };
    let probe = match nono::open_file_no_follow(
        path,
        FILE_READ_ATTRIBUTES,
        FILE_SHARE_READ | FILE_SHARE_WRITE,
    ) {
        Ok(_) => SegmentProbe::Present,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return None,
        // `open_file_no_follow`'s two refusal texts (reparse point first:
        // a directory junction is both).
        Err(e) if e.to_string().contains("is a reparse point") => {
            SegmentProbe::Refused(SEGMENT_REPARSE_REASON)
        }
        Err(e) if e.to_string().contains("is a directory, not a regular file") => {
            SegmentProbe::Refused(SEGMENT_DIRECTORY_REASON)
        }
        // A planted link inside a hardened sink inherits only the
        // SYSTEM/Administrators ACEs, so the probe is denied. The
        // directory entry's own attributes (read by listing the held
        // sink, never by opening the entry) still name a reparse point.
        Err(e)
            if e.kind() == std::io::ErrorKind::PermissionDenied
                && entry_is_reparse_point(dir, path) =>
        {
            SegmentProbe::Refused(SEGMENT_REPARSE_REASON)
        }
        Err(e) => SegmentProbe::Unprobeable(format!(
            "receipt: failed to probe segment {}: {e}",
            path.display()
        )),
    };
    Some(probe)
}

/// `true` when `dir`'s listing has an entry named exactly as `path`'s file
/// name (ASCII case-insensitive, as NTFS compares names) whose attributes,
/// as the listing reports them, carry `FILE_ATTRIBUTE_REPARSE_POINT`. The
/// entry itself is never opened. Only ever used to choose the reason of a
/// segment that is already FAILED.
#[cfg(target_os = "windows")]
fn entry_is_reparse_point(dir: &Path, path: &Path) -> bool {
    use std::os::windows::fs::MetadataExt as _;
    use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
    let Some(name) = path.file_name() else {
        return false;
    };
    let Ok(entries) = std::fs::read_dir(dir) else {
        return false;
    };
    entries.flatten().any(|entry| {
        entry.file_name().eq_ignore_ascii_case(name)
            && entry
                .metadata()
                .is_ok_and(|m| m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0)
    })
}

// ---------------------------------------------------------------------------
// Segment parsing
// ---------------------------------------------------------------------------

/// Read and STRICTLY parse every line of `path` as a [`ReceiptRecord`]. Any
/// unreadable file, or any line that fails to parse (truncated/corrupt —
/// including a partial trailing line from a mid-write crash), returns
/// `Err` immediately — this is the fail-closed reader `cmd_verify` and
/// `cmd_show`'s `--json` mode both rely on. `cmd_list`'s human-readable
/// mode calls this too, but treats a per-segment `Err` as "unreadable" for
/// THAT ROW only, rather than aborting the whole listing.
///
/// An EMPTY file (0 bytes, or all-blank lines) returns `Ok(vec![])` — the
/// empty-segment fail-closed rule lives in [`verify_records`], not here,
/// since an empty segment is a legitimate (if unusual) `Ok` result for
/// `show`/`list` to render as "no records."
///
/// Off Windows only (and in tests): on Windows every command reads through
/// `read_segment_with_provenance` (no-follow open, plan 126.1-90).
#[cfg(any(not(target_os = "windows"), test))]
fn read_segment(path: &Path) -> Result<Vec<ReceiptRecord>> {
    let contents = std::fs::read_to_string(path).map_err(|e| {
        NonoError::Snapshot(format!(
            "receipt: failed to read segment {}: {e}",
            path.display()
        ))
    })?;
    parse_segment_text(&contents, path)
}

/// The strict line parser behind [`read_segment`], over text already read
/// (plan 126.1-62: `nono receipt verify` reads the bytes through the handle
/// whose owner/DACL it checked). The error names the line, the serde error
/// category and the column, never the line's text: a verify error must not
/// echo record content (T-126.1-259).
fn parse_segment_text(contents: &str, path: &Path) -> Result<Vec<ReceiptRecord>> {
    let mut records = Vec::new();
    for (idx, line) in contents.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let record: ReceiptRecord = serde_json::from_str(line).map_err(|e| {
            NonoError::Snapshot(format!(
                "receipt: segment {} line {} failed to parse (truncated or corrupt; {:?} error \
                 at column {})",
                path.display(),
                idx.saturating_add(1),
                e.classify(),
                e.column()
            ))
        })?;
        records.push(record);
    }
    Ok(records)
}

// ---------------------------------------------------------------------------
// nono receipt list
// ---------------------------------------------------------------------------

fn cmd_list(args: ReceiptListArgs) -> Result<()> {
    note_non_windows_platform();
    cmd_list_in_dir(&args, &sink_dir()?)
}

/// The directory-parameterized core of `cmd_list`, split out so tests can
/// exercise the REAL command logic (not just its low-level helpers) against
/// a hermetic tempdir instead of the platform's real, non-overridable
/// [`sink_dir`].
fn cmd_list_in_dir(args: &ReceiptListArgs, dir: &Path) -> Result<()> {
    let mut segments = discover_segments(dir)?;
    segments.sort_by(|a, b| a.session_id.cmp(&b.session_id).then(a.kind.cmp(&b.kind)));

    if args.json {
        let entries: Vec<serde_json::Value> = segments.iter().map(list_entry_json).collect();
        let json = serde_json::to_string_pretty(&entries)
            .map_err(|e| NonoError::Snapshot(format!("JSON serialization failed: {e}")))?;
        println!("{json}");
        return Ok(());
    }

    if segments.is_empty() {
        eprintln!("{} No enforcement receipts found.", prefix());
        return Ok(());
    }

    eprintln!("{} {} receipt segment(s)\n", prefix(), segments.len());
    for seg in &segments {
        let kind_tag = format!("[{}]", seg.kind.label());
        let kind_label = theme::fg(&kind_tag, theme::current().subtext);
        match read_listed_segment(&seg.path) {
            Ok(records) => match records.last() {
                Some(last) => {
                    let entry_path = format!("{:?}", last.receipt.entry_path);
                    let record_count = format!("{} record(s)", last.sequence + 1);
                    let record_count_label = theme::fg(&record_count, theme::current().subtext);
                    eprintln!(
                        "  {} {}  {}  {}  {}",
                        seg.session_id.white().bold(),
                        kind_label,
                        outcome_label(&last.receipt),
                        entry_path,
                        record_count_label,
                    );
                }
                None => eprintln!(
                    "  {} {}  {}",
                    seg.session_id.white().bold(),
                    kind_label,
                    "empty segment (0 records)".red(),
                ),
            },
            Err(e) => eprintln!(
                "  {} {}  {} {e}",
                seg.session_id.white().bold(),
                kind_label,
                "unreadable:".red(),
            ),
        }
    }
    Ok(())
}

fn outcome_label(receipt: &EnforcementReceipt) -> colored::ColoredString {
    match receipt.outcome {
        nono::SessionOutcome::Ran => "ran".green(),
        nono::SessionOutcome::Refused => "refused".red(),
    }
}

fn list_entry_json(seg: &SegmentFile) -> serde_json::Value {
    match read_listed_segment(&seg.path) {
        Ok(records) => serde_json::json!({
            "session_id": seg.session_id,
            "segment": seg.kind.label(),
            "record_count": records.len(),
            "last_receipt": records.last().map(|r| receipt_summary_json(&r.receipt)),
        }),
        Err(e) => serde_json::json!({
            "session_id": seg.session_id,
            "segment": seg.kind.label(),
            "error": e.to_string(),
        }),
    }
}

/// A listed segment's records. Off Windows (D-18) the plain strict read.
#[cfg(not(target_os = "windows"))]
fn read_listed_segment(path: &Path) -> Result<Vec<ReceiptRecord>> {
    read_segment(path)
}

/// A listed segment's records on Windows (plan 126.1-90, R7-B-IN-04): probed
/// no-follow and read through the provenance reader; a link, a directory or
/// a foreign descriptor is an `Err` reading `FOREIGN: not shown (<reason>)`,
/// and its bytes are not read.
#[cfg(target_os = "windows")]
fn read_listed_segment(path: &Path) -> Result<Vec<ReceiptRecord>> {
    let dir = path.parent().unwrap_or(path);
    match probe_segment_path(dir, path) {
        None => Err(NonoError::Snapshot(format!(
            "receipt: segment {} is absent",
            path.display()
        ))),
        Some(SegmentProbe::Refused(reason)) => Err(NonoError::Snapshot(format!(
            "FOREIGN: not shown ({reason})"
        ))),
        Some(SegmentProbe::Unprobeable(e)) => Err(NonoError::Snapshot(e)),
        Some(SegmentProbe::Present) => match read_segment_with_provenance(path)? {
            LoadedSegment::Foreign(foreign) => Err(NonoError::Snapshot(format!(
                "FOREIGN: not shown ({})",
                foreign.reason
            ))),
            LoadedSegment::Read { records, .. } => records,
        },
    }
}

// ---------------------------------------------------------------------------
// nono receipt show
// ---------------------------------------------------------------------------

fn cmd_show(args: ReceiptShowArgs) -> Result<()> {
    note_non_windows_platform();
    cmd_show_in_dir(&args, &sink_dir()?)
}

/// The directory-parameterized core of `cmd_show` — see [`cmd_list_in_dir`]'s
/// doc for why this split exists. Off Windows (D-18) no provenance exists;
/// the Windows implementation (below) prints each segment's provenance.
#[cfg(not(target_os = "windows"))]
fn cmd_show_in_dir(args: &ReceiptShowArgs, dir: &Path) -> Result<()> {
    let segments = segments_for_session(dir, &args.session_id)?;

    if segments.is_empty() {
        return Err(NonoError::Snapshot(format!(
            "receipt show: no receipt segment found for session {} (checked both \
             {}.jsonl and {}.broker.jsonl)",
            args.session_id, args.session_id, args.session_id
        )));
    }

    if args.json {
        let mut out = Vec::new();
        for seg in &segments {
            let records = read_segment(&seg.path)?;
            out.push(serde_json::json!({
                "segment": seg.kind.label(),
                "records": records.iter().map(record_json).collect::<Vec<_>>(),
            }));
        }
        let json = serde_json::to_string_pretty(&out)
            .map_err(|e| NonoError::Snapshot(format!("JSON serialization failed: {e}")))?;
        println!("{json}");
        return Ok(());
    }

    eprintln!(
        "{} Enforcement receipt(s) for session: {}",
        prefix(),
        args.session_id.white().bold(),
    );
    for seg in &segments {
        eprintln!();
        eprintln!(
            "  {} segment ({})",
            seg.kind.label().white().bold(),
            seg.path.display()
        );
        let records = read_segment(&seg.path)?;
        if records.is_empty() {
            eprintln!("    {}", "empty segment (0 records)".red());
            continue;
        }
        for record in &records {
            print_receipt_human(record);
        }
    }
    Ok(())
}

#[cfg(not(target_os = "windows"))]
fn print_receipt_human(record: &ReceiptRecord) {
    let receipt = &record.receipt;
    eprintln!(
        "    [{}] pid={} entry_path={:?} token_arm={:?} outcome={}",
        record.sequence,
        receipt.pid,
        receipt.entry_path,
        receipt.token_arm,
        outcome_label(receipt),
    );
    for row in &receipt.layers {
        eprintln!(
            "        {:<28} {}",
            format!("{:?}", row.id),
            layer_status_label(row.status)
        );
    }
}

/// One shown segment on Windows (plan 126.1-90, R7-B-IN-04).
#[cfg(target_os = "windows")]
enum ShownSegment {
    /// The descriptor classified (protected or legacy) and the bytes,
    /// read through the same handle, parsed.
    Records {
        provenance: Provenance,
        records: Vec<ReceiptRecord>,
    },
    /// A foreign, low-labelled or link-reached segment: its records are
    /// withheld; `reason` is the fixed foreign reason.
    Withheld { reason: String },
}

/// Hold the sink and read every segment of `session_id` through the held
/// sink (plan 126.1-90, R7-B-IN-04): the no-follow probe verify uses, then
/// [`read_segment_with_provenance`]. A sink that cannot be held and
/// classified shows nothing.
///
/// # Errors
///
/// `Err` when the sink cannot be held and classified, `session_id` is not
/// filename-safe, no segment exists, or a segment cannot be opened, read or
/// parsed.
#[cfg(target_os = "windows")]
fn shown_segments(session_id: &str, dir: &Path) -> Result<Vec<(SegmentFile, ShownSegment)>> {
    let HeldSinkStatus { status, held } = held_sink_status(dir);
    let Some(held) = held else {
        return Err(NonoError::Snapshot(format!(
            "receipt show: the sink {} could not be held and classified ({}); no segment is \
             shown",
            dir.display(),
            status.reason()
        )));
    };
    let segments = probe_session_segments(held.held.path(), session_id)?;
    if segments.is_empty() {
        return Err(NonoError::Snapshot(format!(
            "receipt show: no receipt segment found for session {session_id} (checked both \
             {session_id}.jsonl and {session_id}.broker.jsonl)"
        )));
    }
    let mut out = Vec::new();
    for (seg, probe) in segments {
        let shown = match probe {
            SegmentProbe::Refused(reason) => ShownSegment::Withheld {
                reason: reason.to_string(),
            },
            SegmentProbe::Unprobeable(e) => return Err(NonoError::Snapshot(e)),
            SegmentProbe::Present => match read_segment_with_provenance(&seg.path)? {
                LoadedSegment::Foreign(foreign) => ShownSegment::Withheld {
                    reason: foreign.reason,
                },
                LoadedSegment::Read {
                    provenance,
                    records,
                } => ShownSegment::Records {
                    provenance,
                    records: records?,
                },
            },
        };
        out.push((seg, shown));
    }
    // The holds are dropped only after every segment was read.
    drop(held);
    Ok(out)
}

/// The human lines of one record (uncoloured).
#[cfg(target_os = "windows")]
fn receipt_human_lines(record: &ReceiptRecord) -> Vec<String> {
    let receipt = &record.receipt;
    let mut lines = vec![format!(
        "    [{}] pid={} entry_path={:?} token_arm={:?} outcome={:?}",
        record.sequence, receipt.pid, receipt.entry_path, receipt.token_arm, receipt.outcome,
    )];
    for row in &receipt.layers {
        lines.push(format!(
            "        {:<28} {}",
            format!("{:?}", row.id),
            layer_status_label(row.status)
        ));
    }
    lines
}

/// The human `show` lines on Windows, segment by segment: the provenance
/// line, then the records, or `FOREIGN: not shown (<reason>)` instead.
#[cfg(target_os = "windows")]
fn show_lines(shown: &[(SegmentFile, ShownSegment)]) -> Vec<String> {
    let mut lines = Vec::new();
    for (seg, segment) in shown {
        lines.push(String::new());
        lines.push(format!(
            "  {} segment ({})",
            seg.kind.label(),
            seg.path.display()
        ));
        match segment {
            ShownSegment::Withheld { reason } => {
                lines.push(format!("    FOREIGN: not shown ({reason})"));
            }
            ShownSegment::Records {
                provenance,
                records,
            } => {
                lines.push(match provenance {
                    Provenance::Protected { writer } => {
                        format!("    provenance: protected (writer {writer})")
                    }
                    Provenance::Legacy { owner } => {
                        format!("    provenance: legacy (owner {owner})")
                    }
                });
                if records.is_empty() {
                    lines.push("    empty segment (0 records)".to_string());
                }
                for record in records {
                    lines.extend(receipt_human_lines(record));
                }
            }
        }
    }
    lines
}

/// The `show --json` value on Windows: one entry per segment with its
/// `provenance` (`protected`, `legacy` or `foreign`); a foreign entry has a
/// `reason` and no `records`.
#[cfg(target_os = "windows")]
fn show_json(shown: &[(SegmentFile, ShownSegment)]) -> serde_json::Value {
    serde_json::Value::Array(
        shown
            .iter()
            .map(|(seg, segment)| match segment {
                ShownSegment::Withheld { reason } => serde_json::json!({
                    "segment": seg.kind.label(),
                    "provenance": "foreign",
                    "reason": reason,
                }),
                ShownSegment::Records {
                    provenance: Provenance::Protected { writer },
                    records,
                } => serde_json::json!({
                    "segment": seg.kind.label(),
                    "provenance": "protected",
                    "writer_sid": writer,
                    "records": records.iter().map(record_json).collect::<Vec<_>>(),
                }),
                ShownSegment::Records {
                    provenance: Provenance::Legacy { owner },
                    records,
                } => serde_json::json!({
                    "segment": seg.kind.label(),
                    "provenance": "legacy",
                    "owner_sid": owner,
                    "records": records.iter().map(record_json).collect::<Vec<_>>(),
                }),
            })
            .collect(),
    )
}

/// Windows `show` (plan 126.1-90, R7-B-IN-04): the segments are read through
/// the held sink with the provenance reader verify uses; each segment's
/// provenance is printed before its records, and the records of a foreign,
/// low-labelled or link-reached segment are withheld.
#[cfg(target_os = "windows")]
fn cmd_show_in_dir(args: &ReceiptShowArgs, dir: &Path) -> Result<()> {
    let shown = shown_segments(&args.session_id, dir)?;
    if args.json {
        let json = serde_json::to_string_pretty(&show_json(&shown))
            .map_err(|e| NonoError::Snapshot(format!("JSON serialization failed: {e}")))?;
        println!("{json}");
        return Ok(());
    }
    eprintln!(
        "{} Enforcement receipt(s) for session: {}",
        prefix(),
        args.session_id.white().bold(),
    );
    for line in show_lines(&shown) {
        eprintln!("{line}");
    }
    Ok(())
}

fn receipt_summary_json(receipt: &EnforcementReceipt) -> serde_json::Value {
    serde_json::json!({
        "schema_version": receipt.schema_version,
        "session_id": receipt.session_id,
        "pid": receipt.pid,
        "entry_path": format!("{:?}", receipt.entry_path),
        "token_arm": receipt.token_arm.map(|t| format!("{t:?}")),
        "outcome": format!("{:?}", receipt.outcome),
        "layers": receipt.layers.iter().map(|row| serde_json::json!({
            "id": format!("{:?}", row.id),
            "status": format!("{:?}", row.status),
            "label": layer_status_label(row.status),
        })).collect::<Vec<_>>(),
    })
}

fn record_json(record: &ReceiptRecord) -> serde_json::Value {
    serde_json::json!({
        "sequence": record.sequence,
        "prev_head": record.prev_head.map(|h| h.to_string()),
        "leaf_hash": record.leaf_hash.to_string(),
        "chain_head": record.chain_head.to_string(),
        "receipt": receipt_summary_json(&record.receipt),
    })
}

// ---------------------------------------------------------------------------
// Four-state rendering (RCPT-03/D-13) — see this module's `#[cfg(test)]`
// discovery-based guard for the non-negotiable shape this match must keep.
// ---------------------------------------------------------------------------

/// Render one [`LayerAttestationStatus`] value as a short, visually and
/// LEXICALLY distinct label — RCPT-03/D-13: an unattested layer must never
/// render as an attested one. Exhaustively matches all four variants with
/// NO wildcard `_` arm, so a future fifth variant fails the build here
/// instead of silently inheriting an existing label
/// (`layer_attestation_status_rendering_is_exhaustive_with_no_wildcard_arm`,
/// this module's `#[cfg(test)]` block, discovery-scans THIS function by
/// name — do not rename it without updating that test's marker).
///
/// Label choice is deliberate: `"confirmed"` (the [`LayerAttestationStatus::Confirmed`]
/// label) does not appear as a substring of any of the other three labels
/// — proven by
/// `confirmed_label_is_lexically_distinct_from_the_other_three_states`.
fn layer_status_label(status: LayerAttestationStatus) -> &'static str {
    match status {
        LayerAttestationStatus::Confirmed => "confirmed",
        LayerAttestationStatus::EstablishedNotIndependentlyObservable => "applied (unobservable)",
        LayerAttestationStatus::Unconfirmed => "absent-or-failed",
        LayerAttestationStatus::NotApplicable => "not-applicable",
    }
}

// ---------------------------------------------------------------------------
// nono receipt verify (RCPT-02/D-09/D-25) — fail-closed recompute-and-compare
// ---------------------------------------------------------------------------

fn cmd_verify(args: ReceiptVerifyArgs) -> Result<()> {
    note_non_windows_platform();
    cmd_verify_in_dir(&args, &sink_dir()?)
}

/// The directory-parameterized core of `cmd_verify` — see
/// [`cmd_list_in_dir`]'s doc for why this split exists. This is the
/// fail-closed recompute-and-compare entry point every perturbation-proof
/// test in this module's `#[cfg(test)]` block below exercises directly.
///
/// Non-Windows (D-18): no receipt sink exists, so there is no provenance to
/// check; this is the chain-only path, unchanged. The Windows
/// implementation (below) also checks each segment's provenance (plan
/// 126.1-62).
#[cfg(not(target_os = "windows"))]
fn cmd_verify_in_dir(args: &ReceiptVerifyArgs, dir: &Path) -> Result<()> {
    let segments = segments_for_session(dir, &args.session_id)?;

    if segments.is_empty() {
        return Err(NonoError::Snapshot(format!(
            "receipt verify: no receipt segment found for session {} — absence of a receipt is \
             not proof of integrity; fail-closed (checked both {}.jsonl and {}.broker.jsonl)",
            args.session_id, args.session_id, args.session_id
        )));
    }

    let mut results: Vec<(SegmentKind, std::result::Result<usize, String>)> = Vec::new();
    for seg in &segments {
        let outcome = verify_segment_file(&seg.path).map_err(|e| e.to_string());
        results.push((seg.kind, outcome));
    }
    let all_ok = results.iter().all(|(_, r)| r.is_ok());

    if args.json {
        let segments_json: Vec<serde_json::Value> = results
            .iter()
            .map(|(kind, r)| match r {
                Ok(count) => serde_json::json!({
                    "segment": kind.label(),
                    "verified": true,
                    "record_count": count,
                }),
                Err(e) => serde_json::json!({
                    "segment": kind.label(),
                    "verified": false,
                    "error": e,
                }),
            })
            .collect();
        let json = serde_json::json!({
            "session_id": args.session_id,
            "verified": all_ok,
            "claim": "tamper-evident: an edit is detectable (keyless hash chain, D-25) — this \
                      does not prove who wrote it",
            "segments": segments_json,
        });
        let pretty = serde_json::to_string_pretty(&json)
            .map_err(|e| NonoError::Snapshot(format!("JSON serialization failed: {e}")))?;
        println!("{pretty}");
    } else {
        eprintln!(
            "{} Receipt verification for session: {}",
            prefix(),
            args.session_id.white().bold(),
        );
        for (kind, result) in &results {
            match result {
                Ok(count) => eprintln!(
                    "  {} segment: {} — {} record(s), chain intact",
                    kind.label(),
                    "verified".green(),
                    count
                ),
                Err(e) => eprintln!("  {} segment: {} — {e}", kind.label(), "FAILED".red()),
            }
        }
        eprintln!();
        if all_ok {
            eprintln!(
                "  {}",
                "Result: tamper-evident — an edit is detectable (keyless hash chain, D-25; \
                 this does not prove who wrote it)."
                    .green()
            );
        } else {
            eprintln!("  {}", "Result: FAILED — a mismatch was detected.".red());
        }
    }

    if !all_ok {
        return Err(NonoError::Snapshot(format!(
            "receipt verification failed for session {}",
            args.session_id
        )));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Segment provenance (Windows, plan 126.1-62, R5-B-WR-03)
//
// The hardened sink lets any local user add a file (FILE_ADD_FILE), so a
// segment's NAME proves nothing: a self-consistent keyless chain planted as
// `<sid>.broker.jsonl` by another account would verify on its chain alone.
// Every segment is therefore opened once, its owner and DACL are read through
// that handle and classified, and only then are its bytes read through the
// SAME handle and chain-checked:
//
// - protected: the exact chain-file shape every writer creates since plan
//   126.1-45 (`receipt_sink::check_chain_file_shape`), with the writer SID
//   taken from the file's single ACE for a principal other than SYSTEM,
//   Administrators and OWNER RIGHTS;
// - legacy: a segment written before plan 126.1-45, with an unprotected,
//   wholly inherited DACL and a non-trusted owner; its provenance is limited
//   to that owner. A legacy segment FROZEN by the operator's 2026-10-26
//   migration (inherited ACEs copied to explicit, DACL protected) is legacy
//   too, by the exact rule in `is_frozen_legacy_shape`;
// - anything else is foreign, and its records are not read.
//
// Across a session the broker segment's writer must equal the primary's, and
// a session may not mix protected and legacy segments.
// ---------------------------------------------------------------------------

/// The fixed verdict for a verified legacy segment (and a legacy session).
#[cfg(target_os = "windows")]
const LEGACY_VERDICT: &str =
    "LEGACY (unprotected segment: chain checked, provenance limited to the owner)";

/// What the provenance check proves, and what it does not. Printed with every
/// verify result, human and JSON.
#[cfg(target_os = "windows")]
const PROVENANCE_NOTE: &str = "provenance is checked against each segment file's protected \
     owner/DACL, its mandatory label and the session's writer, not against an identity outside \
     the sink; and it is only as strong as the sink's own verdict (on a sink that is not \
     Hardened every verified segment is legacy-sink)";

/// `SECURITY_MANDATORY_MEDIUM_RID`: a segment carrying any mandatory-label ACE
/// below this was created by a low-integrity process (plan 126.1-78).
#[cfg(target_os = "windows")]
const SEGMENT_MIN_LABEL_RID: u32 = 0x2000;

/// The fixed foreign reason for a segment labelled below Medium.
#[cfg(target_os = "windows")]
const SEGMENT_LOW_LABEL_REASON: &str =
    "the segment carries a mandatory label below Medium (written by a low-integrity process)";

/// The fixed reason for a record whose `session_id` is not the segment's
/// session (plan 126.1-78, deferred 71 #20).
#[cfg(target_os = "windows")]
const RECORD_OTHER_SESSION_REASON: &str = "a record names another session";

/// The fixed reason for a record whose entry path does not match the segment
/// kind: every broker-segment record is `EntryPath::Broker`, and no primary
/// record is.
#[cfg(target_os = "windows")]
const RECORD_ENTRY_PATH_REASON: &str = "a record's entry path does not match the segment kind";

/// A segment's provenance, read from the handle its bytes were read through.
#[cfg(target_os = "windows")]
#[derive(Debug, Clone, PartialEq, Eq)]
enum Provenance {
    /// The protected chain-file shape; `writer` is the SID of its single
    /// non-trusted ACE.
    Protected { writer: String },
    /// A pre-plan-45 segment (unprotected, wholly inherited DACL); `owner` is
    /// its non-trusted owner SID.
    Legacy { owner: String },
}

/// A segment whose descriptor is neither shape. `named_writer` is the SID of
/// the single non-trusted ACE when there is exactly one, so a protected-style
/// file naming another account is reported as a foreign writer.
#[cfg(target_os = "windows")]
#[derive(Debug, Clone)]
struct ForeignSegment {
    reason: String,
    named_writer: Option<String>,
}

/// `true` when an SDDL ACE flag string carries `ID` (inherited).
#[cfg(target_os = "windows")]
fn ace_flags_inherited(flags: &str) -> bool {
    flags.as_bytes().chunks(2).any(|pair| pair == b"ID")
}

/// The read/execute mask (`0x1200a9`) a pre-plan-45 segment inherited for
/// BUILTIN\Users from `C:\ProgramData`.
#[cfg(target_os = "windows")]
const FROZEN_LEGACY_USERS_RIGHTS: u32 = 0x0012_00A9;

/// Full control (`FA`), as `sddl_rights_to_mask` reads it.
#[cfg(target_os = "windows")]
const FROZEN_LEGACY_FULL_CONTROL: u32 = 0x001F_01FF;

/// `true` for the FROZEN legacy shape (plan 126.1-78 addendum).
///
/// The operator's 2026-10-26 sink migration ran `icacls <record>
/// /inheritance:d` on every pre-plan-45 segment. That copied the segment's
/// inherited ACEs to explicit ones and protected the DACL, so the plan-62
/// legacy rule (unprotected, wholly inherited) no longer matches. Measured
/// read-only on the real sink: all 418 such files read
/// `O:<user>D:PAI(A;;FA;;;SY)(A;;FA;;;BA)(A;;0x1200a9;;;BU)(A;;FA;;;<user>)`,
/// with the owner equal to the full-control user and no mandatory label.
///
/// The rule is exact and narrow:
/// - the DACL is protected ([`crate::receipt_sink::dacl_flags_protected`]);
/// - the owner is not SYSTEM, Administrators or a well-known group;
/// - exactly four allow ACEs, none inherited and none with inheritance flags;
/// - the ACE set is SYSTEM full, Administrators full, the OWNER full and
///   BUILTIN\Users read/execute (`0x1200a9`), each exactly once.
///
/// Anything else (an extra principal, Users with any other mask, a fifth
/// ACE, an inherited ACE, a deny ACE, an owner other than the full-control
/// account) is not frozen-legacy. The mandatory-label rule runs before this
/// in [`read_segment_with_provenance`], so a Low-labelled file never gets
/// here. A frozen segment gets the SAME verdict as an unfrozen legacy one:
/// owner-only provenance, never `protected`.
#[cfg(target_os = "windows")]
fn is_frozen_legacy_shape(
    owner_sid: &str,
    flags: &str,
    aces: &[crate::receipt_sink::SddlAce<'_>],
) -> bool {
    use crate::receipt_sink::{alias_to_sid, dacl_flags_protected, sddl_rights_to_mask};
    if !dacl_flags_protected(flags) {
        return false;
    }
    let not_an_owner = ["SY", "BA", "BU", "OW", "WD", "AU", "IU", "CO"];
    if not_an_owner
        .iter()
        .any(|alias| alias_to_sid(alias) == owner_sid)
    {
        return false;
    }
    let mut want: Vec<(&str, u32)> = vec![
        (alias_to_sid("SY"), FROZEN_LEGACY_FULL_CONTROL),
        (alias_to_sid("BA"), FROZEN_LEGACY_FULL_CONTROL),
        (alias_to_sid("BU"), FROZEN_LEGACY_USERS_RIGHTS),
        (owner_sid, FROZEN_LEGACY_FULL_CONTROL),
    ];
    if aces.len() != want.len() {
        return false;
    }
    for ace in aces {
        if ace.ace_type != "A" || !ace.flags.is_empty() {
            return false;
        }
        let key = (alias_to_sid(ace.trustee), sddl_rights_to_mask(ace.rights));
        match want.iter().position(|w| *w == key) {
            Some(i) => {
                want.swap_remove(i);
            }
            None => return false,
        }
    }
    want.is_empty()
}

/// Classify a segment's owner+DACL SDDL (see this section's comment).
///
/// # Errors
///
/// [`ForeignSegment`] with a fixed reason; never any file content.
#[cfg(target_os = "windows")]
fn classify_segment_sddl(sddl: &str) -> std::result::Result<Provenance, ForeignSegment> {
    use crate::receipt_sink::{
        alias_to_sid, check_chain_file_shape, parse_dacl_sddl, split_owner_dacl,
    };
    let foreign = |reason: &str| ForeignSegment {
        reason: reason.to_string(),
        named_writer: None,
    };
    let system = alias_to_sid("SY");
    let administrators = alias_to_sid("BA");
    let owner_rights = alias_to_sid("OW");

    let (owner, dacl) =
        split_owner_dacl(sddl).ok_or_else(|| foreign("not an owner+DACL descriptor"))?;
    let (flags, aces) =
        parse_dacl_sddl(dacl).map_err(|_| foreign("the DACL could not be parsed"))?;

    // `P` is the only DACL control token holding that letter (`P`, `AI`,
    // `AR`); a NULL DACL (`NO_ACCESS_CONTROL`) has none and no ACEs.
    if !flags.contains('P') {
        let owner_sid = alias_to_sid(owner);
        if owner_sid == system || owner_sid == administrators {
            return Err(foreign(
                "an unprotected DACL owned by SYSTEM or Administrators is not a legacy segment",
            ));
        }
        if aces.is_empty() || aces.iter().any(|ace| !ace_flags_inherited(ace.flags)) {
            return Err(foreign(
                "an unprotected DACL with an explicit (non-inherited) ACE is not a legacy segment",
            ));
        }
        return Ok(Provenance::Legacy {
            owner: owner_sid.to_string(),
        });
    }

    // Plan 126.1-78 addendum: a pre-plan-45 segment frozen in place by the
    // operator's 2026-10-26 sink migration is still legacy (owner-only
    // provenance), never protected.
    let owner_sid = alias_to_sid(owner);
    if is_frozen_legacy_shape(owner_sid, flags, &aces) {
        return Ok(Provenance::Legacy {
            owner: owner_sid.to_string(),
        });
    }

    let named: Vec<&str> = aces
        .iter()
        .map(|ace| alias_to_sid(ace.trustee))
        .filter(|sid| *sid != system && *sid != administrators && *sid != owner_rights)
        .collect();
    let [writer] = named.as_slice() else {
        return Err(ForeignSegment {
            reason: format!(
                "{} ACEs name a principal other than SYSTEM, Administrators or OWNER RIGHTS, \
                 expected exactly 1",
                named.len()
            ),
            named_writer: None,
        });
    };
    let writer = (*writer).to_string();
    check_chain_file_shape(sddl, &writer).map_err(|reason| ForeignSegment {
        reason,
        named_writer: Some(writer.clone()),
    })?;
    Ok(Provenance::Protected { writer })
}

/// One segment as read by [`read_segment_with_provenance`].
#[cfg(target_os = "windows")]
enum LoadedSegment {
    /// The descriptor is neither shape; the bytes were not read.
    Foreign(ForeignSegment),
    /// The descriptor classified; `records` is the strict parse of the bytes
    /// read through the same handle.
    Read {
        provenance: Provenance,
        records: Result<Vec<ReceiptRecord>>,
    },
}

/// Open `path` ONCE (read-only, without following a reparse point), read its
/// owner and DACL through that handle, classify them, and only then read the
/// bytes through the SAME handle (no check-then-reopen window, the
/// `receipt_sink::read_existing_segment` pattern).
///
/// # Errors
///
/// `Err` when the file cannot be opened or its descriptor or attributes
/// cannot be read.
#[cfg(target_os = "windows")]
fn read_segment_with_provenance(path: &Path) -> Result<LoadedSegment> {
    use std::io::Read as _;
    use std::os::windows::fs::{MetadataExt as _, OpenOptionsExt as _};
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT,
    };

    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
        .map_err(|e| {
            NonoError::Snapshot(format!(
                "receipt: failed to open segment {}: {e}",
                path.display()
            ))
        })?;
    let attributes = file
        .metadata()
        .map_err(|e| {
            NonoError::Snapshot(format!(
                "receipt: failed to read the attributes of segment {}: {e}",
                path.display()
            ))
        })?
        .file_attributes();
    if attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Ok(LoadedSegment::Foreign(ForeignSegment {
            reason: SEGMENT_REPARSE_REASON.to_string(),
            named_writer: None,
        }));
    }
    // Plan 126.1-78 (R6-B-CR-01, the verify half): an object created by a
    // Low-IL process carries a Low label, which its creator cannot raise and
    // no Medium or elevated writer produces. Read through the same handle
    // (READ_CONTROL); a read failure is an `Err` (FAILED, unreadable).
    let labels = nono::mandatory_label_aces_of_file(&file, path)?;
    if labels.iter().any(|label| label.rid < SEGMENT_MIN_LABEL_RID) {
        return Ok(LoadedSegment::Foreign(ForeignSegment {
            reason: SEGMENT_LOW_LABEL_REASON.to_string(),
            named_writer: None,
        }));
    }
    let sddl = nono::owner_dacl_sddl_of_file(&file, path)?;
    let provenance = match classify_segment_sddl(&sddl) {
        Ok(provenance) => provenance,
        Err(foreign) => return Ok(LoadedSegment::Foreign(foreign)),
    };
    let mut contents = String::new();
    let records = file
        .read_to_string(&mut contents)
        .map_err(|e| {
            NonoError::Snapshot(format!(
                "receipt: failed to read segment {}: {e}",
                path.display()
            ))
        })
        .and_then(|_| parse_segment_text(&contents, path));
    Ok(LoadedSegment::Read {
        provenance,
        records,
    })
}

/// One segment after its provenance and chain checks.
#[cfg(target_os = "windows")]
enum SegmentState {
    /// The file could not be opened, or its descriptor read.
    Unreadable(String),
    Foreign(ForeignSegment),
    /// The descriptor classified; `chain` holds the verified records, or the
    /// parse/chain failure text.
    Read {
        provenance: Provenance,
        chain: std::result::Result<Vec<ReceiptRecord>, String>,
    },
    /// The descriptor classified and the chain verified, but `failing` of the
    /// `total` records break a per-record rule (plan 126.1-78): `reason` is
    /// one of the fixed `RECORD_*_REASON` texts.
    ForeignRecord {
        reason: &'static str,
        failing: usize,
        total: usize,
    },
}

/// The first per-record rule `records` break, with how many records break
/// it: every record names `session_id` (the file stem), and every record's
/// entry path matches `kind` (`Broker` exactly in a broker segment).
#[cfg(target_os = "windows")]
fn record_rule_violation(
    records: &[ReceiptRecord],
    session_id: &str,
    kind: SegmentKind,
) -> Option<(&'static str, usize)> {
    let other_session = records
        .iter()
        .filter(|record| record.receipt.session_id != session_id)
        .count();
    if other_session > 0 {
        return Some((RECORD_OTHER_SESSION_REASON, other_session));
    }
    let wrong_path = records
        .iter()
        .filter(|record| {
            let is_broker = record.receipt.entry_path == nono::EntryPath::Broker;
            is_broker != (kind == SegmentKind::Broker)
        })
        .count();
    if wrong_path > 0 {
        return Some((RECORD_ENTRY_PATH_REASON, wrong_path));
    }
    None
}

#[cfg(target_os = "windows")]
fn load_segment_state(path: &Path, session_id: &str, kind: SegmentKind) -> SegmentState {
    match read_segment_with_provenance(path) {
        Err(e) => SegmentState::Unreadable(e.to_string()),
        Ok(LoadedSegment::Foreign(foreign)) => SegmentState::Foreign(foreign),
        Ok(LoadedSegment::Read {
            provenance,
            records,
        }) => {
            let chain = records
                .and_then(|records| {
                    verify_records(&records)?;
                    Ok(records)
                })
                .map_err(|e| e.to_string());
            if let Ok(records) = &chain {
                if let Some((reason, failing)) = record_rule_violation(records, session_id, kind) {
                    return SegmentState::ForeignRecord {
                        reason,
                        failing,
                        total: records.len(),
                    };
                }
            }
            SegmentState::Read { provenance, chain }
        }
    }
}

/// One segment's line in the verify report.
#[cfg(target_os = "windows")]
#[derive(Debug, Clone)]
enum SegmentVerdict {
    Verified {
        count: usize,
        provenance: Provenance,
    },
    /// `verdict` is the fixed `FAILED (...)`/`MISSING (...)` text; `detail`
    /// is a fixed explanation (never record content).
    Failed { verdict: String, detail: String },
}

#[cfg(target_os = "windows")]
impl SegmentVerdict {
    fn failed(verdict: impl Into<String>, detail: impl Into<String>) -> Self {
        SegmentVerdict::Failed {
            verdict: verdict.into(),
            detail: detail.into(),
        }
    }

    fn is_verified(&self) -> bool {
        matches!(self, SegmentVerdict::Verified { .. })
    }
}

/// A segment's verdict from its own checks alone.
#[cfg(target_os = "windows")]
fn verdict_alone(state: &SegmentState) -> SegmentVerdict {
    match state {
        SegmentState::Unreadable(e) => SegmentVerdict::failed("FAILED", e.clone()),
        SegmentState::Foreign(foreign) => SegmentVerdict::failed(
            format!("FAILED (foreign: {})", foreign.reason),
            "the segment file's owner/DACL is neither the protected chain-file shape nor the \
             legacy inherited shape; its records were not read",
        ),
        SegmentState::Read {
            provenance,
            chain: Ok(records),
        } => SegmentVerdict::Verified {
            count: records.len(),
            provenance: provenance.clone(),
        },
        SegmentState::Read { chain: Err(e), .. } => SegmentVerdict::failed("FAILED", e.clone()),
        SegmentState::ForeignRecord {
            reason,
            failing,
            total,
        } => SegmentVerdict::failed(
            format!("FAILED (foreign record: {reason})"),
            format!(
                "{failing} of {total} record(s) break this rule; the chain itself is intact, \
                 and no record content is printed"
            ),
        ),
    }
}

/// The broker segment checked against the primary's provenance: the same
/// writer, and no mix of protected and legacy. `None` when consistent, or
/// when the primary's provenance is unknown.
#[cfg(target_os = "windows")]
fn broker_consistency(primary: &SegmentState, broker: &SegmentState) -> Option<SegmentVerdict> {
    let SegmentState::Read {
        provenance: primary_provenance,
        ..
    } = primary
    else {
        return None;
    };
    let foreign_writer = |writer: &str, primary_writer: &str| {
        SegmentVerdict::failed(
            "FAILED (foreign writer)",
            format!(
                "the broker segment names writer {writer}, not the primary segment's writer \
                 {primary_writer}"
            ),
        )
    };
    let mixed = || {
        SegmentVerdict::failed(
            "FAILED (mixed provenance)",
            "the session's segments are not all protected by one writer, nor all legacy with \
             one owner",
        )
    };
    match (primary_provenance, broker) {
        (
            Provenance::Protected { writer: primary },
            SegmentState::Foreign(ForeignSegment {
                named_writer: Some(writer),
                ..
            }),
        ) if writer != primary => Some(foreign_writer(writer, primary)),
        (
            Provenance::Protected { writer: primary },
            SegmentState::Read {
                provenance: Provenance::Protected { writer },
                ..
            },
        ) if writer != primary => Some(foreign_writer(writer, primary)),
        (
            Provenance::Protected { .. },
            SegmentState::Read {
                provenance: Provenance::Legacy { .. },
                ..
            },
        )
        | (
            Provenance::Legacy { .. },
            SegmentState::Read {
                provenance: Provenance::Protected { .. },
                ..
            },
        ) => Some(mixed()),
        (
            Provenance::Legacy { owner: primary },
            SegmentState::Read {
                provenance: Provenance::Legacy { owner },
                ..
            },
        ) if owner != primary => Some(mixed()),
        _ => None,
    }
}

/// The broker arm a session's primary records, if its broker segment is
/// EXPECTED: only when the LAST primary record is `Ran` with `BrokerLaunch` or
/// `BrokerLaunchNoPty`. A session refused after its launch (a corrective
/// `Refused` record last, e.g. a failed resume) and any other arm expect no
/// broker segment. No receipt schema field is involved: the arm each record
/// already carries answers it.
#[cfg(target_os = "windows")]
fn expected_broker_arm(primary_records: &[ReceiptRecord]) -> Option<TokenArm> {
    match primary_records.last() {
        Some(record) if record.receipt.outcome == SessionOutcome::Ran => {
            match record.receipt.token_arm {
                Some(arm @ (TokenArm::BrokerLaunch | TokenArm::BrokerLaunchNoPty)) => Some(arm),
                _ => None,
            }
        }
        _ => None,
    }
}

/// The sink's own verdict as verify reports it (plan 126.1-78, R6-B-IN-06):
/// a segment's provenance is never stronger than the directory it lives in.
#[cfg(target_os = "windows")]
#[derive(Debug, Clone, PartialEq, Eq)]
enum SinkStatus {
    /// The verify-time sink verdict says Hardened.
    Hardened,
    /// Legacy, with the fixed `LegacyReason` Display text.
    Legacy(String),
    /// The sink could not be held and classified; the read detail, on one
    /// line. Verify FAILS on it (plan 126.1-90) and reads no segment.
    Unclassified(String),
}

/// The sink's status together with the holds it was read through (plan
/// 126.1-90, R7-B-WR-01): `held` is `Some` exactly when the sink was held
/// and classified, and the caller keeps it alive across every segment read.
#[cfg(target_os = "windows")]
struct HeldSinkStatus {
    status: SinkStatus,
    held: Option<crate::receipt_sink::HeldVerdict>,
}

/// Hold the sink and read its verdict (read-only: nothing is written). The
/// holds are RETURNED, not dropped, so the segments are read through the
/// held, verified long-form path.
#[cfg(target_os = "windows")]
fn held_sink_status(dir: &Path) -> HeldSinkStatus {
    use crate::receipt_sink::SinkShape;
    match crate::receipt_sink::held_sink_verdict_unhinted(dir) {
        Ok(held) => {
            // Plan 126.1-90 (R7-B-WR-02): the account-independent verify
            // verdict, never the writer verdict relative to the current user.
            let verdict = held.verify_verdict();
            let status = match verdict.shape {
                SinkShape::Hardened => SinkStatus::Hardened,
                SinkShape::Legacy => SinkStatus::Legacy(verdict.reason.to_string()),
            };
            HeldSinkStatus {
                status,
                held: Some(held),
            }
        }
        Err(e) => HeldSinkStatus {
            status: SinkStatus::Unclassified(one_line(&e.to_string())),
            held: None,
        },
    }
}

#[cfg(target_os = "windows")]
impl SinkStatus {
    fn is_hardened(&self) -> bool {
        matches!(self, SinkStatus::Hardened)
    }

    /// The JSON `sink_shape` value.
    fn shape(&self) -> &'static str {
        match self {
            SinkStatus::Hardened => "Hardened",
            SinkStatus::Legacy(_) => "Legacy",
            SinkStatus::Unclassified(_) => "unclassified",
        }
    }

    /// The JSON `sink_reason` value.
    fn reason(&self) -> String {
        match self {
            SinkStatus::Hardened => crate::receipt_sink::LegacyReason::None.to_string(),
            SinkStatus::Legacy(reason) | SinkStatus::Unclassified(reason) => reason.clone(),
        }
    }

    /// The human `sink:` line.
    fn line(&self) -> String {
        match self {
            SinkStatus::Hardened => "sink: Hardened".to_string(),
            SinkStatus::Legacy(reason) => format!("sink: Legacy ({reason})"),
            SinkStatus::Unclassified(detail) => format!("sink: unclassified ({detail})"),
        }
    }
}

/// `text` with every line break replaced by a space.
#[cfg(target_os = "windows")]
fn one_line(text: &str) -> String {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// The fixed verdict of every expected segment when the sink could not be
/// held and classified (plan 126.1-90): no segment is opened.
#[cfg(target_os = "windows")]
const SINK_UNCLASSIFIED_SEGMENT_VERDICT: &str =
    "FAILED (not read: the sink could not be held and classified)";

/// The fixed detail that goes with [`SINK_UNCLASSIFIED_SEGMENT_VERDICT`].
#[cfg(target_os = "windows")]
const SINK_UNCLASSIFIED_SEGMENT_DETAIL: &str = "no segment was opened: a path whose sink \
     verdict could not be read is never read through";

/// The `ActionRequired` `expected` text of a verified session on a sink that
/// is not Hardened (plan 126.1-90, exit 2).
#[cfg(target_os = "windows")]
const VERIFY_EXPECTED_HARDENED_SINK: &str = "a Hardened receipt sink";

/// The whole verify result for one session. `pub(crate)` (fields private)
/// since plan 126.1-78 Task 3: the end-to-end Low-IL forgery probe in
/// `exec_strategy_windows/sink_acl_probe_tests.rs` verifies through it.
#[cfg(target_os = "windows")]
pub(crate) struct VerifyReport {
    session_id: String,
    segments: Vec<(SegmentKind, SegmentVerdict)>,
    sink: SinkStatus,
    /// The held sink's owner SID (information only, plan 126.1-90: it does
    /// not affect the verdict, which is account-independent); `None` when the
    /// sink was not held (or the status was injected by a test).
    sink_owner_sid: Option<String>,
}

#[cfg(target_os = "windows")]
impl VerifyReport {
    /// Every expected segment verified, AND the sink was held and classified
    /// (plan 126.1-90: an unclassified sink fails, whatever its segments).
    fn all_ok(&self) -> bool {
        !matches!(self.sink, SinkStatus::Unclassified(_))
            && !self.segments.is_empty()
            && self.segments.iter().all(|(_, v)| v.is_verified())
    }

    /// The JSON `sink_hardened` value: the sink's verify-time verdict is
    /// Hardened.
    fn sink_hardened(&self) -> bool {
        self.sink.is_hardened()
    }

    /// The JSON `session_writer_sid` value (plan 126.1-90, information
    /// only): the primary segment's protected writer or legacy owner, else
    /// the broker segment's, else `None`. It never affects the verdict: the
    /// writer is NOT a safe reference for the sink rule, because a sink
    /// owner who is also the writer is exactly the ForeignOwner case (user B
    /// owning a capped sink, with a pre-cap WRITE_DAC handle, can replace V's
    /// segment with a chain-valid one of B's).
    fn session_writer_sid(&self) -> Option<&str> {
        let of_kind = |kind: SegmentKind| {
            self.segments.iter().find_map(|(k, v)| match v {
                SegmentVerdict::Verified {
                    provenance: Provenance::Protected { writer },
                    ..
                } if *k == kind => Some(writer.as_str()),
                SegmentVerdict::Verified {
                    provenance: Provenance::Legacy { owner },
                    ..
                } if *k == kind => Some(owner.as_str()),
                _ => None,
            })
        };
        of_kind(SegmentKind::Primary).or_else(|| of_kind(SegmentKind::Broker))
    }

    /// `failed`; else `legacy-sink` when the sink is not Hardened (plan
    /// 126.1-78: never `protected` there); else `legacy-unprotected` (a
    /// verified legacy segment) or `protected`.
    fn provenance_label(&self) -> &'static str {
        if !self.all_ok() {
            return "failed";
        }
        if !self.sink.is_hardened() {
            return "legacy-sink";
        }
        let any_legacy = self.segments.iter().any(|(_, v)| {
            matches!(
                v,
                SegmentVerdict::Verified {
                    provenance: Provenance::Legacy { .. },
                    ..
                }
            )
        });
        if any_legacy {
            "legacy-unprotected"
        } else {
            "protected"
        }
    }
}

/// Hold the sink, read its verdict, and check every segment of `session_id`
/// THROUGH THE HELD SINK (plan 126.1-90, R7-B-WR-01): the holds stay alive
/// across every read, the segment paths are joined onto the held, verified
/// long-form path (`held.held.path()`), and each name is probed no-follow.
/// A sink that cannot be held and classified (a reparse point at any
/// component, an unreadable descriptor, ...) yields a FAILED report in which
/// no segment is opened: nothing behind such a path is read.
///
/// # Errors
///
/// `Err` when `session_id` is not filename-safe or no segment exists.
#[cfg(target_os = "windows")]
pub(crate) fn build_verify_report(session_id: &str, dir: &Path) -> Result<VerifyReport> {
    let HeldSinkStatus { status, held } = held_sink_status(dir);
    match held {
        Some(held) => {
            let mut report =
                build_verify_report_with_sink_status(session_id, held.held.path(), status)?;
            report.sink_owner_sid = held.owner_sid();
            // `held` (the sink and parent holds) is dropped only here, after
            // every segment was read.
            drop(held);
            Ok(report)
        }
        None => unclassified_sink_report(session_id, dir, status),
    }
}

/// The report for a sink that could not be held and classified: every
/// expected segment is FAILED as not read, and nothing under `dir` is opened.
///
/// # Errors
///
/// `Err` when `session_id` is not filename-safe.
#[cfg(target_os = "windows")]
fn unclassified_sink_report(
    session_id: &str,
    dir: &Path,
    sink: SinkStatus,
) -> Result<VerifyReport> {
    // Validates the id only (a path join, no I/O).
    validated_primary_path(session_id, dir)?;
    Ok(VerifyReport {
        session_id: session_id.to_string(),
        segments: vec![(
            SegmentKind::Primary,
            SegmentVerdict::failed(
                SINK_UNCLASSIFIED_SEGMENT_VERDICT,
                SINK_UNCLASSIFIED_SEGMENT_DETAIL,
            ),
        )],
        sink,
        sink_owner_sid: None,
    })
}

/// The segment checks of [`build_verify_report`] under `dir`, with the sink
/// status given (the injected-status tests call it directly). Each segment
/// name is probed no-follow ([`probe_session_segments`]).
///
/// # Errors
///
/// As [`build_verify_report`].
#[cfg(target_os = "windows")]
fn build_verify_report_with_sink_status(
    session_id: &str,
    dir: &Path,
    sink: SinkStatus,
) -> Result<VerifyReport> {
    let segments = probe_session_segments(dir, session_id)?;
    if segments.is_empty() {
        return Err(NonoError::Snapshot(format!(
            "receipt verify: no receipt segment found for session {session_id} — absence of a \
             receipt is not proof of integrity; fail-closed (checked both {session_id}.jsonl \
             and {session_id}.broker.jsonl)"
        )));
    }
    let state_of = |seg: &SegmentFile, probe: &SegmentProbe| match probe {
        SegmentProbe::Present => load_segment_state(&seg.path, session_id, seg.kind),
        SegmentProbe::Refused(reason) => SegmentState::Foreign(ForeignSegment {
            reason: (*reason).to_string(),
            named_writer: None,
        }),
        SegmentProbe::Unprobeable(e) => SegmentState::Unreadable(e.clone()),
    };
    let primary = segments
        .iter()
        .find(|(s, _)| s.kind == SegmentKind::Primary)
        .map(|(s, probe)| state_of(s, probe));
    let broker = segments
        .iter()
        .find(|(s, _)| s.kind == SegmentKind::Broker)
        .map(|(s, probe)| state_of(s, probe));

    let mut out = Vec::new();
    // The broker expectation is decided only from a primary segment that
    // passed its provenance and chain checks; otherwise it is unknown (None)
    // and verify fails on the primary anyway.
    let mut expectation: Option<Option<TokenArm>> = None;
    match &primary {
        Some(state) => {
            let verdict = verdict_alone(state);
            if let (
                true,
                SegmentState::Read {
                    chain: Ok(records), ..
                },
            ) = (verdict.is_verified(), state)
            {
                expectation = Some(expected_broker_arm(records));
            }
            out.push((SegmentKind::Primary, verdict));
        }
        None => out.push((
            SegmentKind::Primary,
            SegmentVerdict::failed(
                "FAILED (missing primary segment)",
                format!(
                    "{session_id}.jsonl is absent; a broker segment alone is not a session's \
                     record"
                ),
            ),
        )),
    }
    match (&broker, expectation) {
        (Some(broker), expectation) => {
            let consistency = primary
                .as_ref()
                .and_then(|primary| broker_consistency(primary, broker));
            let verdict = match (consistency, broker, expectation) {
                (Some(verdict), _, _) => verdict,
                (None, SegmentState::Read { .. }, Some(None)) => SegmentVerdict::failed(
                    "FAILED (not produced by this session's launch)",
                    "the primary segment's last record is not a Ran launch through the broker, \
                     so this session expects no broker segment",
                ),
                (None, broker, _) => verdict_alone(broker),
            };
            out.push((SegmentKind::Broker, verdict));
        }
        (None, Some(Some(arm))) => out.push((
            SegmentKind::Broker,
            SegmentVerdict::failed(
                format!("MISSING (expected for token arm {arm:?})"),
                "the primary segment's last record is a Ran launch through the broker, which \
                 writes its own segment; it is absent",
            ),
        )),
        (None, _) => {}
    }
    Ok(VerifyReport {
        session_id: session_id.to_string(),
        segments: out,
        sink,
        sink_owner_sid: None,
    })
}

#[cfg(target_os = "windows")]
pub(crate) fn verify_report_json(report: &VerifyReport) -> serde_json::Value {
    // Plan 126.1-78: on a sink that is not Hardened every verified segment's
    // provenance is `legacy-sink`, whatever the file's own shape.
    let segment_provenance = |own: &'static str| {
        if report.sink.is_hardened() {
            own
        } else {
            "legacy-sink"
        }
    };
    let segments: Vec<serde_json::Value> = report
        .segments
        .iter()
        .map(|(kind, verdict)| match verdict {
            SegmentVerdict::Verified {
                count,
                provenance: Provenance::Protected { writer },
            } => serde_json::json!({
                "segment": kind.label(),
                "verified": true,
                "record_count": count,
                "provenance": segment_provenance("protected"),
                "writer_sid": writer,
            }),
            SegmentVerdict::Verified {
                count,
                provenance: Provenance::Legacy { owner },
            } => serde_json::json!({
                "segment": kind.label(),
                "verified": true,
                "record_count": count,
                "provenance": segment_provenance("legacy-unprotected"),
                "owner_sid": owner,
                "verdict": LEGACY_VERDICT,
            }),
            SegmentVerdict::Failed { verdict, detail } => serde_json::json!({
                "segment": kind.label(),
                "verified": false,
                "error": format!("{verdict}: {detail}"),
            }),
        })
        .collect();
    serde_json::json!({
        "session_id": report.session_id,
        "verified": report.all_ok(),
        "provenance": report.provenance_label(),
        // Plan 126.1-90: a consumer keys on `sink_hardened` (and the exit
        // code), never on `verified` alone.
        "sink_hardened": report.sink_hardened(),
        "sink_shape": report.sink.shape(),
        "sink_reason": report.sink.reason(),
        // Information only (plan 126.1-90): neither SID affects the verdict
        // (see `VerifyReport::session_writer_sid`).
        "sink_owner_sid": report.sink_owner_sid,
        "session_writer_sid": report.session_writer_sid(),
        "claim": "tamper-evident: an edit is detectable (keyless hash chain, D-25) — this \
                  does not prove who wrote it",
        "provenance_note": PROVENANCE_NOTE,
        "segments": segments,
    })
}

/// The human verify output, one string per line (uncoloured; the caller
/// colours the result line).
#[cfg(target_os = "windows")]
fn verify_report_lines(report: &VerifyReport) -> Vec<String> {
    let mut lines = Vec::new();
    for (kind, verdict) in &report.segments {
        lines.push(match verdict {
            SegmentVerdict::Verified {
                count,
                provenance: Provenance::Protected { writer },
            } if report.sink.is_hardened() => format!(
                "{} segment: verified — {count} record(s), chain intact; protected segment, \
                 writer {writer}",
                kind.label()
            ),
            // Plan 126.1-78: the file's shape is not a protection on a sink
            // that does not protect it.
            SegmentVerdict::Verified {
                count,
                provenance: Provenance::Protected { writer },
            } => format!(
                "{} segment: verified — {count} record(s), chain intact; protected-shape \
                 segment on a sink that is not Hardened ({}), writer {writer}",
                kind.label(),
                report.sink.reason()
            ),
            SegmentVerdict::Verified {
                count,
                provenance: Provenance::Legacy { owner },
            } if report.sink.is_hardened() => format!(
                "{} segment: {LEGACY_VERDICT} — {count} record(s), chain intact; owner {owner}",
                kind.label()
            ),
            SegmentVerdict::Verified {
                count,
                provenance: Provenance::Legacy { owner },
            } => format!(
                "{} segment: {LEGACY_VERDICT} — {count} record(s), chain intact; owner {owner}; \
                 on a sink that is not Hardened ({})",
                kind.label(),
                report.sink.reason()
            ),
            SegmentVerdict::Failed { verdict, detail } => {
                format!("{} segment: {verdict} — {detail}", kind.label())
            }
        });
    }
    lines.push(report.sink.line());
    lines.push(String::new());
    lines.push(match (report.provenance_label(), &report.sink) {
        ("protected", _) => "Result: tamper-evident — an edit is detectable (keyless hash chain, \
                             D-25; this does not prove who wrote it)."
            .to_string(),
        // Plan 126.1-90: a verified session on a sink that is not Hardened
        // exits 2, and the line says so first.
        ("legacy-sink", sink) => format!(
            "Result: verified, but the sink is not hardened (exit 2): chain intact (keyless \
             hash chain, D-25; this does not prove who wrote it); the sink is not Hardened, so \
             {} — a principal it names could have replaced or removed segments.",
            sink.reason()
        ),
        ("legacy-unprotected", _) => format!(
            "Result: {LEGACY_VERDICT} — an edit is detectable (keyless hash chain, D-25; this \
             does not prove who wrote it)."
        ),
        (_, SinkStatus::Unclassified(detail)) => format!(
            "Result: FAILED — the sink could not be held and classified ({detail}); no segment \
             was read."
        ),
        _ => "Result: FAILED — a segment failed its chain or provenance check.".to_string(),
    });
    lines.push(format!("Provenance: {PROVENANCE_NOTE}."));
    lines
}

/// Windows: provenance, writer consistency and chain for every segment (plan
/// 126.1-62); see the section comment above.
///
/// The exit decision (plan 126.1-90, R7-B-WR-01): `Ok` (exit 0) ONLY when
/// every expected segment verified AND the sink is Hardened; a verified
/// session on a Legacy sink is [`NonoError::ActionRequired`] (main.rs exits
/// 2); anything that did not verify, an unclassified sink included, is a
/// `Snapshot` error (exit 1). The report is printed first in every case.
#[cfg(target_os = "windows")]
fn cmd_verify_in_dir(args: &ReceiptVerifyArgs, dir: &Path) -> Result<()> {
    let report = build_verify_report(&args.session_id, dir)?;
    let all_ok = report.all_ok();
    if args.json {
        let pretty = serde_json::to_string_pretty(&verify_report_json(&report))
            .map_err(|e| NonoError::Snapshot(format!("JSON serialization failed: {e}")))?;
        println!("{pretty}");
    } else {
        eprintln!(
            "{} Receipt verification for session: {}",
            prefix(),
            args.session_id.white().bold(),
        );
        for line in verify_report_lines(&report) {
            if line.starts_with("Result:") {
                if all_ok && !report.sink.is_hardened() {
                    eprintln!("  {}", line.yellow());
                } else if all_ok {
                    eprintln!("  {}", line.green());
                } else {
                    eprintln!("  {}", line.red());
                }
            } else {
                eprintln!("  {line}");
            }
        }
    }
    verify_exit_decision(&report)
}

/// The exit decision of [`cmd_verify_in_dir`] (Windows), over the report
/// alone: see that function's doc.
///
/// # Errors
///
/// `Snapshot` when the session did not verify; `ActionRequired` when it
/// verified on a sink that is not Hardened.
#[cfg(target_os = "windows")]
fn verify_exit_decision(report: &VerifyReport) -> Result<()> {
    match crate::receipt_sink::SinkVerdict::verify_exit_code(
        report.all_ok(),
        report.sink_hardened(),
    ) {
        0 => Ok(()),
        2 => Err(NonoError::ActionRequired {
            expected: VERIFY_EXPECTED_HARDENED_SINK.to_string(),
            actual: format!("Legacy ({})", report.sink.reason()),
            resolve_via: crate::receipt_sink::SINK_HINT_POINTER.trim().to_string(),
        }),
        _ => Err(NonoError::Snapshot(format!(
            "receipt verification failed for session {}",
            report.session_id
        ))),
    }
}

/// Strictly read `path`'s records and recompute-and-compare its whole
/// chain. Returns the verified record count on success. The chain-only
/// check: the Windows verifier reads through
/// `read_segment_with_provenance` instead.
#[cfg(any(not(target_os = "windows"), test))]
fn verify_segment_file(path: &Path) -> Result<usize> {
    let records = read_segment(path)?;
    verify_records(&records)?;
    Ok(records.len())
}

/// The fail-closed recompute-and-compare core (RCPT-02/D-09). Walks
/// `records` from genesis, re-deriving each record's leaf hash and chain
/// head from its OWN embedded `receipt` via the same keyless construction
/// the writer used (`nono::hash_receipt_event`/`nono::hash_receipt_chain`),
/// and checks:
///
/// - `records` is non-empty — an EMPTY segment must not report verified
///   (absence of evidence is never proof of integrity).
/// - each record's `sequence` is exactly the expected monotonic value (a
///   deleted or reordered record breaks this).
/// - each record's `prev_head` equals the PREVIOUS record's `chain_head`
///   (or `None` at sequence 0) — catches a re-parented chain.
/// - the recomputed leaf hash matches the stored `leaf_hash` — catches any
///   edit to the embedded `receipt` (including a single-byte edit).
/// - the recomputed chain head matches the stored `chain_head`.
///
/// # Errors
///
/// Returns `Err` with a message naming which check failed and at which
/// sequence number, on the FIRST failure encountered.
fn verify_records(records: &[ReceiptRecord]) -> Result<()> {
    if records.is_empty() {
        return Err(NonoError::Snapshot(
            "receipt verify: segment contains zero records — absence of a receipt is not proof \
             of integrity, fail-closed"
                .to_string(),
        ));
    }

    let mut expected_prev: Option<ContentHash> = None;
    let mut expected_sequence: u64 = 0;
    for record in records {
        if record.sequence != expected_sequence {
            return Err(NonoError::Snapshot(format!(
                "receipt verify: sequence out of order — expected {expected_sequence}, found {} \
                 (a record was reordered or deleted)",
                record.sequence
            )));
        }
        if record.prev_head != expected_prev {
            return Err(NonoError::Snapshot(format!(
                "receipt verify: prev_head mismatch at sequence {} — the chain was re-parented \
                 or reordered",
                record.sequence
            )));
        }

        let event_bytes = serde_json::to_vec(&record.receipt).map_err(|e| {
            NonoError::Snapshot(format!(
                "receipt verify: failed to re-serialize the receipt at sequence {}: {e}",
                record.sequence
            ))
        })?;
        let recomputed_leaf = hash_receipt_event(&event_bytes);
        if recomputed_leaf != record.leaf_hash {
            return Err(NonoError::Snapshot(format!(
                "receipt verify: leaf hash mismatch at sequence {} — the stored receipt content \
                 does not match its recorded hash (tampered)",
                record.sequence
            )));
        }

        let recomputed_head = hash_receipt_chain(expected_prev.as_ref(), &recomputed_leaf);
        if recomputed_head != record.chain_head {
            return Err(NonoError::Snapshot(format!(
                "receipt verify: chain head mismatch at sequence {} — recompute-and-compare \
                 failed",
                record.sequence
            )));
        }

        expected_prev = Some(record.chain_head);
        expected_sequence = expected_sequence.saturating_add(1);
    }
    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use nono::{EntryPath, LayerId, LayerReceiptRow, SessionOutcome, TokenArm};
    use tempfile::tempdir;

    fn receipt_with(
        session_id: &str,
        outcome: SessionOutcome,
        token_arm: Option<TokenArm>,
        entry_path: EntryPath,
    ) -> EnforcementReceipt {
        EnforcementReceipt {
            schema_version: nono::RECEIPT_SCHEMA_VERSION,
            token_arm,
            entry_path,
            ..sample_receipt(session_id, outcome)
        }
    }

    /// A valid keyless chain over `receipts`, in order.
    fn chain_of(receipts: Vec<EnforcementReceipt>) -> Vec<ReceiptRecord> {
        let mut out = Vec::new();
        let mut prev: Option<ContentHash> = None;
        for (i, receipt) in receipts.into_iter().enumerate() {
            let leaf = hash_receipt_event(&serde_json::to_vec(&receipt).unwrap());
            let head = hash_receipt_chain(prev.as_ref(), &leaf);
            out.push(ReceiptRecord {
                sequence: i as u64,
                prev_head: prev,
                leaf_hash: leaf,
                chain_head: head,
                receipt,
            });
            prev = Some(head);
        }
        out
    }

    fn records_text(records: &[ReceiptRecord]) -> String {
        records
            .iter()
            .map(|r| format!("{}\n", serde_json::to_string(r).unwrap()))
            .collect()
    }

    /// Write `bytes` into a NEW protected chain file with `entries` as its
    /// DACL. The creating handle gets write access regardless of the DACL
    /// (`nono::create_file_with_protected_dacl`), so a fixture can carry a
    /// shape the current user could not otherwise write.
    #[cfg(target_os = "windows")]
    fn write_protected_fixture_entries(path: &Path, bytes: &[u8], entries: &[nono::ProtectedAce]) {
        use std::io::Write as _;
        use windows_sys::Win32::Storage::FileSystem::{FILE_WRITE_DATA, SYNCHRONIZE};
        let mut file =
            nono::create_file_with_protected_dacl(path, entries, FILE_WRITE_DATA | SYNCHRONIZE)
                .unwrap();
        file.write_all(bytes).unwrap();
    }

    /// The writer's exact chain-file shape (`receipt_sink::chain_file_entries`)
    /// naming `user_sid`.
    #[cfg(target_os = "windows")]
    fn write_protected_fixture(path: &Path, bytes: &[u8], user_sid: &str) {
        write_protected_fixture_entries(
            path,
            bytes,
            &crate::receipt_sink::chain_file_entries(user_sid),
        );
    }

    /// A session segment as a real writer would leave it: a protected chain
    /// file for the current user on Windows, a plain file elsewhere (D-18:
    /// no provenance is checked off Windows).
    fn write_session_fixture(path: &Path, records: &[ReceiptRecord]) {
        #[cfg(target_os = "windows")]
        write_protected_fixture(
            path,
            records_text(records).as_bytes(),
            &nono::current_user_sid_string().unwrap(),
        );
        #[cfg(not(target_os = "windows"))]
        std::fs::write(path, records_text(records)).unwrap();
    }

    fn sample_receipt(session_id: &str, outcome: SessionOutcome) -> EnforcementReceipt {
        EnforcementReceipt {
            schema_version: nono::RECEIPT_SCHEMA_VERSION,
            session_id: session_id.to_string(),
            pid: 4242,
            entry_path: EntryPath::DirectCli,
            token_arm: None,
            outcome,
            layers: LayerId::ALL
                .iter()
                .map(|id| LayerReceiptRow {
                    id: *id,
                    status: LayerAttestationStatus::Confirmed,
                })
                .collect(),
        }
    }

    fn write_record(path: &Path, record: &ReceiptRecord) {
        let mut contents = std::fs::read_to_string(path).unwrap_or_default();
        contents.push_str(&serde_json::to_string(record).unwrap());
        contents.push('\n');
        std::fs::write(path, contents).unwrap();
    }

    /// Builds a valid, on-disk, two-record chain for `session_id` under
    /// `dir`, returning the two parsed [`ReceiptRecord`]s for the caller to
    /// tamper with.
    fn write_valid_two_record_chain(dir: &Path, session_id: &str) -> (PathBuf, Vec<ReceiptRecord>) {
        let path = dir.join(format!("{session_id}.jsonl"));

        let receipt_a = sample_receipt(session_id, SessionOutcome::Ran);
        let event_bytes_a = serde_json::to_vec(&receipt_a).unwrap();
        let leaf_a = hash_receipt_event(&event_bytes_a);
        let head_a = hash_receipt_chain(None, &leaf_a);
        let record_a = ReceiptRecord {
            sequence: 0,
            prev_head: None,
            leaf_hash: leaf_a,
            chain_head: head_a,
            receipt: receipt_a,
        };
        write_record(&path, &record_a);

        let receipt_b = sample_receipt(session_id, SessionOutcome::Refused);
        let event_bytes_b = serde_json::to_vec(&receipt_b).unwrap();
        let leaf_b = hash_receipt_event(&event_bytes_b);
        let head_b = hash_receipt_chain(Some(&head_a), &leaf_b);
        let record_b = ReceiptRecord {
            sequence: 1,
            prev_head: Some(head_a),
            leaf_hash: leaf_b,
            chain_head: head_b,
            receipt: receipt_b,
        };
        write_record(&path, &record_b);

        (path, vec![record_a, record_b])
    }

    // -----------------------------------------------------------------
    // Test 1 (behavior): cmd_verify on an untouched chain succeeds.
    // -----------------------------------------------------------------
    #[test]
    fn verify_records_accepts_an_untouched_valid_chain() {
        let dir = tempdir().unwrap();
        let (_path, records) = write_valid_two_record_chain(dir.path(), "verify-ok-session");
        verify_records(&records).expect("an untouched, correctly-chained receipt must verify");
    }

    #[test]
    fn verify_segment_file_reads_and_verifies_a_real_file() {
        let dir = tempdir().unwrap();
        let (path, records) = write_valid_two_record_chain(dir.path(), "verify-file-session");
        let count = verify_segment_file(&path).expect("file must verify");
        assert_eq!(count, records.len());
    }

    // -----------------------------------------------------------------
    // Test 2 (perturbation proof, D-25's chain construction): hand-edit
    // exactly one byte of a stored record's JSON content on disk, leaving
    // the file otherwise well-formed JSONL, and assert cmd_verify reports
    // a mismatch.
    // -----------------------------------------------------------------
    #[test]
    fn tamper_one_byte_of_the_receipt_content_fails_verification() {
        let dir = tempdir().unwrap();
        let (path, _records) = write_valid_two_record_chain(dir.path(), "tamper-content-session");

        let contents = std::fs::read_to_string(&path).unwrap();
        // Hand-edit exactly one byte of the FIRST record's embedded
        // receipt content: pid 4242 -> 4243 (a single ASCII digit flip),
        // leaving the file otherwise well-formed JSONL — the file must
        // still parse as valid JSON, isolating this test to the
        // recompute-and-compare check rather than JSON-syntax rejection.
        let tampered = contents.replacen("\"pid\":4242", "\"pid\":4243", 1);
        assert_ne!(
            tampered, contents,
            "the pid substring must actually be present to tamper — test setup is broken"
        );
        std::fs::write(&path, &tampered).unwrap();

        let err = verify_segment_file(&path)
            .expect_err("a single hand-edited byte in the receipt content must fail verification");
        let msg = err.to_string();
        assert!(
            msg.contains("leaf hash mismatch") || msg.contains("mismatch"),
            "expected a hash-mismatch error, got: {msg}"
        );
    }

    #[test]
    fn tamper_one_byte_of_the_stored_leaf_hash_fails_verification() {
        let dir = tempdir().unwrap();
        let (path, records) = write_valid_two_record_chain(dir.path(), "tamper-hash-session");
        let contents = std::fs::read_to_string(&path).unwrap();
        let real_leaf_hex = records[0].leaf_hash.to_string();
        let mut tampered_hex = real_leaf_hex.clone();
        // Flip exactly one hex character in the stored leaf_hash string.
        let flip_char = if tampered_hex.starts_with('0') {
            '1'
        } else {
            '0'
        };
        tampered_hex.replace_range(0..1, &flip_char.to_string());
        let tampered = contents.replacen(&real_leaf_hex, &tampered_hex, 1);
        assert_ne!(
            tampered, contents,
            "leaf_hash substring must be present to tamper"
        );
        std::fs::write(&path, &tampered).unwrap();

        let err = verify_segment_file(&path)
            .expect_err("a tampered stored leaf_hash must fail verification");
        assert!(err.to_string().contains("mismatch"));
    }

    // -----------------------------------------------------------------
    // Additional fail-closed proofs demanded by this plan's
    // critical_repo_constraints #5.
    // -----------------------------------------------------------------
    #[test]
    fn empty_segment_never_reports_verified() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("empty-session.jsonl");
        std::fs::write(&path, b"").unwrap();
        let err = verify_segment_file(&path).expect_err("an empty segment must never verify");
        assert!(err.to_string().contains("zero records"));
    }

    #[test]
    fn missing_segment_is_an_error_not_a_silent_pass() {
        // Hermetic: exercises the REAL cmd_verify_in_dir entry point (not
        // just the low-level helpers) against an empty tempdir, rather than
        // the platform's real, non-overridable sink_dir() — see
        // cmd_list_in_dir's doc for why this split exists.
        let dir = tempdir().unwrap();
        let err = cmd_verify_in_dir(
            &ReceiptVerifyArgs {
                session_id: "no-such-session".to_string(),
                json: false,
                help: None,
            },
            dir.path(),
        )
        .expect_err("verifying a session with no receipt segment must fail closed");
        assert!(
            err.to_string().contains("no receipt segment found"),
            "expected a 'no receipt segment found' error, got: {err}"
        );
    }

    #[test]
    fn truncated_trailing_line_fails_to_parse() {
        let dir = tempdir().unwrap();
        let (path, records) = write_valid_two_record_chain(dir.path(), "truncate-session");
        let mut contents = std::fs::read_to_string(&path).unwrap();
        // Truncate mid-way through the second (last) JSON line, simulating
        // a crash during a flush — leaves a syntactically invalid trailing
        // line.
        let second_line_start = contents.find('\n').unwrap() + 1;
        let cut_at = second_line_start + 20.min(contents.len() - second_line_start);
        contents.truncate(cut_at);
        std::fs::write(&path, &contents).unwrap();

        let err = verify_segment_file(&path)
            .expect_err("a truncated trailing line must fail to parse, not silently pass");
        assert!(err.to_string().contains("failed to parse"));
        assert_eq!(
            records.len(),
            2,
            "sanity: the untouched fixture had 2 records"
        );
    }

    #[test]
    fn deleted_non_tail_record_breaks_sequence_continuity() {
        let dir = tempdir().unwrap();
        let (path, records) = write_valid_two_record_chain(dir.path(), "delete-mid-session");
        // Simulate deleting the FIRST record while leaving the second
        // record's own sequence/prev_head untouched — this is the "not
        // renumbered" deletion shape a naive edit would produce.
        let second_line = serde_json::to_string(&records[1]).unwrap();
        std::fs::write(&path, format!("{second_line}\n")).unwrap();

        let err = verify_segment_file(&path)
            .expect_err("deleting a non-tail record must break sequence continuity");
        assert!(
            err.to_string().contains("sequence out of order"),
            "expected a sequence-order error, got: {err}"
        );
    }

    #[test]
    fn reparented_prev_head_is_detected() {
        let dir = tempdir().unwrap();
        let (path, records) = write_valid_two_record_chain(dir.path(), "reparent-session");
        let mut second = records[1].clone();
        // Re-parent record 1 onto a fabricated prev_head that does not
        // match record 0's real chain_head.
        second.prev_head = Some(hash_receipt_event(b"a-different-fabricated-parent"));
        let first_line = serde_json::to_string(&records[0]).unwrap();
        let second_line = serde_json::to_string(&second).unwrap();
        std::fs::write(&path, format!("{first_line}\n{second_line}\n")).unwrap();

        let err = verify_segment_file(&path)
            .expect_err("a re-parented prev_head must be detected, not just a wrong leaf_hash");
        assert!(
            err.to_string().contains("prev_head mismatch"),
            "expected a prev_head-mismatch error, got: {err}"
        );
    }

    // -----------------------------------------------------------------
    // Test 3: cmd_list/cmd_show correctly read receipts written by EITHER
    // writer implementation — proving the shared JSONL envelope shape
    // convention holds across both.
    // -----------------------------------------------------------------
    #[test]
    fn read_segment_parses_a_broker_shaped_record_identically_to_a_primary_one() {
        let dir = tempdir().unwrap();
        // A "broker-shaped" record: same field names/types as
        // ReceiptRecord, entry_path: Broker, token_arm: None (matching
        // 118-06's BrokerReceiptRecord's construction exactly).
        let receipt = EnforcementReceipt {
            schema_version: nono::RECEIPT_SCHEMA_VERSION,
            session_id: "broker-session".to_string(),
            pid: 9999,
            entry_path: EntryPath::Broker,
            token_arm: None,
            outcome: SessionOutcome::Ran,
            layers: LayerId::ALL
                .iter()
                .map(|id| LayerReceiptRow {
                    id: *id,
                    status: LayerAttestationStatus::Unconfirmed,
                })
                .collect(),
        };
        let event_bytes = serde_json::to_vec(&receipt).unwrap();
        let leaf = hash_receipt_event(&event_bytes);
        let head = hash_receipt_chain(None, &leaf);
        let record = ReceiptRecord {
            sequence: 0,
            prev_head: None,
            leaf_hash: leaf,
            chain_head: head,
            receipt,
        };
        let path = dir.path().join("broker-session.broker.jsonl");
        write_record(&path, &record);

        let parsed = read_segment(&path).expect("must parse a broker-writer-shaped record");
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].receipt.entry_path, EntryPath::Broker);
        verify_records(&parsed).expect("a broker-shaped record must also recompute-and-compare");
    }

    #[test]
    fn discover_segments_classifies_primary_and_broker_files_separately() {
        let dir = tempdir().unwrap();
        write_valid_two_record_chain(dir.path(), "mixed-session");
        // Add a same-session-id broker segment too.
        let receipt = sample_receipt("mixed-session", SessionOutcome::Ran);
        let event_bytes = serde_json::to_vec(&receipt).unwrap();
        let leaf = hash_receipt_event(&event_bytes);
        let head = hash_receipt_chain(None, &leaf);
        let record = ReceiptRecord {
            sequence: 0,
            prev_head: None,
            leaf_hash: leaf,
            chain_head: head,
            receipt,
        };
        write_record(&dir.path().join("mixed-session.broker.jsonl"), &record);

        let segments = discover_segments(dir.path()).expect("discovery must succeed");
        assert_eq!(
            segments.len(),
            2,
            "expected exactly one primary + one broker segment"
        );
        assert!(segments.iter().any(|s| s.kind == SegmentKind::Primary));
        assert!(segments.iter().any(|s| s.kind == SegmentKind::Broker));
        assert!(segments.iter().all(|s| s.session_id == "mixed-session"));

        let for_session = segments_for_session(dir.path(), "mixed-session")
            .expect("segments_for_session must succeed");
        assert_eq!(for_session.len(), 2);
    }

    /// Test 3 (behavior, full command entry points): `cmd_list_in_dir` and
    /// `cmd_show_in_dir` — the actual functions `run_receipt` dispatches
    /// to, not just their low-level helpers — correctly read a directory
    /// containing BOTH a primary (`nono.exe`/`nono-agentd.exe`-shaped) and
    /// a broker (`nono-shell-broker.exe`-shaped) segment for the SAME
    /// session id, in both human-readable and `--json` modes, and
    /// `cmd_verify_in_dir` recompute-and-compares BOTH segments
    /// successfully — proving the shared JSONL envelope shape convention
    /// actually holds across both real writer implementations, not just
    /// the parser in isolation.
    #[test]
    fn cmd_list_show_verify_all_succeed_against_a_mixed_primary_and_broker_directory() {
        // Plan 126.1-62: the segments are written through
        // `write_session_fixture` (protected chain files on Windows, so the
        // provenance check passes), and the primary records a broker-arm
        // launch, so the broker segment is the one this session expects.
        let dir = tempdir().unwrap();
        let primary = chain_of(vec![receipt_with(
            "mixed-cmd-session",
            SessionOutcome::Ran,
            Some(TokenArm::BrokerLaunch),
            EntryPath::DirectCli,
        )]);
        write_session_fixture(&dir.path().join("mixed-cmd-session.jsonl"), &primary);
        let broker = chain_of(vec![receipt_with(
            "mixed-cmd-session",
            SessionOutcome::Ran,
            None,
            EntryPath::Broker,
        )]);
        write_session_fixture(&dir.path().join("mixed-cmd-session.broker.jsonl"), &broker);

        for json in [false, true] {
            cmd_list_in_dir(&ReceiptListArgs { json, help: None }, dir.path())
                .expect("cmd_list_in_dir must succeed against a mixed primary+broker directory");
            cmd_show_in_dir(
                &ReceiptShowArgs {
                    session_id: "mixed-cmd-session".to_string(),
                    json,
                    help: None,
                },
                dir.path(),
            )
            .expect(
                "cmd_show_in_dir must read BOTH the primary and broker segments for one \
                 session id without error",
            );
            let verified = cmd_verify_in_dir(
                &ReceiptVerifyArgs {
                    session_id: "mixed-cmd-session".to_string(),
                    json,
                    help: None,
                },
                dir.path(),
            );
            // Plan 126.1-90: on Windows a %TEMP% directory is not a Hardened
            // sink, so a session whose every segment verified exits 2
            // (`ActionRequired`), never 0. Off Windows (D-18) the chain-only
            // path is unchanged.
            #[cfg(target_os = "windows")]
            assert_legacy_sink_exit(verified);
            #[cfg(not(target_os = "windows"))]
            verified.expect(
                "cmd_verify_in_dir must recompute-and-compare BOTH the primary and broker \
                 segments successfully — proving the shared envelope shape holds for both \
                 real writer implementations",
            );
        }
    }

    #[test]
    fn discover_segments_on_a_missing_directory_is_empty_not_an_error() {
        let dir = tempdir().unwrap();
        let missing = dir.path().join("does-not-exist");
        let segments = discover_segments(&missing).expect("a missing dir must not be an error");
        assert!(segments.is_empty());
    }

    // -----------------------------------------------------------------
    // Task 3: four-state rendering discovery test (RCPT-03/D-13).
    // -----------------------------------------------------------------

    /// Discovery-based exhaustive-match guard (Test 1): reads THIS FILE's
    /// own source fresh (never `include_str!`) and confirms
    /// `layer_status_label`'s match block names all 4
    /// `LayerAttestationStatus` variants explicitly, with no bare `_ =>`
    /// catch-all arm — mirroring `layer_registry_selfcheck.rs`'s house
    /// idiom. A future 5th variant added to `LayerAttestationStatus`
    /// without updating this function fails this test (a wildcard arm
    /// would silently collapse it into an existing label instead).
    ///
    /// Perturbation proof performed live during this plan's execution
    /// (temporarily collapsing two arms into one `_ =>` arm, observing
    /// this test fail, then reverting) is recorded in this plan's
    /// SUMMARY.md — not committed here, per the plan's own instruction.
    #[test]
    fn layer_attestation_status_rendering_is_exhaustive_with_no_wildcard_arm() {
        let this_file = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("src")
            .join("receipt_commands.rs");
        let src = std::fs::read_to_string(&this_file)
            .unwrap_or_else(|e| panic!("failed to read {}: {e}", this_file.display()));

        let marker = "fn layer_status_label(status: LayerAttestationStatus) -> &'static str {";
        let start = src
            .find(marker)
            .unwrap_or_else(|| panic!("expected to find `{marker}` in {}", this_file.display()));
        let after = &src[start..];
        let open = after
            .find('{')
            .unwrap_or_else(|| panic!("expected an opening brace after `{marker}`"));
        let mut depth: i32 = 0;
        let mut end = None;
        for (i, c) in after[open..].char_indices() {
            match c {
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        end = Some(open + i + 1);
                        break;
                    }
                }
                _ => {}
            }
        }
        let end = end.unwrap_or_else(|| panic!("unbalanced braces scanning `{marker}`"));
        let body = &after[..end];

        for variant in [
            "LayerAttestationStatus::Confirmed",
            "LayerAttestationStatus::EstablishedNotIndependentlyObservable",
            "LayerAttestationStatus::Unconfirmed",
            "LayerAttestationStatus::NotApplicable",
        ] {
            assert!(
                body.contains(variant),
                "layer_status_label's match block no longer names {variant} explicitly — found:\n{body}"
            );
        }
        assert!(
            !body.contains("_ =>"),
            "layer_status_label's match block carries a wildcard `_ =>` arm — RCPT-03 requires \
             an EXHAUSTIVE match with no catch-all, so a future 5th LayerAttestationStatus \
             variant fails the build instead of silently inheriting an existing label:\n{body}"
        );
    }

    /// Non-vacuity guard for the discovery scan above: confirms the marker
    /// string it searches for is actually present at least once (a sanity
    /// floor, the Phase 115 V-01 lesson — a scan that finds nothing must
    /// not silently pass).
    ///
    /// A plain occurrence COUNT can't assert exact uniqueness here: this
    /// very test (and its sibling scan test above) both embed the marker
    /// text as a `let marker = "..."` STRING LITERAL, so a naive
    /// `src.matches(marker).count()` over the WHOLE file counts those two
    /// quoted copies in addition to the one real `fn` definition. Instead,
    /// this asserts the marker appears as a genuine, unquoted `fn`
    /// definition (a line that, once trimmed, starts with the marker
    /// itself — never preceded by a `"`) exactly once — which is what the
    /// scan above actually depends on.
    #[test]
    fn layer_status_label_marker_is_present_exactly_once_as_a_real_definition() {
        let this_file = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("src")
            .join("receipt_commands.rs");
        let src = std::fs::read_to_string(&this_file).unwrap();
        let marker = "fn layer_status_label(status: LayerAttestationStatus) -> &'static str {";
        let real_definition_count = src
            .lines()
            .filter(|line| line.trim_start().starts_with(marker))
            .count();
        assert_eq!(
            real_definition_count, 1,
            "expected the layer_status_label function signature exactly once as a real (unquoted) \
             definition line — found {real_definition_count}"
        );
        assert!(
            src.matches(marker).count() >= real_definition_count,
            "sanity: the raw substring count can never be less than the real-definition count"
        );
    }

    /// Behavioral test (Test 2): construct one receipt per
    /// [`LayerAttestationStatus`] value, render each via the ACTUAL
    /// rendering function used by `cmd_show`, and assert the `Confirmed`
    /// rendering's exact label word never appears as a substring inside
    /// any of the other three renderings — RCPT-03's literal "an
    /// unattested layer never renders as attested" requirement, proven
    /// per-value.
    #[test]
    fn confirmed_label_is_lexically_distinct_from_the_other_three_states() {
        let statuses = [
            LayerAttestationStatus::Confirmed,
            LayerAttestationStatus::EstablishedNotIndependentlyObservable,
            LayerAttestationStatus::Unconfirmed,
            LayerAttestationStatus::NotApplicable,
        ];

        // Build 4 full receipts, one per status value, applied uniformly
        // across the census — then render each via the SAME function
        // cmd_show calls per row.
        let renderings: Vec<(LayerAttestationStatus, String)> = statuses
            .iter()
            .map(|&status| {
                let receipt = EnforcementReceipt {
                    schema_version: nono::RECEIPT_SCHEMA_VERSION,
                    session_id: format!("state-{status:?}"),
                    pid: 1,
                    entry_path: EntryPath::DirectCli,
                    token_arm: None,
                    outcome: SessionOutcome::Ran,
                    layers: vec![LayerReceiptRow {
                        id: LayerId::RestrictedToken,
                        status,
                    }],
                };
                let rendered = layer_status_label(receipt.layers[0].status).to_string();
                (status, rendered)
            })
            .collect();

        let confirmed_label = renderings
            .iter()
            .find(|(s, _)| *s == LayerAttestationStatus::Confirmed)
            .map(|(_, r)| r.clone())
            .expect("Confirmed must be one of the constructed states");

        for (status, rendered) in &renderings {
            if *status == LayerAttestationStatus::Confirmed {
                continue;
            }
            assert!(
                !rendered.contains(confirmed_label.as_str()),
                "non-Confirmed state {status:?} rendered as {rendered:?}, which contains the \
                 Confirmed label {confirmed_label:?} as a substring — RCPT-03: an unattested \
                 layer must never render as an attested one"
            );
        }

        // All four renderings must also be pairwise distinct from each
        // other (a stronger, but related, distinguishability property).
        let mut labels: Vec<&str> = renderings.iter().map(|(_, r)| r.as_str()).collect();
        labels.sort_unstable();
        labels.dedup();
        assert_eq!(
            labels.len(),
            4,
            "expected 4 pairwise-distinct labels, got {}: {renderings:?}",
            labels.len()
        );
    }

    #[test]
    fn run_receipt_dispatches_list_to_the_real_command() {
        // Exercises the REAL top-level dispatch function app_runtime.rs
        // calls end-to-end (run_receipt -> cmd_list -> the platform's real
        // sink_dir()). `List` is the one subcommand safe to run against the
        // real, non-overridable sink directory unconditionally: an absent
        // or empty directory is a valid, non-error state ("no receipts
        // found"), never a failure — unlike show/verify, which the other
        // tests in this module exercise hermetically via the `_in_dir`
        // seam instead.
        run_receipt(ReceiptArgs {
            command: ReceiptCommands::List(ReceiptListArgs {
                json: false,
                help: None,
            }),
            help: None,
        })
        .expect("run_receipt(List) must never fail merely because the sink is absent/empty");
    }

    // -----------------------------------------------------------------
    // Phase 126.1 D-05: schema-1 sinks written before the 14th layer
    // landed must keep verifying, listing and showing.
    //
    // SCHEMA1-COMPAT-FIXTURE. The checked-in fixture
    // `crates/nono-cli/tests/fixtures/receipt-schema1.jsonl` was generated
    // ONCE by `schema1_record()` below (13 LayerId rows, schema_version 1,
    // pid 0 Refused) run through the real `hash_receipt_event` /
    // `hash_receipt_chain` code, then frozen. `schema1_fixture_matches_generator`
    // pins that the file is exactly that output.
    // -----------------------------------------------------------------
    const SCHEMA1_FIXTURE: &str = "crates/nono-cli/tests/fixtures/receipt-schema1.jsonl";

    fn schema1_record() -> ReceiptRecord {
        // SCHEMA1-COMPAT-FIXTURE: literal 1 is intentional here.
        let receipt = EnforcementReceipt {
            schema_version: 1,
            session_id: "schema1-compat".to_string(),
            pid: 0,
            entry_path: EntryPath::DirectCli,
            token_arm: None,
            outcome: SessionOutcome::Refused,
            layers: LayerId::ALL
                .iter()
                .filter(|id| **id != LayerId::AgentKeyInjection)
                .map(|id| LayerReceiptRow {
                    id: *id,
                    status: LayerAttestationStatus::Confirmed,
                })
                .collect(),
        };
        let bytes = serde_json::to_vec(&receipt).unwrap();
        let leaf = hash_receipt_event(&bytes);
        let head = hash_receipt_chain(None, &leaf);
        ReceiptRecord {
            sequence: 0,
            prev_head: None,
            leaf_hash: leaf,
            chain_head: head,
            receipt,
        }
    }

    fn schema1_fixture_text() -> String {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        std::fs::read_to_string(root.join(SCHEMA1_FIXTURE)).unwrap()
    }

    #[test]
    fn schema1_fixture_matches_generator() {
        let expected = format!(
            "{}
",
            serde_json::to_string(&schema1_record()).unwrap()
        );
        assert_eq!(schema1_fixture_text(), expected);
    }

    #[test]
    fn receipt_schema1_fixture_still_verifies() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("schema1-compat.jsonl");
        std::fs::write(&path, schema1_fixture_text()).unwrap();
        let records = read_segment(&path).unwrap();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].receipt.schema_version, 1);
        assert_eq!(records[0].receipt.layers.len(), 13);
        verify_records(&records).expect("schema-1 sink must still verify");
        assert_eq!(verify_segment_file(&path).unwrap(), 1);
        for json in [false, true] {
            cmd_list_in_dir(&ReceiptListArgs { json, help: None }, dir.path()).unwrap();
            cmd_show_in_dir(
                &ReceiptShowArgs {
                    session_id: "schema1-compat".to_string(),
                    json,
                    help: None,
                },
                dir.path(),
            )
            .unwrap();
        }
    }

    #[test]
    fn receipt_schema1_fixture_one_byte_flip_fails_verify() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("schema1-compat.jsonl");
        let text = schema1_fixture_text();
        let flipped = text.replacen("\"pid\":0", "\"pid\":1", 1);
        assert_ne!(flipped, text, "tamper must change the fixture");
        std::fs::write(&path, flipped).unwrap();
        let result = read_segment(&path).and_then(|r| verify_records(&r));
        assert!(result.is_err(), "a flipped byte must fail parse or verify");
    }

    // -----------------------------------------------------------------
    // Plan 126.1-62 (R5-B-WR-03): segment provenance, writer consistency.
    // -----------------------------------------------------------------

    #[cfg(target_os = "windows")]
    const FOREIGN_USER: &str = "S-1-5-21-1-2-3-1001";

    #[cfg(target_os = "windows")]
    fn verify_args(session_id: &str, json: bool) -> ReceiptVerifyArgs {
        ReceiptVerifyArgs {
            session_id: session_id.to_string(),
            json,
            help: None,
        }
    }

    /// Plan 126.1-90: `cmd_verify_in_dir` on a session whose every segment
    /// verified, on a sink that is not Hardened, is `ActionRequired` (main.rs
    /// exits 2), with the fixed `expected` text and a `Legacy (...)` actual.
    #[cfg(target_os = "windows")]
    fn assert_legacy_sink_exit(result: Result<()>) {
        match result {
            Err(NonoError::ActionRequired {
                expected,
                actual,
                resolve_via,
            }) => {
                assert_eq!(expected, VERIFY_EXPECTED_HARDENED_SINK);
                assert!(actual.starts_with("Legacy ("), "{actual}");
                assert_eq!(resolve_via, crate::receipt_sink::SINK_HINT_POINTER.trim());
            }
            other => panic!("expected ActionRequired (exit 2), got {other:?}"),
        }
    }

    /// The report with the sink status GIVEN as Hardened (plan 126.1-78):
    /// for tests of the segment rules, whose %TEMP% directory is not a
    /// Hardened sink. The real verdict is covered by the `verify_reports_sink_*`
    /// tests.
    #[cfg(target_os = "windows")]
    fn on_hardened_sink(session_id: &str, dir: &Path) -> VerifyReport {
        build_verify_report_with_sink_status(session_id, dir, SinkStatus::Hardened).unwrap()
    }

    /// The verdict text of `kind`'s line in the report (`verified`, the
    /// legacy verdict, or the `FAILED (...)` text).
    #[cfg(target_os = "windows")]
    fn verdict_of(report: &VerifyReport, kind: SegmentKind) -> String {
        match report.segments.iter().find(|(k, _)| *k == kind) {
            Some((_, SegmentVerdict::Verified { provenance, .. })) => match provenance {
                Provenance::Protected { .. } => "verified".to_string(),
                Provenance::Legacy { .. } => LEGACY_VERDICT.to_string(),
            },
            Some((_, SegmentVerdict::Failed { verdict, .. })) => verdict.clone(),
            None => "absent".to_string(),
        }
    }

    /// A genuine primary recording a broker-arm launch, written as a
    /// protected chain file for the current user.
    #[cfg(target_os = "windows")]
    fn genuine_broker_arm_primary(dir: &Path, session_id: &str) {
        let records = chain_of(vec![receipt_with(
            session_id,
            SessionOutcome::Ran,
            Some(TokenArm::BrokerLaunch),
            EntryPath::DirectCli,
        )]);
        write_session_fixture(&dir.join(format!("{session_id}.jsonl")), &records);
    }

    #[cfg(target_os = "windows")]
    fn broker_records(session_id: &str) -> Vec<ReceiptRecord> {
        chain_of(vec![receipt_with(
            session_id,
            SessionOutcome::Ran,
            None,
            EntryPath::Broker,
        )])
    }

    /// A session written by the real `ReceiptWriter` into a scratch sink
    /// verifies: protected provenance naming the current user, chain intact.
    #[cfg(target_os = "windows")]
    #[test]
    fn verify_protected_segment_ok() {
        let dir = tempdir().unwrap();
        let writer =
            crate::receipt_sink::ReceiptWriter::new("p62-protected".to_string(), dir.path())
                .unwrap();
        writer
            .write_receipt(&sample_receipt("p62-protected", SessionOutcome::Ran))
            .unwrap();
        writer
            .write_receipt(&sample_receipt("p62-protected", SessionOutcome::Refused))
            .unwrap();
        drop(writer);

        let report = on_hardened_sink("p62-protected", dir.path());
        let user = nono::current_user_sid_string().unwrap();
        assert!(report.all_ok(), "{:?}", verify_report_lines(&report));
        assert_eq!(report.provenance_label(), "protected");
        match &report.segments[..] {
            [(SegmentKind::Primary, SegmentVerdict::Verified { count, provenance })] => {
                assert_eq!(*count, 2);
                assert_eq!(
                    *provenance,
                    Provenance::Protected {
                        writer: user.clone()
                    }
                );
            }
            other => panic!("unexpected report: {other:?}"),
        }
        let json = verify_report_json(&report);
        assert_eq!(json["verified"], true);
        assert_eq!(json["provenance"], "protected");
        assert_eq!(json["sink_shape"], "Hardened");
        assert_eq!(json["segments"][0]["provenance"], "protected");
        assert_eq!(json["segments"][0]["writer_sid"], user.as_str());
        let lines = verify_report_lines(&report).join("\n");
        assert!(lines.contains("does not prove who wrote it"), "{lines}");
        assert!(lines.contains(PROVENANCE_NOTE), "{lines}");
        for json in [false, true] {
            assert_legacy_sink_exit(cmd_verify_in_dir(
                &verify_args("p62-protected", json),
                dir.path(),
            ));
        }
    }

    /// A pre-plan-45 segment (plain write, inherited DACL, owned by the
    /// current user) gets the distinct LEGACY verdict and still verifies.
    #[cfg(target_os = "windows")]
    #[test]
    fn verify_legacy_segment_verdict() {
        let dir = tempdir().unwrap();
        let records = chain_of(vec![sample_receipt("p62-legacy", SessionOutcome::Ran)]);
        std::fs::write(dir.path().join("p62-legacy.jsonl"), records_text(&records)).unwrap();

        let report = on_hardened_sink("p62-legacy", dir.path());
        assert!(report.all_ok(), "{:?}", verify_report_lines(&report));
        assert_eq!(verdict_of(&report, SegmentKind::Primary), LEGACY_VERDICT);
        assert_eq!(report.provenance_label(), "legacy-unprotected");
        let json = verify_report_json(&report);
        assert_eq!(json["verified"], true);
        assert_eq!(json["provenance"], "legacy-unprotected");
        assert_eq!(json["segments"][0]["verdict"], LEGACY_VERDICT);
        assert_eq!(
            json["segments"][0]["owner_sid"],
            nono::current_user_sid_string().unwrap().as_str()
        );
        let lines = verify_report_lines(&report);
        assert!(
            lines[0].starts_with(&format!("primary segment: {LEGACY_VERDICT}")),
            "{lines:?}"
        );
        assert!(
            lines
                .iter()
                .any(|l| l.starts_with(&format!("Result: {LEGACY_VERDICT}"))),
            "{lines:?}"
        );
        for json in [false, true] {
            assert_legacy_sink_exit(cmd_verify_in_dir(
                &verify_args("p62-legacy", json),
                dir.path(),
            ));
        }

        // Plan 126.1-78: on a sink that is not Hardened the legacy segment
        // is `legacy-sink` too, top-level and per segment.
        let report = build_verify_report_with_sink_status(
            "p62-legacy",
            dir.path(),
            SinkStatus::Legacy("a fixed reason".to_string()),
        )
        .unwrap();
        assert_eq!(report.provenance_label(), "legacy-sink");
        let json = verify_report_json(&report);
        assert_eq!(json["provenance"], "legacy-sink");
        assert_eq!(json["segments"][0]["provenance"], "legacy-sink");
        assert_eq!(json["sink_shape"], "Legacy");
        assert_eq!(json["sink_reason"], "a fixed reason");
    }

    /// A protected primary and an inherited-DACL broker segment in one
    /// session: mixed provenance fails.
    #[cfg(target_os = "windows")]
    #[test]
    fn verify_mixed_provenance_fails() {
        let dir = tempdir().unwrap();
        genuine_broker_arm_primary(dir.path(), "p62-mixed");
        std::fs::write(
            dir.path().join("p62-mixed.broker.jsonl"),
            records_text(&broker_records("p62-mixed")),
        )
        .unwrap();

        let report = build_verify_report("p62-mixed", dir.path()).unwrap();
        assert_eq!(verdict_of(&report, SegmentKind::Primary), "verified");
        assert_eq!(
            verdict_of(&report, SegmentKind::Broker),
            "FAILED (mixed provenance)"
        );
        assert!(!report.all_ok());
        assert_eq!(report.provenance_label(), "failed");
        cmd_verify_in_dir(&verify_args("p62-mixed", false), dir.path()).unwrap_err();
    }

    /// A protected-style chain file with an extra ACE (OWNER RIGHTS full
    /// control) is not the chain-file shape: foreign, records not read.
    #[cfg(target_os = "windows")]
    #[test]
    fn verify_protected_shape_mismatch_foreign() {
        let dir = tempdir().unwrap();
        let user = nono::current_user_sid_string().unwrap();
        let mut entries = crate::receipt_sink::chain_file_entries(&user);
        entries.push(nono::ProtectedAce {
            sid: nono::OWNER_RIGHTS_SID.to_string(),
            mask: nono::PROTECTED_ACE_FULL_CONTROL,
            inherit: false,
        });
        let records = chain_of(vec![sample_receipt("p62-extra-ace", SessionOutcome::Ran)]);
        write_protected_fixture_entries(
            &dir.path().join("p62-extra-ace.jsonl"),
            records_text(&records).as_bytes(),
            &entries,
        );

        let report = build_verify_report("p62-extra-ace", dir.path()).unwrap();
        let verdict = verdict_of(&report, SegmentKind::Primary);
        assert!(verdict.starts_with("FAILED (foreign: "), "{verdict}");
        assert!(verdict.contains("5 ACEs, expected exactly 4"), "{verdict}");
        cmd_verify_in_dir(&verify_args("p62-extra-ace", true), dir.path()).unwrap_err();
    }

    /// A broker segment created protected but naming another user's SID in
    /// its user ACE, next to a genuine primary: foreign writer.
    #[cfg(target_os = "windows")]
    #[test]
    fn verify_broker_foreign_writer() {
        let dir = tempdir().unwrap();
        genuine_broker_arm_primary(dir.path(), "p62-foreign");
        write_protected_fixture(
            &dir.path().join("p62-foreign.broker.jsonl"),
            records_text(&broker_records("p62-foreign")).as_bytes(),
            FOREIGN_USER,
        );

        let report = build_verify_report("p62-foreign", dir.path()).unwrap();
        assert_eq!(verdict_of(&report, SegmentKind::Primary), "verified");
        assert_eq!(
            verdict_of(&report, SegmentKind::Broker),
            "FAILED (foreign writer)"
        );
        let lines = verify_report_lines(&report).join("\n");
        assert!(lines.contains(FOREIGN_USER), "{lines}");
        cmd_verify_in_dir(&verify_args("p62-foreign", false), dir.path()).unwrap_err();
    }

    // -----------------------------------------------------------------
    // Plan 126.1-78 addendum: the frozen legacy shape.
    // -----------------------------------------------------------------

    /// The real frozen shape, as measured read-only on the operator's sink
    /// (owner and full-control user are the same account).
    #[cfg(target_os = "windows")]
    fn frozen_sddl(owner: &str, flags: &str, aces: &str) -> String {
        format!("O:{owner}D:{flags}{aces}")
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn classify_frozen_legacy_table() {
        let u = FOREIGN_USER;
        let other = "S-1-5-21-1-2-3-1002";
        let exact = format!("(A;;FA;;;SY)(A;;FA;;;BA)(A;;0x1200a9;;;BU)(A;;FA;;;{u})");
        // (name, sddl, expected Legacy owner or None for foreign)
        let rows: Vec<(&str, String, Option<&str>)> = vec![
            (
                "exact frozen shape (PAI)",
                frozen_sddl(u, "PAI", &exact),
                Some(u),
            ),
            (
                "exact frozen shape (P)",
                frozen_sddl(u, "P", &exact),
                Some(u),
            ),
            (
                "exact frozen shape, ACEs reordered",
                frozen_sddl(
                    u,
                    "PAI",
                    &format!("(A;;FA;;;{u})(A;;0x1200a9;;;BU)(A;;FA;;;BA)(A;;FA;;;SY)"),
                ),
                Some(u),
            ),
            (
                "extra principal",
                frozen_sddl(u, "PAI", &format!("{exact}(A;;FR;;;{other})")),
                None,
            ),
            (
                "extra Everyone read",
                frozen_sddl(u, "PAI", &format!("{exact}(A;;FR;;;WD)")),
                None,
            ),
            (
                "Users with write rights",
                frozen_sddl(
                    u,
                    "PAI",
                    &format!("(A;;FA;;;SY)(A;;FA;;;BA)(A;;0x1201bf;;;BU)(A;;FA;;;{u})"),
                ),
                None,
            ),
            (
                "Users with full control",
                frozen_sddl(
                    u,
                    "PAI",
                    &format!("(A;;FA;;;SY)(A;;FA;;;BA)(A;;FA;;;BU)(A;;FA;;;{u})"),
                ),
                None,
            ),
            (
                "Users ACE missing",
                frozen_sddl(u, "PAI", &format!("(A;;FA;;;SY)(A;;FA;;;BA)(A;;FA;;;{u})")),
                None,
            ),
            (
                "protected but one ACE still inherited",
                frozen_sddl(
                    u,
                    "PAI",
                    &format!("(A;ID;FA;;;SY)(A;;FA;;;BA)(A;;0x1200a9;;;BU)(A;;FA;;;{u})"),
                ),
                None,
            ),
            (
                "an ACE with inheritance flags",
                frozen_sddl(
                    u,
                    "PAI",
                    &format!("(A;OICI;FA;;;SY)(A;;FA;;;BA)(A;;0x1200a9;;;BU)(A;;FA;;;{u})"),
                ),
                None,
            ),
            (
                "a deny ACE in place of an allow",
                frozen_sddl(
                    u,
                    "PAI",
                    &format!("(A;;FA;;;SY)(A;;FA;;;BA)(D;;0x1200a9;;;BU)(A;;FA;;;{u})"),
                ),
                None,
            ),
            (
                "owner is not the full-control account",
                frozen_sddl(other, "PAI", &exact),
                None,
            ),
            ("owner is SYSTEM", frozen_sddl("SY", "PAI", &exact), None),
            (
                "owner is Administrators",
                frozen_sddl("BA", "PAI", &exact),
                None,
            ),
            (
                "owner is Users (would grant Users full control)",
                frozen_sddl(
                    "BU",
                    "PAI",
                    "(A;;FA;;;SY)(A;;FA;;;BA)(A;;0x1200a9;;;BU)(A;;FA;;;BU)",
                ),
                None,
            ),
            (
                "the owner's ACE is not full control",
                frozen_sddl(
                    u,
                    "PAI",
                    &format!("(A;;FA;;;SY)(A;;FA;;;BA)(A;;0x1200a9;;;BU)(A;;0x12019f;;;{u})"),
                ),
                None,
            ),
            (
                "a duplicated ACE",
                frozen_sddl(u, "PAI", &format!("{exact}(A;;FA;;;SY)")),
                None,
            ),
        ];
        for (name, sddl, want) in rows {
            let got = classify_segment_sddl(&sddl);
            match (want, got) {
                (Some(owner), Ok(Provenance::Legacy { owner: o })) => {
                    assert_eq!(o, owner, "{name}: {sddl}")
                }
                (None, Err(_)) => {}
                (want, got) => panic!("{name}: {sddl}: want {want:?}, got {got:?}"),
            }
        }
        // Unfrozen legacy (plan 62) is unchanged: wholly inherited, unprotected.
        assert_eq!(
            classify_segment_sddl(&frozen_sddl(
                u,
                "AI",
                &format!("(A;ID;FA;;;SY)(A;ID;FA;;;BA)(A;ID;0x1200a9;;;BU)(A;ID;FA;;;{u})")
            ))
            .unwrap(),
            Provenance::Legacy {
                owner: u.to_string()
            }
        );
    }

    /// The frozen ACE set as a protected-DACL fixture owned by the current
    /// user (the creator), the shape `icacls /inheritance:d` left on the
    /// operator's real sink.
    #[cfg(target_os = "windows")]
    fn frozen_entries(user: &str) -> Vec<nono::ProtectedAce> {
        let ace = |sid: &str, mask: u32| nono::ProtectedAce {
            sid: sid.to_string(),
            mask,
            inherit: false,
        };
        vec![
            ace(
                crate::receipt_sink::alias_to_sid("SY"),
                FROZEN_LEGACY_FULL_CONTROL,
            ),
            ace(
                crate::receipt_sink::alias_to_sid("BA"),
                FROZEN_LEGACY_FULL_CONTROL,
            ),
            ace(
                crate::receipt_sink::alias_to_sid("BU"),
                FROZEN_LEGACY_USERS_RIGHTS,
            ),
            ace(user, FROZEN_LEGACY_FULL_CONTROL),
        ]
    }

    /// A frozen pre-plan-45 segment verifies as LEGACY with owner-only
    /// provenance (`legacy-unprotected` on a Hardened sink), never protected.
    #[cfg(target_os = "windows")]
    #[test]
    fn verify_frozen_legacy_segment() {
        let dir = tempdir().unwrap();
        let user = nono::current_user_sid_string().unwrap();
        let path = dir.path().join("p78-frozen.jsonl");
        let records = chain_of(vec![sample_receipt("p78-frozen", SessionOutcome::Ran)]);
        write_protected_fixture_entries(
            &path,
            records_text(&records).as_bytes(),
            &frozen_entries(&user),
        );
        let file = std::fs::File::open(&path).unwrap();
        let sddl = nono::owner_dacl_sddl_of_file(&file, &path).unwrap();
        drop(file);
        assert!(sddl.contains("D:P"), "{sddl}");
        assert!(!sddl.contains(";ID;"), "{sddl}");

        let report = on_hardened_sink("p78-frozen", dir.path());
        assert!(report.all_ok(), "{:?}", verify_report_lines(&report));
        assert_eq!(verdict_of(&report, SegmentKind::Primary), LEGACY_VERDICT);
        assert_eq!(report.provenance_label(), "legacy-unprotected");
        let json = verify_report_json(&report);
        assert_eq!(json["provenance"], "legacy-unprotected");
        assert_eq!(json["segments"][0]["owner_sid"], user.as_str());
        assert_legacy_sink_exit(cmd_verify_in_dir(
            &verify_args("p78-frozen", true),
            dir.path(),
        ));
    }

    /// The frozen shape does not override the label rule: the same fixture
    /// created in a Low-labelled directory is foreign (below Medium).
    #[cfg(target_os = "windows")]
    #[test]
    fn verify_frozen_legacy_low_label_foreign() {
        let root = tempdir().unwrap();
        let sink = root.path().join("low");
        std::fs::create_dir(&sink).unwrap();
        set_inheritable_low_label(&sink);
        let user = nono::current_user_sid_string().unwrap();
        let path = sink.join("p78-frozen-low.jsonl");
        let records = chain_of(vec![sample_receipt("p78-frozen-low", SessionOutcome::Ran)]);
        write_protected_fixture_entries(
            &path,
            records_text(&records).as_bytes(),
            &frozen_entries(&user),
        );
        assert_eq!(label_rids(&path), vec![0x1000]);
        let report = on_hardened_sink("p78-frozen-low", &sink);
        assert_low_label_foreign(&verdict_of(&report, SegmentKind::Primary));
        assert!(!report.all_ok());
    }

    /// The mixed-provenance rule is unchanged: a frozen-legacy primary with
    /// a protected broker segment fails.
    #[cfg(target_os = "windows")]
    #[test]
    fn verify_frozen_legacy_mixed_provenance_fails() {
        let dir = tempdir().unwrap();
        let user = nono::current_user_sid_string().unwrap();
        let records = chain_of(vec![receipt_with(
            "p78-frozen-mix",
            SessionOutcome::Ran,
            Some(TokenArm::BrokerLaunch),
            EntryPath::DirectCli,
        )]);
        write_protected_fixture_entries(
            &dir.path().join("p78-frozen-mix.jsonl"),
            records_text(&records).as_bytes(),
            &frozen_entries(&user),
        );
        write_genuine_broker(dir.path(), "p78-frozen-mix");
        let report = on_hardened_sink("p78-frozen-mix", dir.path());
        assert_eq!(verdict_of(&report, SegmentKind::Primary), LEGACY_VERDICT);
        assert_eq!(
            verdict_of(&report, SegmentKind::Broker),
            "FAILED (mixed provenance)"
        );
        assert!(!report.all_ok());
    }

    /// Plan 126.1-79 (orchestrator check): a pre-plan-45 record frozen by the
    /// PRINTED freeze line of the new block, here a hard-linked one (frozen
    /// since R6-B-IN-05), still has exactly the frozen-legacy shape plan 78's
    /// verify recognises: LEGACY, `legacy-unprotected` on a Hardened sink,
    /// never foreign. Live and non-elevated: a `legacy_real`-shaped scratch
    /// sink under %TEMP% (CREATOR OWNER inherit-only on the parent), the
    /// record created plainly so it inherits, the line run through
    /// PowerShell as rendered.
    #[cfg(target_os = "windows")]
    #[test]
    fn verify_record_frozen_by_printed_block_is_legacy() {
        let scratch = tempdir().unwrap();
        let canonical = std::fs::canonicalize(scratch.path()).unwrap();
        let root = PathBuf::from(canonical.to_str().unwrap().trim_start_matches(r"\\?\"));
        let parent = root.join("legacy_real");
        std::fs::create_dir(&parent).unwrap();
        let status = std::process::Command::new("icacls")
            .arg(&parent)
            .args([
                "/inheritance:r",
                "/grant:r",
                "*S-1-5-18:(OI)(CI)(F)",
                "*S-1-5-32-544:(OI)(CI)(F)",
                "*S-1-5-32-545:(CI)(WD,AD,WEA,WA)",
                "*S-1-3-0:(OI)(CI)(IO)(F)",
                "*S-1-5-32-545:(OI)(CI)(RX)",
                "/Q",
            ])
            .stdout(std::process::Stdio::null())
            .status()
            .unwrap();
        assert!(status.success(), "icacls must build the legacy_real parent");
        let sink = parent.join("receipts");
        std::fs::create_dir(&sink).unwrap();

        let user = nono::current_user_sid_string().unwrap();
        let session = "p79-frozen-hl";
        let path = sink.join(format!("{session}.jsonl"));
        let records = chain_of(vec![sample_receipt(session, SessionOutcome::Ran)]);
        std::fs::write(&path, records_text(&records)).unwrap();
        std::fs::hard_link(&path, sink.join("p79-frozen-hl-hardlink.txt")).unwrap();
        let before = nono::owner_dacl_sddl(&path).unwrap();
        assert!(before.contains(";ID;"), "precondition: inherits: {before}");
        // Unfrozen, it is the plan-62 legacy shape already.
        assert_eq!(
            verdict_of(&on_hardened_sink(session, &sink), SegmentKind::Primary),
            LEGACY_VERDICT
        );

        let block = crate::receipt_sink::sink_setup_block(&sink).unwrap();
        let freeze = block
            .preflight
            .iter()
            .find(|c| c.contains("/inheritance:d"))
            .unwrap();
        let out = crate::receipt_sink::run_printed_line(freeze).unwrap();
        assert!(out.status.success(), "{freeze}: {out:?}");

        let after = nono::owner_dacl_sddl(&path).unwrap();
        assert!(after.contains("D:P"), "frozen: {after}");
        assert!(!after.contains(";ID;"), "frozen: {after}");
        let report = on_hardened_sink(session, &sink);
        let verdict = verdict_of(&report, SegmentKind::Primary);
        assert_eq!(verdict, LEGACY_VERDICT, "{after}");
        assert!(!verdict.starts_with("FAILED"), "{verdict}");
        assert!(report.all_ok(), "{:?}", verify_report_lines(&report));
        assert_eq!(report.provenance_label(), "legacy-unprotected");
        let json = verify_report_json(&report);
        assert_eq!(json["segments"][0]["owner_sid"], user.as_str());
        println!(
            "verify_record_frozen_by_printed_block sddl={after} verdict={verdict:?} \
             provenance={:?}",
            report.provenance_label()
        );
        let residue = scratch.path().to_path_buf();
        if let Err(e) = scratch.close() {
            println!("residue_path='{}' ({e})", residue.display());
        }
    }

    // -----------------------------------------------------------------
    // Plan 126.1-62 Task 2: expected segments from the launch arm.
    // -----------------------------------------------------------------

    #[cfg(target_os = "windows")]
    fn write_primary(dir: &Path, session_id: &str, records: &[(SessionOutcome, Option<TokenArm>)]) {
        let records = chain_of(
            records
                .iter()
                .map(|(outcome, arm)| {
                    receipt_with(session_id, *outcome, *arm, EntryPath::DirectCli)
                })
                .collect(),
        );
        write_session_fixture(&dir.join(format!("{session_id}.jsonl")), &records);
    }

    #[cfg(target_os = "windows")]
    fn write_genuine_broker(dir: &Path, session_id: &str) {
        write_session_fixture(
            &dir.join(format!("{session_id}.broker.jsonl")),
            &broker_records(session_id),
        );
    }

    /// A WriteRestricted launch plus a protected, same-writer broker segment:
    /// the session's launch produced no broker segment.
    #[cfg(target_os = "windows")]
    #[test]
    fn verify_unexpected_broker_segment() {
        let dir = tempdir().unwrap();
        write_primary(
            dir.path(),
            "p62-unexpected",
            &[(SessionOutcome::Ran, Some(TokenArm::WriteRestricted))],
        );
        write_genuine_broker(dir.path(), "p62-unexpected");

        let report = build_verify_report("p62-unexpected", dir.path()).unwrap();
        assert_eq!(verdict_of(&report, SegmentKind::Primary), "verified");
        assert_eq!(
            verdict_of(&report, SegmentKind::Broker),
            "FAILED (not produced by this session's launch)"
        );
        cmd_verify_in_dir(&verify_args("p62-unexpected", false), dir.path()).unwrap_err();
    }

    /// The last primary record is a Ran broker launch and the broker segment
    /// is absent: MISSING, verify fails (fail-closed).
    #[cfg(target_os = "windows")]
    #[test]
    fn verify_expected_broker_missing() {
        let dir = tempdir().unwrap();
        write_primary(
            dir.path(),
            "p62-missing",
            &[(SessionOutcome::Ran, Some(TokenArm::BrokerLaunchNoPty))],
        );

        let report = build_verify_report("p62-missing", dir.path()).unwrap();
        assert_eq!(verdict_of(&report, SegmentKind::Primary), "verified");
        assert_eq!(
            verdict_of(&report, SegmentKind::Broker),
            "MISSING (expected for token arm BrokerLaunchNoPty)"
        );
        assert!(!report.all_ok());
        let lines = verify_report_lines(&report).join("\n");
        assert!(
            lines.contains("broker segment: MISSING (expected for token arm BrokerLaunchNoPty)"),
            "{lines}"
        );
        for json in [false, true] {
            cmd_verify_in_dir(&verify_args("p62-missing", json), dir.path()).unwrap_err();
        }
    }

    /// Ran (BrokerLaunch), then the corrective Refused record (refused before
    /// resume), no broker segment: nothing is expected, and it verifies.
    #[cfg(target_os = "windows")]
    #[test]
    fn verify_refused_before_resume_no_broker_expected() {
        let dir = tempdir().unwrap();
        write_primary(
            dir.path(),
            "p62-refused-resume",
            &[
                (SessionOutcome::Ran, Some(TokenArm::BrokerLaunch)),
                (SessionOutcome::Refused, Some(TokenArm::BrokerLaunch)),
            ],
        );

        let report = build_verify_report("p62-refused-resume", dir.path()).unwrap();
        assert!(report.all_ok(), "{:?}", verify_report_lines(&report));
        assert_eq!(verdict_of(&report, SegmentKind::Broker), "absent");
        assert_legacy_sink_exit(cmd_verify_in_dir(
            &verify_args("p62-refused-resume", false),
            dir.path(),
        ));
    }

    /// The last (only) primary record is Refused with a broker arm: no broker
    /// segment is expected.
    #[cfg(target_os = "windows")]
    #[test]
    fn verify_broker_arm_not_last_ran() {
        let dir = tempdir().unwrap();
        write_primary(
            dir.path(),
            "p62-refused-only",
            &[(SessionOutcome::Refused, Some(TokenArm::BrokerLaunch))],
        );

        let report = build_verify_report("p62-refused-only", dir.path()).unwrap();
        assert!(report.all_ok(), "{:?}", verify_report_lines(&report));
        assert_legacy_sink_exit(cmd_verify_in_dir(
            &verify_args("p62-refused-only", true),
            dir.path(),
        ));
    }

    /// The broker-arm primary plus a genuine broker segment verifies.
    #[cfg(target_os = "windows")]
    #[test]
    fn verify_expected_broker_present_ok() {
        let dir = tempdir().unwrap();
        genuine_broker_arm_primary(dir.path(), "p62-present");
        write_genuine_broker(dir.path(), "p62-present");

        let report = on_hardened_sink("p62-present", dir.path());
        assert!(report.all_ok(), "{:?}", verify_report_lines(&report));
        assert_eq!(verdict_of(&report, SegmentKind::Primary), "verified");
        assert_eq!(verdict_of(&report, SegmentKind::Broker), "verified");
        assert_eq!(report.provenance_label(), "protected");
        for json in [false, true] {
            assert_legacy_sink_exit(cmd_verify_in_dir(
                &verify_args("p62-present", json),
                dir.path(),
            ));
        }
    }

    /// `--json` carries verified:false and an error per failing segment, the
    /// top-level provenance fields, and no record content: a marker planted
    /// in a receipt field (and in an unparseable value) is absent.
    #[cfg(target_os = "windows")]
    #[test]
    fn verify_json_reports_reasons() {
        const MARKER: &str = "P62MARKERSECRET";
        let dir = tempdir().unwrap();
        // Primary: a protected file whose record carries the marker in a
        // value the strict parser rejects (an unknown outcome variant).
        let mut primary = receipt_with(
            "p62-json",
            SessionOutcome::Ran,
            Some(TokenArm::BrokerLaunch),
            EntryPath::DirectCli,
        );
        primary.session_id = format!("p62-json-{MARKER}");
        let text = records_text(&chain_of(vec![primary]));
        let text = text.replacen(
            "\"outcome\":\"Ran\"",
            &format!("\"outcome\":\"{MARKER}\""),
            1,
        );
        assert!(text.contains(&format!("\"outcome\":\"{MARKER}\"")));
        write_protected_fixture(
            &dir.path().join("p62-json.jsonl"),
            text.as_bytes(),
            &nono::current_user_sid_string().unwrap(),
        );
        // Broker: another account's segment, carrying the marker too.
        let mut broker = receipt_with("p62-json", SessionOutcome::Ran, None, EntryPath::Broker);
        broker.session_id = format!("p62-json-{MARKER}");
        write_protected_fixture(
            &dir.path().join("p62-json.broker.jsonl"),
            records_text(&chain_of(vec![broker])).as_bytes(),
            FOREIGN_USER,
        );

        let report = build_verify_report("p62-json", dir.path()).unwrap();
        let json = verify_report_json(&report);
        assert_eq!(json["verified"], false);
        assert_eq!(json["provenance"], "failed");
        assert_eq!(json["provenance_note"], PROVENANCE_NOTE);
        assert!(json["claim"]
            .as_str()
            .unwrap()
            .contains("does not prove who wrote it"));
        let segments = json["segments"].as_array().unwrap();
        assert_eq!(segments.len(), 2);
        for segment in segments {
            assert_eq!(segment["verified"], false, "{segment}");
            let error = segment["error"].as_str().unwrap();
            assert!(!error.is_empty());
            assert!(!error.contains(MARKER), "record content echoed: {error}");
        }
        assert!(segments[0]["error"]
            .as_str()
            .unwrap()
            .starts_with("FAILED: "));
        assert!(segments[1]["error"]
            .as_str()
            .unwrap()
            .starts_with("FAILED (foreign writer): "));
        let rendered = serde_json::to_string(&json).unwrap();
        assert!(!rendered.contains(MARKER), "{rendered}");
        let lines = verify_report_lines(&report).join("\n");
        assert!(!lines.contains(MARKER), "{lines}");
        cmd_verify_in_dir(&verify_args("p62-json", true), dir.path()).unwrap_err();
    }

    /// A session id with ONLY a broker segment: the primary is missing.
    #[cfg(target_os = "windows")]
    #[test]
    fn verify_broker_only_session() {
        let dir = tempdir().unwrap();
        write_genuine_broker(dir.path(), "p62-broker-only");

        let report = build_verify_report("p62-broker-only", dir.path()).unwrap();
        assert_eq!(
            verdict_of(&report, SegmentKind::Primary),
            "FAILED (missing primary segment)"
        );
        assert!(!report.all_ok());
        cmd_verify_in_dir(&verify_args("p62-broker-only", false), dir.path()).unwrap_err();
    }

    // -----------------------------------------------------------------
    // Plan 126.1-78 Task 1: the segment label and the per-record rules.
    // -----------------------------------------------------------------

    /// Give `dir` an inheritable Low label `(OI)(CI)` (the plan-54 premise-4
    /// mechanism, non-elevated on a user-owned %TEMP% directory), so a file
    /// created inside it inherits rid 0x1000 whoever creates it.
    #[cfg(target_os = "windows")]
    fn set_inheritable_low_label(dir: &Path) {
        let system_root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
        let status = std::process::Command::new(
            PathBuf::from(system_root)
                .join("System32")
                .join("icacls.exe"),
        )
        .arg(dir)
        .args(["/setintegritylevel", "(OI)(CI)L"])
        .stdout(std::process::Stdio::null())
        .status()
        .unwrap();
        assert!(status.success(), "icacls /setintegritylevel must succeed");
    }

    /// Every mandatory-label RID of `path`, read through a fresh handle.
    #[cfg(target_os = "windows")]
    fn label_rids(path: &Path) -> Vec<u32> {
        let file = std::fs::File::open(path).unwrap();
        nono::mandatory_label_aces_of_file(&file, path)
            .unwrap()
            .iter()
            .map(|ace| ace.rid)
            .collect()
    }

    #[cfg(target_os = "windows")]
    fn assert_low_label_foreign(verdict: &str) {
        assert_eq!(
            verdict,
            format!("FAILED (foreign: {SEGMENT_LOW_LABEL_REASON})"),
            "{verdict}"
        );
        assert!(verdict.contains("below Medium"), "{verdict}");
    }

    /// A protected-shape primary with a valid chain, created inside a sink
    /// carrying an inheritable Low label, inherits rid 0x1000: foreign, and
    /// its records are not read (the same bytes made unparseable give the
    /// same verdict, not a parse error).
    #[cfg(target_os = "windows")]
    #[test]
    fn verify_low_label_segment_foreign() {
        let root = tempdir().unwrap();
        let sink = root.path().join("low");
        std::fs::create_dir(&sink).unwrap();
        set_inheritable_low_label(&sink);
        let primary = sink.join("p78-low.jsonl");
        write_session_fixture(
            &primary,
            &chain_of(vec![sample_receipt("p78-low", SessionOutcome::Ran)]),
        );
        assert_eq!(label_rids(&primary), vec![0x1000]);

        let report = build_verify_report("p78-low", &sink).unwrap();
        assert_low_label_foreign(&verdict_of(&report, SegmentKind::Primary));
        assert!(!report.all_ok());
        assert_eq!(report.provenance_label(), "failed");
        assert!(matches!(
            load_segment_state(&primary, "p78-low", SegmentKind::Primary),
            SegmentState::Foreign(_)
        ));
        cmd_verify_in_dir(&verify_args("p78-low", true), &sink).unwrap_err();

        // Not parsed: unparseable bytes under the same label are foreign too.
        write_protected_fixture(
            &sink.join("p78-low-garbage.jsonl"),
            b"not a receipt\n",
            &nono::current_user_sid_string().unwrap(),
        );
        let report = build_verify_report("p78-low-garbage", &sink).unwrap();
        assert_low_label_foreign(&verdict_of(&report, SegmentKind::Primary));
    }

    /// Positive control: the same segment created in an unlabelled sink
    /// verifies; the label is the only difference.
    #[cfg(target_os = "windows")]
    #[test]
    fn verify_low_label_control() {
        let root = tempdir().unwrap();
        let sink = root.path().join("plain");
        std::fs::create_dir(&sink).unwrap();
        let primary = sink.join("p78-low.jsonl");
        write_session_fixture(
            &primary,
            &chain_of(vec![sample_receipt("p78-low", SessionOutcome::Ran)]),
        );
        assert!(label_rids(&primary).is_empty());

        let report = build_verify_report("p78-low", &sink).unwrap();
        assert!(report.all_ok(), "{:?}", verify_report_lines(&report));
        assert_eq!(verdict_of(&report, SegmentKind::Primary), "verified");
    }

    /// A genuine primary next to a broker segment that inherited a Low label
    /// (created in a Low-labelled directory, then moved beside the primary):
    /// the broker line is FAILED (foreign), and the session fails.
    #[cfg(target_os = "windows")]
    #[test]
    fn verify_low_label_broker_segment() {
        let root = tempdir().unwrap();
        let sink = root.path().join("sink");
        let low = root.path().join("low");
        std::fs::create_dir(&sink).unwrap();
        std::fs::create_dir(&low).unwrap();
        set_inheritable_low_label(&low);
        genuine_broker_arm_primary(&sink, "p78-broker");
        let planted = low.join("p78-broker.broker.jsonl");
        write_genuine_broker(&low, "p78-broker");
        let broker = sink.join("p78-broker.broker.jsonl");
        std::fs::rename(&planted, &broker).unwrap();
        assert_eq!(label_rids(&broker), vec![0x1000]);

        let report = build_verify_report("p78-broker", &sink).unwrap();
        assert_eq!(verdict_of(&report, SegmentKind::Primary), "verified");
        assert_low_label_foreign(&verdict_of(&report, SegmentKind::Broker));
        assert!(!report.all_ok());
        cmd_verify_in_dir(&verify_args("p78-broker", false), &sink).unwrap_err();
    }

    /// A valid chain whose second record names another session: FAILED
    /// (foreign record), with the fixed text and the count only.
    #[cfg(target_os = "windows")]
    #[test]
    fn verify_record_names_other_session() {
        const OTHER: &str = "p78-other-P78SESSIONMARKER";
        let dir = tempdir().unwrap();
        let first = sample_receipt("p78-session", SessionOutcome::Ran);
        let mut second = sample_receipt("p78-session", SessionOutcome::Refused);
        second.session_id = OTHER.to_string();
        write_session_fixture(
            &dir.path().join("p78-session.jsonl"),
            &chain_of(vec![first, second]),
        );

        let report = build_verify_report("p78-session", dir.path()).unwrap();
        assert_eq!(
            verdict_of(&report, SegmentKind::Primary),
            format!("FAILED (foreign record: {RECORD_OTHER_SESSION_REASON})")
        );
        assert!(!report.all_ok());
        let lines = verify_report_lines(&report).join("\n");
        assert!(lines.contains("1 of 2 record(s)"), "{lines}");
        assert!(!lines.contains("P78SESSIONMARKER"), "{lines}");
        let rendered = serde_json::to_string(&verify_report_json(&report)).unwrap();
        assert!(!rendered.contains("P78SESSIONMARKER"), "{rendered}");
        cmd_verify_in_dir(&verify_args("p78-session", true), dir.path()).unwrap_err();
    }

    /// A broker segment holding a `DirectCli` record fails; a primary holding
    /// a `Broker` record fails.
    #[cfg(target_os = "windows")]
    #[test]
    fn verify_broker_record_entry_path() {
        let want = format!("FAILED (foreign record: {RECORD_ENTRY_PATH_REASON})");
        let dir = tempdir().unwrap();
        genuine_broker_arm_primary(dir.path(), "p78-path-b");
        write_session_fixture(
            &dir.path().join("p78-path-b.broker.jsonl"),
            &chain_of(vec![receipt_with(
                "p78-path-b",
                SessionOutcome::Ran,
                None,
                EntryPath::DirectCli,
            )]),
        );
        let report = build_verify_report("p78-path-b", dir.path()).unwrap();
        assert_eq!(verdict_of(&report, SegmentKind::Primary), "verified");
        assert_eq!(verdict_of(&report, SegmentKind::Broker), want);
        assert!(!report.all_ok());

        let mut broker_record = sample_receipt("p78-path-p", SessionOutcome::Ran);
        broker_record.entry_path = EntryPath::Broker;
        write_session_fixture(
            &dir.path().join("p78-path-p.jsonl"),
            &chain_of(vec![
                sample_receipt("p78-path-p", SessionOutcome::Ran),
                broker_record,
            ]),
        );
        let report = build_verify_report("p78-path-p", dir.path()).unwrap();
        assert_eq!(verdict_of(&report, SegmentKind::Primary), want);
        let lines = verify_report_lines(&report).join("\n");
        assert!(lines.contains("1 of 2 record(s)"), "{lines}");
        cmd_verify_in_dir(&verify_args("p78-path-p", false), dir.path()).unwrap_err();
    }

    // -----------------------------------------------------------------
    // Plan 126.1-78 Task 2: the sink's own verdict in the report.
    // -----------------------------------------------------------------

    /// A Hardened scratch sink `<root>\nono\receipts`: created plain, a
    /// WRITE_DAC handle retained, then given the writer's exact hardened DACL
    /// (`receipt_sink::hardened_sink_entries`; OWNER RIGHTS caps the creating
    /// owner, so a FRESH WRITE_DAC open is denied). Drop re-ACLs the sink
    /// through the retained handle to the user's full control, so the tempdir
    /// removes it and its chain files (no residue).
    #[cfg(target_os = "windows")]
    struct HardenedScratchSink {
        sink: PathBuf,
        retained: std::fs::File,
    }

    #[cfg(target_os = "windows")]
    impl HardenedScratchSink {
        fn new(root: &Path) -> Self {
            use std::os::windows::fs::OpenOptionsExt as _;
            use windows_sys::Win32::Storage::FileSystem::{
                FILE_FLAG_BACKUP_SEMANTICS, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
                READ_CONTROL, WRITE_DAC,
            };
            let sink = root.join("nono").join("receipts");
            std::fs::create_dir_all(&sink).unwrap();
            let retained = std::fs::OpenOptions::new()
                .access_mode(WRITE_DAC | READ_CONTROL)
                .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
                .open(&sink)
                .unwrap();
            nono::apply_protected_dacl(&sink, &crate::receipt_sink::hardened_sink_entries())
                .unwrap();
            Self { sink, retained }
        }
    }

    #[cfg(target_os = "windows")]
    impl Drop for HardenedScratchSink {
        fn drop(&mut self) {
            use std::os::windows::ffi::OsStrExt as _;
            use std::os::windows::io::AsRawHandle as _;
            use windows_sys::Win32::Foundation::{LocalFree, HANDLE};
            use windows_sys::Win32::Security::Authorization::{
                ConvertStringSecurityDescriptorToSecurityDescriptorW, SetSecurityInfo,
                SDDL_REVISION_1, SE_FILE_OBJECT,
            };
            use windows_sys::Win32::Security::{
                GetSecurityDescriptorDacl, ACL, DACL_SECURITY_INFORMATION,
                PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR,
            };
            let Ok(me) = nono::current_user_sid_string() else {
                eprintln!("residue_path='{}'", self.sink.display());
                return;
            };
            let sddl: Vec<u16> = std::ffi::OsStr::new(&format!("D:P(A;OICI;FA;;;{me})"))
                .encode_wide()
                .chain(std::iter::once(0))
                .collect();
            let mut sd: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
            // SAFETY: `sddl` is nul-terminated; `sd` is a valid out-pointer.
            let converted = unsafe {
                ConvertStringSecurityDescriptorToSecurityDescriptorW(
                    sddl.as_ptr(),
                    SDDL_REVISION_1,
                    &mut sd,
                    std::ptr::null_mut(),
                )
            };
            let mut status = u32::MAX;
            if converted != 0 {
                let mut present = 0;
                let mut defaulted = 0;
                let mut dacl: *mut ACL = std::ptr::null_mut();
                // SAFETY: `sd` is the valid SD just allocated; the out-pointers
                // are valid.
                let got = unsafe {
                    GetSecurityDescriptorDacl(sd, &mut present, &mut dacl, &mut defaulted)
                };
                if got != 0 && present != 0 && !dacl.is_null() {
                    // SAFETY: `retained` owns a live handle opened with
                    // WRITE_DAC; `dacl` points into `sd`, alive across the call.
                    status = unsafe {
                        SetSecurityInfo(
                            self.retained.as_raw_handle() as HANDLE,
                            SE_FILE_OBJECT,
                            DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                            std::ptr::null_mut(),
                            std::ptr::null_mut(),
                            dacl,
                            std::ptr::null(),
                        )
                    };
                }
                // SAFETY: allocated by ConvertStringSecurityDescriptorToSecurityDescriptorW.
                unsafe { LocalFree(sd) };
            }
            if status != 0 {
                eprintln!(
                    "HardenedScratchSink NOT re-ACL'd ({status}): residue_path='{}'",
                    self.sink.display()
                );
            }
        }
    }

    /// The trusted-chain seam (scratch sinks under %TEMP% have user-owned
    /// ancestors; the Ancestor rule is covered by receipt_sink's tests) over
    /// a Hardened scratch sink: `sink_shape: Hardened`, the session is
    /// `protected`, and the human output has a `sink: Hardened` line.
    #[cfg(target_os = "windows")]
    #[test]
    fn verify_reports_sink_hardened() {
        let root = tempdir().unwrap();
        let hardened = HardenedScratchSink::new(root.path());
        let _seam =
            crate::receipt_sink::test_sink_root::Override::with_trusted_chain(root.path().into());
        // Plan 126.1-90: the verify verdict is account-independent, so this
        // test-user-owned scratch sink is Legacy(ForeignOwner) for verify;
        // this Hardened-path test treats its owner as trusted (test-only).
        let _owner = crate::receipt_sink::verify_trusted_owner_seam::Trust::root(root.path());
        genuine_broker_arm_primary(&hardened.sink, "p78-hard");
        write_genuine_broker(&hardened.sink, "p78-hard");

        let report = build_verify_report("p78-hard", &hardened.sink).unwrap();
        assert_eq!(report.sink, SinkStatus::Hardened);
        assert!(report.all_ok(), "{:?}", verify_report_lines(&report));
        assert_eq!(report.provenance_label(), "protected");
        let json = verify_report_json(&report);
        assert_eq!(json["sink_shape"], "Hardened");
        assert_eq!(json["sink_reason"], "the sink is in the hardened shape");
        assert_eq!(json["provenance"], "protected");
        for segment in json["segments"].as_array().unwrap() {
            assert_eq!(segment["provenance"], "protected", "{segment}");
        }
        let lines = verify_report_lines(&report);
        assert!(lines.iter().any(|l| l == "sink: Hardened"), "{lines:?}");
        assert!(
            lines
                .iter()
                .filter(|l| l.contains("protected segment, writer"))
                .count()
                == 2,
            "{lines:?}"
        );
        assert!(lines
            .iter()
            .any(|l| l.starts_with("Result: tamper-evident")));
        for json in [false, true] {
            cmd_verify_in_dir(&verify_args("p78-hard", json), &hardened.sink).unwrap();
        }
    }

    /// The same Hardened-leaf scratch sink WITHOUT the seam is
    /// Legacy(UntrustedAncestor): the protected-shape segments are
    /// `legacy-sink`, never `protected`, and the Result line names the sink.
    #[cfg(target_os = "windows")]
    #[test]
    fn verify_reports_sink_legacy() {
        let root = tempdir().unwrap();
        let hardened = HardenedScratchSink::new(root.path());
        let _serial = crate::receipt_sink::test_sink_root::serial();
        genuine_broker_arm_primary(&hardened.sink, "p78-legacy-sink");
        write_genuine_broker(&hardened.sink, "p78-legacy-sink");
        let expected_reason = crate::receipt_sink::held_sink_verdict_unhinted(&hardened.sink)
            .unwrap()
            .verdict
            .reason
            .to_string();
        assert!(
            expected_reason.starts_with("its ancestor "),
            "{expected_reason}"
        );

        let report = build_verify_report("p78-legacy-sink", &hardened.sink).unwrap();
        assert!(report.all_ok(), "{:?}", verify_report_lines(&report));
        assert_eq!(report.provenance_label(), "legacy-sink");
        let json = verify_report_json(&report);
        assert_eq!(json["provenance"], "legacy-sink");
        assert_eq!(json["sink_shape"], "Legacy");
        assert_eq!(json["sink_reason"], expected_reason.as_str());
        for segment in json["segments"].as_array().unwrap() {
            assert_eq!(segment["provenance"], "legacy-sink", "{segment}");
        }
        let lines = verify_report_lines(&report);
        for line in &lines {
            assert!(!line.contains("protected segment"), "{line}");
        }
        assert!(
            lines
                .iter()
                .any(|l| *l == format!("sink: Legacy ({expected_reason})")),
            "{lines:?}"
        );
        assert_eq!(
            lines
                .iter()
                .filter(|l| l.contains("protected-shape segment on a sink that is not Hardened"))
                .count(),
            2,
            "{lines:?}"
        );
        let result = lines.iter().find(|l| l.starts_with("Result:")).unwrap();
        // Plan 126.1-90: the line leads with the exit-2 decision.
        assert!(
            result.starts_with("Result: verified, but the sink is not hardened (exit 2)"),
            "{result}"
        );
        assert!(result.contains("chain intact"), "{result}");
        assert!(
            result.contains(&format!("the sink is not Hardened, so {expected_reason}")),
            "{result}"
        );
        assert!(!result.contains("tamper-evident"), "{result}");
        for json in [false, true] {
            assert_legacy_sink_exit(cmd_verify_in_dir(
                &verify_args("p78-legacy-sink", json),
                &hardened.sink,
            ));
        }
    }

    /// `mklink /J link target` (a directory junction; no privilege needed).
    #[cfg(target_os = "windows")]
    fn mklink_junction(link: &Path, target: &Path) {
        let system_root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
        let status =
            std::process::Command::new(PathBuf::from(system_root).join("System32").join("cmd.exe"))
                .args(["/d", "/c", "mklink", "/J"])
                .arg(link)
                .arg(target)
                .stdout(std::process::Stdio::null())
                .status()
                .unwrap();
        assert!(status.success(), "mklink /J must succeed");
    }

    /// Plan 126.1-90: a report built on a sink that could not be held and
    /// classified FAILS, and lists only the not-read line: no segment behind
    /// the path was probed or read.
    #[cfg(target_os = "windows")]
    fn assert_unclassified_not_read(report: &VerifyReport) {
        assert!(
            matches!(&report.sink, SinkStatus::Unclassified(_)),
            "{:?}",
            report.sink
        );
        assert!(!report.all_ok(), "{:?}", verify_report_lines(report));
        assert_eq!(report.provenance_label(), "failed");
        assert_eq!(
            report.segments.len(),
            1,
            "{:?}",
            verify_report_lines(report)
        );
        assert_eq!(
            verdict_of(report, SegmentKind::Primary),
            SINK_UNCLASSIFIED_SEGMENT_VERDICT
        );
        assert_eq!(verdict_of(report, SegmentKind::Broker), "absent");
        let json = verify_report_json(report);
        assert_eq!(json["verified"], false);
        assert_eq!(json["provenance"], "failed");
        assert_eq!(json["sink_shape"], "unclassified");
        assert_eq!(json["sink_hardened"], false);
        assert!(json["sink_owner_sid"].is_null(), "{json}");
        let lines = verify_report_lines(report);
        for line in &lines {
            assert!(!line.contains("protected segment"), "{line}");
        }
        let result = lines.iter().find(|l| l.starts_with("Result:")).unwrap();
        assert!(
            result.starts_with("Result: FAILED — the sink could not be held and classified"),
            "{result}"
        );
    }

    /// `cmd_verify_in_dir` failed (exit 1), and NOT through `ActionRequired`
    /// (exit 2).
    #[cfg(target_os = "windows")]
    fn assert_verify_failed_exit_one(result: Result<()>) {
        match result {
            Err(NonoError::ActionRequired { .. }) => {
                panic!("a session that did not verify must exit 1, not 2")
            }
            Err(_) => {}
            Ok(()) => panic!("a session that did not verify must not exit 0"),
        }
    }

    /// Plan 126.1-90 (R7-B-WR-01; rewritten, same name): a sink path that is
    /// a junction (refused by the holding open) is `sink_shape:
    /// unclassified`, and verify now FAILS (it used to report the verified
    /// session as `legacy-sink`, exit 0). The junction's target holds a
    /// session that would verify if read (positive control), and the report
    /// lists it as not read. The `all_ok` rule itself is also checked over an
    /// injected Unclassified status whose segments all verified.
    #[cfg(target_os = "windows")]
    #[test]
    fn verify_sink_unclassified() {
        let root = tempdir().unwrap();
        let real = root.path().join("real");
        let link = root.path().join("link");
        std::fs::create_dir(&real).unwrap();
        mklink_junction(&link, &real);
        genuine_broker_arm_primary(&real, "p78-junction");
        write_genuine_broker(&real, "p78-junction");

        // Positive control: read through the real path, the session verifies.
        let control = on_hardened_sink("p78-junction", &real);
        assert!(control.all_ok(), "{:?}", verify_report_lines(&control));

        let report = build_verify_report("p78-junction", &link).unwrap();
        let verified =
            [false, true].map(|json| cmd_verify_in_dir(&verify_args("p78-junction", json), &link));
        std::fs::remove_dir(&link).unwrap();

        assert_unclassified_not_read(&report);
        let json = verify_report_json(&report);
        let reason = json["sink_reason"].as_str().unwrap();
        assert!(!reason.is_empty() && !reason.contains('\n'), "{reason}");
        assert!(reason.contains("reparse point"), "{reason}");
        let lines = verify_report_lines(&report);
        let sink_lines: Vec<&String> = lines.iter().filter(|l| l.starts_with("sink:")).collect();
        assert_eq!(sink_lines.len(), 1, "{lines:?}");
        assert_eq!(*sink_lines[0], format!("sink: unclassified ({reason})"));
        for result in verified {
            assert_verify_failed_exit_one(result);
        }

        // The rule, not just this path: an Unclassified status fails even
        // when every segment it is given verified.
        let injected = build_verify_report_with_sink_status(
            "p78-junction",
            &real,
            SinkStatus::Unclassified("an injected read failure".to_string()),
        )
        .unwrap();
        assert_eq!(injected.segments.len(), 2);
        assert!(injected.segments.iter().all(|(_, v)| v.is_verified()));
        assert!(!injected.all_ok(), "an unclassified sink must fail verify");
        assert_eq!(injected.provenance_label(), "failed");
        assert_eq!(verify_report_json(&injected)["verified"], false);
        assert_verify_failed_exit_one(verify_exit_decision(&injected));
    }

    /// Plan 126.1-90: the sink path's PARENT is a junction (sink =
    /// `<tmp>\j\receipts`, `j` a junction to a directory holding a valid
    /// `receipts\<sid>.jsonl`): Unclassified, FAILED, and the segment behind
    /// the junction is not read (it would verify if it were: control).
    #[cfg(target_os = "windows")]
    #[test]
    fn verify_intermediate_junction_unclassified() {
        let root = tempdir().unwrap();
        let real_parent = root.path().join("realparent");
        let real_sink = real_parent.join("receipts");
        std::fs::create_dir_all(&real_sink).unwrap();
        let primary = chain_of(vec![sample_receipt("p90-mid", SessionOutcome::Ran)]);
        write_session_fixture(&real_sink.join("p90-mid.jsonl"), &primary);
        let control = on_hardened_sink("p90-mid", &real_sink);
        assert!(control.all_ok(), "{:?}", verify_report_lines(&control));

        let j = root.path().join("j");
        mklink_junction(&j, &real_parent);
        let sink = j.join("receipts");
        assert!(
            sink.join("p90-mid.jsonl").is_file(),
            "precondition: the segment is reachable by FOLLOWING the junction"
        );

        let report = build_verify_report("p90-mid", &sink).unwrap();
        let verified = cmd_verify_in_dir(&verify_args("p90-mid", true), &sink);
        std::fs::remove_dir(&j).unwrap();

        assert_unclassified_not_read(&report);
        assert_verify_failed_exit_one(verified);
    }

    /// Plan 126.1-90 (R7-B-WR-01): a session whose every segment verified on
    /// a Legacy sink (a %TEMP% directory: its DACL is not the hardened shape)
    /// is `verified: true` with `sink_hardened: false` and `legacy-sink`, and
    /// `cmd_verify_in_dir` returns `ActionRequired` (exit 2), never `Ok`.
    #[cfg(target_os = "windows")]
    #[test]
    fn verify_legacy_sink_exit_two() {
        let dir = tempdir().unwrap();
        let primary = chain_of(vec![sample_receipt("p90-legacy", SessionOutcome::Ran)]);
        write_session_fixture(&dir.path().join("p90-legacy.jsonl"), &primary);

        let report = build_verify_report("p90-legacy", dir.path()).unwrap();
        assert!(
            matches!(&report.sink, SinkStatus::Legacy(_)),
            "{:?}",
            report.sink
        );
        assert!(report.all_ok(), "{:?}", verify_report_lines(&report));
        let json = verify_report_json(&report);
        assert_eq!(json["verified"], true);
        assert_eq!(json["sink_hardened"], false);
        assert_eq!(json["provenance"], "legacy-sink");
        assert_eq!(json["sink_shape"], "Legacy");
        assert!(json["sink_owner_sid"].is_string(), "{json}");
        assert_legacy_sink_exit(verify_exit_decision(&report));
        for json in [false, true] {
            assert_legacy_sink_exit(cmd_verify_in_dir(
                &verify_args("p90-legacy", json),
                dir.path(),
            ));
        }
    }

    /// The owner SID of `path`, read by path (tests only).
    #[cfg(target_os = "windows")]
    fn owner_sid_of(path: &Path) -> String {
        let sddl = nono::owner_dacl_sddl(path).unwrap();
        let (owner, _) = crate::receipt_sink::split_owner_dacl(&sddl).unwrap();
        crate::receipt_sink::alias_to_sid(owner).to_string()
    }

    /// Plan 126.1-90: a Hardened scratch sink (trusted-chain seam) gives
    /// `Ok(())` (exit 0), `verified: true`, `sink_hardened: true`, and
    /// `sink_owner_sid` is the scratch sink's owner.
    #[cfg(target_os = "windows")]
    #[test]
    fn verify_hardened_exit_zero() {
        let root = tempdir().unwrap();
        let hardened = HardenedScratchSink::new(root.path());
        let _seam =
            crate::receipt_sink::test_sink_root::Override::with_trusted_chain(root.path().into());
        // Plan 126.1-90: the verify verdict is account-independent, so this
        // test-user-owned scratch sink is Legacy(ForeignOwner) for verify;
        // this Hardened-path test treats its owner as trusted (test-only).
        let _owner = crate::receipt_sink::verify_trusted_owner_seam::Trust::root(root.path());
        let primary = chain_of(vec![sample_receipt("p90-hard", SessionOutcome::Ran)]);
        write_session_fixture(&hardened.sink.join("p90-hard.jsonl"), &primary);

        let report = build_verify_report("p90-hard", &hardened.sink).unwrap();
        assert_eq!(report.sink, SinkStatus::Hardened);
        assert!(report.all_ok(), "{:?}", verify_report_lines(&report));
        let json = verify_report_json(&report);
        assert_eq!(json["verified"], true);
        assert_eq!(json["sink_hardened"], true);
        assert_eq!(json["provenance"], "protected");
        assert_eq!(
            json["sink_owner_sid"],
            owner_sid_of(&hardened.sink).as_str()
        );
        verify_exit_decision(&report).unwrap();
        for json in [false, true] {
            cmd_verify_in_dir(&verify_args("p90-hard", json), &hardened.sink).unwrap();
        }
    }

    /// Plan 126.1-90: a link at a segment NAME inside a Hardened scratch sink
    /// is FAILED (reparse point), never followed, though its target holds a
    /// session that would verify if read (control). A directory junction is
    /// always made; a file symbolic link only when this host lets the test
    /// create one (else `symlink_privilege=false` is printed and only the
    /// junction rows are asserted).
    #[cfg(target_os = "windows")]
    #[test]
    fn segments_probe_no_follow() {
        let root = tempdir().unwrap();
        let sink = root.path().join("nono").join("receipts");
        std::fs::create_dir_all(&sink).unwrap();
        let outside = root.path().join("outside");
        std::fs::create_dir(&outside).unwrap();
        for id in ["p90-probe-j", "p90-probe-s"] {
            let records = chain_of(vec![sample_receipt(id, SessionOutcome::Ran)]);
            write_session_fixture(&outside.join(format!("{id}.jsonl")), &records);
            let control = on_hardened_sink(id, &outside);
            assert!(control.all_ok(), "{:?}", verify_report_lines(&control));
        }
        // The links are made before the sink is hardened (Users may not set
        // a reparse point inside it).
        mklink_junction(&sink.join("p90-probe-j.jsonl"), &outside);
        let symlink_privilege = std::os::windows::fs::symlink_file(
            outside.join("p90-probe-s.jsonl"),
            sink.join("p90-probe-s.jsonl"),
        )
        .is_ok();
        println!("symlink_privilege={symlink_privilege}");
        let hardened = HardenedScratchSink::new(root.path());
        let _seam =
            crate::receipt_sink::test_sink_root::Override::with_trusted_chain(root.path().into());
        // Plan 126.1-90: the verify verdict is account-independent, so this
        // test-user-owned scratch sink is Legacy(ForeignOwner) for verify;
        // this Hardened-path test treats its owner as trusted (test-only).
        let _owner = crate::receipt_sink::verify_trusted_owner_seam::Trust::root(root.path());

        let mut ids = vec!["p90-probe-j"];
        if symlink_privilege {
            ids.push("p90-probe-s");
        }
        for id in ids {
            let report = build_verify_report(id, &hardened.sink).unwrap();
            assert_eq!(report.sink, SinkStatus::Hardened, "{id}");
            assert_eq!(
                verdict_of(&report, SegmentKind::Primary),
                format!("FAILED (foreign: {SEGMENT_REPARSE_REASON})"),
                "{id}: {:?}",
                verify_report_lines(&report)
            );
            assert!(!report.all_ok(), "{id}");
            assert_eq!(verify_report_json(&report)["verified"], false, "{id}");
            assert_verify_failed_exit_one(cmd_verify_in_dir(
                &verify_args(id, true),
                &hardened.sink,
            ));
        }
    }

    /// A second account's SID for the verifier-SID seam (plan 126.1-90).
    #[cfg(target_os = "windows")]
    const OTHER_VERIFIER: &str = "S-1-5-21-1-2-3-1090";

    /// One verify run under an injected verifier SID: the JSON, and the
    /// exit decision.
    #[cfg(target_os = "windows")]
    fn verify_as(verifier: &str, session_id: &str, sink: &Path) -> (serde_json::Value, Result<()>) {
        let _as = crate::receipt_sink::verifier_sid_seam::As::sid(verifier);
        let report = build_verify_report(session_id, sink).unwrap();
        (verify_report_json(&report), verify_exit_decision(&report))
    }

    /// Plan 126.1-90 test a (R7-B-WR-02, the attack shape): a capped scratch
    /// sink OWNED BY the test user W, under a trusted chain (the trusted-chain
    /// seam passes the Ancestor rule, so only the owner rule decides), holding
    /// a chain-valid protected session written by W. Today's writer verdict
    /// for W is Hardened, the window being closed. Built once as W and once
    /// as another account V (verifier-SID seam), verify gives the SAME
    /// answer: Legacy(ForeignOwner), `legacy-sink`, `sink_hardened: false`,
    /// exit 2, with W as both `sink_owner_sid` and `session_writer_sid`.
    #[cfg(target_os = "windows")]
    #[test]
    fn verify_user_owned_sink_is_legacy_for_every_verifier() {
        use crate::receipt_sink::{held_sink_verdict_unhinted, LegacyReason, SinkShape};
        let root = tempdir().unwrap();
        let hardened = HardenedScratchSink::new(root.path());
        let _seam =
            crate::receipt_sink::test_sink_root::Override::with_trusted_chain(root.path().into());
        let w = nono::current_user_sid_string().unwrap();
        let primary = chain_of(vec![sample_receipt("p90-owner", SessionOutcome::Ran)]);
        write_session_fixture(&hardened.sink.join("p90-owner.jsonl"), &primary);
        assert_eq!(
            owner_sid_of(&hardened.sink),
            w,
            "precondition: W owns the sink"
        );

        for (verifier, writer_verdict) in [
            (w.as_str(), (SinkShape::Hardened, LegacyReason::None)),
            (
                OTHER_VERIFIER,
                (SinkShape::Legacy, LegacyReason::ForeignOwner),
            ),
        ] {
            // Non-vacuity: the seam really changes the account the
            // writer-relative rule sees.
            {
                let _as = crate::receipt_sink::verifier_sid_seam::As::sid(verifier);
                let held = held_sink_verdict_unhinted(&hardened.sink).unwrap();
                assert_eq!(
                    (held.verdict.shape, held.verdict.reason.clone()),
                    writer_verdict,
                    "writer verdict as {verifier}"
                );
            }
            let (json, exit) = verify_as(verifier, "p90-owner", &hardened.sink);
            assert_eq!(json["sink_shape"], "Legacy", "as {verifier}: {json}");
            assert_eq!(
                json["sink_reason"],
                LegacyReason::ForeignOwner.to_string().as_str(),
                "as {verifier}"
            );
            assert_eq!(json["provenance"], "legacy-sink", "as {verifier}");
            assert_eq!(json["sink_hardened"], false, "as {verifier}");
            assert_eq!(json["verified"], true, "as {verifier}");
            assert_eq!(json["sink_owner_sid"], w.as_str(), "as {verifier}");
            assert_eq!(json["session_writer_sid"], w.as_str(), "as {verifier}");
            assert_legacy_sink_exit(exit);
        }
    }

    /// Plan 126.1-90 test a, untrusted-chain variant: the same user-owned
    /// capped sink WITHOUT the trusted-chain seam is Legacy(UntrustedAncestor)
    /// under both injected verifiers, exit 2: the stored Ancestor outcome is
    /// still applied over the account-independent owner rule.
    #[cfg(target_os = "windows")]
    #[test]
    fn verify_user_owned_sink_untrusted_chain() {
        let root = tempdir().unwrap();
        let hardened = HardenedScratchSink::new(root.path());
        let _serial = crate::receipt_sink::test_sink_root::serial();
        let w = nono::current_user_sid_string().unwrap();
        let primary = chain_of(vec![sample_receipt("p90-chain", SessionOutcome::Ran)]);
        write_session_fixture(&hardened.sink.join("p90-chain.jsonl"), &primary);

        for verifier in [w.as_str(), OTHER_VERIFIER] {
            let (json, exit) = verify_as(verifier, "p90-chain", &hardened.sink);
            assert_eq!(json["sink_shape"], "Legacy", "as {verifier}: {json}");
            let reason = json["sink_reason"].as_str().unwrap();
            assert!(
                reason.starts_with("its ancestor "),
                "as {verifier}: {reason}"
            );
            assert_eq!(json["provenance"], "legacy-sink", "as {verifier}");
            assert_eq!(json["sink_hardened"], false, "as {verifier}");
            assert_legacy_sink_exit(exit);
        }
    }

    // -----------------------------------------------------------------
    // Plan 126.1-90 Task 3 (R7-B-IN-04): `show` prints provenance.
    // -----------------------------------------------------------------

    /// A pid no other fixture uses: a record field that must not appear
    /// when a segment's records are withheld.
    #[cfg(target_os = "windows")]
    const SHOW_MARKER_PID: u32 = 909_017;

    #[cfg(target_os = "windows")]
    fn marked_records(session_id: &str) -> Vec<ReceiptRecord> {
        let mut receipt = sample_receipt(session_id, SessionOutcome::Ran);
        receipt.pid = SHOW_MARKER_PID;
        chain_of(vec![receipt])
    }

    /// No record field of the marked fixture appears in `text`.
    #[cfg(target_os = "windows")]
    fn assert_no_record_fields(text: &str) {
        for needle in [
            SHOW_MARKER_PID.to_string().as_str(),
            "pid=",
            "\"records\"",
            "leaf_hash",
            "chain_head",
        ] {
            assert!(!text.contains(needle), "{needle} shown: {text}");
        }
    }

    /// Plan 126.1-90: `show` on a Hardened scratch sink with a protected
    /// primary prints `provenance: protected (writer <sid>)` BEFORE the
    /// records, and `show --json` carries `provenance: protected`.
    #[cfg(target_os = "windows")]
    #[test]
    fn show_prints_provenance() {
        let root = tempdir().unwrap();
        let hardened = HardenedScratchSink::new(root.path());
        let _seam =
            crate::receipt_sink::test_sink_root::Override::with_trusted_chain(root.path().into());
        write_session_fixture(
            &hardened.sink.join("p90-show.jsonl"),
            &marked_records("p90-show"),
        );
        let user = nono::current_user_sid_string().unwrap();

        let shown = shown_segments("p90-show", &hardened.sink).unwrap();
        let lines = show_lines(&shown);
        let provenance_at = lines
            .iter()
            .position(|l| *l == format!("    provenance: protected (writer {user})"))
            .unwrap_or_else(|| panic!("{lines:?}"));
        let record_at = lines
            .iter()
            .position(|l| l.starts_with("    [0] pid="))
            .unwrap_or_else(|| panic!("{lines:?}"));
        assert!(provenance_at < record_at, "{lines:?}");
        assert!(lines[record_at].contains(&SHOW_MARKER_PID.to_string()));
        let json = show_json(&shown);
        assert_eq!(json[0]["provenance"], "protected", "{json}");
        assert_eq!(json[0]["writer_sid"], user.as_str());
        assert_eq!(json[0]["records"].as_array().unwrap().len(), 1);
        for json in [false, true] {
            cmd_show_in_dir(
                &ReceiptShowArgs {
                    session_id: "p90-show".to_string(),
                    json,
                    help: None,
                },
                &hardened.sink,
            )
            .unwrap();
        }
    }

    /// Plan 126.1-90: a low-labelled primary (the plan-78 fixture: created
    /// in a sink carrying an inheritable Low label) is shown as `FOREIGN: not
    /// shown (<reason>)`, and none of its record fields appear, human or
    /// JSON (`provenance: foreign`, no `records`).
    #[cfg(target_os = "windows")]
    #[test]
    fn show_hides_foreign_segment() {
        let root = tempdir().unwrap();
        let sink = root.path().join("low");
        std::fs::create_dir(&sink).unwrap();
        set_inheritable_low_label(&sink);
        let primary = sink.join("p90-low.jsonl");
        write_session_fixture(&primary, &marked_records("p90-low"));
        assert_eq!(label_rids(&primary), vec![0x1000]);

        let shown = shown_segments("p90-low", &sink).unwrap();
        let lines = show_lines(&shown);
        assert!(
            lines
                .iter()
                .any(|l| *l == format!("    FOREIGN: not shown ({SEGMENT_LOW_LABEL_REASON})")),
            "{lines:?}"
        );
        assert!(
            !lines.iter().any(|l| l.contains("provenance:")),
            "{lines:?}"
        );
        assert_no_record_fields(&lines.join("\n"));
        let json = show_json(&shown);
        assert_eq!(json[0]["provenance"], "foreign", "{json}");
        assert_eq!(json[0]["reason"], SEGMENT_LOW_LABEL_REASON);
        assert!(json[0].get("records").is_none(), "{json}");
        assert_no_record_fields(&serde_json::to_string(&json).unwrap());
    }

    /// Plan 126.1-90: a junction (and, when the host allows it, a file
    /// symbolic link) at the segment name is not followed: `FOREIGN: not
    /// shown (... reparse point)`, though the target holds a readable
    /// session (control).
    #[cfg(target_os = "windows")]
    #[test]
    fn show_refuses_link() {
        let root = tempdir().unwrap();
        let sink = root.path().join("sink");
        let outside = root.path().join("outside");
        std::fs::create_dir(&sink).unwrap();
        std::fs::create_dir(&outside).unwrap();
        for id in ["p90-show-j", "p90-show-s"] {
            write_session_fixture(&outside.join(format!("{id}.jsonl")), &marked_records(id));
        }
        let control = shown_segments("p90-show-s", &outside).unwrap();
        assert!(
            show_lines(&control)
                .iter()
                .any(|l| l.contains(&SHOW_MARKER_PID.to_string())),
            "control: the target is readable"
        );
        mklink_junction(&sink.join("p90-show-j.jsonl"), &outside);
        let symlink_privilege = std::os::windows::fs::symlink_file(
            outside.join("p90-show-s.jsonl"),
            sink.join("p90-show-s.jsonl"),
        )
        .is_ok();
        println!("symlink_privilege={symlink_privilege}");
        let mut ids = vec!["p90-show-j"];
        if symlink_privilege {
            ids.push("p90-show-s");
        }
        for id in ids {
            let shown = shown_segments(id, &sink).unwrap();
            let lines = show_lines(&shown);
            assert!(
                lines
                    .iter()
                    .any(|l| *l == format!("    FOREIGN: not shown ({SEGMENT_REPARSE_REASON})")),
                "{id}: {lines:?}"
            );
            assert!(SEGMENT_REPARSE_REASON.ends_with("reparse point"));
            assert_no_record_fields(&lines.join("\n"));
            let json = show_json(&shown);
            assert_eq!(json[0]["provenance"], "foreign", "{id}: {json}");
            assert!(json[0].get("records").is_none(), "{id}: {json}");
        }
        // `list` probes no-follow too: the link is a FOREIGN row, never read.
        let listed = discover_segments(&sink).unwrap();
        let junction = listed
            .iter()
            .find(|s| s.session_id == "p90-show-j")
            .unwrap_or_else(|| panic!("the link is listed: {listed:?}"));
        let row = list_entry_json(junction);
        let error = row["error"].as_str().unwrap_or_default();
        assert!(
            error.contains("FOREIGN: not shown") && error.contains("reparse point"),
            "{row}"
        );
        assert_no_record_fields(&row.to_string());
    }

    /// Structural secondary guard: the provenance reader opens the file once
    /// and passes that handle to both the descriptor read and the byte read
    /// (no second open by path).
    #[test]
    fn verify_reads_through_checked_handle() {
        let src = include_str!("receipt_commands.rs");
        let start = src
            .find("\nfn read_segment_with_provenance(path: &Path)")
            .unwrap();
        let body = &src[start..];
        let body = &body[..body.find("\n\x7d\n").unwrap()];
        assert_eq!(body.matches(".open(").count(), 1, "{body}");
        assert_eq!(body.matches("OpenOptions::new()").count(), 1, "{body}");
        assert!(body.contains("nono::owner_dacl_sddl_of_file(&file, path)"));
        // Plan 126.1-78: the label is read through the same handle, before
        // the owner/DACL classification.
        assert!(body.contains("nono::mandatory_label_aces_of_file(&file, path)?"));
        let label_at = body.find("mandatory_label_aces_of_file").unwrap();
        assert!(label_at < body.find("owner_dacl_sddl_of_file").unwrap());
        assert!(body.contains("file\n        .read_to_string(&mut contents)"));
        for forbidden in [
            "std::fs::read(",
            "std::fs::read_to_string(",
            "File::open(",
            "read_segment(",
        ] {
            assert!(!body.contains(forbidden), "{forbidden} in {body}");
        }
        let sddl_at = body.find("owner_dacl_sddl_of_file").unwrap();
        let classify_at = body.find("classify_segment_sddl(&sddl)").unwrap();
        let read_at = body.find(".read_to_string(&mut contents)").unwrap();
        assert!(sddl_at < classify_at && classify_at < read_at);
    }
}
