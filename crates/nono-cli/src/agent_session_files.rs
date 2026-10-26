//! Per-session agent record directory and three-file writer (Phase 126.1 plan 08,
//! REQ-END-25, D-06; record-file child-write class closed in plan 19).
//!
//! Layout (NONO v0.4.3 section 8), under `%PROGRAMDATA%\nono\receipts\<sid>\`:
//!
//! - `<sid>.receipt.json` - enforcement receipt; the confined child may READ it
//! - `<sid>.agent.json`   - [`AgentSessionRecord`]; the confined child may READ it
//! - `<sid>.end.json`     - [`SessionEndRecord`]; written after the child exits,
//!   NO child ACE of any kind
//!
//! # Security model
//!
//! * The directory is created ATOMICALLY with its protected DACL
//!   (`CreateDirectoryW` with a security descriptor), is refused if it
//!   pre-exists, is canonicalized and confirmed to be a direct child of the
//!   (canonicalized) sink directory, and is refused unless it is empty right
//!   after creation. No inherited principal (such as the ProgramData `BU`
//!   add-file ACE) exists on it at any instant.
//! * Every object gets a PROTECTED DACL built from scratch: SYSTEM and
//!   Administrators full control, the supervisor user read (plus
//!   create/delete-child on the directory only). No SID the child runs as ever
//!   receives write, append, delete or WRITE_DAC anywhere.
//! * Ordering (plan 19): child read grants go on the directory BEFORE any
//!   record file exists; each record file is created once with its final DACL,
//!   which carries an OWNER RIGHTS (`OW`) read-only ACE; the directory is then
//!   SEALED with an `OW` ACE (supervisor directory mask, no WRITE_DAC or
//!   WRITE_OWNER) as the last DACL operation before the child resumes. Any DACL
//!   change after the seal is refused. Spike A14 (126.1-SPIKE-ACL.md) measured
//!   that an `OW` ACE removes the owner's implicit WRITE_DAC; that only broke a
//!   LATER re-grant, and no re-grant exists after the seal, so the side effect
//!   is now the desired property: a child sharing the supervisor's user SID
//!   cannot re-ACL its own records through ownership.
//! * Writer ordering per file (spike A4): `create_new`, write the bytes through
//!   the creating handle, THEN apply the protected DACL (once, final).
//! * The structural checker ([`SessionDir::verify_record_dacls`]) is a trustee
//!   ALLOWLIST: any trustee other than SYSTEM, Administrators, the supervisor
//!   user SID, OWNER RIGHTS and the declared child SIDs is an error, and each
//!   allowed trustee is bounded by a maximum mask.
//!
//! Recorded deviation from the literal D-06 "owner read" wording [ASSUMED A7]:
//! the directory DACL lets the supervisor user create and delete files so
//! `.end.json` can be written after the child has exited.
//!
//! Record contents are never logged.

// The SDDL parser lives in receipt_sink.rs since plan 126.1-45: the daemon binary
// path-includes that file but not this one, and the sink-shape check needs it.
use crate::receipt_sink::validate_session_id_for_filename;
pub(crate) use crate::receipt_sink::{parse_dacl_sddl, sddl_rights_to_mask};
use nono::{
    apply_protected_dacl, create_dir_with_protected_dacl, current_user_sid_string,
    AgentSessionRecord, NonoError, ProtectedAce, Result, SessionEndRecord, OWNER_RIGHTS_SID,
    PROTECTED_ACE_FULL_CONTROL, PROTECTED_ACE_READ,
};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

/// Environment variable carrying the receipt file path to the child.
pub const NONO_RECEIPT_PATH_ENV: &str = "NONO_RECEIPT_PATH";
/// Environment variable carrying the agent record file path to the child.
pub const NONO_AGENT_RECORD_PATH_ENV: &str = "NONO_AGENT_RECORD_PATH";

const SYSTEM_SID: &str = "S-1-5-18";
const ADMINISTRATORS_SID: &str = "S-1-5-32-544";

/// `FILE_ADD_FILE` (0x2) | `FILE_DELETE_CHILD` (0x40) | `FILE_TRAVERSE` (0x20):
/// what the supervisor user needs on the directory beyond read (spike A7).
const DIR_SUPERVISOR_EXTRA: u32 = 0x2 | 0x40 | 0x20;
/// `FILE_TRAVERSE` | `FILE_READ_ATTRIBUTES` | `SYNCHRONIZE`: the only right the
/// child gets on the directory (no listing, no write).
const DIR_CHILD_TRAVERSE: u32 = 0x20 | 0x80 | 0x0010_0000;
/// The supervisor user's (and, after the seal, OWNER RIGHTS') directory mask.
const DIR_SUPERVISOR_MASK: u32 = PROTECTED_ACE_READ | DIR_SUPERVISOR_EXTRA;

fn err(msg: impl AsRef<str>) -> NonoError {
    NonoError::Snapshot(format!("agent_session_files: {}", msg.as_ref()))
}

/// The refusal an agent session gets on a sink that is not hardened (plan
/// 46, R4-B-CR-01): a reason line ending "(fail-secure: not started)", a
/// prose note, then the shared remedy block
/// ([`render_refusal`](crate::profile::agent_acl::render_refusal), plan 47
/// R4-B-WR-02): the header line and the
/// [`sink_setup_block`](crate::receipt_sink::sink_setup_block) commands, one per
/// line, with no prose on a command line.
pub(crate) fn hardened_sink_refusal(dir: &Path, reason: &str) -> NonoError {
    let reason_line = format!(
        "receipt sink {} {reason}; an agent session requires the hardened sink shape \
         (fail-secure: not started)",
        dir.display()
    );
    let (notes, commands) = match crate::receipt_sink::sink_setup_block(dir) {
        Ok(block) => {
            let commands = block.commands();
            let mut notes = vec![
                "The commands below bring the sink to the hardened shape; no existing record is \
                 moved, rewritten or deleted."
                    .to_string(),
            ];
            notes.extend(block.notes);
            (notes, commands)
        }
        Err(e) => (
            vec![format!(
                "No setup commands can be printed for this path: {e}"
            )],
            Vec::new(),
        ),
    };
    NonoError::Setup(crate::profile::agent_acl::render_refusal(
        &reason_line,
        &notes,
        &commands,
    ))
}

/// Require a HARDENED receipt sink (plan 46, R4-B-CR-01): the agent-session
/// provisioning step.
///
/// - A missing sink is created hardened
///   ([`create_missing_sink`](crate::receipt_sink::create_missing_sink):
///   the parent, then the sink atomically with the hardened DACL), then
///   classified (plan 126.1-57, R5-B-IN-04). A concurrent creator that wins
///   the race (`ERROR_ALREADY_EXISTS`) gets the same full verdict: this path
///   never calls `ensure_sink_guarded`, so it never writes a DENY ACE or a
///   label before refusing.
/// - An existing sink is classified FIRST, so a Legacy sink is refused
///   without any descriptor write (no DENY ACE, no label).
/// - A sink whose descriptor cannot be read, that is not a directory, or
///   that is a reparse point anywhere in its chain is refused (the holding
///   verdict decides; the existence check only decides whether to create).
///
/// Non-agent sessions keep the legacy behaviour of
/// [`ensure_sink_guarded`](crate::receipt_sink::ensure_sink_guarded).
///
/// Lives here, not in `receipt_sink.rs`: that file is path-included by
/// `nono-agentd`, which does not run agent sessions, and its rule is that
/// nothing in it serves one binary only.
///
/// # Errors
///
/// `NonoError::Setup` with [`hardened_sink_refusal`]'s text when the sink is
/// Legacy, unreadable or not a directory; the auto-create error otherwise.
pub(crate) fn ensure_hardened_sink(dir: &Path) -> Result<()> {
    match std::fs::symlink_metadata(dir) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            crate::receipt_sink::create_missing_sink(dir)?;
        }
        Err(e) => {
            return Err(hardened_sink_refusal(
                dir,
                &format!("cannot be inspected ({e})"),
            ))
        }
        Ok(_) => {}
    }
    match crate::receipt_sink::held_sink_verdict_unhinted(dir) {
        Ok(held) if held.verdict.shape == crate::receipt_sink::SinkShape::Hardened => Ok(()),
        Ok(held) => Err(hardened_sink_refusal(
            dir,
            &format!(
                "is in the legacy (pre-hardening) shape: {}",
                held.verdict.reason
            ),
        )),
        Err(e) => Err(hardened_sink_refusal(
            dir,
            &format!("cannot be held and classified ({e})"),
        )),
    }
}

/// The three record paths plus the directory, computed without touching disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionPaths {
    /// Per-session directory `<sink>\<sid>`.
    pub dir: PathBuf,
    /// `<sid>.receipt.json`
    pub receipt: PathBuf,
    /// `<sid>.agent.json`
    pub agent: PathBuf,
    /// `<sid>.end.json`
    pub end: PathBuf,
}

impl SessionPaths {
    /// `(name, value)` env pairs handed to the child.
    #[must_use]
    pub fn env_pairs(&self) -> [(&'static str, PathBuf); 2] {
        [
            (NONO_RECEIPT_PATH_ENV, self.receipt.clone()),
            (NONO_AGENT_RECORD_PATH_ENV, self.agent.clone()),
        ]
    }
}

/// Pure path computation under an explicit sink directory.
///
/// # Errors
///
/// `Err` if `session_id` is not filename-safe.
pub fn session_paths_in(sink_dir: &Path, session_id: &str) -> Result<SessionPaths> {
    validate_session_id_for_filename(session_id)?;
    let dir = sink_dir.join(session_id);
    Ok(SessionPaths {
        receipt: dir.join(format!("{session_id}.receipt.json")),
        agent: dir.join(format!("{session_id}.agent.json")),
        end: dir.join(format!("{session_id}.end.json")),
        dir,
    })
}

/// Why `<sid>.end.json` could not be written.
#[derive(Debug)]
pub enum EndWriteError {
    /// A file with that name already existed. The supervisor is the only
    /// legitimate writer and writes it exactly once, so this is tamper
    /// evidence (plan 19, B-WR-02).
    AlreadyExists,
    /// Any other failure (serialization, I/O, ACL).
    Failed(NonoError),
}

impl std::fmt::Display for EndWriteError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::AlreadyExists => f.write_str("agent end record already exists"),
            Self::Failed(e) => write!(f, "{e}"),
        }
    }
}

/// Internal outcome of [`SessionDir::write_new`].
enum WriteNewFailure {
    AlreadyExists(NonoError),
    Other(NonoError),
}

impl WriteNewFailure {
    fn into_error(self) -> NonoError {
        match self {
            Self::AlreadyExists(e) | Self::Other(e) => e,
        }
    }
}

/// Which step of [`SessionDir::rewrite_receipt_json`] failed (plan 126.1-52,
/// R4-B-WR-04). The kind is all a caller logs; no record contents are ever
/// part of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReceiptRewriteFailure {
    /// The temp file could not be created or written.
    TempNotWritten,
    /// The rename over the projection failed with a sharing violation:
    /// another handle has `.receipt.json` open without FILE_SHARE_DELETE (an
    /// AV/EDR scanner, a same-user reader).
    SharingViolation,
    /// The rename failed with access denied. On Windows a replace over a file
    /// held open by another process reports this as well, so it is treated
    /// like a sharing violation by the caller.
    AccessDenied,
    /// Any other rename failure.
    Other,
}

impl ReceiptRewriteFailure {
    fn from_rename_error(e: &std::io::Error) -> Self {
        use windows_sys::Win32::Foundation::{ERROR_ACCESS_DENIED, ERROR_SHARING_VIOLATION};
        match e.raw_os_error().and_then(|c| u32::try_from(c).ok()) {
            Some(ERROR_SHARING_VIOLATION) => Self::SharingViolation,
            Some(ERROR_ACCESS_DENIED) => Self::AccessDenied,
            _ => Self::Other,
        }
    }

    /// Fixed text for logs.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::TempNotWritten => "temp file not written",
            Self::SharingViolation => "sharing violation",
            Self::AccessDenied => "access denied",
            Self::Other => "other",
        }
    }
}

/// The error of [`SessionDir::rewrite_receipt_json`]: the failure kind plus
/// the underlying error (paths and OS text only, never record contents).
#[derive(Debug)]
pub struct ReceiptRewriteError {
    kind: ReceiptRewriteFailure,
    error: NonoError,
}

impl ReceiptRewriteError {
    /// Which step failed.
    pub fn kind(&self) -> ReceiptRewriteFailure {
        self.kind
    }
}

impl std::fmt::Display for ReceiptRewriteError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} ({})", self.error, self.kind.as_str())
    }
}

/// The mutable part of a [`SessionDir`]: the child grants made so far and
/// whether the directory is sealed.
#[derive(Debug, Default)]
struct DirState {
    child_sids: Vec<String>,
    /// Set by [`SessionDir::seal`]; afterwards no DACL change is made.
    sealed: bool,
}

/// A freshly created, ACL-protected per-session directory.
///
/// Phase 126.1 plan 30 (R2-B-IN-05): there is ONE directory state per
/// session. Clones share the grants and the seal (`Arc<Mutex<..>>`), so the
/// gate's grants and seal are visible to the launch context's copy, to the
/// revoke guard's copy and to a later reconcile, and a projection rewritten
/// after the seal carries the final DACL (child read ACEs included).
#[derive(Debug, Clone)]
pub struct SessionDir {
    paths: SessionPaths,
    user_sid: String,
    state: Arc<Mutex<DirState>>,
}

impl SessionDir {
    /// Create `<sink_dir>\<session_id>` (D-06) with its protected DACL from the
    /// first instant. The sink directory itself must already exist; the
    /// production launch step provisions it through the receipt sink's guarded
    /// setup first (`agent_session::provision_then_create`, plan 20, B-WR-03).
    /// The sink is held ([`nono::open_directory_holding`]) from before the
    /// create until this returns (plan 126.1-57).
    ///
    /// # Errors
    ///
    /// `Err` if the id is unsafe, the directory already exists, the sink is
    /// missing or cannot be held (a reparse point), the canonical result is not a direct child of the canonical
    /// sink, or the new directory is not empty right after creation (the
    /// directory is removed best-effort in the last two cases).
    pub fn create_in(sink_dir: &Path, session_id: &str) -> Result<Self> {
        Self::create_in_with_hook(sink_dir, session_id, |_| {})
    }

    /// [`SessionDir::create_in`] with a hook that runs between the directory
    /// creation and the emptiness check (production passes a no-op; the test
    /// seam plants a file there).
    fn create_in_with_hook(
        sink_dir: &Path,
        session_id: &str,
        after_create: impl FnOnce(&Path),
    ) -> Result<Self> {
        validate_session_id_for_filename(session_id)?;
        // Plan 126.1-57: hold the sink (FILE_LIST_DIRECTORY, no
        // FILE_SHARE_DELETE) across the create and every check below, so it
        // cannot be renamed, deleted or swapped while the session directory is
        // created in it. A reparse point at the sink is refused, and the
        // canonical sink path is the HELD handle's final path, so the path
        // the directory is created under names the held object.
        let sink_hold = nono::open_directory_holding(sink_dir)
            .map_err(|e| err(format!("cannot hold the sink dir: {e}")))?;
        let canonical_sink = nono::final_path_of_handle(&sink_hold)
            .map_err(|e| err(format!("cannot canonicalize sink dir: {e}")))?;
        let paths = session_paths_in(&canonical_sink, session_id)?;
        let user_sid = current_user_sid_string()?;
        let mut this = Self {
            paths,
            user_sid,
            state: Arc::new(Mutex::new(DirState::default())),
        };

        // Atomic create with the protected DACL. A pre-existing (possibly
        // pre-planted or junctioned) directory is refused, never adopted.
        create_dir_with_protected_dacl(&this.paths.dir, &this.dir_entries()).map_err(|e| {
            err(format!(
                "cannot create session directory (refusing pre-existing): {e}"
            ))
        })?;
        let created = this.paths.dir.clone();

        let result = (|| -> Result<()> {
            after_create(&created);
            let canonical_dir = std::fs::canonicalize(&created)
                .map_err(|e| err(format!("cannot canonicalize session dir: {e}")))?;
            ensure_direct_child(&canonical_sink, &canonical_dir)?;
            this.paths = session_paths_in(&canonical_sink, session_id)?;
            let mut entries = std::fs::read_dir(&this.paths.dir)
                .map_err(|e| err(format!("cannot list the new session directory: {e}")))?;
            if entries.next().is_some() {
                tracing::error!(
                    target: "nono_security",
                    "agent session directory was not empty right after creation: refusing"
                );
                return Err(err(
                    "session directory was not empty right after creation (pre-planted entry)",
                ));
            }
            Ok(())
        })();
        match result {
            Ok(()) => Ok(this),
            Err(e) => {
                // Plan 46 (F-1): on a hardened sink the user holds neither
                // DELETE on this directory nor FILE_DELETE_CHILD on the sink,
                // so a plain `remove_dir_all` would leave it behind. Still
                // best-effort (the refusal stands either way), but visible.
                if let Err(cleanup) = this.discard_unsealed() {
                    tracing::warn!(
                        dir = %created.display(),
                        error = %cleanup,
                        "agent session directory refused but could not be removed"
                    );
                }
                Err(e)
            }
        }
    }

    /// Remove this session directory while it is still UNSEALED (plan 46,
    /// F-1). Before the seal the owner still holds implicit WRITE_DAC on the
    /// directory, so this grants the current user DELETE on THIS directory
    /// only and then removes it. The sink is never widened.
    ///
    /// # Errors
    ///
    /// `Err` if the directory is sealed (no WRITE_DAC left), is not a plain
    /// directory, or the grant or the removal fails.
    pub fn discard_unsealed(&self) -> Result<()> {
        let state = self.lock_state();
        if state.sealed {
            return Err(err("refusing to discard a sealed session directory"));
        }
        let entries = self.dir_entries_for(&state.child_sids);
        drop(state);
        remove_unsealed_dir(&self.paths.dir, entries, &self.user_sid)
    }

    /// The computed record paths.
    #[must_use]
    pub fn paths(&self) -> &SessionPaths {
        &self.paths
    }

    fn lock_state(&self) -> MutexGuard<'_, DirState> {
        // The state is two plain fields; a poisoned lock still holds a
        // consistent value (every mutation is a single assignment).
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The child SIDs granted so far (a snapshot).
    fn child_sids_snapshot(&self) -> Vec<String> {
        self.lock_state().child_sids.clone()
    }

    fn system_and_admin_entries() -> Vec<ProtectedAce> {
        vec![
            ProtectedAce {
                sid: SYSTEM_SID.to_string(),
                mask: PROTECTED_ACE_FULL_CONTROL,
                inherit: false,
            },
            ProtectedAce {
                sid: ADMINISTRATORS_SID.to_string(),
                mask: PROTECTED_ACE_FULL_CONTROL,
                inherit: false,
            },
        ]
    }

    /// File DACL without child ACEs: SY, BA, user read, OWNER RIGHTS read. The
    /// `OW` entry strips the owner's implicit WRITE_DAC (spike A14).
    fn base_file_entries(&self) -> Vec<ProtectedAce> {
        let mut entries = Self::system_and_admin_entries();
        entries.push(ProtectedAce {
            sid: self.user_sid.clone(),
            mask: PROTECTED_ACE_READ,
            inherit: false,
        });
        entries.push(ProtectedAce {
            sid: OWNER_RIGHTS_SID.to_string(),
            mask: PROTECTED_ACE_READ,
            inherit: false,
        });
        entries
    }

    fn child_readable_entries(&self) -> Vec<ProtectedAce> {
        let mut entries = self.base_file_entries();
        for sid in &self.child_sids_snapshot() {
            entries.push(ProtectedAce {
                sid: sid.clone(),
                mask: PROTECTED_ACE_READ,
                inherit: false,
            });
        }
        entries
    }

    /// Directory DACL before the seal: SY, BA, user (read + add/delete
    /// child, recorded deviation A7), child traverse. No `OW` yet, so the
    /// supervisor keeps implicit WRITE_DAC for the grants.
    fn dir_entries(&self) -> Vec<ProtectedAce> {
        self.dir_entries_for(&self.child_sids_snapshot())
    }

    /// [`SessionDir::dir_entries`] for an explicit child list (callers that
    /// already hold the state lock must not re-lock it).
    fn dir_entries_for(&self, child_sids: &[String]) -> Vec<ProtectedAce> {
        let mut entries = Self::system_and_admin_entries();
        entries.push(ProtectedAce {
            sid: self.user_sid.clone(),
            mask: DIR_SUPERVISOR_MASK,
            inherit: false,
        });
        for sid in child_sids {
            entries.push(ProtectedAce {
                sid: sid.clone(),
                mask: DIR_CHILD_TRAVERSE,
                inherit: false,
            });
        }
        entries
    }

    /// Write `bytes` to `path` with `create_new`, then apply the protected DACL.
    fn write_new(
        path: &Path,
        bytes: &[u8],
        entries: &[ProtectedAce],
    ) -> std::result::Result<(), WriteNewFailure> {
        let mut handle = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)
            .map_err(|e| {
                let wrapped = err(format!("cannot create {}: {e}", file_label(path)));
                if e.kind() == std::io::ErrorKind::AlreadyExists {
                    WriteNewFailure::AlreadyExists(wrapped)
                } else {
                    WriteNewFailure::Other(wrapped)
                }
            })?;
        let outcome = handle
            .write_all(bytes)
            .and_then(|()| handle.sync_all())
            .map_err(|e| err(format!("cannot write {}: {e}", file_label(path))))
            .and_then(|()| apply_protected_dacl(path, entries));
        drop(handle);
        if outcome.is_err() {
            let _ = std::fs::remove_file(path);
        }
        outcome.map_err(WriteNewFailure::Other)
    }

    /// Write `<sid>.receipt.json` (child-readable when granted beforehand).
    ///
    /// # Errors
    ///
    /// `Err` if the file already exists or the write/ACL step fails.
    pub fn write_receipt_json(&self, bytes: &[u8]) -> Result<()> {
        Self::write_new(&self.paths.receipt, bytes, &self.child_readable_entries())
            .map_err(WriteNewFailure::into_error)
    }

    /// Write `<sid>.agent.json` (child-readable when granted beforehand).
    ///
    /// # Errors
    ///
    /// `Err` if the file already exists or serialization/write/ACL fails.
    pub fn write_agent_json(&self, record: &AgentSessionRecord) -> Result<()> {
        let bytes = serde_json::to_vec(record).map_err(|e| err(format!("serialize: {e}")))?;
        Self::write_new(&self.paths.agent, &bytes, &self.child_readable_entries())
            .map_err(WriteNewFailure::into_error)
    }

    /// Write `<sid>.end.json`. Never carries a child ACE.
    ///
    /// # Errors
    ///
    /// [`EndWriteError::AlreadyExists`] if a file of that name is already
    /// there (tamper evidence), [`EndWriteError::Failed`] otherwise.
    pub fn write_end_json(
        &self,
        record: &SessionEndRecord,
    ) -> std::result::Result<(), EndWriteError> {
        let bytes = serde_json::to_vec(record)
            .map_err(|e| EndWriteError::Failed(err(format!("serialize: {e}"))))?;
        Self::write_new(&self.paths.end, &bytes, &self.base_file_entries()).map_err(|f| match f {
            WriteNewFailure::AlreadyExists(_) => EndWriteError::AlreadyExists,
            WriteNewFailure::Other(e) => EndWriteError::Failed(e),
        })
    }

    /// Move a pre-existing `<sid>.end.json` aside to
    /// `<sid>.end.json.foreign` (or `.foreign.<n>` when that name is taken),
    /// never replacing an existing file. Returns the new path.
    ///
    /// # Errors
    ///
    /// `Err` if no free name is found or the move fails.
    pub fn quarantine_foreign_end(&self) -> Result<PathBuf> {
        let base = format!("{}.foreign", file_label(&self.paths.end));
        for n in 0u32..100 {
            let name = if n == 0 {
                base.clone()
            } else {
                format!("{base}.{n}")
            };
            let target = self.paths.dir.join(name);
            match move_no_replace(&self.paths.end, &target) {
                Ok(()) => return Ok(target),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(err(format!("cannot move the foreign end record: {e}"))),
            }
        }
        Err(err("no free name to move the foreign end record aside"))
    }

    /// Remove only `<sid>.agent.json` (resume-failure reconciliation).
    /// Idempotent: an already-absent file is `Ok`.
    ///
    /// # Errors
    ///
    /// `Err` on any removal failure other than not-found.
    pub fn delete_agent_json(&self) -> Result<()> {
        match std::fs::remove_file(&self.paths.agent) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(err(format!("cannot delete agent record: {e}"))),
        }
    }

    /// Replace `<sid>.receipt.json` atomically: write a temp file inside the
    /// directory, protect it, then rename over the target. Works after the
    /// seal (it needs add-file and delete-child, not WRITE_DAC on the
    /// directory).
    ///
    /// # Errors
    ///
    /// `Err` if any step fails. On a rename failure the temp file is removed
    /// before returning, and the error says which kind of failure it was
    /// (plan 126.1-52, R4-B-WR-04): the caller then falls through to removing
    /// the stale projection.
    pub fn rewrite_receipt_json(
        &self,
        bytes: &[u8],
    ) -> std::result::Result<(), ReceiptRewriteError> {
        let tmp = self.paths.dir.join(format!(
            "{}.receipt.json.tmp",
            self.paths
                .receipt
                .file_name()
                .and_then(|n| n.to_str())
                .map(|n| n.trim_end_matches(".receipt.json"))
                .unwrap_or("session")
        ));
        Self::write_new(&tmp, bytes, &self.child_readable_entries()).map_err(|f| {
            ReceiptRewriteError {
                kind: ReceiptRewriteFailure::TempNotWritten,
                error: f.into_error(),
            }
        })?;
        std::fs::rename(&tmp, &self.paths.receipt).map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            ReceiptRewriteError {
                kind: ReceiptRewriteFailure::from_rename_error(&e),
                error: err(format!("cannot replace receipt: {e}")),
            }
        })
    }

    /// Grant `sid` (package SID for AppContainer, restricting SID for the
    /// WriteRestricted arm) traverse on the directory. Record files written
    /// AFTERWARDS carry its read ACE from creation; there is no re-ACL of an
    /// existing file. `.end.json` is never granted.
    ///
    /// # Errors
    ///
    /// `Err` if the directory is sealed, if `.receipt.json` or `.agent.json`
    /// already exists (grants must precede every record file), if the SID does
    /// not parse, or if the directory ACL cannot be applied.
    pub fn grant_child_read(&self, sid: &str) -> Result<()> {
        let mut state = self.lock_state();
        if state.sealed {
            return Err(err(
                "session directory is sealed: no DACL change after the seal",
            ));
        }
        if self.paths.receipt.exists() || self.paths.agent.exists() {
            return Err(err(
                "child read grants must precede every record file (a record already exists)",
            ));
        }
        if state.child_sids.iter().any(|s| s == sid) {
            return Ok(());
        }
        let mut wanted = state.child_sids.clone();
        wanted.push(sid.to_string());
        let outcome = apply_protected_dacl(&self.paths.dir, &self.dir_entries_for(&wanted));
        if outcome.is_ok() {
            state.child_sids = wanted;
        }
        outcome
    }

    /// Seal the directory: re-apply its DACL plus an OWNER RIGHTS ACE with the
    /// supervisor directory mask (no WRITE_DAC, no WRITE_OWNER). This is the
    /// LAST DACL operation of a session; afterwards neither the supervisor nor
    /// a child sharing its user SID can change the directory DACL through
    /// ownership (spike A14).
    ///
    /// # Errors
    ///
    /// `Err` if already sealed or the ACL cannot be applied.
    pub fn seal(&self) -> Result<()> {
        let mut state = self.lock_state();
        if state.sealed {
            return Err(err("session directory is already sealed"));
        }
        let mut entries = self.dir_entries_for(&state.child_sids);
        entries.push(ProtectedAce {
            sid: OWNER_RIGHTS_SID.to_string(),
            mask: DIR_SUPERVISOR_MASK,
            inherit: false,
        });
        apply_protected_dacl(&self.paths.dir, &entries)?;
        state.sealed = true;
        Ok(())
    }

    /// Open `.receipt.json` and `.agent.json` for read with a share mode of
    /// `FILE_SHARE_READ` only and return the handles (operator decision at the
    /// plan 19 checkpoint). While the [`RecordHold`] lives, any open that asks
    /// for DELETE or write access fails with a sharing violation, so the
    /// child cannot delete (or rename) its records even though the user-SID
    /// directory ACE grants FILE_DELETE_CHILD and the WRITE_RESTRICTED token's
    /// restricted pass does not cover DELETE (live probe, plan 19). The child
    /// can still open the files for read.
    ///
    /// # Errors
    ///
    /// `Err` if either file cannot be opened (the caller refuses the launch).
    pub fn hold_records(&self) -> Result<RecordHold> {
        let open = |path: &Path| {
            open_record_for_hold(path)
                .map_err(|e| err(format!("cannot hold {}: {e}", file_label(path))))
        };
        Ok(RecordHold {
            _receipt: open(&self.paths.receipt)?,
            _agent: open(&self.paths.agent)?,
        })
    }

    /// Structural check (REQ-END-25) over the directory and every existing
    /// record file, using this directory's declared child SIDs and seal state.
    /// See [`check_record_dacls`].
    ///
    /// # Errors
    ///
    /// `Err` naming the offending object and rule.
    pub fn verify_record_dacls(&self) -> Result<()> {
        let (child_sids, sealed) = {
            let state = self.lock_state();
            (state.child_sids.clone(), state.sealed)
        };
        check_record_dacls(&self.paths, &self.user_sid, &child_sids, sealed)
    }

    /// Whether the directory has been sealed (shared by every clone).
    #[cfg(test)]
    #[must_use]
    pub fn is_sealed(&self) -> bool {
        self.lock_state().sealed
    }

    /// The child SIDs granted so far (shared by every clone).
    #[cfg(test)]
    #[must_use]
    pub fn granted_child_sids(&self) -> Vec<String> {
        self.child_sids_snapshot()
    }
}

/// Grant `user_sid` DELETE on the unsealed directory `dir` (its protected DACL
/// re-applied as `entries` plus that one ACE), then remove it. A reparse
/// point or non-directory is refused before any DACL write, so the grant can
/// only land on the directory this process created.
fn remove_unsealed_dir(dir: &Path, mut entries: Vec<ProtectedAce>, user_sid: &str) -> Result<()> {
    use std::os::windows::fs::MetadataExt as _;
    use windows_sys::Win32::Storage::FileSystem::{DELETE, FILE_ATTRIBUTE_REPARSE_POINT};

    let meta = std::fs::symlink_metadata(dir).map_err(|e| {
        err(format!(
            "cannot inspect the session directory to remove it: {e}"
        ))
    })?;
    if !meta.is_dir() || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(err(
            "refusing to remove the session directory: it is not a plain directory",
        ));
    }
    entries.push(ProtectedAce {
        sid: user_sid.to_string(),
        mask: DELETE,
        inherit: false,
    });
    apply_protected_dacl(dir, &entries)?;
    std::fs::remove_dir_all(dir)
        .map_err(|e| err(format!("cannot remove the session directory: {e}")))
}

/// Supervisor-held read handles on `<sid>.receipt.json` and `<sid>.agent.json`
/// whose share mode omits `FILE_SHARE_DELETE` and `FILE_SHARE_WRITE`. RAII:
/// dropping it only closes the two handles (no delete-on-close flag is ever
/// set), which re-enables deletion and replacement of the records by the
/// supervisor's own reconcile and rewrite paths.
///
/// Residual: a hard kill of the supervisor (TerminateProcess, power loss)
/// closes these handles with the process; the confined child is then killed
/// by its job object (kill-on-close), which is the only remaining guard.
#[derive(Debug)]
pub struct RecordHold {
    _receipt: std::fs::File,
    _agent: std::fs::File,
}

/// The single place the hold's share mode is chosen.
fn open_record_for_hold(path: &Path) -> std::io::Result<std::fs::File> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ;
    std::fs::OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .open(path)
}

/// Plan 126.1-52 (R4-B-WR-04) test seam: a third party (an AV/EDR scanner, a
/// same-user reader) that holds a record open without FILE_SHARE_DELETE on its
/// own thread. It is opened before [`scanner_hold`] returns; it is released
/// after `release_after` or on [`ScannerHold::release`], whichever is first.
#[cfg(test)]
pub(crate) struct ScannerHold {
    release: std::sync::mpsc::Sender<()>,
    join: Option<std::thread::JoinHandle<()>>,
}

#[cfg(test)]
impl ScannerHold {
    /// Release now (and wait until the handle is closed).
    pub(crate) fn release(mut self) {
        self.release_now();
    }

    fn release_now(&mut self) {
        let _ = self.release.send(());
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

#[cfg(test)]
impl Drop for ScannerHold {
    fn drop(&mut self) {
        self.release_now();
    }
}

/// Start a [`ScannerHold`] on `path` (`None`: until released).
#[cfg(test)]
pub(crate) fn scanner_hold(path: &Path, release_after: Option<std::time::Duration>) -> ScannerHold {
    let (opened_tx, opened_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    let path = path.to_path_buf();
    let join = std::thread::spawn(move || {
        let file = open_record_for_hold(&path);
        let report = file.as_ref().map(|_| ()).map_err(|e| e.to_string());
        let ok = report.is_ok();
        let _ = opened_tx.send(report);
        if ok {
            match release_after {
                Some(d) => {
                    let _ = release_rx.recv_timeout(d);
                }
                None => {
                    let _ = release_rx.recv();
                }
            }
        }
        drop(file);
    });
    match opened_rx.recv() {
        Ok(Ok(())) => {}
        Ok(Err(e)) => panic!("the scanner hold could not open the record: {e}"),
        Err(e) => panic!("the scanner hold thread ended early: {e}"),
    }
    ScannerHold {
        release: release_tx,
        join: Some(join),
    }
}

/// Which record object an SDDL belongs to (it decides the per-trustee maxima).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RecordObject {
    Dir,
    ChildReadable,
    End,
}

/// Trustee-allowlist structural check (plan 19, B-WR-01) over `paths.dir`
/// and every existing record file:
///
/// * the DACL must be protected (`D:P`);
/// * only `A` (allow) and `D` (deny) ACE types, with no ACE flags;
/// * on an allow ACE only SYSTEM, Administrators, `user_sid`, OWNER RIGHTS and
///   `child_sids` may appear, each within its maximum mask (child SIDs:
///   traverse on the directory, read on receipt/agent, nothing on the end
///   record; user and `OW`: read on files, read + add/delete-child on the
///   directory); ANY other trustee is an error;
/// * `OW` must be present on every record file, and on the directory once
///   `sealed`;
/// * the directory holds nothing but the three record names;
/// * an empty `child_sids` list is refused.
///
/// # Errors
///
/// `Err` naming the object and the violated rule, or if an ACL cannot be read.
pub fn check_record_dacls(
    paths: &SessionPaths,
    user_sid: &str,
    child_sids: &[String],
    sealed: bool,
) -> Result<()> {
    if child_sids.is_empty() {
        return Err(err(
            "record DACL check refused: no child SID declared (the check would be vacuous)",
        ));
    }
    let allowed_names = [&paths.receipt, &paths.agent, &paths.end]
        .map(|p| p.file_name().map(std::ffi::OsStr::to_os_string));
    let listing = std::fs::read_dir(&paths.dir)
        .map_err(|e| err(format!("cannot list the session directory: {e}")))?;
    for entry in listing {
        let entry = entry.map_err(|e| err(format!("cannot list the session directory: {e}")))?;
        let name = entry.file_name();
        if !allowed_names.iter().any(|n| n.as_deref() == Some(&*name)) {
            return Err(err(format!(
                "unexpected entry in the session directory: {}",
                name.to_string_lossy()
            )));
        }
    }

    let mut objects = vec![(paths.dir.clone(), RecordObject::Dir)];
    for (file, kind) in [
        (&paths.receipt, RecordObject::ChildReadable),
        (&paths.agent, RecordObject::ChildReadable),
        (&paths.end, RecordObject::End),
    ] {
        if file.exists() {
            objects.push((file.clone(), kind));
        }
    }
    for (object, kind) in objects {
        let sddl = nono::dacl_to_sddl(&object)?;
        let require_ow = kind != RecordObject::Dir || sealed;
        check_sddl(&sddl, kind, user_sid, child_sids, require_ow)
            .map_err(|rule| err(format!("{}: {rule}", file_label(&object))))?;
    }
    Ok(())
}

/// The built-in Guest account alias. Never allowlisted, whatever it resolves to.
const GUEST_ALIAS: &str = "LG";

/// Resolve an SDDL trustee to its full SID string (plan 30, R2-B-IN-02).
///
/// A `S-1-...` string is returned as is. `SY`, `BA` and `OW` take a fast path
/// to their well-known SIDs. Every other alias (for example `LA`, the
/// built-in Administrator, RID 500) is resolved by the OS
/// (`ConvertStringSidToSidW` then `ConvertSidToStringSidW`), so the allowlist
/// comparison always runs on full SIDs and an alias can never widen it. `LG`
/// (Guest) is refused by name, and an alias the OS cannot resolve is an error
/// (fail closed).
///
/// # Errors
///
/// A short reason naming the alias.
fn resolve_trustee_sid(trustee: &str) -> std::result::Result<String, String> {
    match trustee {
        "SY" => return Ok(SYSTEM_SID.to_string()),
        "BA" => return Ok(ADMINISTRATORS_SID.to_string()),
        "OW" => return Ok(OWNER_RIGHTS_SID.to_string()),
        GUEST_ALIAS => {
            return Err(format!(
                "trustee {GUEST_ALIAS} (the built-in Guest account alias) is never allowed"
            ))
        }
        other if other.starts_with("S-") => return Ok(other.to_string()),
        _ => {}
    }
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Authorization::{
        ConvertSidToStringSidW, ConvertStringSidToSidW,
    };
    use windows_sys::Win32::Security::PSID;

    let unresolved = || format!("trustee alias {trustee} did not resolve to a SID");
    let wide: Vec<u16> = trustee.encode_utf16().chain(std::iter::once(0)).collect();
    let mut sid: PSID = std::ptr::null_mut();
    // SAFETY: `wide` is a valid nul-terminated UTF-16 string that outlives the
    // call and `sid` is a valid out-pointer; on success the returned SID is
    // LocalAlloc-ed and freed below.
    let ok = unsafe { ConvertStringSidToSidW(wide.as_ptr(), &mut sid) };
    if ok == 0 || sid.is_null() {
        return Err(unresolved());
    }
    let mut text: *mut u16 = std::ptr::null_mut();
    // SAFETY: `sid` is the valid SID returned above and `text` is a valid
    // out-pointer; on success the string is LocalAlloc-ed and freed below.
    let converted = unsafe { ConvertSidToStringSidW(sid, &mut text) };
    // SAFETY: `sid` came from `ConvertStringSidToSidW` (LocalAlloc) and is not
    // used afterwards.
    unsafe {
        LocalFree(sid);
    }
    if converted == 0 || text.is_null() {
        return Err(unresolved());
    }
    let mut len = 0usize;
    // SAFETY: `text` is a nul-terminated UTF-16 string from the OS; the scan
    // stops at the terminator and the slice covers exactly the characters
    // before it.
    let resolved = unsafe {
        while *text.add(len) != 0 {
            len += 1;
        }
        String::from_utf16(std::slice::from_raw_parts(text, len))
    };
    // SAFETY: `text` came from `ConvertSidToStringSidW` (LocalAlloc) and is
    // not used afterwards.
    unsafe {
        LocalFree(text.cast());
    }
    resolved.map_err(|_| unresolved())
}

/// Maximum allow mask for `trustee` on `kind`, or `None` when the trustee is
/// not on the allowlist at all (an unresolvable alias and Guest are `None`).
fn trustee_max_mask(
    trustee: &str,
    kind: RecordObject,
    user_sid: &str,
    child_sids: &[String],
) -> Option<u32> {
    let resolved = resolve_trustee_sid(trustee).ok()?;
    let sid = resolved.as_str();
    if sid == SYSTEM_SID || sid == ADMINISTRATORS_SID {
        return Some(PROTECTED_ACE_FULL_CONTROL);
    }
    if sid == user_sid || sid == OWNER_RIGHTS_SID {
        return Some(match kind {
            RecordObject::Dir => DIR_SUPERVISOR_MASK,
            RecordObject::ChildReadable | RecordObject::End => PROTECTED_ACE_READ,
        });
    }
    if child_sids.iter().any(|c| c == sid) {
        return Some(match kind {
            RecordObject::Dir => DIR_CHILD_TRAVERSE,
            RecordObject::ChildReadable => PROTECTED_ACE_READ,
            RecordObject::End => 0,
        });
    }
    None
}

/// Apply every allowlist rule to one object's SDDL. Returns the violated rule.
fn check_sddl(
    sddl: &str,
    kind: RecordObject,
    user_sid: &str,
    child_sids: &[String],
    require_ow: bool,
) -> std::result::Result<(), String> {
    let (flags, aces) = parse_dacl_sddl(sddl)?;
    if !flags.contains('P') {
        return Err(format!("DACL is not protected: {sddl}"));
    }
    let mut has_ow = false;
    for ace in &aces {
        if !ace.flags.is_empty() {
            return Err(format!(
                "ACE flags {:?} (inherited or inheritable ACE)",
                ace.flags
            ));
        }
        match ace.ace_type {
            // A deny ACE only subtracts rights.
            "D" => continue,
            "A" => {}
            other => return Err(format!("unsupported ACE type {other:?}")),
        }
        let max = match trustee_max_mask(ace.trustee, kind, user_sid, child_sids) {
            Some(max) => max,
            None => {
                return Err(match resolve_trustee_sid(ace.trustee) {
                    Err(reason) => reason,
                    Ok(_) => format!("trustee {} is not on the allowlist", ace.trustee),
                })
            }
        };
        let mask = sddl_rights_to_mask(ace.rights);
        if mask & !max != 0 {
            return Err(format!(
                "trustee {} holds 0x{mask:08X}, above its maximum 0x{max:08X}",
                ace.trustee
            ));
        }
        if ace.trustee == "OW" || ace.trustee == OWNER_RIGHTS_SID {
            has_ow = true;
        }
    }
    if require_ow && !has_ow {
        return Err("no OWNER RIGHTS ACE: the owner keeps implicit WRITE_DAC".to_string());
    }
    Ok(())
}

/// Rename `from` to `to` without ever replacing an existing `to`
/// (`MoveFileExW` without `MOVEFILE_REPLACE_EXISTING`).
fn move_no_replace(from: &Path, to: &Path) -> std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::MoveFileExW;
    let wide = |p: &Path| -> Vec<u16> {
        p.as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    };
    let (src, dst) = (wide(from), wide(to));
    let ok = unsafe {
        // SAFETY: both buffers are valid nul-terminated UTF-16 strings that
        // outlive the call; flags 0 means "fail if the target exists".
        MoveFileExW(src.as_ptr(), dst.as_ptr(), 0)
    };
    if ok == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

fn file_label(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "<path>".to_string())
}

/// Confirm `candidate` is exactly `sink\<one component>` by component
/// comparison (never string prefix).
fn ensure_direct_child(sink: &Path, candidate: &Path) -> Result<()> {
    match candidate.parent() {
        Some(parent) if parent == sink && candidate.file_name().is_some() => Ok(()),
        _ => Err(err(
            "session directory is not a direct child of the sink directory",
        )),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use nono::{AgentId, KeyId, PurposeId, ServiceId};
    use tempfile::tempdir;

    const CHILD_SID: &str = "S-1-5-117-11-22-33-44";
    const PACKAGE_SID: &str = "S-1-15-2-111-222-333-444-555-666-777";
    const FAKE_USER: &str = "S-1-5-21-1-2-3-1001";

    fn sink() -> tempfile::TempDir {
        tempdir().unwrap()
    }

    fn agent_record(sid: &str) -> AgentSessionRecord {
        AgentSessionRecord {
            schema_version: 1,
            session_id: sid.to_string(),
            agent_id: AgentId::parse("liam").unwrap(),
            purpose: PurposeId::parse("servicing").unwrap(),
            key_id: KeyId::parse("0190a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5b").unwrap(),
            key_expires_at_unix: 2,
            injected_on: vec![ServiceId::parse("olive").unwrap()],
            direct_gateway: false,
            profile_version: 1,
            proxy_port: 1234,
            written_at_unix: 1,
        }
    }

    fn end_record(sid: &str) -> SessionEndRecord {
        SessionEndRecord {
            schema_version: 1,
            session_id: sid.to_string(),
            key_id: KeyId::parse("0190a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5b").unwrap(),
            key_revoked: true,
            ended_at_unix: 3,
        }
    }

    /// The production order: grant, write both, seal.
    fn sealed_dir(s: &tempfile::TempDir, sid: &str, child: &str) -> SessionDir {
        let dir = SessionDir::create_in(s.path(), sid).unwrap();
        dir.grant_child_read(child).unwrap();
        dir.write_receipt_json(b"{}").unwrap();
        dir.write_agent_json(&agent_record(sid)).unwrap();
        dir.seal().unwrap();
        dir
    }

    fn ow_mask_in(sddl: &str) -> Option<u32> {
        let (_, aces) = parse_dacl_sddl(sddl).unwrap();
        aces.iter()
            .find(|a| a.ace_type == "A" && a.trustee == "OW")
            .map(|a| sddl_rights_to_mask(a.rights))
    }

    #[test]
    fn agent_files_acl_session_paths_pin_spec_names() {
        let p = session_paths_in(Path::new("C:\\sink"), "abc-123").unwrap();
        assert_eq!(p.dir, Path::new("C:\\sink").join("abc-123"));
        assert_eq!(p.receipt.file_name().unwrap(), "abc-123.receipt.json");
        assert_eq!(p.agent.file_name().unwrap(), "abc-123.agent.json");
        assert_eq!(p.end.file_name().unwrap(), "abc-123.end.json");
        let env = p.env_pairs();
        assert_eq!(env[0].0, "NONO_RECEIPT_PATH");
        assert_eq!(env[1].0, "NONO_AGENT_RECORD_PATH");
        assert_eq!(env[0].1, p.receipt);
        assert_eq!(env[1].1, p.agent);
    }

    #[test]
    fn agent_files_acl_create_rejects_unsafe_session_ids() {
        let s = sink();
        for bad in ["", "..", "a/b", "a\\b", "a.b", "a b"] {
            assert!(SessionDir::create_in(s.path(), bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn agent_files_acl_create_refuses_preexisting_directory() {
        let s = sink();
        std::fs::create_dir(s.path().join("sess1")).unwrap();
        std::fs::write(s.path().join("sess1").join("x"), b"x").unwrap();
        assert!(SessionDir::create_in(s.path(), "sess1").is_err());
        // The pre-planted directory must be left untouched, not adopted.
        assert!(s.path().join("sess1").join("x").is_file());
        assert!(!nono::dacl_to_sddl(&s.path().join("sess1"))
            .unwrap()
            .starts_with("D:P"));
    }

    #[test]
    fn agent_files_acl_create_refuses_preplanted_junction() {
        let s = sink();
        let target = tempdir().unwrap();
        let link = s.path().join("sess2");
        let made = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&link)
            .arg(target.path())
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false);
        if !made {
            eprintln!("junction not constructible on this host; skipping");
            return;
        }
        assert!(SessionDir::create_in(s.path(), "sess2").is_err());
        assert!(
            std::fs::read_dir(target.path()).unwrap().next().is_none(),
            "nothing may be written through the junction"
        );
    }

    #[test]
    fn agent_files_acl_direct_child_check_rejects_escape() {
        let sink = Path::new("C:\\sink");
        assert!(ensure_direct_child(sink, Path::new("C:\\sink\\s1")).is_ok());
        assert!(ensure_direct_child(sink, Path::new("C:\\sink\\s1\\nested")).is_err());
        assert!(ensure_direct_child(sink, Path::new("C:\\sinkevil\\s1")).is_err());
        assert!(ensure_direct_child(sink, Path::new("C:\\other")).is_err());
    }

    #[test]
    fn agent_files_acl_dir_created_protected_and_empty() {
        let s = sink();
        let dir = SessionDir::create_in(s.path(), "sess3").unwrap();
        let sddl = nono::dacl_to_sddl(&dir.paths().dir).unwrap();
        assert!(sddl.starts_with("D:P"), "{sddl}");
        assert!(
            sddl.contains(";FA;;;SY)") && sddl.contains(";FA;;;BA)"),
            "{sddl}"
        );
        for alias in [";BU)", ";AU)", ";WD)", ";CO)", ";ID;"] {
            assert!(!sddl.contains(alias), "{alias} must not appear: {sddl}");
        }
        assert!(std::fs::read_dir(&dir.paths().dir)
            .unwrap()
            .next()
            .is_none());
        // The unsealed directory passes the checker (no OW required yet).
        check_record_dacls(dir.paths(), &dir.user_sid, &[CHILD_SID.to_string()], false).unwrap();

        // Test seam: an entry planted between the create and the check is
        // refused, and the directory is removed.
        let planted = SessionDir::create_in_with_hook(s.path(), "sess3b", |d| {
            std::fs::write(d.join("sess3b.end.json"), b"{\"key_revoked\":true}").unwrap();
        });
        assert!(
            planted.is_err(),
            "a non-empty new directory must be refused"
        );
        assert!(!s.path().join("sess3b").exists(), "and removed");
    }

    /// Plan 46 (F-1): the same refusal on a HARDENED sink (no DELETE on the
    /// session dir, no FILE_DELETE_CHILD on the sink) still removes the
    /// directory, and the sink is not widened.
    #[test]
    fn agent_files_refused_dir_removed_on_hardened_sink() {
        use crate::receipt_sink::{sink_verdict, test_sink_root, LegacyReason, SinkShape};

        let root = tempfile::tempdir().unwrap();
        let sink = root.path().join("receipts");
        {
            // Scratch sink under %TEMP% has user-owned ancestors; the chain
            // rule is covered by sink_verdict_untrusted_ancestor_is_legacy.
            let _seam = test_sink_root::Override::with_trusted_chain(root.path().to_path_buf());
            ensure_hardened_sink(&sink).unwrap();
            assert_eq!(sink_verdict(&sink).unwrap().shape, SinkShape::Hardened);
        }
        // Without the seam, the same tree is Legacy(UntrustedAncestor).
        {
            let _serial = test_sink_root::serial();
            let unseamed = sink_verdict(&sink).unwrap();
            assert!(
                unseamed.shape == SinkShape::Legacy
                    && matches!(unseamed.reason, LegacyReason::UntrustedAncestor(_)),
                "{unseamed:?}"
            );
        }
        let sink_before = nono::owner_dacl_sddl(&sink).unwrap();
        let planted = SessionDir::create_in_with_hook(&sink, "sess3h", |d| {
            std::fs::write(d.join("sess3h.end.json"), b"x").unwrap();
        });
        assert!(
            planted.is_err(),
            "a non-empty new directory must be refused"
        );
        assert!(!sink.join("sess3h").exists(), "and removed");
        assert_eq!(nono::owner_dacl_sddl(&sink).unwrap(), sink_before);

        // A sealed directory can no longer be discarded (plain tempdir sink,
        // so the tempdir's own FILE_DELETE_CHILD still cleans it up).
        let s = self::sink();
        let dir = SessionDir::create_in(s.path(), "sess3s").unwrap();
        dir.seal().unwrap();
        assert!(dir.discard_unsealed().is_err());
        assert!(s.path().join("sess3s").is_dir());
    }

    /// Owner+DACL SDDL and every label ACE of a directory.
    type Descriptor = (String, Vec<nono::MandatoryLabelAce>);

    /// Owner+DACL SDDL and every label ACE of `dir`, read no-follow.
    fn descriptor_and_labels(dir: &Path) -> Descriptor {
        let handle = nono::open_directory_no_follow_read(dir).unwrap();
        (
            nono::owner_dacl_sddl_of_file(&handle, dir).unwrap(),
            nono::mandatory_label_aces_of_file(&handle, dir).unwrap(),
        )
    }

    /// Plan 57 (R5-B-IN-04): a Legacy directory planted between the sink's
    /// NotFound and its create is refused with its reason, and its DACL and
    /// labels are unchanged (the agent path writes nothing before refusing).
    #[test]
    fn agent_missing_sink_race_no_descriptor_write() {
        use crate::receipt_sink::{sink_race_hook, LegacyReason};

        let root = tempdir().unwrap();
        let sink = root.path().join("nono").join("receipts");
        let planted: std::sync::Arc<Mutex<Option<Descriptor>>> = std::sync::Arc::default();
        let record = std::sync::Arc::clone(&planted);
        sink_race_hook::set(move |dir: &Path| {
            std::fs::create_dir(dir).unwrap();
            *record.lock().unwrap() = Some(descriptor_and_labels(dir));
        });
        let err = ensure_hardened_sink(&sink).unwrap_err().to_string();
        assert!(
            err.contains(&LegacyReason::Descriptor.to_string()),
            "refused with its reason: {err}"
        );
        assert!(err.contains("(fail-secure: not started)"), "{err}");
        let before = planted.lock().unwrap().clone().expect("the race hook ran");
        assert!(
            before.1.is_empty(),
            "precondition: no label on the planted dir"
        );
        assert_eq!(
            descriptor_and_labels(&sink),
            before,
            "no DENY ACE and no label were written"
        );
    }

    /// Plan 57: a missing sink is created hardened and accepted, with no
    /// label (under the trusted-chain seam: scratch sink under %TEMP% has
    /// user-owned ancestors; the chain rule is covered by
    /// sink_verdict_untrusted_ancestor_is_legacy).
    #[test]
    fn agent_missing_sink_created_hardened() {
        use crate::receipt_sink::{sink_verdict, test_sink_root, SinkShape};

        let root = tempdir().unwrap();
        let sink = root.path().join("nono").join("receipts");
        let _seam = test_sink_root::Override::with_trusted_chain(root.path().to_path_buf());
        ensure_hardened_sink(&sink).unwrap();
        assert_eq!(sink_verdict(&sink).unwrap().shape, SinkShape::Hardened);
        let (sddl, labels) = descriptor_and_labels(&sink);
        assert!(labels.is_empty(), "the auto-create writes no label");
        assert!(
            sddl[sddl.find("D:").unwrap()..].starts_with("D:P"),
            "{sddl}"
        );
    }

    /// Plan 57: a Legacy scratch sink is refused, the text names the reason,
    /// and the reason line still ends "(fail-secure: not started)".
    #[test]
    fn agent_refusal_names_reason() {
        use crate::receipt_sink::LegacyReason;

        let root = tempdir().unwrap();
        let sink = root.path().join("receipts");
        std::fs::create_dir(&sink).unwrap();
        let before = descriptor_and_labels(&sink);
        let err = ensure_hardened_sink(&sink).unwrap_err().to_string();
        let reason = LegacyReason::Descriptor.to_string();
        let line = err
            .lines()
            .find(|l| l.contains(&reason))
            .unwrap_or_else(|| panic!("the reason is named: {err}"));
        assert!(
            line.trim_end().ends_with("(fail-secure: not started)"),
            "{line}"
        );
        assert_eq!(descriptor_and_labels(&sink), before, "nothing written");
    }

    /// Plan 57: the sink is held while the session directory is created in
    /// it: a rename of the sink from the create hook fails, and succeeds once
    /// `create_in` has returned.
    #[test]
    fn session_dir_create_holds_sink() {
        let root = tempdir().unwrap();
        let sink = root.path().join("receipts");
        std::fs::create_dir(&sink).unwrap();
        let moved = root.path().join("receipts-moved");
        let rename_denied = std::cell::Cell::new(None);
        let dir = SessionDir::create_in_with_hook(&sink, "sesshold", |_| {
            let renamed = std::fs::rename(&sink, &moved);
            if renamed.is_ok() {
                std::fs::rename(&moved, &sink).unwrap();
            }
            rename_denied.set(Some(renamed.is_err()));
        })
        .unwrap();
        assert_eq!(
            rename_denied.get(),
            Some(true),
            "the sink could be renamed during the create"
        );
        drop(dir);
        std::fs::rename(&sink, &moved).expect("released after create_in returns");
    }

    #[test]
    fn agent_files_acl_second_write_to_same_name_fails() {
        let s = sink();
        let dir = SessionDir::create_in(s.path(), "sess4").unwrap();
        dir.write_receipt_json(b"{}").unwrap();
        assert!(dir.write_receipt_json(b"{\"x\":1}").is_err());
        dir.write_agent_json(&agent_record("sess4")).unwrap();
        assert!(dir.write_agent_json(&agent_record("sess4")).is_err());
        dir.write_end_json(&end_record("sess4")).unwrap();
        assert!(matches!(
            dir.write_end_json(&end_record("sess4")),
            Err(EndWriteError::AlreadyExists)
        ));
        assert_eq!(std::fs::read(&dir.paths().receipt).unwrap(), b"{}");
    }

    #[test]
    fn agent_files_acl_grant_before_files() {
        let s = sink();
        // A grant after a record file exists is refused (no re-ACL window).
        let late = SessionDir::create_in(s.path(), "sess5").unwrap();
        late.write_receipt_json(b"{}").unwrap();
        let e = late.grant_child_read(PACKAGE_SID).unwrap_err();
        assert!(e.to_string().contains("precede"), "{e}");
        let late_agent = SessionDir::create_in(s.path(), "sess5b").unwrap();
        late_agent
            .write_agent_json(&agent_record("sess5b"))
            .unwrap();
        assert!(late_agent.grant_child_read(PACKAGE_SID).is_err());

        // Grant first, then write: the files carry the child read ACE and the
        // OW read-only ACE from creation.
        let dir = SessionDir::create_in(s.path(), "sess5c").unwrap();
        dir.grant_child_read(PACKAGE_SID).unwrap();
        dir.grant_child_read(CHILD_SID).unwrap();
        dir.write_receipt_json(b"{}").unwrap();
        dir.write_agent_json(&agent_record("sess5c")).unwrap();
        for file in [&dir.paths().receipt, &dir.paths().agent] {
            let sddl = nono::dacl_to_sddl(file).unwrap();
            assert!(sddl.starts_with("D:P"), "stays protected: {sddl}");
            assert!(
                sddl.contains(&format!("(A;;FR;;;{PACKAGE_SID})")),
                "child read ACE present: {sddl}"
            );
            assert!(sddl.contains(&format!("(A;;FR;;;{CHILD_SID})")), "{sddl}");
            assert!(sddl.contains("(A;;FR;;;OW)"), "OW read-only ACE: {sddl}");
        }
        let dir_sddl = nono::dacl_to_sddl(&dir.paths().dir).unwrap();
        assert!(dir_sddl.contains(PACKAGE_SID), "traverse ACE: {dir_sddl}");
        dir.verify_record_dacls().unwrap();
    }

    #[test]
    fn agent_files_acl_seal_last() {
        let s = sink();
        let dir = sealed_dir(&s, "sess6", CHILD_SID);
        let dir_sddl = nono::dacl_to_sddl(&dir.paths().dir).unwrap();
        let ow = ow_mask_in(&dir_sddl).expect("sealed directory carries an OW ACE");
        assert_eq!(
            ow & 0x0004_0000,
            0,
            "no WRITE_DAC in the OW mask: {dir_sddl}"
        );
        assert_eq!(
            ow & 0x0008_0000,
            0,
            "no WRITE_OWNER in the OW mask: {dir_sddl}"
        );
        assert_eq!(ow, DIR_SUPERVISOR_MASK, "{dir_sddl}");

        // Any DACL change after the seal is refused by the API ...
        let e = dir.grant_child_read(PACKAGE_SID).unwrap_err();
        assert!(e.to_string().contains("sealed"), "{e}");
        assert!(dir.seal().unwrap_err().to_string().contains("sealed"));
        // ... and, for a non-elevated owner, by the OS (spike A14).
        if !crate::exec_strategy::is_admin_process() {
            let raw = apply_protected_dacl(&dir.paths().dir, &dir.dir_entries()).unwrap_err();
            assert!(
                matches!(raw, NonoError::DaclApplyFailed { hresult: 5, .. }),
                "{raw:?}"
            );
        }

        // The supervisor's post-seal operations need add-file and
        // delete-child only, which the seal keeps.
        dir.rewrite_receipt_json(b"{\"v\":2}").unwrap();
        assert_eq!(std::fs::read(&dir.paths().receipt).unwrap(), b"{\"v\":2}");
        dir.delete_agent_json().unwrap();
        assert!(!dir.paths().agent.exists());
        dir.write_end_json(&end_record("sess6")).unwrap();
        dir.verify_record_dacls().unwrap();
    }

    #[test]
    fn agent_files_acl_checker_trustee_allowlist() {
        let child = vec![CHILD_SID.to_string()];
        let good_file = format!(
            "D:P(A;;FA;;;SY)(A;;FA;;;BA)(A;;FR;;;{FAKE_USER})(A;;FR;;;OW)(A;;FR;;;{CHILD_SID})"
        );
        let file = |extra: &str| format!("{good_file}{extra}");
        let check_file =
            |sddl: &str| check_sddl(sddl, RecordObject::ChildReadable, FAKE_USER, &child, true);
        check_file(&good_file).unwrap();

        let user_read = format!("(A;;FR;;;{FAKE_USER})");
        let child_read = format!("(A;;FR;;;{CHILD_SID})");
        let rejected = [
            ("extra BU read+write", file("(A;;0x1301bf;;;BU)")),
            ("Everyone read", file("(A;;FR;;;WD)")),
            ("ALL APPLICATION PACKAGES", file("(A;;FR;;;AC)")),
            ("unknown SID", file("(A;;FR;;;S-1-5-21-9-9-9-500)")),
            (
                "user write on a file",
                good_file.replace(&user_read, &format!("(A;;FA;;;{FAKE_USER})")),
            ),
            (
                "OW with WRITE_DAC",
                good_file.replace("(A;;FR;;;OW)", "(A;;0x160089;;;OW)"),
            ),
            (
                "child write on a file",
                good_file.replace(&child_read, &format!("(A;;FRFW;;;{CHILD_SID})")),
            ),
            ("missing OW", good_file.replace("(A;;FR;;;OW)", "")),
            ("unprotected DACL", good_file.replacen("D:P", "D:AI", 1)),
            (
                "inherited ACE flag",
                good_file.replace("(A;;FA;;;SY)", "(A;ID;FA;;;SY)"),
            ),
            ("unknown ACE type", file("(XA;;FR;;;SY)")),
            (
                "unknown rights token",
                good_file.replace("(A;;FA;;;SY)", "(A;;ZZ;;;SY)"),
            ),
        ];
        for (name, sddl) in &rejected {
            assert!(check_file(sddl).is_err(), "{name} must be flagged: {sddl}");
        }

        // A deny ACE only subtracts and is accepted.
        check_file(&file("(D;;FA;;;WD)")).unwrap();

        // Directory: child traverse ok, child write flagged; OW required only
        // once sealed.
        let child_trav = format!("(A;;0x1000a0;;;{CHILD_SID})");
        let good_dir =
            format!("D:P(A;;FA;;;SY)(A;;FA;;;BA)(A;;0x1200eb;;;{FAKE_USER}){child_trav}");
        check_sddl(&good_dir, RecordObject::Dir, FAKE_USER, &child, false).unwrap();
        assert!(
            check_sddl(&good_dir, RecordObject::Dir, FAKE_USER, &child, true).is_err(),
            "a missing OW after the seal must be flagged"
        );
        let sealed = format!("{good_dir}(A;;0x1200eb;;;OW)");
        check_sddl(&sealed, RecordObject::Dir, FAKE_USER, &child, true).unwrap();
        let child_dir_write = sealed.replace(&child_trav, &format!("(A;;0x1000a2;;;{CHILD_SID})"));
        assert!(
            check_sddl(&child_dir_write, RecordObject::Dir, FAKE_USER, &child, true).is_err(),
            "a child SID with write on the directory must be flagged"
        );

        // The end record: no child ACE of any kind.
        assert!(check_sddl(&good_file, RecordObject::End, FAKE_USER, &child, true).is_err());

        // Real objects: a correctly built set passes; an empty child list is
        // refused.
        let s = sink();
        let dir = sealed_dir(&s, "sess7", CHILD_SID);
        dir.write_end_json(&end_record("sess7")).unwrap();
        dir.verify_record_dacls().unwrap();
        assert!(check_record_dacls(dir.paths(), &dir.user_sid, &[], true).is_err());
        // An unexpected entry in the directory is flagged.
        std::fs::write(dir.paths().dir.join("sess7.receipt.json.tmp"), b"x").unwrap();
        assert!(dir.verify_record_dacls().is_err());
    }

    #[test]
    fn agent_files_acl_end_record_has_no_child_ace() {
        let s = sink();
        let dir = sealed_dir(&s, "sess8", PACKAGE_SID);
        dir.write_end_json(&end_record("sess8")).unwrap();
        let sddl = nono::dacl_to_sddl(&dir.paths().end).unwrap();
        assert!(!sddl.contains(PACKAGE_SID), "no child ACE on end: {sddl}");
        assert!(sddl.starts_with("D:P"), "{sddl}");
        assert!(sddl.contains("(A;;FR;;;OW)"), "{sddl}");
    }

    #[test]
    fn agent_files_acl_checker_perturbation_flags_synthetic_write_ace() {
        let s = sink();
        let dir = SessionDir::create_in(s.path(), "sess9").unwrap();
        dir.grant_child_read(CHILD_SID).unwrap();
        dir.verify_record_dacls().unwrap();
        // Perturb: a receipt created with a write ACE for the child SID.
        let mut entries = dir.base_file_entries();
        entries.push(ProtectedAce {
            sid: CHILD_SID.to_string(),
            mask: 0x0013_01BF,
            inherit: false,
        });
        assert!(SessionDir::write_new(&dir.paths().receipt, b"{}", &entries).is_ok());
        assert!(
            dir.verify_record_dacls().is_err(),
            "checker must flag a granted write ACE"
        );
        std::fs::remove_file(&dir.paths().receipt).unwrap();
        dir.verify_record_dacls().unwrap();
        // And a directory-level perturbation (before the seal the owner can
        // still change the directory DACL).
        let mut dentries = dir.dir_entries();
        dentries.push(ProtectedAce {
            sid: PACKAGE_SID.to_string(),
            mask: 0x2,
            inherit: false,
        });
        apply_protected_dacl(&dir.paths().dir, &dentries).unwrap();
        assert!(check_record_dacls(
            dir.paths(),
            &dir.user_sid,
            &[CHILD_SID.to_string(), PACKAGE_SID.to_string()],
            false
        )
        .is_err());
    }

    #[test]
    fn agent_files_acl_checker_rights_parsing_is_fail_closed() {
        assert_eq!(sddl_rights_to_mask("FR"), 0x0012_0089);
        assert_eq!(sddl_rights_to_mask("0x120089"), 0x0012_0089);
        assert_eq!(sddl_rights_to_mask("DCLCRPCR"), 0x116);
        assert_eq!(sddl_rights_to_mask("FRFX"), 0x0012_00A9);
        assert_eq!(
            sddl_rights_to_mask("ZZ"),
            u32::MAX,
            "unknown -> every right"
        );
        assert_eq!(
            sddl_rights_to_mask("F"),
            u32::MAX,
            "odd length -> every right"
        );
        assert_eq!(sddl_rights_to_mask(""), u32::MAX, "empty -> every right");
        assert_eq!(sddl_rights_to_mask("0xZZ"), u32::MAX);
        assert!(parse_dacl_sddl("O:SYD:P(A;;FA;;;SY)").is_err());
        assert!(parse_dacl_sddl("D:P(A;;FA;;;SY").is_err());
        assert!(parse_dacl_sddl("D:P(A;;FA;;SY)").is_err());
        assert!(parse_dacl_sddl("D:P(XA;;FA;;;WD;(x))").is_err());
    }

    #[test]
    fn agent_files_acl_delete_agent_json_removes_only_agent() {
        let s = sink();
        let dir = SessionDir::create_in(s.path(), "sess10").unwrap();
        dir.write_receipt_json(b"{}").unwrap();
        dir.write_agent_json(&agent_record("sess10")).unwrap();
        dir.delete_agent_json().unwrap();
        assert!(!dir.paths().agent.exists());
        assert!(dir.paths().receipt.exists());
        dir.delete_agent_json().unwrap();
    }

    #[test]
    fn agent_files_acl_rewrite_receipt_replaces_and_keeps_dacl() {
        let s = sink();
        let dir = SessionDir::create_in(s.path(), "sess11").unwrap();
        dir.grant_child_read(PACKAGE_SID).unwrap();
        dir.write_receipt_json(b"{\"v\":1}").unwrap();
        dir.seal().unwrap();
        dir.rewrite_receipt_json(b"{\"v\":2}").unwrap();
        assert_eq!(std::fs::read(&dir.paths().receipt).unwrap(), b"{\"v\":2}");
        let sddl = nono::dacl_to_sddl(&dir.paths().receipt).unwrap();
        assert!(
            sddl.starts_with("D:P") && sddl.contains(PACKAGE_SID) && sddl.contains(";;;OW)"),
            "{sddl}"
        );
        assert!(!dir.paths().dir.join("sess11.receipt.json.tmp").exists());
        dir.verify_record_dacls().unwrap();
    }

    /// Plan 126.1-52 (R4-B-WR-04): a third party holds `.receipt.json` open
    /// without FILE_SHARE_DELETE (the share mode the supervisor's own record
    /// hold uses). The rename fails, the error names a held target, no temp
    /// file remains and the original bytes are untouched.
    #[test]
    fn rewrite_receipt_json_rename_failure_cleans_temp() {
        let s = sink();
        let dir = SessionDir::create_in(s.path(), "sess11b").unwrap();
        dir.grant_child_read(PACKAGE_SID).unwrap();
        dir.write_receipt_json(b"{\"v\":1}").unwrap();
        dir.seal().unwrap();
        let holder = open_record_for_hold(&dir.paths().receipt).unwrap();
        let e = dir.rewrite_receipt_json(b"{\"v\":2}").unwrap_err();
        assert!(
            matches!(
                e.kind(),
                ReceiptRewriteFailure::SharingViolation | ReceiptRewriteFailure::AccessDenied
            ),
            "a held target is reported as such: {e}"
        );
        println!(
            "rewrite_receipt_json held-target failure kind: {:?}",
            e.kind()
        );
        assert!(
            !dir.paths().dir.join("sess11b.receipt.json.tmp").exists(),
            "no temp file may remain after a rename failure"
        );
        drop(holder);
        assert_eq!(std::fs::read(&dir.paths().receipt).unwrap(), b"{\"v\":1}");
        // Unheld, the same call succeeds.
        dir.rewrite_receipt_json(b"{\"v\":2}").unwrap();
        assert_eq!(std::fs::read(&dir.paths().receipt).unwrap(), b"{\"v\":2}");
    }

    /// Plan 19 (operator decision): while the supervisor holds the records,
    /// neither can be deleted, renamed or opened for write by anyone sharing
    /// the user SID; reads still work; dropping the hold deletes nothing.
    #[test]
    fn agent_files_acl_record_hold_blocks_delete() {
        const ERROR_SHARING_VIOLATION: i32 = 32;
        let s = sink();
        let dir = sealed_dir(&s, "sess13", CHILD_SID);
        let hold = dir.hold_records().unwrap();
        for file in [&dir.paths().receipt, &dir.paths().agent] {
            let del = std::fs::remove_file(file).unwrap_err();
            assert_eq!(
                del.raw_os_error(),
                Some(ERROR_SHARING_VIOLATION),
                "delete must hit the hold: {del}"
            );
            let ren = std::fs::rename(file, dir.paths().dir.join("renamed.json")).unwrap_err();
            assert_eq!(ren.raw_os_error(), Some(ERROR_SHARING_VIOLATION), "{ren}");
            assert!(std::fs::read(file).is_ok(), "reads stay possible");
        }
        assert!(
            dir.rewrite_receipt_json(b"{}").is_err(),
            "replace is blocked too"
        );
        drop(hold);
        assert!(dir.paths().receipt.exists() && dir.paths().agent.exists());
        dir.delete_agent_json().unwrap();
        dir.rewrite_receipt_json(b"{\"v\":3}").unwrap();
        // A hold on a missing record is an error (the gate refuses).
        assert!(dir.hold_records().is_err());
    }

    #[test]
    fn agent_files_acl_quarantine_never_replaces() {
        let s = sink();
        let dir = SessionDir::create_in(s.path(), "sess12").unwrap();
        std::fs::write(&dir.paths().end, b"forged-1").unwrap();
        let first = dir.quarantine_foreign_end().unwrap();
        assert_eq!(first.file_name().unwrap(), "sess12.end.json.foreign");
        std::fs::write(&dir.paths().end, b"forged-2").unwrap();
        let second = dir.quarantine_foreign_end().unwrap();
        assert_eq!(second.file_name().unwrap(), "sess12.end.json.foreign.1");
        assert_eq!(std::fs::read(&first).unwrap(), b"forged-1");
        assert_eq!(std::fs::read(&second).unwrap(), b"forged-2");
        assert!(!dir.paths().end.exists());
    }

    #[test]
    fn agent_files_trustee_alias_resolved() {
        // The built-in Administrator (RID 500) alias resolves to a full SID.
        let rid500 = resolve_trustee_sid("LA").unwrap();
        assert!(
            rid500.starts_with("S-1-5-21-") && rid500.ends_with("-500"),
            "{rid500}"
        );
        let kids = [CHILD_SID.to_string()];
        // A supervisor running as that account is recognised by its alias.
        assert_eq!(
            trustee_max_mask("LA", RecordObject::ChildReadable, &rid500, &kids),
            Some(PROTECTED_ACE_READ)
        );
        assert_eq!(
            trustee_max_mask("LA", RecordObject::Dir, &rid500, &kids),
            Some(DIR_SUPERVISOR_MASK)
        );
        // Any other supervisor SID: the same alias is not allowlisted.
        assert_eq!(
            trustee_max_mask("LA", RecordObject::ChildReadable, FAKE_USER, &kids),
            None
        );
        // Guest, an unknown alias and a garbage alias are never allowlisted.
        assert_eq!(
            trustee_max_mask("LG", RecordObject::Dir, &rid500, &kids),
            None
        );
        assert_eq!(
            trustee_max_mask("LG", RecordObject::Dir, FAKE_USER, &kids),
            None
        );
        assert_eq!(
            trustee_max_mask("ZZ", RecordObject::Dir, &rid500, &kids),
            None
        );
        // SY and its full SID agree; BA likewise (unchanged).
        for t in ["SY", SYSTEM_SID, "BA", ADMINISTRATORS_SID] {
            assert_eq!(
                trustee_max_mask(t, RecordObject::End, FAKE_USER, &kids),
                Some(PROTECTED_ACE_FULL_CONTROL),
                "{t}"
            );
        }
    }

    #[test]
    fn agent_files_trustee_alias_message() {
        let kids = [CHILD_SID.to_string()];
        let e = check_sddl(
            "D:P(A;;FA;;;SY)(A;;FR;;;LG)(A;;FR;;;OW)",
            RecordObject::ChildReadable,
            FAKE_USER,
            &kids,
            true,
        )
        .unwrap_err();
        assert!(e.contains("LG") && e.contains("Guest"), "{e}");
        assert!(!e.contains("unknown trustee"), "{e}");
        let e = check_sddl(
            "D:P(A;;FA;;;SY)(A;;FR;;;ZZ)(A;;FR;;;OW)",
            RecordObject::ChildReadable,
            FAKE_USER,
            &kids,
            true,
        )
        .unwrap_err();
        assert!(e.contains("ZZ"), "{e}");
    }
}
