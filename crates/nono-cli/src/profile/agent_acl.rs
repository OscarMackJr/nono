//! Windows trust test for an explicit-file agent profile (plan 126.1-25,
//! operator amendment 2026-10-23, Task 4).
//!
//! The agent block chooses where the user key is sent, so the file that
//! authors it must not be rewritable by anything the agent child (or a lower
//! privileged user) can reach. The supported home is
//! `%ProgramData%\nono\profiles`, locked down by an elevated operator:
//!
//! ```text
//! icacls C:\ProgramData\nono\profiles /inheritance:r /grant:r
//!     "*S-1-5-18:(OI)(CI)F" "*S-1-5-32-544:(OI)(CI)F" "*S-1-5-32-545:(OI)(CI)RX"
//! ```
//!
//! nono ENFORCES that setup instead of trusting the operator's word:
//!
//! 1. the profile file and its directory: owner is SYSTEM, Administrators or
//!    TrustedInstaller; no other trustee holds a write-class right on an
//!    effective allow ACE; CREATOR OWNER / OWNER RIGHTS allow ACEs are refused
//!    outright; a NULL or missing DACL is refused;
//! 2. every ancestor up to the volume root: owner trusted and no other trustee
//!    holds DELETE, WRITE_DAC, WRITE_OWNER, GENERIC_WRITE, GENERIC_ALL or
//!    FILE_DELETE_CHILD (the last one on an ancestor is the right to
//!    rename/replace the next link of the chain);
//! 3. TOCTOU: the file is opened once (share read only, reparse points not
//!    followed), its owner and DACL are read from that handle, its final path
//!    must equal the canonical path, and the profile text is read from that
//!    same handle.
//!
//! One rights classifier ([`classify_owner_dacl`]) serves the file, the
//! directory and the ancestors, over SDDL text, so it is testable with
//! synthetic descriptors.

use crate::agent_session_files::{parse_dacl_sddl, sddl_rights_to_mask};
use nono::{NonoError, Result};
use std::io::Read;
use std::path::{Path, PathBuf};

const FILE_WRITE_DATA: u32 = 0x0000_0002; // FILE_ADD_FILE on a directory
const FILE_APPEND_DATA: u32 = 0x0000_0004; // FILE_ADD_SUBDIRECTORY on a directory
const FILE_WRITE_EA: u32 = 0x0000_0010;
const FILE_DELETE_CHILD: u32 = 0x0000_0040;
const FILE_WRITE_ATTRIBUTES: u32 = 0x0000_0100;
const DELETE: u32 = 0x0001_0000;
const WRITE_DAC: u32 = 0x0004_0000;
const WRITE_OWNER: u32 = 0x0008_0000;
const GENERIC_WRITE: u32 = 0x4000_0000;
const GENERIC_ALL: u32 = 0x1000_0000;

/// Rights an untrusted trustee may NOT hold on the profile file or its
/// directory.
pub(crate) const OBJECT_WRITE_CLASS: u32 = FILE_WRITE_DATA
    | FILE_APPEND_DATA
    | FILE_WRITE_EA
    | FILE_DELETE_CHILD
    | FILE_WRITE_ATTRIBUTES
    | DELETE
    | WRITE_DAC
    | WRITE_OWNER
    | GENERIC_WRITE
    | GENERIC_ALL;

/// Rights an untrusted trustee may NOT hold on an ancestor directory.
///
/// FILE_ADD_FILE / FILE_ADD_SUBDIRECTORY / FILE_WRITE_EA /
/// FILE_WRITE_ATTRIBUTES are deliberately tolerated here: stock `C:\` and
/// `C:\ProgramData` grant them to Users, and they cannot rename, delete,
/// re-ACL or re-own anything already in the chain. What would let a user
/// substitute the chain is deleting/renaming a link (DELETE on the ancestor,
/// FILE_DELETE_CHILD on its parent, which is itself an ancestor here) or
/// changing its ACL or owner (WRITE_DAC, WRITE_OWNER, GENERIC_*).
pub(crate) const ANCESTOR_WRITE_CLASS: u32 =
    FILE_DELETE_CHILD | DELETE | WRITE_DAC | WRITE_OWNER | GENERIC_WRITE | GENERIC_ALL;

const SYSTEM_SID: &str = "S-1-5-18";
const ADMINISTRATORS_SID: &str = "S-1-5-32-544";
const TRUSTED_INSTALLER_SID: &str =
    "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464";
const CREATOR_OWNER_SID: &str = "S-1-3-0";
const OWNER_RIGHTS_SID: &str = "S-1-3-4";

/// What the descriptor belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AclRole {
    /// The profile file or the directory holding it.
    ProfileObject,
    /// A directory above the profile directory.
    Ancestor,
}

/// Map an SDDL trustee token (alias or SID string) to its SID string where it
/// is one this module needs to recognise; any other token is returned as is.
fn normalize_trustee(token: &str) -> &str {
    match token {
        "SY" => SYSTEM_SID,
        "BA" => ADMINISTRATORS_SID,
        "CO" => CREATOR_OWNER_SID,
        "OW" => OWNER_RIGHTS_SID,
        other => other,
    }
}

fn is_trusted_sid(sid: &str) -> bool {
    matches!(
        normalize_trustee(sid),
        SYSTEM_SID | ADMINISTRATORS_SID | TRUSTED_INSTALLER_SID
    )
}

/// True when the SDDL ACE flag string carries INHERIT_ONLY (`IO`). Flags are
/// two-letter tokens (`OI`, `CI`, `NP`, `IO`, `ID`).
fn flags_inherit_only(flags: &str) -> bool {
    flags.as_bytes().chunks(2).any(|t| t == b"IO")
}

/// The one rights classifier. `sddl` is `O:<owner>D:<flags>(ace)...` as
/// produced for OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION.
/// Returns the violated rule. Fail closed: anything not understood is a
/// violation.
pub(crate) fn classify_owner_dacl(sddl: &str, role: AclRole) -> std::result::Result<(), String> {
    let owner_start = sddl
        .strip_prefix("O:")
        .ok_or_else(|| "no owner in the security descriptor".to_string())?;
    let d_at = owner_start.find("D:").ok_or_else(|| {
        "the object has no DACL (a missing DACL grants everyone full access)".to_string()
    })?;
    let owner = &owner_start[..d_at];
    if owner.is_empty() || !is_trusted_sid(owner) {
        return Err(format!(
            "the owner ({owner}) is not SYSTEM, Administrators or TrustedInstaller; an owner holds \
             implicit WRITE_DAC"
        ));
    }
    let dacl = &owner_start[d_at..];
    let (flags, aces) = parse_dacl_sddl(dacl)?;
    if flags.contains("NO_ACCESS_CONTROL") {
        return Err("the object has a NULL DACL (everyone has full access)".to_string());
    }
    let class = match role {
        AclRole::ProfileObject => OBJECT_WRITE_CLASS,
        AclRole::Ancestor => ANCESTOR_WRITE_CLASS,
    };
    for ace in &aces {
        match ace.ace_type {
            // A deny ACE only subtracts rights; ignoring it is the stricter reading.
            "D" => continue,
            "A" => {}
            other => return Err(format!("unsupported ACE type {other:?}")),
        }
        let trustee = normalize_trustee(ace.trustee);
        if role == AclRole::ProfileObject
            && (trustee == CREATOR_OWNER_SID || trustee == OWNER_RIGHTS_SID)
        {
            return Err(format!(
                "a CREATOR OWNER / OWNER RIGHTS ACE ({}) is present",
                ace.trustee
            ));
        }
        if is_trusted_sid(trustee) || flags_inherit_only(ace.flags) {
            continue;
        }
        let mask = sddl_rights_to_mask(ace.rights);
        let bad = mask & class;
        if bad != 0 {
            return Err(format!(
                "trustee {} holds write-class rights 0x{bad:08X} (ACE rights {})",
                ace.trustee, ace.rights
            ));
        }
    }
    Ok(())
}

/// The directory a trusted explicit agent profile must live in.
///
/// # Errors
///
/// When the ProgramData known folder cannot be resolved.
pub(crate) fn agent_profile_home() -> Result<PathBuf> {
    Ok(nono::known_folder_program_data()?
        .join("nono")
        .join("profiles"))
}

fn setup_hint(dir: &Path) -> String {
    format!(
        "the profile directory must be created and owned by Administrators, from an elevated \
         shell, then locked down: icacls {} /inheritance:r /grant:r \"*S-1-5-18:(OI)(CI)F\" \
         \"*S-1-5-32-544:(OI)(CI)F\" \"*S-1-5-32-545:(OI)(CI)RX\"",
        dir.display()
    )
}

/// icacls rights Users keep on an ancestor so a non-elevated receipt writer can
/// still create the sink under it: `WD` = FILE_ADD_FILE, `AD` =
/// FILE_ADD_SUBDIRECTORY. Both are in the tolerated set of the Ancestor rule
/// (asserted by `agent_acl_ancestor_hint_passes_ancestor_rule`).
const ANCESTOR_USERS_CREATE_ICACLS: &str = "(CI)(WD,AD)";

/// icacls rights Users hold on the receipt sink so the NON-ELEVATED writer can
/// create receipts, apply its DENY ACE (WRITE_DAC) and its label (WRITE_OWNER).
/// Must cover `receipt_sink::UNELEVATED_WRITER_REQUIRED_RIGHTS` (asserted).
const SINK_USERS_ICACLS: &str = "(OI)(CI)(M,WDAC,WO)";

/// A path as an operator can paste it into `takeown`/`icacls`: the verbatim
/// `\\?\` prefix of a canonical drive path is dropped (those tools reject it).
fn shell_path(p: &Path) -> String {
    let text = p.display().to_string();
    match text.strip_prefix(r"\\?\") {
        Some(rest) if rest.as_bytes().get(1) == Some(&b':') => rest.to_string(),
        _ => text,
    }
}

/// The remedy for an ANCESTOR of the profile directory that failed the
/// Ancestor rule. It names that ancestor and is derived from the Ancestor
/// predicate: the result is owned by Administrators with no non-trusted
/// write-class right beyond [`ANCESTOR_USERS_CREATE_ICACLS`], which the
/// predicate tolerates. When `sink` lies under `ancestor`, the receipt sink
/// keeps the rights the non-elevated receipt writer needs.
fn ancestor_setup_hint(ancestor: &Path, sink: &Path) -> String {
    let anc = shell_path(ancestor);
    // A volume root or a direct child of it (C:\, C:\ProgramData, C:\Windows)
    // is a system object: re-owning it is not a remedy this tool prints.
    if ancestor.components().count() <= 3 {
        return format!(
            "the system directory {anc} fails the ancestor rule; restore its stock owner and \
             ACL from an elevated shell (do not re-own system directories with takeown) and \
             re-run"
        );
    }
    let mut hint = format!(
        "the directory {anc} (an ancestor of the profile directory) must be owned by \
         Administrators and not writable by other users; from an ELEVATED shell run: \
         takeown /F {anc} /A ; icacls {anc} /inheritance:r /grant:r \"*S-1-5-18:(OI)(CI)F\" \
         \"*S-1-5-32-544:(OI)(CI)F\" \"*S-1-5-32-545:(OI)(CI)RX\" ; icacls {anc} /grant \
         \"*S-1-5-32-545:{ANCESTOR_USERS_CREATE_ICACLS}\""
    );
    if sink.starts_with(ancestor) {
        let s = shell_path(sink);
        hint.push_str(&format!(
            " ; keep the receipt sink usable by the non-elevated receipt writer: \
             (if {s} does not exist yet: mkdir {s}) ; icacls {s} /grant \
             \"*S-1-5-32-545:{SINK_USERS_ICACLS}\""
        ));
    }
    hint
}

/// The receipt sink directory, when the ProgramData known folder resolves.
fn default_sink_dir() -> Option<PathBuf> {
    nono::known_folder_program_data().ok().map(|p| {
        p.join("nono")
            .join(crate::receipt_sink::RECEIPT_SINK_DIRNAME)
    })
}

/// A refusal. `failing` is the object whose descriptor failed and `role` says
/// which rule it failed, so the printed remedy is for THAT object: the
/// profile-directory lock-down for a profile object, the ancestor remedy for
/// an ancestor (R3-B-WR-05).
fn refuse(name: &str, why: &str, failing: &Path, role: AclRole) -> NonoError {
    refuse_with_sink(name, why, failing, role, default_sink_dir().as_deref())
}

fn refuse_with_sink(
    name: &str,
    why: &str,
    failing: &Path,
    role: AclRole,
    sink: Option<&Path>,
) -> NonoError {
    let hint = match role {
        AclRole::ProfileObject => setup_hint(failing),
        AclRole::Ancestor => ancestor_setup_hint(failing, sink.unwrap_or(Path::new(""))),
    };
    NonoError::ProfileParse(format!(
        "profile '{name}': a profile with an agent block is trusted only from a locked-down \
         directory ({why}); {hint} (fail-secure: not started)"
    ))
}

/// Component-wise containment of `canonical`'s parent in `home` (both
/// canonical), by `Path` comparison.
fn parent_is_home(canonical: &Path, home: &Path) -> bool {
    canonical.parent().is_some_and(|p| p == home)
}

/// Run the trust test for `canonical` (an existing, canonical profile file)
/// and return its text, read through the one handle the checks were made on.
///
/// # Errors
///
/// Any rule violation or security-API error (fail closed).
pub(crate) fn read_trusted_profile(name: &str, canonical: &Path) -> Result<String> {
    #[cfg(test)]
    if test_bypass::is_bypassed() {
        return std::fs::read_to_string(canonical).map_err(|e| NonoError::ProfileRead {
            path: canonical.to_path_buf(),
            source: e,
        });
    }
    let home = agent_profile_home()?;
    let home_canonical = std::fs::canonicalize(&home).unwrap_or_else(|_| home.clone());
    if !parent_is_home(canonical, &home_canonical) {
        return Err(refuse(
            name,
            &format!(
                "it must be a file directly inside {}, found {}",
                home.display(),
                canonical.display()
            ),
            &home,
            AclRole::ProfileObject,
        ));
    }
    let (text, _handle_sddl) = open_and_check(name, canonical, &home)?;
    Ok(text)
}

/// Open once, check from the handle, read from the handle.
fn open_and_check(name: &str, canonical: &Path, home: &Path) -> Result<(String, String)> {
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    use windows_sys::Win32::Storage::FileSystem::{FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ};
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;

    let read_err = |e: std::io::Error| NonoError::ProfileRead {
        path: canonical.to_path_buf(),
        source: e,
    };
    // Share read only: nobody can open it for write or delete while we hold it.
    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(canonical)
        .map_err(read_err)?;
    let meta = file.metadata().map_err(read_err)?;
    if !meta.is_file() || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(refuse(
            name,
            "the file is a link or not a regular file",
            home,
            AclRole::ProfileObject,
        ));
    }
    let final_path = final_path_of(&file).map_err(read_err)?;
    let final_canonical = std::fs::canonicalize(&final_path).unwrap_or(final_path);
    if final_canonical != canonical {
        return Err(refuse(
            name,
            &format!(
                "the opened file is {} but {} was expected",
                final_canonical.display(),
                canonical.display()
            ),
            home,
            AclRole::ProfileObject,
        ));
    }
    let file_sddl = nono::owner_dacl_sddl_of_file(&file, canonical)?;
    classify_owner_dacl(&file_sddl, AclRole::ProfileObject).map_err(|why| {
        refuse(
            name,
            &format!("the file: {why}"),
            home,
            AclRole::ProfileObject,
        )
    })?;

    let dir = canonical.parent().ok_or_else(|| {
        refuse(
            name,
            "the file has no parent directory",
            home,
            AclRole::ProfileObject,
        )
    })?;
    let dir_sddl = nono::owner_dacl_sddl(dir)?;
    classify_owner_dacl(&dir_sddl, AclRole::ProfileObject).map_err(|why| {
        refuse(
            name,
            &format!("the directory {}: {why}", dir.display()),
            home,
            AclRole::ProfileObject,
        )
    })?;
    check_ancestors(dir).map_err(|(ancestor, why)| {
        refuse(
            name,
            &format!("ancestor {}: {why}", ancestor.display()),
            &ancestor,
            AclRole::Ancestor,
        )
    })?;

    // Parse from these bytes: the file cannot change under the share mode.
    let mut text = String::new();
    file.read_to_string(&mut text).map_err(read_err)?;
    Ok((text, file_sddl))
}

/// Walk every ancestor of `dir` (nearest first, up to the volume root) and
/// apply the Ancestor rule. On the first failure returns the failing ancestor
/// and the violated rule. A descriptor that cannot be read is a failure of
/// that ancestor too (fail closed). Split out so a live test can run it over a
/// scratch root.
fn check_ancestors(dir: &Path) -> std::result::Result<(), (PathBuf, String)> {
    for ancestor in dir.ancestors().skip(1) {
        let sddl = nono::owner_dacl_sddl(ancestor)
            .map_err(|e| (ancestor.to_path_buf(), format!("cannot read its ACL: {e}")))?;
        classify_owner_dacl(&sddl, AclRole::Ancestor)
            .map_err(|why| (ancestor.to_path_buf(), why))?;
    }
    Ok(())
}

/// The normalized path the open handle names (`GetFinalPathNameByHandleW`).
fn final_path_of(file: &std::fs::File) -> std::io::Result<PathBuf> {
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        GetFinalPathNameByHandleW, FILE_NAME_NORMALIZED, VOLUME_NAME_DOS,
    };

    let mut buf: Vec<u16> = vec![0; 512];
    for _ in 0..3 {
        let capacity = u32::try_from(buf.len())
            .map_err(|_| std::io::Error::other("final path buffer too large"))?;
        // SAFETY: `file` owns a valid open handle for the duration of the
        // call, and `buf` is a writable buffer of exactly `capacity` u16s.
        let written = unsafe {
            GetFinalPathNameByHandleW(
                file.as_raw_handle(),
                buf.as_mut_ptr(),
                capacity,
                FILE_NAME_NORMALIZED | VOLUME_NAME_DOS,
            )
        };
        if written == 0 {
            return Err(std::io::Error::last_os_error());
        }
        let written = usize::try_from(written)
            .map_err(|_| std::io::Error::other("final path length overflow"))?;
        if written < buf.len() {
            buf.truncate(written);
            return Ok(PathBuf::from(OsString::from_wide(&buf)));
        }
        buf.resize(written, 0);
    }
    Err(std::io::Error::other(
        "final path kept growing while it was read",
    ))
}

/// Test-only seam. The trust test is ENFORCED by default on every thread, so a
/// test that forgets to opt out fails loudly instead of silently skipping the
/// rule. A unit test that exercises the rest of profile resolution with a
/// temp-dir agent profile must wrap its body in [`bypassed`], which names the
/// reason at the call site. Compiled only under `cfg(test)`; a release build
/// has neither this module nor the branch in `read_trusted_profile`.
#[cfg(test)]
pub(crate) mod test_bypass {
    use std::cell::Cell;

    thread_local! {
        static BYPASS: Cell<bool> = const { Cell::new(false) };
    }

    pub(crate) fn is_bypassed() -> bool {
        BYPASS.with(Cell::get)
    }

    /// RAII opt-out: the trust test is bypassed on this thread until the guard
    /// drops (also on panic). `_reason` is the call site's stated justification.
    pub(crate) struct BypassGuard(bool);

    impl BypassGuard {
        pub(crate) fn new(_reason: &str) -> Self {
            Self(BYPASS.with(|b| b.replace(true)))
        }
    }

    impl Drop for BypassGuard {
        fn drop(&mut self) {
            BYPASS.with(|b| b.set(self.0));
        }
    }

    /// Run `f` with the trust test bypassed on this thread.
    pub(crate) fn bypassed<R>(reason: &str, f: impl FnOnce() -> R) -> R {
        let _guard = BypassGuard::new(reason);
        f()
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    /// Render `sddl` through the OS (string -> descriptor -> string) so the
    /// classifier sees exactly the shape `GetSecurityInfo` + conversion emit.
    fn roundtrip(sddl: &str) -> String {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Foundation::LocalFree;
        use windows_sys::Win32::Security::Authorization::{
            ConvertSecurityDescriptorToStringSecurityDescriptorW,
            ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
        };
        use windows_sys::Win32::Security::{
            DACL_SECURITY_INFORMATION, OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR,
        };
        let wide: Vec<u16> = std::ffi::OsStr::new(sddl)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let mut sd: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
        // SAFETY: valid nul-terminated buffer and live out-pointer; freed below.
        let ok = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                wide.as_ptr(),
                SDDL_REVISION_1,
                &mut sd,
                std::ptr::null_mut(),
            )
        };
        assert!(ok != 0, "synthetic SDDL rejected by the OS: {sddl}");
        let mut out: *mut u16 = std::ptr::null_mut();
        // SAFETY: `sd` is the valid descriptor made above; `out` is a live
        // out-pointer; the string is copied then freed.
        let ok = unsafe {
            ConvertSecurityDescriptorToStringSecurityDescriptorW(
                sd,
                SDDL_REVISION_1,
                OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
                &mut out,
                std::ptr::null_mut(),
            )
        };
        assert!(ok != 0 && !out.is_null(), "render failed for {sddl}");
        // SAFETY: `out` is a nul-terminated UTF-16 string from the call above.
        unsafe {
            let mut len = 0usize;
            while *out.add(len) != 0 {
                len += 1;
            }
            let t = String::from_utf16_lossy(std::slice::from_raw_parts(out, len));
            let _ = LocalFree(out as _);
            let _ = LocalFree(sd as _);
            t
        }
    }

    fn check(sddl: &str, role: AclRole) -> std::result::Result<(), String> {
        classify_owner_dacl(&roundtrip(sddl), role)
    }

    const OPERATOR: &str = "O:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;0x1200a9;;;BU)";

    #[test]
    fn agent_acl_operator_exact_acl_accepted() {
        assert_eq!(check(OPERATOR, AclRole::ProfileObject), Ok(()));
    }

    #[test]
    fn agent_acl_default_inherited_programdata_acl_refused() {
        // Stock C:\ProgramData: Users may add files/subdirectories; plus CO F.
        let sddl = "O:SYD:PAI(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICIIO;FA;;;CO)\
                    (A;OICI;0x1200a9;;;BU)(A;CI;0x4;;;BU)(A;CI;0x2;;;BU)";
        let e = check(sddl, AclRole::ProfileObject).unwrap_err();
        assert!(
            e.contains("CREATOR OWNER") || e.contains("write-class"),
            "{e}"
        );
        let no_co = "O:SYD:PAI(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)\
                     (A;OICI;0x1200a9;;;BU)(A;CI;0x4;;;BU)(A;CI;0x2;;;BU)";
        assert!(check(no_co, AclRole::ProfileObject)
            .unwrap_err()
            .contains("write-class"));
        // The same descriptor is acceptable as an ANCESTOR (tolerated rights).
        assert_eq!(check(sddl, AclRole::Ancestor), Ok(()));
    }

    #[test]
    fn agent_acl_user_owned_refused() {
        let sddl = "O:S-1-5-21-1111-2222-3333-1001D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)";
        let e = check(sddl, AclRole::ProfileObject).unwrap_err();
        assert!(e.contains("owner"), "{e}");
        assert!(check(sddl, AclRole::Ancestor)
            .unwrap_err()
            .contains("owner"));
    }

    #[test]
    fn agent_acl_trusted_installer_owner_accepted() {
        let sddl = format!("O:{TRUSTED_INSTALLER_SID}D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)");
        assert_eq!(check(&sddl, AclRole::ProfileObject), Ok(()));
    }

    #[test]
    fn agent_acl_creator_owner_present_refused() {
        let sddl =
            "O:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;0x1200a9;;;BU)(A;OICI;0x1200a9;;;CO)";
        assert!(check(sddl, AclRole::ProfileObject)
            .unwrap_err()
            .contains("CREATOR OWNER"));
        let ow = "O:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;0x1200a9;;;OW)";
        assert!(check(ow, AclRole::ProfileObject)
            .unwrap_err()
            .contains("OWNER RIGHTS"));
    }

    #[test]
    fn agent_acl_users_modify_refused() {
        let sddl = "O:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;0x1301bf;;;BU)";
        assert!(check(sddl, AclRole::ProfileObject)
            .unwrap_err()
            .contains("write-class"));
    }

    #[test]
    fn agent_acl_users_write_dac_alone_refused() {
        let sddl =
            "O:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;0x1200a9;;;BU)(A;OICI;0x40000;;;BU)";
        assert!(check(sddl, AclRole::ProfileObject)
            .unwrap_err()
            .contains("write-class"));
    }

    #[test]
    fn agent_acl_ancestor_users_delete_refused() {
        let sddl = "O:SYD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;;0x10000;;;BU)";
        assert!(check(sddl, AclRole::Ancestor)
            .unwrap_err()
            .contains("write-class"));
        // FILE_DELETE_CHILD on an ancestor (rename/replace of the next link).
        let dc = "O:SYD:P(A;OICI;FA;;;SY)(A;;0x40;;;BU)";
        assert!(check(dc, AclRole::Ancestor)
            .unwrap_err()
            .contains("write-class"));
    }

    #[test]
    fn agent_acl_null_dacl_refused() {
        let e = classify_owner_dacl("O:BAD:NO_ACCESS_CONTROL", AclRole::ProfileObject).unwrap_err();
        assert!(e.contains("NULL DACL"), "{e}");
        let e = classify_owner_dacl("O:BA", AclRole::ProfileObject).unwrap_err();
        assert!(e.contains("no DACL"), "{e}");
    }

    #[test]
    fn agent_acl_inherit_only_write_ace_accepted() {
        let sddl =
            "O:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;0x1200a9;;;BU)(A;OICIIO;0x1301bf;;;BU)";
        assert_eq!(check(sddl, AclRole::ProfileObject), Ok(()));
    }

    /// The rule itself: every write-class right, held alone by Users, is
    /// refused on the object; the ancestor list is the documented subset.
    #[test]
    fn agent_acl_write_class_rule() {
        let object_bits: [(&str, u32); 10] = [
            ("FILE_WRITE_DATA", 0x2),
            ("FILE_APPEND_DATA", 0x4),
            ("FILE_WRITE_EA", 0x10),
            ("FILE_DELETE_CHILD", 0x40),
            ("FILE_WRITE_ATTRIBUTES", 0x100),
            ("DELETE", 0x1_0000),
            ("WRITE_DAC", 0x4_0000),
            ("WRITE_OWNER", 0x8_0000),
            ("GENERIC_WRITE", 0x4000_0000),
            ("GENERIC_ALL", 0x1000_0000),
        ];
        for (name, bit) in object_bits {
            let sddl = format!("O:BAD:P(A;;FA;;;SY)(A;;FA;;;BA)(A;;0x{bit:x};;;BU)");
            assert!(
                classify_owner_dacl(&sddl, AclRole::ProfileObject).is_err(),
                "{name} must be refused on the profile object"
            );
        }
        for bit in [0x2u32, 0x4, 0x10, 0x100] {
            let sddl = format!("O:SYD:P(A;;FA;;;SY)(A;;0x{bit:x};;;BU)");
            assert_eq!(
                classify_owner_dacl(&sddl, AclRole::Ancestor),
                Ok(()),
                "0x{bit:x}"
            );
        }
        for bit in [
            0x40u32,
            0x1_0000,
            0x4_0000,
            0x8_0000,
            0x4000_0000,
            0x1000_0000,
        ] {
            let sddl = format!("O:SYD:P(A;;FA;;;SY)(A;;0x{bit:x};;;BU)");
            assert!(
                classify_owner_dacl(&sddl, AclRole::Ancestor).is_err(),
                "0x{bit:x} must be refused on an ancestor"
            );
        }
        assert_eq!(
            OBJECT_WRITE_CLASS & ANCESTOR_WRITE_CLASS,
            ANCESTOR_WRITE_CLASS
        );
    }

    /// Fail closed: an unsupported ACE type is refused.
    #[test]
    fn agent_acl_unknown_ace_type_refused() {
        let sddl = "O:BAD:P(A;;FA;;;SY)(OA;;FA;;;BA)";
        assert!(classify_owner_dacl(sddl, AclRole::ProfileObject).is_err());
    }

    /// The resolver enforces the trust test for an explicit agent profile: a
    /// user-owned temp file is refused (location first).
    #[test]
    fn agent_acl_resolver_enforces_for_explicit_agent_profile() {
        crate::test_links::with_pack_env(|root| {
            let file = root.join("acl-liam.json");
            std::fs::write(
                &file,
                r#"{"meta":{"name":"x"},"agent":{"agent_id":"liam","purpose_source":"launch_arg","key_ttl_seconds":3600,"inject_on":["gateway"],"services":{"gateway":"gateway.example.com"},"user_key":"env://NONO_USER_KEY","profile_version":1}}"#,
            )
            .unwrap();
            let ctx = crate::profile::ResolveContext {
                no_auto_pull: true,
                allow_agent: true,
                inspection: false,
            };
            // Not wrapped in `bypassed`: this test proves enforcement.
            let err = crate::profile::load_profile_with_context(file.to_str().unwrap(), &ctx)
                .unwrap_err()
                .to_string();
            assert!(
                err.contains("locked-down directory") && err.contains("elevated shell"),
                "{err}"
            );
        });
    }

    /// Live: a directory a NON-elevated process creates under %ProgramData% is
    /// owned by that user, so it is NOT locked down and must be refused.
    #[test]
    #[ignore = "creates a directory under %ProgramData%; run explicitly"]
    fn agent_acl_live_user_created_programdata_dir_refused() {
        let base = nono::known_folder_program_data().unwrap();
        let dir = base.join(format!("nono-acl-live-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("p.json");
        std::fs::write(&file, "{}").unwrap();
        let canonical = std::fs::canonicalize(&file).unwrap();
        let result = open_and_check("live", &canonical, &dir);
        let _ = std::fs::remove_file(&file);
        let _ = std::fs::remove_dir(&dir);
        let err = result.unwrap_err().to_string();
        assert!(err.contains("elevated shell"), "{err}");
        assert!(err.contains("owner"), "refused for the owner rule: {err}");
    }

    /// Live: the stock ancestors of the supported home (volume root and
    /// %ProgramData%) pass the ancestor rule on a default Windows install.
    #[test]
    #[ignore = "reads the real ACLs of the volume root and ProgramData; run explicitly"]
    fn agent_acl_live_stock_ancestors_accepted() {
        let pd = std::fs::canonicalize(nono::known_folder_program_data().unwrap()).unwrap();
        for dir in pd.ancestors() {
            let sddl = nono::owner_dacl_sddl(dir).unwrap();
            assert_eq!(
                classify_owner_dacl(&sddl, AclRole::Ancestor),
                Ok(()),
                "{}: {sddl}",
                dir.display()
            );
        }
    }

    /// Map an icacls rights group like `(OI)(CI)(M,WDAC,WO)` to an access mask
    /// (inheritance flags contribute nothing). Panics on an unknown token so a
    /// new token in a hint constant cannot be silently ignored.
    fn icacls_mask(group: &str) -> u32 {
        let mut mask = 0u32;
        for part in group.split(')') {
            let part = part.trim_start_matches('(');
            for tok in part.split(',').filter(|t| !t.is_empty()) {
                mask |= match tok {
                    "OI" | "CI" | "IO" | "NP" => 0,
                    "M" => 0x0013_01BF,
                    "WDAC" => WRITE_DAC,
                    "WO" => WRITE_OWNER,
                    "WD" => FILE_WRITE_DATA,
                    "AD" => FILE_APPEND_DATA,
                    other => panic!("unmapped icacls token {other}"),
                };
            }
        }
        mask
    }

    /// Rights the NON-ELEVATED writer needs on the sink for
    /// `receipt_sink::ensure_sink_guarded`: create receipt files
    /// (`FILE_GENERIC_WRITE`, the same constant its deny mask is built from),
    /// the DENY ACE (`WRITE_DAC`) and the mandatory label (`WRITE_OWNER`,
    /// not implicit for the Owner).
    const UNELEVATED_WRITER_REQUIRED_RIGHTS: u32 =
        windows_sys::Win32::Storage::FileSystem::FILE_GENERIC_WRITE | WRITE_DAC | WRITE_OWNER;

    const SINK: &str = r"C:\ProgramData\nono\receipts";

    /// R3-B-WR-05: a refusal caused by an ancestor names that ancestor and
    /// prints the ancestor remedy; a profile-object refusal keeps the
    /// profile-directory remedy.
    #[test]
    fn agent_acl_ancestor_hint_names_ancestor() {
        let anc = Path::new(r"C:\ProgramData\nono");
        let e = refuse_with_sink(
            "p",
            r"ancestor C:\ProgramData\nono: the owner is a user",
            anc,
            AclRole::Ancestor,
            Some(Path::new(SINK)),
        )
        .to_string();
        assert!(e.contains(r"takeown /F C:\ProgramData\nono /A"), "{e}");
        assert!(
            e.contains(r"icacls C:\ProgramData\nono /inheritance:r /grant:r"),
            "{e}"
        );
        assert!(e.contains("ancestor of the profile directory"), "{e}");
        assert!(!e.contains(&setup_hint(anc)), "{e}");

        let home = Path::new(r"C:\ProgramData\nono\profiles");
        let p = refuse_with_sink(
            "p",
            "x",
            home,
            AclRole::ProfileObject,
            Some(Path::new(SINK)),
        )
        .to_string();
        assert!(p.contains(&setup_hint(home)), "{p}");
        assert!(!p.contains("takeown"), "{p}");
    }

    /// The remedy for `C:\ProgramData\nono` also grants the sink the rights the
    /// non-elevated writer needs, asserted against receipt_sink's constant.
    #[test]
    fn agent_acl_ancestor_hint_keeps_sink_rights() {
        let anc = Path::new(r"C:\ProgramData\nono");
        let hint = ancestor_setup_hint(anc, Path::new(SINK));
        assert!(
            hint.contains(&format!(
                "icacls {SINK} /grant \"*S-1-5-32-545:{SINK_USERS_ICACLS}\""
            )),
            "{hint}"
        );
        let granted = icacls_mask(SINK_USERS_ICACLS);
        let need = UNELEVATED_WRITER_REQUIRED_RIGHTS;
        assert_eq!(
            granted & need,
            need,
            "granted 0x{granted:X} need 0x{need:X}"
        );
        // A sink that is not under the ancestor gets no sink step.
        let other = ancestor_setup_hint(Path::new(r"C:\ProgramData\nono-x"), Path::new(SINK));
        assert!(!other.contains("mkdir"), "{other}");
        assert!(!other.contains(SINK), "{other}");
    }

    /// The ancestor remedy leaves a descriptor the Ancestor rule accepts: what
    /// Users keep on the ancestor is within the tolerated set.
    #[test]
    fn agent_acl_ancestor_hint_passes_ancestor_rule() {
        let create = icacls_mask(ANCESTOR_USERS_CREATE_ICACLS);
        assert_ne!(create, 0);
        assert_eq!(create & ANCESTOR_WRITE_CLASS, 0);
        let sddl = format!(
            "O:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;0x1200a9;;;BU)(A;CI;0x{create:x};;;BU)"
        );
        assert_eq!(check(&sddl, AclRole::Ancestor), Ok(()));
        // The sink grant would NOT pass on an ancestor: it must stay on the sink.
        let sink_rights = icacls_mask(SINK_USERS_ICACLS);
        assert_ne!(sink_rights & ANCESTOR_WRITE_CLASS, 0);
    }

    /// A volume root or a direct child of it gets no takeown instruction.
    #[test]
    fn agent_acl_ancestor_hint_system_directory_not_reowned() {
        for d in [r"C:\", r"C:\ProgramData"] {
            let h = ancestor_setup_hint(Path::new(d), Path::new(SINK));
            assert!(!h.contains("takeown /F"), "{d}: {h}");
            assert!(h.contains("system directory"), "{d}: {h}");
        }
    }

    /// R3-B-IN-05: the seam defaults to ENFORCED; `bypassed` flips it only for
    /// the closure and restores it afterwards, even on panic.
    #[test]
    fn agent_acl_bypass_default_enforced() {
        let seen = std::thread::spawn(test_bypass::is_bypassed).join().unwrap();
        assert!(!seen, "a fresh thread must start enforced");
        assert!(!test_bypass::is_bypassed());
        test_bypass::bypassed("test", || assert!(test_bypass::is_bypassed()));
        assert!(!test_bypass::is_bypassed());
        let r = std::panic::catch_unwind(|| {
            test_bypass::bypassed("test", || panic!("boom"));
        });
        assert!(r.is_err());
        assert!(!test_bypass::is_bypassed(), "restored after a panic");
    }

    /// Live (non-elevated): a user-owned intermediate directory under
    /// %ProgramData% is named by the ancestor walk and by the remedy.
    #[test]
    #[ignore = "creates a directory under %ProgramData%; run explicitly from a NON-elevated shell"]
    fn agent_acl_live_user_owned_ancestor_named() {
        let base = nono::known_folder_program_data().unwrap();
        let root = base.join(format!("nono-r3-acl-{}", std::process::id()));
        let profiles = root.join("profiles");
        std::fs::create_dir_all(&profiles).unwrap();
        std::fs::write(profiles.join("p.json"), "{}").unwrap();
        let canonical_root = std::fs::canonicalize(&root).unwrap();
        let walk = check_ancestors(&canonical_root.join("profiles"));
        let removed = std::fs::remove_dir_all(&root);
        removed.unwrap();
        assert!(!root.exists(), "scratch tree still present");
        let (ancestor, why) = walk.unwrap_err();
        assert_eq!(ancestor, canonical_root, "{why}");
        let err = refuse(
            "live",
            &format!("ancestor {}: {why}", ancestor.display()),
            &ancestor,
            AclRole::Ancestor,
        )
        .to_string();
        let shown = shell_path(&canonical_root);
        assert!(!shown.starts_with(r"\\?\"), "{shown}");
        assert!(err.contains(&format!("takeown /F {shown} /A")), "{err}");
        println!("{err}");
    }

    /// Live, operator-driven (plan 44 UAT). Creates and deletes nothing:
    /// `NONO_R3_ACL_ROOT` is a directory holding `profiles` and `receipts`;
    /// `NONO_R3_ACL_EXPECT` is `refused` or `accepted`.
    #[test]
    #[ignore = "operator-driven; needs NONO_R3_ACL_ROOT and NONO_R3_ACL_EXPECT"]
    fn agent_acl_live_scratch_root() {
        let root = PathBuf::from(std::env::var("NONO_R3_ACL_ROOT").unwrap());
        let expect = std::env::var("NONO_R3_ACL_EXPECT").unwrap();
        let root = std::fs::canonicalize(&root).unwrap();
        let profiles = root.join("profiles");
        let sink = root.join("receipts");
        assert!(profiles.is_dir(), "{} must exist", profiles.display());
        assert!(sink.is_dir(), "{} must exist", sink.display());
        let walk = check_ancestors(&profiles);
        let mut sink_ok = false;
        match (expect.as_str(), walk) {
            ("refused", Err((ancestor, why))) => {
                let err = refuse(
                    "live",
                    &format!("ancestor {}: {why}", ancestor.display()),
                    &ancestor,
                    AclRole::Ancestor,
                )
                .to_string();
                println!("{err}");
            }
            ("accepted", Ok(())) => {
                let sid = "S-1-5-21-1111111111-2222222222-3333333333-4242";
                crate::receipt_sink::ensure_sink_guarded(&sink, Some(sid), None).unwrap();
                let probe = sink.join("acl-probe.tmp");
                let wrote = std::fs::write(&probe, b"probe");
                let removed = std::fs::remove_file(&probe);
                let revoked = nono::revoke_sid_on_path(&sink, sid);
                wrote.unwrap();
                removed.unwrap();
                revoked.unwrap();
                sink_ok = true;
            }
            (e, other) => panic!("expected {e}, walk gave {other:?}"),
        }
        println!("acl_scratch outcome={expect} sink_ok={sink_ok}");
    }
}
