//! Per-session agent record directory and three-file writer (Phase 126.1 plan 08,
//! REQ-END-25, D-06).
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
//! * The directory is created with `create_dir` (never `create_dir_all`), is
//!   refused if it pre-exists, and is canonicalized and confirmed to be a direct
//!   child of the (canonicalized) sink directory.
//! * Every object gets a PROTECTED DACL built from scratch: SYSTEM and
//!   Administrators full control, the supervisor user read (plus
//!   create/delete-child on the directory only). No SID the child runs as ever
//!   receives write, append, delete or WRITE_DAC anywhere.
//! * Writer ordering (spike A4, `126.1-SPIKE-ACL.md`): `create_new`, write the
//!   bytes through the creating handle, THEN apply the protected DACL.
//! * OWNER RIGHTS is deliberately not used (spike A14: it strips the owner's
//!   implicit WRITE_DAC, which `grant_child_read` needs).
//!
//! Recorded deviation from the literal D-06 "owner read" wording [ASSUMED A7]:
//! the directory DACL lets the supervisor user create files so `.end.json` can
//! be written after the child has exited.
//!
//! Record contents are never logged.

// WIRING-TODO(126.1-10/11): remove when wired; plan 126.1-12 asserts none remain.
#![allow(dead_code)]

use crate::receipt_sink::{resolve_sink_dir, validate_session_id_for_filename};
use nono::{
    apply_protected_dacl, current_user_sid_string, AgentSessionRecord, NonoError, ProtectedAce,
    Result, SessionEndRecord, PROTECTED_ACE_FULL_CONTROL, PROTECTED_ACE_READ,
};
use std::io::Write;
use std::path::{Path, PathBuf};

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

/// Rights that count as "write" for the structural checker: `FILE_WRITE_DATA`,
/// `FILE_APPEND_DATA`, `FILE_WRITE_EA`, `FILE_DELETE_CHILD`,
/// `FILE_WRITE_ATTRIBUTES`, `DELETE`, `WRITE_DAC`, `WRITE_OWNER`, plus the
/// generic write/all and `MAXIMUM_ALLOWED` bits.
const WRITE_RIGHTS_MASK: u32 = 0x2
    | 0x4
    | 0x10
    | 0x40
    | 0x100
    | 0x0001_0000
    | 0x0004_0000
    | 0x0008_0000
    | 0x4000_0000
    | 0x1000_0000
    | 0x0200_0000;

fn err(msg: impl AsRef<str>) -> NonoError {
    NonoError::Snapshot(format!("agent_session_files: {}", msg.as_ref()))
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
    /// Value for `NONO_RECEIPT_PATH`.
    #[must_use]
    pub fn receipt_env_value(&self) -> &Path {
        &self.receipt
    }

    /// Value for `NONO_AGENT_RECORD_PATH`.
    #[must_use]
    pub fn agent_env_value(&self) -> &Path {
        &self.agent
    }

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

/// [`session_paths_in`] over the validated production sink directory.
///
/// # Errors
///
/// `Err` if the sink cannot be resolved/validated or the id is unsafe.
pub fn session_paths(session_id: &str) -> Result<SessionPaths> {
    session_paths_in(&resolve_sink_dir()?, session_id)
}

/// A freshly created, ACL-protected per-session directory.
#[derive(Debug, Clone)]
pub struct SessionDir {
    paths: SessionPaths,
    user_sid: String,
    child_sids: Vec<String>,
}

impl SessionDir {
    /// Production constructor over `resolve_sink_dir()`. The sink directory
    /// itself must already exist (it is established by the receipt sink's
    /// guarded setup); it is never created here.
    ///
    /// # Errors
    ///
    /// See [`SessionDir::create_in`].
    pub fn create(session_id: &str) -> Result<Self> {
        Self::create_in(&resolve_sink_dir()?, session_id)
    }

    /// Create `<sink_dir>\<session_id>` (D-06).
    ///
    /// # Errors
    ///
    /// `Err` if the id is unsafe, the directory already exists, the sink is
    /// missing, the canonical result is not a direct child of the canonical
    /// sink, or the protected DACL cannot be applied (the directory is removed
    /// best-effort in the last case).
    pub fn create_in(sink_dir: &Path, session_id: &str) -> Result<Self> {
        validate_session_id_for_filename(session_id)?;
        let canonical_sink = std::fs::canonicalize(sink_dir)
            .map_err(|e| err(format!("cannot canonicalize sink dir: {e}")))?;
        let paths = session_paths_in(&canonical_sink, session_id)?;

        // create_dir, NOT create_dir_all: a pre-existing (possibly pre-planted
        // or junctioned) directory must be refused, never adopted.
        std::fs::create_dir(&paths.dir).map_err(|e| {
            err(format!(
                "cannot create session directory (refusing pre-existing): {e}"
            ))
        })?;

        let result = (|| -> Result<Self> {
            let canonical_dir = std::fs::canonicalize(&paths.dir)
                .map_err(|e| err(format!("cannot canonicalize session dir: {e}")))?;
            ensure_direct_child(&canonical_sink, &canonical_dir)?;
            let paths = session_paths_in(&canonical_sink, session_id)?;
            let user_sid = current_user_sid_string()?;
            let this = Self {
                paths,
                user_sid,
                child_sids: Vec::new(),
            };
            this.apply_dir_dacl()?;
            Ok(this)
        })();
        if result.is_err() {
            let _ = std::fs::remove_dir(&paths.dir);
        }
        result
    }

    /// The computed record paths.
    #[must_use]
    pub fn paths(&self) -> &SessionPaths {
        &self.paths
    }

    fn base_file_entries(&self) -> Vec<ProtectedAce> {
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
            ProtectedAce {
                sid: self.user_sid.clone(),
                mask: PROTECTED_ACE_READ,
                inherit: false,
            },
        ]
    }

    fn child_readable_entries(&self) -> Vec<ProtectedAce> {
        let mut entries = self.base_file_entries();
        for sid in &self.child_sids {
            entries.push(ProtectedAce {
                sid: sid.clone(),
                mask: PROTECTED_ACE_READ,
                inherit: false,
            });
        }
        entries
    }

    fn apply_dir_dacl(&self) -> Result<()> {
        let mut entries = self.base_file_entries();
        // Supervisor user: read + create/delete child (recorded deviation A7).
        if let Some(user) = entries.iter_mut().find(|a| a.sid == self.user_sid) {
            user.mask |= DIR_SUPERVISOR_EXTRA;
        }
        for sid in &self.child_sids {
            entries.push(ProtectedAce {
                sid: sid.clone(),
                mask: DIR_CHILD_TRAVERSE,
                inherit: false,
            });
        }
        apply_protected_dacl(&self.paths.dir, &entries)
    }

    /// Write `bytes` to `path` with `create_new`, then apply the protected DACL.
    fn write_new(path: &Path, bytes: &[u8], entries: &[ProtectedAce]) -> Result<()> {
        let mut handle = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)
            .map_err(|e| err(format!("cannot create {}: {e}", file_label(path))))?;
        let outcome = handle
            .write_all(bytes)
            .and_then(|()| handle.sync_all())
            .map_err(|e| err(format!("cannot write {}: {e}", file_label(path))))
            .and_then(|()| apply_protected_dacl(path, entries));
        drop(handle);
        if outcome.is_err() {
            let _ = std::fs::remove_file(path);
        }
        outcome
    }

    /// Write `<sid>.receipt.json` (child-readable once granted).
    ///
    /// # Errors
    ///
    /// `Err` if the file already exists or the write/ACL step fails.
    pub fn write_receipt_json(&self, bytes: &[u8]) -> Result<()> {
        Self::write_new(&self.paths.receipt, bytes, &self.child_readable_entries())
    }

    /// Write `<sid>.agent.json` (child-readable once granted).
    ///
    /// # Errors
    ///
    /// `Err` if the file already exists or serialization/write/ACL fails.
    pub fn write_agent_json(&self, record: &AgentSessionRecord) -> Result<()> {
        let bytes = serde_json::to_vec(record).map_err(|e| err(format!("serialize: {e}")))?;
        Self::write_new(&self.paths.agent, &bytes, &self.child_readable_entries())
    }

    /// Write `<sid>.end.json`. Never carries a child ACE.
    ///
    /// # Errors
    ///
    /// `Err` if the file already exists or serialization/write/ACL fails.
    pub fn write_end_json(&self, record: &SessionEndRecord) -> Result<()> {
        let bytes = serde_json::to_vec(record).map_err(|e| err(format!("serialize: {e}")))?;
        Self::write_new(&self.paths.end, &bytes, &self.base_file_entries())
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
    /// directory, protect it, then rename over the target.
    ///
    /// # Errors
    ///
    /// `Err` if any step fails (the temp file is removed best-effort).
    pub fn rewrite_receipt_json(&self, bytes: &[u8]) -> Result<()> {
        let tmp = self.paths.dir.join(format!(
            "{}.receipt.json.tmp",
            self.paths
                .receipt
                .file_name()
                .and_then(|n| n.to_str())
                .map(|n| n.trim_end_matches(".receipt.json"))
                .unwrap_or("session")
        ));
        Self::write_new(&tmp, bytes, &self.child_readable_entries())?;
        std::fs::rename(&tmp, &self.paths.receipt).map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            err(format!("cannot replace receipt: {e}"))
        })
    }

    /// Grant `sid` (package SID for AppContainer, restricted/Low-IL SID for
    /// other arms) READ on `.receipt.json` and `.agent.json` (those that
    /// already exist) plus traverse on the directory. Files written later are
    /// created with the grant already in place. `.end.json` is never touched.
    ///
    /// # Errors
    ///
    /// `Err` if the SID does not parse or an ACL application fails.
    pub fn grant_child_read(&mut self, sid: &str) -> Result<()> {
        if self.child_sids.iter().any(|s| s == sid) {
            return Ok(());
        }
        self.child_sids.push(sid.to_string());
        let outcome = (|| -> Result<()> {
            self.apply_dir_dacl()?;
            let entries = self.child_readable_entries();
            for file in [&self.paths.receipt, &self.paths.agent] {
                if file.exists() {
                    apply_protected_dacl(file, &entries)?;
                }
            }
            Ok(())
        })();
        if outcome.is_err() {
            self.child_sids.pop();
        }
        outcome
    }

    /// Structural check (REQ-END-25): no ALLOW ACE grants any write-class right
    /// to any of `child_sids` on the directory or any existing record file.
    ///
    /// # Errors
    ///
    /// `Err` naming the offending object if a write ACE is found or an ACL
    /// cannot be read.
    pub fn verify_no_child_write(&self, child_sids: &[&str]) -> Result<()> {
        let mut objects = vec![self.paths.dir.clone()];
        for file in [&self.paths.receipt, &self.paths.agent, &self.paths.end] {
            if file.exists() {
                objects.push(file.clone());
            }
        }
        for object in objects {
            let sddl = nono::dacl_to_sddl(&object)?;
            for sid in child_sids {
                if sddl_grants_write_to(&sddl, sid) {
                    return Err(err(format!(
                        "write-class ACE for a child SID on {}",
                        file_label(&object)
                    )));
                }
            }
        }
        Ok(())
    }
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

/// Map one SDDL rights token string (`FA`, `0x1301bf`, `FRFX`, ...) to a mask.
/// Unknown symbols are treated as full write (fail closed).
fn sddl_rights_to_mask(rights: &str) -> u32 {
    if let Some(hex) = rights
        .strip_prefix("0x")
        .or_else(|| rights.strip_prefix("0X"))
    {
        return u32::from_str_radix(hex, 16).unwrap_or(u32::MAX);
    }
    let bytes = rights.as_bytes();
    if bytes.len() & 1 == 1 {
        return u32::MAX;
    }
    let mut mask = 0u32;
    for pair in bytes.chunks(2) {
        mask |= match pair {
            b"FA" => 0x001F_01FF,
            b"FR" => 0x0012_0089,
            b"FW" => 0x0012_0116,
            b"FX" => 0x0012_00A0,
            b"GA" => 0x1000_0000,
            b"GR" => 0x8000_0000,
            b"GW" => 0x4000_0000,
            b"GX" => 0x2000_0000,
            b"RC" => 0x0002_0000,
            b"SD" => 0x0001_0000,
            b"WD" => 0x0004_0000,
            b"WO" => 0x0008_0000,
            _ => u32::MAX,
        };
    }
    mask
}

/// True iff `sddl` contains an ALLOW ACE for the literal `sid` whose rights
/// include any write-class bit. Deny ACEs are ignored (they only subtract).
#[must_use]
pub fn sddl_grants_write_to(sddl: &str, sid: &str) -> bool {
    for ace in sddl.split('(').skip(1) {
        let body = ace.trim_end_matches(')');
        let fields: Vec<&str> = body.split(';').collect();
        if fields.len() < 6 {
            continue;
        }
        let ace_type = fields[0];
        if ace_type != "A" && ace_type != "OA" {
            continue;
        }
        if fields[5] != sid {
            continue;
        }
        if sddl_rights_to_mask(fields[2]) & WRITE_RIGHTS_MASK != 0 {
            return true;
        }
    }
    false
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use nono::{AgentId, KeyId, PurposeId, ServiceId};
    use tempfile::tempdir;

    const CHILD_SID: &str = "S-1-5-117-11-22-33-44";
    const PACKAGE_SID: &str = "S-1-15-2-111-222-333-444-555-666-777";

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
        assert!(SessionDir::create_in(s.path(), "sess1").is_err());
        // The pre-planted directory must be left untouched, not adopted.
        assert!(s.path().join("sess1").is_dir());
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
    fn agent_files_acl_dir_dacl_is_protected_and_has_no_child_ace() {
        let s = sink();
        let dir = SessionDir::create_in(s.path(), "sess3").unwrap();
        let sddl = nono::dacl_to_sddl(&dir.paths().dir).unwrap();
        assert!(sddl.starts_with("D:P"), "{sddl}");
        assert!(
            sddl.contains(";FA;;;SY)") && sddl.contains(";FA;;;BA)"),
            "{sddl}"
        );
        dir.verify_no_child_write(&[CHILD_SID, PACKAGE_SID])
            .unwrap();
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
        assert!(dir.write_end_json(&end_record("sess4")).is_err());
        assert_eq!(std::fs::read(&dir.paths().receipt).unwrap(), b"{}");
    }

    #[test]
    fn agent_files_acl_child_gets_read_only_on_receipt_and_agent() {
        let s = sink();
        let mut dir = SessionDir::create_in(s.path(), "sess5").unwrap();
        dir.write_receipt_json(b"{}").unwrap();
        dir.write_agent_json(&agent_record("sess5")).unwrap();
        dir.grant_child_read(PACKAGE_SID).unwrap();
        for file in [&dir.paths().receipt, &dir.paths().agent] {
            let sddl = nono::dacl_to_sddl(file).unwrap();
            assert!(sddl.starts_with("D:P"), "stays protected: {sddl}");
            assert!(sddl.contains(PACKAGE_SID), "child read ACE present: {sddl}");
            assert!(!sddl_grants_write_to(&sddl, PACKAGE_SID), "{sddl}");
        }
        dir.verify_no_child_write(&[PACKAGE_SID]).unwrap();
        let dir_sddl = nono::dacl_to_sddl(&dir.paths().dir).unwrap();
        assert!(dir_sddl.contains(PACKAGE_SID), "traverse ACE: {dir_sddl}");
    }

    #[test]
    fn agent_files_acl_grant_before_write_applies_at_creation() {
        let s = sink();
        let mut dir = SessionDir::create_in(s.path(), "sess6").unwrap();
        dir.grant_child_read(CHILD_SID).unwrap();
        dir.write_receipt_json(b"{}").unwrap();
        let sddl = nono::dacl_to_sddl(&dir.paths().receipt).unwrap();
        assert!(sddl.contains(CHILD_SID), "{sddl}");
        dir.verify_no_child_write(&[CHILD_SID]).unwrap();
    }

    #[test]
    fn agent_files_acl_end_record_has_no_child_ace() {
        let s = sink();
        let mut dir = SessionDir::create_in(s.path(), "sess7").unwrap();
        dir.grant_child_read(PACKAGE_SID).unwrap();
        dir.write_end_json(&end_record("sess7")).unwrap();
        let sddl = nono::dacl_to_sddl(&dir.paths().end).unwrap();
        assert!(!sddl.contains(PACKAGE_SID), "no child ACE on end: {sddl}");
        assert!(sddl.starts_with("D:P"), "{sddl}");
    }

    #[test]
    fn agent_files_acl_checker_perturbation_flags_synthetic_write_ace() {
        let s = sink();
        let dir = SessionDir::create_in(s.path(), "sess8").unwrap();
        dir.write_receipt_json(b"{}").unwrap();
        dir.verify_no_child_write(&[CHILD_SID]).unwrap();
        // Perturb: hand-grant write to the synthetic SID on the receipt.
        let mut entries = dir.base_file_entries();
        entries.push(ProtectedAce {
            sid: CHILD_SID.to_string(),
            mask: 0x0013_01BF,
            inherit: false,
        });
        apply_protected_dacl(&dir.paths().receipt, &entries).unwrap();
        assert!(
            dir.verify_no_child_write(&[CHILD_SID]).is_err(),
            "checker must flag a granted write ACE"
        );
        // And a directory-level perturbation.
        let mut dentries = dir.base_file_entries();
        dentries.push(ProtectedAce {
            sid: PACKAGE_SID.to_string(),
            mask: 0x2,
            inherit: false,
        });
        apply_protected_dacl(&dir.paths().dir, &dentries).unwrap();
        assert!(dir.verify_no_child_write(&[PACKAGE_SID]).is_err());
    }

    #[test]
    fn agent_files_acl_checker_rights_parsing_is_fail_closed() {
        let ace = |r: &str| format!("D:P(A;;{r};;;{CHILD_SID})");
        assert!(!sddl_grants_write_to(&ace("FR"), CHILD_SID));
        assert!(!sddl_grants_write_to(&ace("0x120089"), CHILD_SID));
        assert!(sddl_grants_write_to(&ace("FA"), CHILD_SID));
        assert!(sddl_grants_write_to(&ace("FW"), CHILD_SID));
        assert!(sddl_grants_write_to(&ace("0x1301bf"), CHILD_SID));
        assert!(sddl_grants_write_to(&ace("WD"), CHILD_SID));
        assert!(
            sddl_grants_write_to(&ace("ZZ"), CHILD_SID),
            "unknown -> write"
        );
        assert!(!sddl_grants_write_to(
            &format!("D:P(D;;FA;;;{CHILD_SID})"),
            CHILD_SID
        ));
    }

    #[test]
    fn agent_files_acl_delete_agent_json_removes_only_agent() {
        let s = sink();
        let dir = SessionDir::create_in(s.path(), "sess9").unwrap();
        dir.write_receipt_json(b"{}").unwrap();
        dir.write_agent_json(&agent_record("sess9")).unwrap();
        dir.delete_agent_json().unwrap();
        assert!(!dir.paths().agent.exists());
        assert!(dir.paths().receipt.exists());
        dir.delete_agent_json().unwrap();
    }

    #[test]
    fn agent_files_acl_rewrite_receipt_replaces_and_keeps_dacl() {
        let s = sink();
        let mut dir = SessionDir::create_in(s.path(), "sess10").unwrap();
        dir.grant_child_read(PACKAGE_SID).unwrap();
        dir.write_receipt_json(b"{\"v\":1}").unwrap();
        dir.rewrite_receipt_json(b"{\"v\":2}").unwrap();
        assert_eq!(std::fs::read(&dir.paths().receipt).unwrap(), b"{\"v\":2}");
        let sddl = nono::dacl_to_sddl(&dir.paths().receipt).unwrap();
        assert!(
            sddl.starts_with("D:P") && sddl.contains(PACKAGE_SID),
            "{sddl}"
        );
        assert!(!dir.paths().dir.join("sess10.receipt.json.tmp").exists());
        dir.verify_no_child_write(&[PACKAGE_SID]).unwrap();
    }
}
