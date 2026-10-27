//! Windows trust test for an explicit-file agent profile (plan 126.1-25,
//! operator amendment 2026-10-23, Task 4).
//!
//! The agent block chooses where the user key is sent, so the file that
//! authors it must not be rewritable by anything the agent child (or a lower
//! privileged user) can reach. The supported home is
//! `%ProgramData%\nono\profiles`, locked down by an elevated operator:
//!
//! ```text
//! icacls C:\ProgramData\nono\profiles /reset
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
//! synthetic descriptors. Its Ancestor role is the receipt sink's Ancestor
//! rule ([`crate::receipt_sink::classify_ancestor_sddl`], plan 126.1-56): one
//! rule, one rights class, for both chains.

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

// Rights an untrusted trustee may NOT hold on an ancestor directory: the ONE
// rights class `receipt_sink::REACL_OR_DELETE_CLASS` (plan 126.1-56, plan
// checker blocker 3). The Ancestor rule itself lives in
// `receipt_sink::classify_ancestor_sddl`; `classify_owner_dacl(_, Ancestor)`
// delegates to it, so the sink and the agent profile state one rule.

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

/// The one rights classifier. `sddl` is `O:<owner>D:<flags>(ace)...` as
/// produced for OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION.
/// Returns the violated rule. Fail closed: anything not understood is a
/// violation.
///
/// [`AclRole::Ancestor`] delegates to the ONE Ancestor rule,
/// [`crate::receipt_sink::classify_ancestor_sddl`] (plan 126.1-56), which the
/// receipt sink's chain check uses too.
pub(crate) fn classify_owner_dacl(sddl: &str, role: AclRole) -> std::result::Result<(), String> {
    if role == AclRole::Ancestor {
        return crate::receipt_sink::classify_ancestor_sddl(sddl);
    }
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
    for ace in &aces {
        match ace.ace_type {
            // A deny ACE only subtracts rights; ignoring it is the stricter reading.
            "D" => continue,
            "A" => {}
            other => return Err(format!("unsupported ACE type {other:?}")),
        }
        let trustee = normalize_trustee(ace.trustee);
        if trustee == CREATOR_OWNER_SID || trustee == OWNER_RIGHTS_SID {
            return Err(format!(
                "a CREATOR OWNER / OWNER RIGHTS ACE ({}) is present",
                ace.trustee
            ));
        }
        if is_trusted_sid(trustee) || crate::receipt_sink::sddl_flags_inherit_only(ace.flags) {
            continue;
        }
        let mask = sddl_rights_to_mask(ace.rights);
        let bad = mask & OBJECT_WRITE_CLASS;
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

/// What nono prints to fix an ACL refusal: prose notes (never a command) and
/// the commands themselves, one per element.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Remedy {
    notes: Vec<String>,
    commands: Vec<String>,
}

/// [`REMEDY_HEADER`], one command per line, then the prose terminator
/// ([`crate::receipt_sink::render_command_block`], plan 126.1-58): no command
/// line carries prose, and nothing appended to the error lands on a command.
pub(crate) fn render_remedy_block(commands: &[String]) -> String {
    crate::receipt_sink::render_command_block(commands)
}

/// The full refusal text: `reason_line` (which must end with
/// "(fail-secure: not started)"), then each note on its own line, then the
/// remedy block when there are commands.
pub(crate) fn render_refusal(reason_line: &str, notes: &[String], commands: &[String]) -> String {
    let mut text = reason_line.to_string();
    for note in notes {
        text.push('\n');
        text.push_str(note);
    }
    if !commands.is_empty() {
        text.push('\n');
        text.push_str(&render_remedy_block(commands));
    }
    text
}

/// The remedy for the profile directory (or a file in it): create it, give it
/// to Administrators, then lock it down to the shape the ProfileObject rule
/// accepts. `/reset` runs before `/inheritance:r /grant:r`, as in
/// [`crate::receipt_sink::ancestor_commands`], so an explicit ACE for any
/// other principal on the directory is removed (plan 126.1-79, the
/// R6-B-WR-04 class); without `/T` it rewrites only the directory's own ACL.
fn setup_hint(dir: &Path) -> Remedy {
    let note = "The profile directory must be owned by Administrators and locked down so that \
                only SYSTEM and Administrators can write to it."
        .to_string();
    match crate::receipt_sink::command_path_text(dir) {
        Ok(d) => Remedy {
            notes: vec![note],
            commands: vec![
                format!("New-Item -ItemType Directory -Force -Path '{d}' | Out-Null"),
                format!("takeown /F '{d}' /A"),
                format!("icacls '{d}' /reset"),
                format!(
                    "icacls '{d}' /inheritance:r /grant:r \"*S-1-5-18:(OI)(CI)F\" \
                     \"*S-1-5-32-544:(OI)(CI)F\" \"*S-1-5-32-545:(OI)(CI)RX\""
                ),
            ],
        },
        Err(e) => Remedy {
            notes: vec![
                note,
                format!("No commands can be printed for this path: {e}"),
            ],
            commands: Vec::new(),
        },
    }
}

/// `p` brought to the form `check_ancestors` produces (R4-B-WR-01): canonical
/// (verbatim `\\?\C:\...` on Windows) when it exists; otherwise its nearest
/// existing ancestor canonicalized with the remaining components re-joined.
/// When nothing canonicalizes, or a remaining component is not a plain name
/// (`..`), `p` is returned unchanged, so a containment test against a
/// canonical path is false and the dependent step is omitted, never widened.
fn same_form(p: &Path) -> PathBuf {
    if let Ok(canonical) = std::fs::canonicalize(p) {
        return canonical;
    }
    let mut tail: Vec<&std::ffi::OsStr> = Vec::new();
    let mut current = p;
    while let Some(parent) = current.parent() {
        let Some(name) = current.file_name() else {
            break;
        };
        tail.push(name);
        if let Ok(mut canonical) = std::fs::canonicalize(parent) {
            for name in tail.iter().rev() {
                canonical.push(name);
            }
            return canonical;
        }
        current = parent;
    }
    p.to_path_buf()
}

/// True when `sink` lies under `ancestor`, comparing same-form paths by
/// component (`Path::starts_with`), never as strings.
fn sink_is_under(sink: &Path, ancestor: &Path) -> bool {
    same_form(sink).starts_with(same_form(ancestor))
}

/// The remedy for an ANCESTOR of the profile directory that failed the
/// Ancestor rule. It names that ancestor and is derived from the Ancestor
/// predicate: the result is owned by Administrators with no non-trusted
/// write-class right beyond `receipt_sink::ANCESTOR_USERS_CREATE_ICACLS`,
/// which the predicate tolerates. When `sink` lies under `ancestor`, the
/// receipt sink's hardening block ([`crate::receipt_sink::sink_setup_block`])
/// is merged in, never duplicated (plan 126.1-58, R5-C-IN-01):
/// - `ancestor` IS the sink's parent: the sink block alone (its parent lines
///   are this ancestor's commands);
/// - otherwise: the sink's link checks, create and freeze first, then the
///   ancestor commands, then the sink's parent and sink lines. The freeze
///   runs before any re-ACL above the records, so no record's effective
///   access changes.
///
/// The ancestor commands ([`crate::receipt_sink::ancestor_commands`]) run
/// `/reset` before `/inheritance:r /grant:r`, so an explicit ACE for any
/// other principal on the ancestor is removed (plan 126.1-79, R6-B-WR-04).
///
/// The sink keeps only `receipt_sink::HARDENED_SINK_USERS_RIGHTS` for Users,
/// with no inheritance flag and no right that re-ACLs, re-owns or deletes.
fn ancestor_setup_hint(ancestor: &Path, sink: Option<&Path>) -> Remedy {
    let anc_text = crate::receipt_sink::command_path_text(ancestor);
    let shown = anc_text
        .as_ref()
        .map_or_else(|_| ancestor.display().to_string(), Clone::clone);
    // A volume root or a direct child of it (C:\, C:\ProgramData, C:\Windows)
    // is a system object: re-owning it is not a remedy this tool prints. The
    // only command is a read of its current ACL to compare with the stock one.
    if crate::receipt_sink::is_system_directory(ancestor) {
        let note = format!(
            "The system directory {shown} fails the ancestor rule. Restore its stock owner and \
             ACL (do not re-own system directories with takeown), then re-run. Its current ACL:"
        );
        return match anc_text {
            Ok(a) => Remedy {
                notes: vec![note],
                commands: vec![format!("icacls '{a}'")],
            },
            Err(e) => Remedy {
                notes: vec![
                    note,
                    format!("No commands can be printed for this path: {e}"),
                ],
                commands: Vec::new(),
            },
        };
    }
    let mut notes = vec![format!(
        "The directory {shown} (an ancestor of the profile directory) must be owned by \
         Administrators and not writable by other users."
    )];
    let a = match anc_text {
        Ok(a) => a,
        Err(e) => {
            notes.push(format!("No commands can be printed for this path: {e}"));
            return Remedy {
                notes,
                commands: Vec::new(),
            };
        }
    };
    let mut commands = crate::receipt_sink::ancestor_commands(&a);
    if let Some(sink) = sink.filter(|s| sink_is_under(s, ancestor)) {
        match crate::receipt_sink::sink_setup_block(sink) {
            Ok(block) => {
                let is_parent = sink
                    .parent()
                    .is_some_and(|p| same_form(p) == same_form(ancestor));
                if is_parent {
                    notes.push(format!(
                        "The receipt sink {} lies directly under it and must be hardened too: \
                         the commands below harden the sink and this directory (its parent) \
                         together, freezing existing records before any ACL change.",
                        sink.display()
                    ));
                    commands = block.commands();
                } else {
                    notes.push(format!(
                        "The receipt sink {} lies under it and must be hardened too: the \
                         commands below check for links, create the sink and freeze its \
                         existing records BEFORE this directory's ACL changes, then harden the \
                         sink's parent and the sink.",
                        sink.display()
                    ));
                    commands = block
                        .preflight
                        .iter()
                        .chain(&commands)
                        .chain(&block.parent)
                        .chain(&block.sink)
                        .cloned()
                        .collect();
                }
                notes.extend(block.notes);
            }
            Err(e) => notes.push(format!(
                "The receipt sink {} lies under it and must be hardened too, but no commands can \
                 be printed for its path: {e}",
                sink.display()
            )),
        }
    }
    Remedy { notes, commands }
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

/// [`refuse`] with an explicit sink, so a scratch tree's remedy names ITS
/// sink (R4-B-WR-01). The text is a reason line ending
/// "(fail-secure: not started)", prose notes, then [`render_remedy_block`].
fn refuse_with_sink(
    name: &str,
    why: &str,
    failing: &Path,
    role: AclRole,
    sink: Option<&Path>,
) -> NonoError {
    let remedy = match role {
        AclRole::ProfileObject => setup_hint(failing),
        AclRole::Ancestor => ancestor_setup_hint(failing, sink),
    };
    let reason = format!(
        "profile '{name}': a profile with an agent block is trusted only from a locked-down \
         directory ({why}) (fail-secure: not started)"
    );
    NonoError::ProfileParse(render_refusal(&reason, &remedy.notes, &remedy.commands))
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
    let final_path = nono::final_path_of_handle(&file).map_err(read_err)?;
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
    // The profile directory's descriptor is read through a no-follow,
    // read-only handle (plan 55): a junction or symbolic link there is
    // refused, never read through.
    let dir_sddl = nono::open_directory_no_follow_read(dir)
        .and_then(|handle| nono::owner_dacl_sddl_of_file(&handle, dir))
        .map_err(|e| {
            refuse(
                name,
                &format!(
                    "the directory {}: cannot read it without following a link: {e}",
                    dir.display()
                ),
                home,
                AclRole::ProfileObject,
            )
        })?;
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

/// Apply the Ancestor rule to every ancestor of `dir` (up to the volume
/// root). The descriptors are read by [`nono::walk_ancestors_no_follow`]:
/// top-down, one no-follow open per ancestor, each ancestor's final path
/// checked by component, so a junction or symbolic link at ANY component is
/// refused, never read through (plan 55). `dir` must be an absolute long-form
/// path (an 8.3 component fails closed).
///
/// The walk's result is classified nearest first, so the failing ancestor
/// reported is the nearest one that breaks the rule, as before. A walk error
/// (a link, a descriptor that cannot be read, a final path elsewhere) is a
/// failure of the topmost ancestor the walk cannot read (fail closed). Split
/// out so a live test can run it over a scratch root.
fn check_ancestors(dir: &Path) -> std::result::Result<(), (PathBuf, String)> {
    let walked = nono::walk_ancestors_no_follow(dir).map_err(|e| {
        (
            unreadable_ancestor(dir),
            format!("cannot read it without following a link: {e}"),
        )
    })?;
    for (ancestor, sddl) in walked.iter().rev() {
        classify_owner_dacl(sddl, AclRole::Ancestor).map_err(|why| (ancestor.clone(), why))?;
    }
    Ok(())
}

/// The topmost ancestor of `dir` that [`nono::walk_ancestors_no_follow`]
/// cannot read, found by walking each deeper prefix of `dir` until one
/// fails. Only called after the full walk failed; if no prefix fails now
/// (the tree changed), the nearest ancestor is named. The caller has an
/// `Err` either way.
fn unreadable_ancestor(dir: &Path) -> PathBuf {
    let mut chain: Vec<&Path> = dir.ancestors().collect();
    chain.reverse();
    for pair in chain.windows(2) {
        // Walking pair[1] reads every ancestor down to and including pair[0].
        if nono::walk_ancestors_no_follow(pair[1]).is_err() {
            return pair[0].to_path_buf();
        }
    }
    dir.parent().unwrap_or(dir).to_path_buf()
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
    use crate::receipt_sink::REACL_OR_DELETE_CLASS as ANCESTOR_WRITE_CLASS;
    use crate::receipt_sink::{ANCESTOR_USERS_CREATE_ICACLS, REMEDY_HEADER, REMEDY_TERMINATOR};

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

    /// Plan 56 (plan checker blocker 3): ONE Ancestor rule. For every
    /// `ancestor` row of the shared table, the agent-profile classifier and
    /// the receipt sink's give the same answer, and the row's expected one.
    #[test]
    fn ancestor_rule_single_implementation() {
        let rows = crate::receipt_sink::rule_table::ancestor_rows();
        assert!(rows.len() >= 7, "{} ancestor rows", rows.len());
        for row in &rows {
            let ours = classify_owner_dacl(&row.sddl, AclRole::Ancestor);
            let sinks = crate::receipt_sink::classify_ancestor_sddl(&row.sddl);
            assert_eq!(ours, sinks, "line {} ({})", row.line, row.note);
            assert_eq!(
                ours.is_ok(),
                row.ok,
                "line {} ({}): {ours:?}",
                row.line,
                row.note
            );
        }
        // One rights class: the constant agent_acl uses IS the sink's.
        assert_eq!(
            ANCESTOR_WRITE_CLASS,
            crate::receipt_sink::REACL_OR_DELETE_CLASS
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
                err.contains("locked-down directory") && err.contains(REMEDY_HEADER),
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
        assert!(err.contains(REMEDY_HEADER), "{err}");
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
        // The same chain through the production no-follow walk (plan 55):
        // the ancestors of a profile home directly under %ProgramData% are
        // %ProgramData% and the volume root. The child need not exist.
        assert_eq!(
            check_ancestors(&pd.join("nono-acl-stock-probe")),
            Ok(()),
            "the no-follow walk over the stock ancestors"
        );
    }

    /// Plan 55 (plan checker warning 7): a junction in the ancestor chain is
    /// refused by the no-follow walk and named, never read through. The old
    /// by-path read followed it and classified the target instead.
    #[test]
    fn agent_acl_ancestors_walk_refuses_junction() {
        let scratch = tempfile::Builder::new()
            .prefix("agent-acl-walk-")
            .tempdir()
            .unwrap();
        // Long form (canonicalize), without the verbatim prefix mklink rejects.
        let root = std::fs::canonicalize(scratch.path()).unwrap();
        let root = PathBuf::from(root.to_str().unwrap().trim_start_matches(r"\\?\"));
        let real = root.join("real");
        std::fs::create_dir_all(real.join("x")).unwrap();
        let link = root.join("j");
        let status = std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .arg(&link)
            .arg(&real)
            .stdout(std::process::Stdio::null())
            .status()
            .unwrap();
        assert!(status.success(), "mklink /J must succeed");
        // Precondition: the by-path read follows the junction.
        assert!(nono::owner_dacl_sddl(&link).is_ok());
        let (ancestor, why) = check_ancestors(&link.join("x").join("profiles")).unwrap_err();
        assert_eq!(ancestor, link, "the junction is named: {why}");
        assert!(
            why.contains("cannot read it without following a link")
                && why.contains("reparse point"),
            "{why}"
        );
        // Control: the same chain through the real directory is walked; it
        // fails only on the Ancestor rule (a user-owned %TEMP% tree), not on
        // a link.
        let (_, why) = check_ancestors(&real.join("x").join("profiles")).unwrap_err();
        assert!(!why.contains("without following a link"), "{why}");
        std::fs::remove_dir(&link).unwrap();
    }

    /// The `fn name(` body in `src`, up to the first line that is a lone `\x7d`.
    fn fn_body<'a>(src: &'a str, name: &str) -> &'a str {
        let start = src
            .find(&format!("\nfn {name}("))
            .unwrap_or_else(|| panic!("fn {name} not found"));
        let body = &src[start..];
        let end = body
            .find("\n\x7d\n")
            .unwrap_or_else(|| panic!("fn {name} has no end"));
        &body[..end]
    }

    /// Plan 55 (plan checker warning 7, secondary structural guard): the
    /// agent-profile chain reads no descriptor by path.
    #[test]
    fn agent_acl_profile_dir_read_by_handle() {
        let src = include_str!("agent_acl.rs");
        let open = fn_body(src, "open_and_check");
        let walk = fn_body(src, "check_ancestors");
        assert!(open.contains("final_path_of_handle(&file)"), "blind scan");
        for (name, body) in [("open_and_check", open), ("check_ancestors", walk)] {
            assert!(
                !body.contains("owner_dacl_sddl("),
                "{name} reads a descriptor by path"
            );
        }
        assert!(open.contains("nono::open_directory_no_follow_read(dir)"));
        assert!(open.contains("nono::owner_dacl_sddl_of_file(&handle, dir)"));
        assert!(walk.contains("nono::walk_ancestors_no_follow(dir)"));
        assert!(
            !src.contains(&format!("{} final_path_of(", "fn")),
            "the local final_path_of is deleted"
        );
    }

    /// Map an icacls rights group like `(OI)(CI)(RD,X)` or `(OI)(CI)F` to an
    /// access mask (inheritance flags contribute nothing). Panics on an
    /// unknown token so a new token in a printed remedy cannot be silently
    /// ignored.
    fn icacls_mask(group: &str) -> u32 {
        let mut mask = 0u32;
        for part in group.split(')') {
            let part = part.trim_start_matches('(');
            for tok in part.split(',').filter(|t| !t.is_empty()) {
                mask |= match tok {
                    "OI" | "CI" | "IO" | "NP" => 0,
                    "F" => 0x001F_01FF,
                    "M" => 0x0013_01BF,
                    "RX" => 0x0012_00A9,
                    "WDAC" => WRITE_DAC,
                    "WO" => WRITE_OWNER,
                    "DE" => DELETE,
                    "DC" => FILE_DELETE_CHILD,
                    "WD" => FILE_WRITE_DATA,
                    "AD" => FILE_APPEND_DATA,
                    "RD" => 0x0000_0001,
                    "REA" => 0x0000_0008,
                    "X" => 0x0000_0020,
                    "RA" => 0x0000_0080,
                    "RC" => 0x0002_0000,
                    "S" => 0x0010_0000,
                    other => panic!("unmapped icacls token {other}"),
                };
            }
        }
        mask
    }

    /// The icacls rights groups granted to `BUILTIN\Users` in `command`.
    fn users_grants(command: &str) -> Vec<String> {
        let tag = "*S-1-5-32-545:";
        command
            .match_indices(tag)
            .map(|(at, _)| {
                let rest = &command[at + tag.len()..];
                rest.split('"').next().unwrap().to_string()
            })
            .collect()
    }

    /// A real-shape tree: `<tmp>\nono` exists; the ancestor is its CANONICAL
    /// (verbatim `\\?\`) form, as `check_ancestors` yields it, and the sink is
    /// `<tmp>\nono\receipts` in plain form, as the known folder yields it.
    struct Tree {
        _tmp: tempfile::TempDir,
        ancestor: PathBuf,
        /// `<tmp>` canonical: an ancestor ABOVE the sink's parent.
        higher: PathBuf,
        sink: PathBuf,
        outside_sink: PathBuf,
    }

    fn tree() -> Tree {
        let tmp = tempfile::tempdir().unwrap();
        let plain = tmp.path().join("nono");
        std::fs::create_dir(&plain).unwrap();
        let ancestor = std::fs::canonicalize(&plain).unwrap();
        assert!(
            ancestor.to_str().unwrap().starts_with(r"\\?\"),
            "{ancestor:?}"
        );
        let sink = plain.join("receipts");
        assert!(!sink.to_str().unwrap().starts_with(r"\\?\"), "{sink:?}");
        let outside_sink = tmp.path().join("nono-x").join("receipts");
        let higher = std::fs::canonicalize(tmp.path()).unwrap();
        Tree {
            _tmp: tmp,
            ancestor,
            higher,
            sink,
            outside_sink,
        }
    }

    fn has_sink_step(remedy: &Remedy, sink: &Path) -> bool {
        crate::receipt_sink::sink_setup_commands(sink)
            .unwrap()
            .iter()
            .all(|c| remedy.commands.contains(c))
    }

    /// R4-B-WR-01: the sink step is decided over same-form paths. A verbatim
    /// ancestor and a plain sink, existing or not, get the step; a sink in a
    /// sibling with a name prefix does not.
    #[test]
    fn agent_acl_sink_step_verbatim_ancestor() {
        let t = tree();
        assert!(!t.sink.exists());
        let missing = ancestor_setup_hint(&t.ancestor, Some(&t.sink));
        assert!(has_sink_step(&missing, &t.sink), "{missing:#?}");

        std::fs::create_dir(&t.sink).unwrap();
        let existing = ancestor_setup_hint(&t.ancestor, Some(&t.sink));
        std::fs::remove_dir(&t.sink).unwrap();
        assert!(has_sink_step(&existing, &t.sink), "{existing:#?}");

        let outside = ancestor_setup_hint(&t.ancestor, Some(&t.outside_sink));
        assert!(
            !outside.commands.iter().any(|c| c.contains("nono-x")),
            "{outside:#?}"
        );
        assert!(
            !outside.commands.iter().any(|c| c.starts_with("New-Item")),
            "{outside:#?}"
        );
        assert_eq!(outside.commands.len(), 4, "{outside:#?}");

        let none = ancestor_setup_hint(&t.ancestor, None);
        assert_eq!(none.commands, outside.commands);
    }

    /// Plan 126.1-58 (R5-C-IN-01): the ancestor remedy never prints a
    /// command twice. When the ancestor IS the sink's parent it prints the
    /// sink block alone (one parent takeown); for a higher ancestor the
    /// sink's link checks, create and freeze come before the ancestor's
    /// commands, then the sink's parent and sink lines.
    #[test]
    fn ancestor_hint_no_duplicate_commands() {
        let t = tree();
        let no_dupes = |label: &str, r: &Remedy| {
            let mut seen = std::collections::BTreeSet::new();
            for c in &r.commands {
                assert!(
                    seen.insert(c.as_str()),
                    "{label}: duplicate line {c:?}: {r:#?}"
                );
            }
        };

        // Ancestor == the sink's parent.
        let parent_case = ancestor_setup_hint(&t.ancestor, Some(&t.sink));
        no_dupes("parent", &parent_case);
        assert_eq!(
            parent_case.commands,
            crate::receipt_sink::sink_setup_commands(&t.sink).unwrap(),
            "the sink block alone"
        );
        let takeowns: Vec<&String> = parent_case
            .commands
            .iter()
            .filter(|c| c.starts_with("takeown"))
            .collect();
        assert_eq!(takeowns.len(), 2, "parent + sink: {parent_case:#?}");
        let parent_shown =
            crate::receipt_sink::command_path_text(t.sink.parent().unwrap()).unwrap();
        assert_eq!(
            takeowns
                .iter()
                .filter(|c| **c == &format!("takeown /F '{parent_shown}' /A"))
                .count(),
            1,
            "exactly one parent takeown: {parent_case:#?}"
        );

        // A higher ancestor.
        let higher = ancestor_setup_hint(&t.higher, Some(&t.sink));
        no_dupes("higher", &higher);
        let higher_shown = crate::receipt_sink::command_path_text(&t.higher).unwrap();
        let pos = |pred: &dyn Fn(&str) -> bool| {
            let at: Vec<usize> = higher
                .commands
                .iter()
                .enumerate()
                .filter(|(_, c)| pred(c))
                .map(|(i, _)| i)
                .collect();
            assert_eq!(at.len(), 1, "{higher:#?}");
            at[0]
        };
        let create = pos(&|c| c.starts_with("New-Item"));
        let freeze = pos(&|c| c.contains("/inheritance:d"));
        let anc_takeown = pos(&|c| c == format!("takeown /F '{higher_shown}' /A"));
        let anc_reacl = pos(&|c| c.starts_with(&format!("icacls '{higher_shown}' /inheritance:r")));
        assert!(create < anc_takeown && freeze < anc_takeown, "{higher:#?}");
        assert!(freeze < anc_reacl, "{higher:#?}");
        assert_eq!(
            higher
                .commands
                .iter()
                .filter(|c| c.starts_with("takeown"))
                .count(),
            3,
            "ancestor + parent + sink: {higher:#?}"
        );
        // Every sink-block line is present, once.
        for c in crate::receipt_sink::sink_setup_commands(&t.sink).unwrap() {
            assert_eq!(
                higher.commands.iter().filter(|h| **h == c).count(),
                1,
                "{c}: {higher:#?}"
            );
        }
        // Both carry the two prose notes, never on a command line.
        for r in [&parent_case, &higher] {
            assert!(
                r.notes.iter().any(|n| n.contains("cannot revoke a handle")),
                "{r:#?}"
            );
            assert!(
                r.notes
                    .iter()
                    .any(|n| n.contains("replaced by a fresh one")
                        && n.contains("operator's choice")),
                "{r:#?}"
            );
        }
    }

    use ps_parse::ALLOWED_HEADS;

    /// Every printed remedy kind, as (label, full text).
    fn remedy_texts(t: &Tree) -> Vec<(&'static str, String)> {
        let reason = "ancestor X: the owner is a user";
        vec![
            (
                "profile object",
                refuse_with_sink(
                    "p",
                    "x",
                    Path::new(r"C:\ProgramData\nono\profiles"),
                    AclRole::ProfileObject,
                    Some(&t.sink),
                )
                .to_string(),
            ),
            (
                "ancestor with sink",
                refuse_with_sink("p", reason, &t.ancestor, AclRole::Ancestor, Some(&t.sink))
                    .to_string(),
            ),
            (
                "higher ancestor with sink",
                refuse_with_sink("p", reason, &t.higher, AclRole::Ancestor, Some(&t.sink))
                    .to_string(),
            ),
            (
                "ancestor without sink",
                refuse_with_sink("p", reason, &t.ancestor, AclRole::Ancestor, None).to_string(),
            ),
            (
                "system directory",
                refuse_with_sink(
                    "p",
                    reason,
                    Path::new(r"C:\ProgramData"),
                    AclRole::Ancestor,
                    Some(&t.sink),
                )
                .to_string(),
            ),
            (
                "agent sink refusal",
                crate::agent_session_files::hardened_sink_refusal(
                    &t.sink,
                    "is in the legacy (pre-hardening) shape",
                )
                .to_string(),
            ),
        ]
    }

    /// The command lines of a remedy text, after asserting its block form.
    fn block_commands<'a>(label: &str, text: &'a str) -> Vec<&'a str> {
        let lines: Vec<&str> = text.lines().collect();
        let reason = lines[0];
        assert!(
            reason.ends_with("(fail-secure: not started)"),
            "{label}: reason line {reason:?}"
        );
        let header = lines
            .iter()
            .position(|l| *l == REMEDY_HEADER)
            .unwrap_or_else(|| panic!("{label}: no header line in {text}"));
        for line in &lines[..header] {
            assert!(
                !ALLOWED_HEADS.iter().any(|h| line.starts_with(h)),
                "{label}: a prose line starts like a command: {line:?}"
            );
            assert!(
                !line.contains("takeown /") && !line.contains("icacls '"),
                "{label}: a prose line holds a command: {line:?}"
            );
        }
        for line in &lines[1..] {
            assert!(
                !line.contains("(fail-secure"),
                "{label}: only the reason line may say fail-secure: {line:?}"
            );
        }
        // Plan 126.1-58: the block ends on the prose terminator, so nothing
        // appended to the error can land on a command line.
        assert_eq!(
            lines.last().copied(),
            Some(REMEDY_TERMINATOR),
            "{label}: the block must end on the terminator: {text}"
        );
        let commands = lines[header + 1..lines.len() - 1].to_vec();
        assert!(!commands.is_empty(), "{label}: no command after the header");
        for command in &commands {
            assert!(
                ALLOWED_HEADS
                    .iter()
                    .any(|h| command.starts_with(&format!("{h} "))),
                "{label}: not a command line: {command:?}"
            );
        }
        assert!(
            text.ends_with(REMEDY_TERMINATOR),
            "{label}: text after the terminator"
        );
        commands
    }

    /// R4-B-WR-02: reason line, prose, header, then one command per line and
    /// nothing after the last command, for every remedy kind.
    #[test]
    fn agent_acl_remedy_block_lines() {
        let t = tree();
        // Plan 126.1-79: the ancestor lines gain `/reset`, so the parent form
        // is the 13-line sink block and the higher-ancestor form 17 (two uses
        // of `ancestor_commands`); the system-directory and profile-object
        // forms are unchanged. The profile-object remedy gains the same
        // `/reset` (the same class: it also used `/inheritance:r /grant:r`
        // alone), 3 -> 4.
        let want = [
            ("profile object", 4usize),
            ("ancestor with sink", 13),
            ("higher ancestor with sink", 17),
            ("ancestor without sink", 4),
            ("system directory", 1),
            ("agent sink refusal", 13),
        ];
        let mut seen = 0usize;
        for (label, text) in remedy_texts(&t) {
            let commands = block_commands(label, &text);
            println!("{label}: {} command lines", commands.len());
            let expected = want
                .iter()
                .find(|(l, _)| *l == label)
                .unwrap_or_else(|| panic!("no expected count for {label}"))
                .1;
            assert_eq!(commands.len(), expected, "{label}: {commands:#?}");
            assert_eq!(
                commands.iter().filter(|c| c.ends_with("' /reset")).count(),
                commands
                    .iter()
                    .filter(|c| c.starts_with("takeown "))
                    .count(),
                "{label}: every takeown is followed by a /reset: {commands:#?}"
            );
            seen += 1;
        }
        assert_eq!(seen, want.len(), "blind: every remedy form counted");
    }

    /// R4-B-WR-02: every remedy block parses in Windows PowerShell with no
    /// error, every statement is a pipeline headed by an allowed command, and
    /// no other command appears anywhere in it. A missing powershell.exe is a
    /// failure, not a skip.
    #[test]
    fn agent_acl_remedy_parses_in_powershell() {
        let t = tree();
        let mut version_seen = None;
        for (label, text) in remedy_texts(&t) {
            let commands = block_commands(label, &text);
            let report = ps_parse::assert_parses(label, &commands, &text);
            println!("{label}: throws={}", report.throws);
            version_seen = Some(report.version);
        }
        println!("powershell_version={version_seen:?}");
        assert!(version_seen.is_some());
    }

    /// R4-B-WR-01 / R4-B-CR-01 fix 1: the sink step gives Users exactly the
    /// hardened rights, without inheritance and without any right that
    /// re-ACLs, re-owns or deletes; the writer's needs are covered.
    #[test]
    fn agent_acl_ancestor_hint_keeps_sink_rights() {
        use crate::receipt_sink::{
            HARDENED_SINK_USERS_RIGHTS, HARDENED_SINK_WRITER_REQUIRED_RIGHTS,
        };
        let t = tree();
        let remedy = ancestor_setup_hint(&t.ancestor, Some(&t.sink));
        let shown = crate::receipt_sink::command_path_text(&t.sink).unwrap();
        let quoted = format!("'{shown}'");
        let sink_grants: Vec<String> = remedy
            .commands
            .iter()
            .filter(|c| c.contains(&quoted))
            .flat_map(|c| users_grants(c))
            .collect();
        assert_eq!(sink_grants.len(), 1, "{remedy:#?}");
        let grant = &sink_grants[0];
        assert!(
            !grant.contains("(OI)") && !grant.contains("(CI)"),
            "{grant}"
        );
        let mask = icacls_mask(grant);
        assert_eq!(mask, HARDENED_SINK_USERS_RIGHTS, "0x{mask:X}");
        assert_eq!(
            mask & HARDENED_SINK_WRITER_REQUIRED_RIGHTS,
            HARDENED_SINK_WRITER_REQUIRED_RIGHTS
        );
        let forbidden = WRITE_DAC | WRITE_OWNER | DELETE | FILE_DELETE_CHILD;
        assert_eq!(mask & forbidden, 0);
        // No printed grant to Users anywhere in the remedy carries a right
        // that re-ACLs, re-owns or deletes.
        for command in &remedy.commands {
            for g in users_grants(command) {
                assert_eq!(icacls_mask(&g) & forbidden, 0, "{command}");
            }
        }
    }

    /// R4-B-CR-01 fix 1: the inheritable `Users:(OI)(CI)(M,WDAC,WO)` grant is
    /// gone from the production half of this file.
    #[test]
    fn agent_acl_no_broad_sink_grant() {
        let src = include_str!("agent_acl.rs");
        let marker = "#[cfg(test)]\n#[allow(clippy::unwrap_used)]\nmod tests";
        let production = &src[..src.find(marker).unwrap()];
        assert!(production.contains("fn render_remedy_block"), "blind scan");
        for needle in [
            concat!("(M,", "WDAC,WO)"),
            concat!("SINK_USERS", "_ICACLS"),
            concat!("S-1-5-32-545:(OI)(CI)(", "M"),
        ] {
            assert!(
                !production.contains(needle),
                "production code still holds {needle}"
            );
        }
    }

    /// R3-B-WR-05: a refusal caused by an ancestor names that ancestor and
    /// prints the ancestor remedy; a profile-object refusal keeps the
    /// profile-directory remedy.
    #[test]
    fn agent_acl_ancestor_hint_names_ancestor() {
        let t = tree();
        let anc = Path::new(r"C:\ProgramData\nono");
        let e = refuse_with_sink(
            "p",
            r"ancestor C:\ProgramData\nono: the owner is a user",
            anc,
            AclRole::Ancestor,
            Some(&t.sink),
        )
        .to_string();
        let lines: Vec<&str> = e.lines().collect();
        assert!(
            lines.contains(&r"takeown /F 'C:\ProgramData\nono' /A"),
            "{e}"
        );
        assert!(
            e.contains(r"icacls 'C:\ProgramData\nono' /inheritance:r /grant:r"),
            "{e}"
        );
        assert!(e.contains("ancestor of the profile directory"), "{e}");
        // Not the profile-directory remedy: that one creates the directory and
        // keeps Users at RX; the ancestor remedy keeps Users' create rights.
        let profile_create = &setup_hint(anc).commands[0];
        assert!(profile_create.starts_with("New-Item"), "{profile_create}");
        assert!(!lines.contains(&profile_create.as_str()), "{e}");
        assert!(e.contains(ANCESTOR_USERS_CREATE_ICACLS), "{e}");

        let home = Path::new(r"C:\ProgramData\nono\profiles");
        let p = refuse_with_sink("p", "x", home, AclRole::ProfileObject, Some(&t.sink)).to_string();
        let plines: Vec<&str> = p.lines().collect();
        for c in setup_hint(home).commands {
            assert!(plines.contains(&c.as_str()), "{c} missing in {p}");
        }
        assert!(!p.contains("ancestor of the profile directory"), "{p}");
        assert!(!p.contains(ANCESTOR_USERS_CREATE_ICACLS), "{p}");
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
        // The hardened sink's Users rights hold no ancestor write-class right
        // either: nothing in the remedy re-ACLs, re-owns or deletes.
        assert_eq!(
            crate::receipt_sink::HARDENED_SINK_USERS_RIGHTS & ANCESTOR_WRITE_CLASS,
            0
        );
    }

    /// A volume root or a direct child of it gets no takeown instruction, only
    /// a read of its current ACL.
    #[test]
    fn agent_acl_ancestor_hint_system_directory_not_reowned() {
        let t = tree();
        for d in [r"C:\", r"C:\ProgramData"] {
            let h = ancestor_setup_hint(Path::new(d), Some(&t.sink));
            assert!(
                !h.commands.iter().any(|c| c.contains("takeown")),
                "{d}: {h:#?}"
            );
            assert!(
                h.notes.iter().any(|n| n.contains("system directory")),
                "{d}: {h:#?}"
            );
            assert_eq!(h.commands, vec![format!("icacls '{d}'")], "{d}");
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
        let shown = crate::receipt_sink::command_path_text(&canonical_root).unwrap();
        assert!(!shown.starts_with(r"\\?\"), "{shown}");
        assert!(err.contains(&format!("takeown /F '{shown}' /A")), "{err}");
        println!("{err}");
    }

    /// Live, operator-driven (plan 44 UAT, plan 47 R4-B-WR-01). Creates and
    /// deletes nothing: `NONO_R3_ACL_ROOT` is a directory holding `profiles`
    /// and `receipts`; `NONO_R3_ACL_EXPECT` is `refused` or `accepted`. The
    /// remedy names THIS tree's sink; `accepted` requires the hardened sink.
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
                let err = refuse_with_sink(
                    "live",
                    &format!("ancestor {}: {why}", ancestor.display()),
                    &ancestor,
                    AclRole::Ancestor,
                    Some(&sink),
                )
                .to_string();
                println!("{err}");
                // Plan 126.1-69 (R5-C-IN-07): an explicit end marker and a
                // blank line, so copying the remedy block cannot pick up the
                // result line below.
                println!("----- end of remedy block -----");
                println!();
            }
            ("accepted", Ok(())) => {
                crate::agent_session_files::ensure_hardened_sink(&sink).unwrap();
                sink_ok = true;
            }
            (e, other) => panic!("expected {e}, walk gave {other:?}"),
        }
        // The REAL chain, no trusted-chain seam: this is UAT evidence.
        let verdict = crate::receipt_sink::sink_verdict(&sink);
        println!("acl_scratch outcome={expect} sink_ok={sink_ok} sink_verdict={verdict:?}");
    }

    /// Live, operator-driven (plan 126.1-87, the plan-79 profile-object
    /// `/reset`). Creates, writes and deletes nothing: `NONO_R3_ACL_PROFILE_DIR`
    /// is a profile directory, judged by the ProfileObject rule;
    /// `NONO_R3_ACL_EXPECT` is `refused` or `accepted`. A refusal prints the
    /// profile-object remedy (`setup_hint`, with `/reset`) for THIS directory
    /// and an end marker.
    #[test]
    #[ignore = "operator-driven; needs NONO_R3_ACL_PROFILE_DIR and NONO_R3_ACL_EXPECT"]
    fn agent_acl_live_profile_dir() {
        let dir = PathBuf::from(std::env::var("NONO_R3_ACL_PROFILE_DIR").unwrap());
        let expect = std::env::var("NONO_R3_ACL_EXPECT").unwrap();
        let dir = std::fs::canonicalize(&dir).unwrap();
        assert!(dir.is_dir(), "{} must be a directory", dir.display());
        let sddl = nono::owner_dacl_sddl(&dir).unwrap();
        match (
            expect.as_str(),
            classify_owner_dacl(&sddl, AclRole::ProfileObject),
        ) {
            ("refused", Err(why)) => {
                let err = refuse(
                    "live",
                    &format!("the directory: {why}"),
                    &dir,
                    AclRole::ProfileObject,
                )
                .to_string();
                println!("{err}");
                println!("----- end of remedy block -----");
                println!();
            }
            ("accepted", Ok(())) => {}
            (e, other) => panic!("expected {e}, the ProfileObject rule gave {other:?}"),
        }
        println!("acl_profile_dir outcome={expect} dir={}", dir.display());
    }
}

/// The Windows PowerShell 5.1 parser check shared by every printed-remedy
/// test (the agent-profile remedies here, the sink hints in `main.rs`).
#[cfg(test)]
#[allow(clippy::unwrap_used)]
pub(crate) mod ps_parse {
    /// Commands that may head a printed line. Plan 126.1-58 widened this by
    /// `Get-Item` only (the link checks).
    pub(crate) const ALLOWED_HEADS: [&str; 5] =
        ["takeown", "icacls", "New-Item", "Get-ChildItem", "Get-Item"];

    /// Commands that may appear inside a pipeline besides the heads. Plan
    /// 126.1-58 added `Where-Object`; `throw` is a statement, counted
    /// separately, never a command.
    pub(crate) const ALLOWED_INNER: [&str; 3] = ["Out-Null", "ForEach-Object", "Where-Object"];

    /// What the parser reported for one script.
    pub(crate) struct Report {
        pub(crate) version: String,
        pub(crate) throws: usize,
    }

    /// Parse `commands` (one per line) as one script in powershell.exe and
    /// assert: no parse error, no begin/process/param block, every statement
    /// a pipeline headed by an [`ALLOWED_HEADS`] command, one statement per
    /// line, and every command anywhere in [`ALLOWED_HEADS`] or
    /// [`ALLOWED_INNER`]. A missing powershell.exe is a failure, never a skip.
    pub(crate) fn assert_parses(label: &str, commands: &[&str], context: &str) -> Report {
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("remedy.ps1");
        std::fs::write(&script, commands.join("\n")).unwrap();
        let script_text = script.to_str().unwrap();
        assert!(!script_text.contains('\''), "{script_text}");
        let probe = [
            "$t = $null; $e = $null; ",
            "$ast = [System.Management.Automation.Language.Parser]::ParseFile('",
            script_text,
            "', [ref]$t, [ref]$e); ",
            "'errors=' + $e.Count; ",
            "foreach ($x in $e) { 'error=' + $x.Message \x7d; ",
            "if ($ast.BeginBlock -or $ast.ProcessBlock -or $ast.ParamBlock) ",
            "{ 'stmt=block' \x7d; ",
            "foreach ($s in $ast.EndBlock.Statements) { ",
            "if ($s -is [System.Management.Automation.Language.PipelineAst]) { ",
            "'head=' + $s.PipelineElements[0].GetCommandName() \x7d ",
            "else { 'stmt=' + $s.GetType().Name \x7d \x7d; ",
            "foreach ($c in $ast.FindAll({ $args[0] -is ",
            "[System.Management.Automation.Language.CommandAst] \x7d, $true)) { ",
            "'cmd=' + $c.GetCommandName() \x7d; ",
            "foreach ($c in $ast.FindAll({ $args[0] -is ",
            "[System.Management.Automation.Language.ThrowStatementAst] \x7d, $true)) { ",
            "'throw=1' \x7d; ",
            "'psversion=' + $PSVersionTable.PSVersion.ToString()",
        ]
        .concat();
        let out = std::process::Command::new("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-Command", &probe])
            .output()
            .unwrap_or_else(|e| panic!("powershell.exe could not be run: {e}"));
        let stdout = String::from_utf8_lossy(&out.stdout).to_string();
        assert!(
            out.status.success(),
            "{label}: powershell failed: {stdout} {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let lines: Vec<&str> = stdout.lines().map(str::trim).collect();
        assert!(lines.contains(&"errors=0"), "{label}: {stdout}\n{context}");
        assert!(
            !lines.iter().any(|l| l.starts_with("stmt=")),
            "{label}: {stdout}"
        );
        let heads: Vec<&str> = lines
            .iter()
            .filter_map(|l| l.strip_prefix("head="))
            .collect();
        assert_eq!(heads.len(), commands.len(), "{label}: {stdout}");
        for head in &heads {
            assert!(ALLOWED_HEADS.contains(head), "{label}: head {head}");
        }
        for cmd in lines.iter().filter_map(|l| l.strip_prefix("cmd=")) {
            assert!(
                ALLOWED_HEADS.contains(&cmd) || ALLOWED_INNER.contains(&cmd),
                "{label}: command {cmd}"
            );
        }
        let version = lines
            .iter()
            .find_map(|l| l.strip_prefix("psversion="))
            .map(str::to_string)
            .unwrap_or_else(|| panic!("{label}: no psversion line: {stdout}"));
        Report {
            version,
            throws: lines.iter().filter(|l| **l == "throw=1").count(),
        }
    }
}
