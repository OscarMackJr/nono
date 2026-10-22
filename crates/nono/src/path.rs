//! Path utilities shared across nono library and CLI.

use crate::error::{NonoError, Result};
use std::path::{Path, PathBuf};

/// Canonicalize a path using an ancestor-walk fallback.
///
/// Unlike `std::fs::canonicalize`, this never returns an error for
/// non-existent paths. When the full path cannot be canonicalized (e.g. a
/// path component doesn't exist yet), it walks up to find the longest
/// existing ancestor, canonicalizes that, and re-appends the remaining
/// components.
///
/// This correctly handles macOS symlinks such as `/tmp` → `/private/tmp`
/// even when the leaf path does not exist yet.
pub fn try_canonicalize(path: &Path) -> PathBuf {
    if let Ok(canonical) = path.canonicalize() {
        return canonical;
    }
    try_canonicalize_ancestor_walk(path)
}

/// Ancestor-walk canonicalization, skipping the initial `canonicalize()` attempt.
///
/// Use this when `std::fs::canonicalize` has already been tried and failed,
/// to avoid a redundant syscall.
pub(crate) fn try_canonicalize_ancestor_walk(path: &Path) -> PathBuf {
    let mut remaining = Vec::new();
    let mut current = path.to_path_buf();
    loop {
        if let Ok(canonical) = current.canonicalize() {
            let mut result = canonical;
            for component in remaining.iter().rev() {
                result = result.join(component);
            }
            return result;
        }

        match current.file_name() {
            Some(name) => {
                remaining.push(name.to_os_string());
                if !current.pop() {
                    break;
                }
            }
            None => break,
        }
    }

    path.to_path_buf()
}

/// Component-wise "starts with" comparison that agrees with how the OS treats
/// two spellings of one path (Phase 126 D-08).
///
/// On Windows both sides are stripped of `\\?\` / `\\?\UNC\` verbatim
/// prefixes and compared component by component with ASCII case folding
/// (D-22; callers canonicalize first so on-disk case is canonical). UNC paths
/// are compared on their redirector form (D-12); no 8.3 or junction
/// resolution is assumed. `..` components are resolved lexically, as Win32
/// path normalization does, never above the root. On other targets this is
/// exactly
/// [`Path::starts_with`]. Never a string-prefix comparison.
#[must_use]
pub fn paths_start_with(path: &Path, prefix: &Path) -> bool {
    #[cfg(windows)]
    {
        let path = normalize_verbatim(path);
        let prefix = normalize_verbatim(prefix);
        let mut path_components = path.components();
        let mut prefix_components = prefix.components();
        loop {
            match (path_components.next(), prefix_components.next()) {
                (_, None) => return true,
                (None, Some(_)) => return false,
                (Some(left), Some(right)) => {
                    if !left.as_os_str().eq_ignore_ascii_case(right.as_os_str()) {
                        return false;
                    }
                }
            }
        }
    }
    #[cfg(not(windows))]
    {
        path.starts_with(prefix)
    }
}

/// Equality under the same rules as [`paths_start_with`].
#[must_use]
pub fn paths_eq(a: &Path, b: &Path) -> bool {
    #[cfg(windows)]
    {
        paths_start_with(a, b) && paths_start_with(b, a)
    }
    #[cfg(not(windows))]
    {
        a == b
    }
}

/// Strip `\\?\UNC\` (to `\\`) and `\\?\` verbatim prefixes, then rebuild the
/// path from its components.
#[cfg(windows)]
fn normalize_verbatim(path: &Path) -> PathBuf {
    use std::path::Component;

    let raw = path.as_os_str().to_string_lossy();
    let stripped: PathBuf = if let Some(rest) = raw.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{rest}"))
    } else if let Some(rest) = raw.strip_prefix(r"\\?\") {
        PathBuf::from(rest)
    } else {
        path.to_path_buf()
    };

    // `..` is resolved lexically, as Win32 `GetFullPathNameW` does (WR-03):
    // it pops the previous normal component and never climbs above the root.
    // A path without a root (relative, or drive-relative `C:..`) keeps an
    // unpoppable `..` as a component, since its base is not known here.
    let mut normalized = PathBuf::new();
    let mut normals = 0usize;
    let mut rooted = false;
    for component in stripped.components() {
        match component {
            Component::Prefix(prefix) => normalized.push(prefix.as_os_str()),
            Component::RootDir => {
                rooted = true;
                normalized.push(std::path::MAIN_SEPARATOR.to_string());
            }
            Component::CurDir => {}
            Component::ParentDir => {
                if normals > 0 {
                    normalized.pop();
                    normals -= 1;
                } else if !rooted {
                    normalized.push("..");
                }
            }
            Component::Normal(part) => {
                normals += 1;
                normalized.push(part);
            }
        }
    }
    normalized
}

/// A Windows path spelling that the launch-time deny check refuses (D-09).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowsPathViolation {
    /// `:` outside the drive designator (NTFS alternate data stream).
    AlternateDataStream,
    /// `C:foo` (relative to the per-drive current directory).
    DriveRelative,
    /// Device and NT namespaces (dot-prefixed, GLOBALROOT, `\??\`).
    DeviceNamespace,
    /// A literal 8.3 short-name segment (`PROGRA~1`).
    ShortName,
}

impl std::fmt::Display for WindowsPathViolation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::AlternateDataStream => "alternate data stream (':' outside the drive designator)",
            Self::DriveRelative => "drive-relative path (drive letter without a separator)",
            Self::DeviceNamespace => "device or NT namespace path",
            Self::ShortName => "8.3 short-name segment ('~N')",
        })
    }
}

/// Pure syntax classification of a raw Windows path string (D-09).
///
/// Plain `\\?\X:\...` and `\\?\UNC\...` verbatim forms are stripped and
/// accepted. Wildcards are not violations here. The 8.3 rule flags any
/// segment of the shape `<1+ chars>~<1+ digits>[.ext]`, which also catches
/// legitimate names such as `backup~1` (accepted fail-closed overreach).
/// Callers must refuse non-UTF-8 paths themselves.
#[must_use]
pub fn windows_path_syntax_violation(raw: &str) -> Option<WindowsPathViolation> {
    // Treat '/' as a separator for classification (fail closed).
    let norm = raw.replace('/', "\\");
    let mut rest: &str = &norm;

    if let Some(after) = rest.strip_prefix(r"\\?\UNC\") {
        rest = after;
    } else if let Some(after) = rest.strip_prefix(r"\\?\") {
        let b = after.as_bytes();
        let is_disk = b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && b[2] == b'\\';
        if !is_disk {
            return Some(WindowsPathViolation::DeviceNamespace);
        }
        rest = after;
    } else if rest.starts_with(r"\\.\") || rest.starts_with(r"\??\") || rest == r"\\." {
        return Some(WindowsPathViolation::DeviceNamespace);
    }

    // Drive designator.
    let b = rest.as_bytes();
    if b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':' {
        if b.len() == 2 || b[2] != b'\\' {
            return Some(WindowsPathViolation::DriveRelative);
        }
        rest = &rest[2..];
    }

    if rest.contains(':') {
        return Some(WindowsPathViolation::AlternateDataStream);
    }

    for segment in rest.split('\\') {
        let base = segment.split('.').next().unwrap_or("");
        if let Some(idx) = base.rfind('~') {
            let digits = &base[idx + 1..];
            if idx >= 1 && !digits.is_empty() && digits.bytes().all(|c| c.is_ascii_digit()) {
                return Some(WindowsPathViolation::ShortName);
            }
        }
    }
    None
}

/// Maximum number of link/reparse hops followed before failing closed (D-17).
pub const MAX_SYMLINK_HOPS: usize = 40;

/// How a reparse tag is treated by the launch-time link walk (D-13/D-17).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReparseKind {
    /// SYMLINK or MOUNT_POINT: follow hop by hop.
    Follow,
    /// Not a name surrogate (AppExecLink, cloud, dedup, WOF): a plain file.
    PlainFile,
    /// Name surrogate that is not SYMLINK/MOUNT_POINT: refuse.
    FailClosed,
}

/// True when the tag has the name-surrogate bit (0x2000_0000) set.
#[must_use]
pub const fn is_name_surrogate_tag(tag: u32) -> bool {
    tag & 0x2000_0000 != 0
}

/// Classify a reparse tag per D-17 (name-surrogate bit only).
///
/// SYMLINK (0xA000000C) and MOUNT_POINT (0xA0000003) are followed. Every other
/// name-surrogate tag (WSL symlink, etc.) fails closed. Non-surrogate tags
/// (AppExecLink 0x8000001B, cloud placeholders, dedup, WOF) are plain files.
#[must_use]
pub const fn classify_reparse_tag(tag: u32) -> ReparseKind {
    const IO_REPARSE_TAG_SYMLINK: u32 = 0xA000_000C;
    const IO_REPARSE_TAG_MOUNT_POINT: u32 = 0xA000_0003;
    if !is_name_surrogate_tag(tag) {
        return ReparseKind::PlainFile;
    }
    if tag == IO_REPARSE_TAG_SYMLINK || tag == IO_REPARSE_TAG_MOUNT_POINT {
        ReparseKind::Follow
    } else {
        ReparseKind::FailClosed
    }
}

/// Collect every link location crossed while resolving `path`, in the order
/// they are encountered (D-13).
///
/// Links are followed hop by hop (std reports every name-surrogate entry as
/// `is_symlink()`, which covers SYMLINK and MOUNT_POINT). More than
/// [`MAX_SYMLINK_HOPS`] hops, a link cycle, or a link whose target cannot be
/// read is an error: the walk never truncates silently. Entries that carry
/// only the reparse attribute (cloud placeholders, dedup, AppExecLink) are
/// plain files and contribute no hop.
///
/// The walk resolves `path` the way the OS does (R3 CR-02): a relative path
/// is made absolute against the current directory, and on Windows `..`/`.`
/// are removed lexically before any component is inspected, as Win32 path
/// parsing does (`C:\a\x\..\b` never touches `x`), including after a relative
/// link target. On other platforms `..` is resolved physically by the walk.
/// `path` must exist: a missing component, or a walk whose end does not
/// canonicalize to the same object as `path`, means the walk diverged from
/// the OS and is an error, never a silent "no more hops".
///
/// # Errors
///
/// Returns [`NonoError::SandboxInit`] on hop-cap exhaustion, unreadable link
/// targets, a missing component, any metadata error, or a walk that diverged
/// from OS resolution.
pub fn collect_link_hops(path: &Path) -> Result<Vec<PathBuf>> {
    Ok(collect_link_hop_spellings(path)?
        .into_iter()
        .map(|(hop, _)| hop)
        .collect())
}

/// Like [`collect_link_hops`], but pairs each hop with the full spelling of
/// `path` through that hop: the path as it was being resolved when the hop
/// was crossed (the hop location followed by the remaining components).
///
/// Every spelling is a name by which the target of `path` is reachable, so a
/// caller asking "is this target reachable at a location inside region R"
/// must judge each spelling, not only the hop location itself (a hop that is
/// a strict ancestor of the target exposes the target below it).
///
/// # Errors
///
/// Same as [`collect_link_hops`].
pub fn collect_link_hop_spellings(path: &Path) -> Result<Vec<(PathBuf, PathBuf)>> {
    collect_link_hops_with(path, &|p: &Path| std::fs::read_link(p))
}

fn collect_link_hops_with(
    path: &Path,
    read_link: &dyn Fn(&Path) -> std::io::Result<PathBuf>,
) -> Result<Vec<(PathBuf, PathBuf)>> {
    use std::path::Component;

    let mut hops: Vec<(PathBuf, PathBuf)> = Vec::new();
    let mut current = os_walk_form(path)?;

    'restart: loop {
        let components: Vec<Component<'_>> = current.components().collect();
        let mut prefix = PathBuf::new();
        for (idx, component) in components.iter().enumerate() {
            match component {
                Component::CurDir => continue,
                other => prefix.push(other.as_os_str()),
            }
            // A bare prefix (verbatim drive such as C: under the verbatim marker) or root cannot be a link, and
            // inspecting a bare verbatim drive prefix fails on Windows
            // ("Incorrect function"); the walk starts at the first real name.
            if matches!(component, Component::Prefix(_) | Component::RootDir) {
                continue;
            }
            // R3 CR-02: every component of an existing path exists. A
            // missing one means the walk diverged from the OS's resolution
            // (or the path vanished); either way the hop list would be
            // incomplete, so refuse instead of returning a truncated list.
            let meta = std::fs::symlink_metadata(&prefix).map_err(|e| {
                NonoError::SandboxInit(format!(
                    "link walk cannot inspect {} while resolving {}: {e}; \
                     refusing rather than skip the remaining link hops",
                    prefix.display(),
                    path.display()
                ))
            })?;
            if !meta.file_type().is_symlink() {
                continue;
            }

            let target = read_link(&prefix).map_err(|e| {
                NonoError::SandboxInit(format!(
                    "cannot read link target of {} (unreadable name surrogate): {e}",
                    prefix.display()
                ))
            })?;
            if hops.len() >= MAX_SYMLINK_HOPS {
                return Err(NonoError::SandboxInit(format!(
                    "more than {MAX_SYMLINK_HOPS} link hops while resolving {} (cycle or hop cap)",
                    path.display()
                )));
            }
            // R3 CR-01: record the hop and its spelling in canonical form,
            // never in the caller's raw spelling (relative, 8.3, case
            // variant, `..`), because callers compare them against
            // canonical deny roots component by component.
            let tail: Vec<&Component<'_>> = components[idx + 1..]
                .iter()
                .filter(|c| !matches!(c, Component::CurDir))
                .collect();
            let location = canonical_entry_location(&prefix, path)?;
            let spelling = canonical_spelling_through(&prefix, &location, &tail, path)?;
            hops.push((location, spelling));

            let mut next = if target.is_absolute() || target.has_root() {
                target
            } else {
                match prefix.parent() {
                    Some(parent) => parent.join(target),
                    None => target,
                }
            };
            for rest in &components[idx + 1..] {
                if !matches!(rest, Component::CurDir) {
                    next.push(rest.as_os_str());
                }
            }
            current = os_walk_form(&next)?;
            continue 'restart;
        }

        // R3 CR-02: the walk must end at the object the OS resolves `path`
        // to. A mismatch means the walk followed a different route (e.g. a
        // link the OS never traverses), so its hop list cannot be trusted.
        let canonical = |p: &Path| {
            p.canonicalize().map_err(|e| {
                NonoError::SandboxInit(format!(
                    "link walk cannot canonicalize {} while resolving {}: {e}",
                    p.display(),
                    path.display()
                ))
            })
        };
        let walked = canonical(&current)?;
        // R4 WR-03: compare with the caller's own spelling, not the walk's
        // start. On Windows the start is the Win32-normalized form
        // ([`os_walk_form`]), which can name a
        // different object than a verbatim input (`\\?\D\lnk.` vs `D\lnk`);
        // judging the walk against its own input could never catch that.
        let resolved = canonical(path)?;
        if !paths_eq(&walked, &resolved) {
            return Err(NonoError::SandboxInit(format!(
                "link walk diverged from OS resolution while resolving {}: walk ended at {}, \
                 the OS resolves {}",
                path.display(),
                walked.display(),
                resolved.display()
            )));
        }
        return Ok(hops);
    }
}

/// `path` in the form the OS resolves it from (R3 CR-02): absolute (relative
/// to the current directory), and on Windows with `.`/`..` removed lexically
/// as Win32 path parsing does (verbatim prefixes are stripped first, since
/// the kernel does not normalize a verbatim path). On other platforms `..` is
/// kept: it is resolved physically, component by component, by the walk.
fn os_walk_form(path: &Path) -> Result<PathBuf> {
    let absolute = std::path::absolute(path).map_err(|e| {
        NonoError::SandboxInit(format!(
            "cannot make {} absolute for the link walk: {e}",
            path.display()
        ))
    })?;
    #[cfg(windows)]
    {
        Ok(normalize_verbatim(&absolute))
    }
    #[cfg(not(windows))]
    {
        Ok(absolute)
    }
}

/// Canonical location of the directory entry `entry` itself, without
/// following it when it is a link (R3 CR-01).
///
/// The walk only reaches a hop after checking that every earlier component
/// is not a link, so the entry's parent chain is link-free: canonicalizing it
/// only normalizes the spelling (`..`, case, 8.3 short names), it never
/// relocates the entry. On Windows the entry is opened as a reparse point
/// and its normalized long-name path is read back, which also fixes the
/// entry's own name (an 8.3 or case-variant link name). Elsewhere the parent
/// is canonicalized and the entry's name kept (names are case-sensitive and
/// have no short form).
fn canonical_entry_location(entry: &Path, walking: &Path) -> Result<PathBuf> {
    let err = |what: &str, e: &dyn std::fmt::Display| {
        NonoError::SandboxInit(format!(
            "link walk cannot {what} {} while resolving {}: {e}",
            entry.display(),
            walking.display()
        ))
    };
    #[cfg(windows)]
    {
        windows_entry_final_path(entry).map_err(|e| err("normalize link location", &e))
    }
    #[cfg(not(windows))]
    {
        let name = entry
            .file_name()
            .ok_or_else(|| err("name link location", &"no final component"))?;
        let parent = entry
            .parent()
            .ok_or_else(|| err("name link location", &"no parent directory"))?;
        let canonical_parent = parent
            .canonicalize()
            .map_err(|e| err("canonicalize the parent of", &e))?;
        Ok(canonical_parent.join(name))
    }
}

/// The spelling of the walked path through the hop at `hop_entry`: the hop's
/// canonical `location` followed by the untraversed `tail`, each tail name in
/// its on-disk form (R3 CR-01).
///
/// On Windows each tail name is read back from the entry it names (opened
/// without following it, intermediate links followed as the OS does), so an
/// 8.3 or case-variant name is replaced by its long on-disk name; the tail
/// has no `..` there (removed lexically by [`os_walk_form`]). Elsewhere the
/// tail is kept as spelled (names have no short form and are
/// case-sensitive), except that a `..` (physical after a link) is resolved
/// physically, as the kernel does (R4 WR-05). Such a spelling need not lie
/// under `location`.
fn canonical_spelling_through(
    hop_entry: &Path,
    location: &Path,
    tail: &[&std::path::Component<'_>],
    walking: &Path,
) -> Result<PathBuf> {
    let mut spelling = location.to_path_buf();
    #[cfg(windows)]
    {
        let mut through = hop_entry.to_path_buf();
        for component in tail {
            through.push(component.as_os_str());
            let on_disk = windows_entry_final_path(&through).map_err(|e| {
                NonoError::SandboxInit(format!(
                    "link walk cannot normalize {} while resolving {}: {e}",
                    through.display(),
                    walking.display()
                ))
            })?;
            let name = on_disk.file_name().ok_or_else(|| {
                NonoError::SandboxInit(format!(
                    "link walk: {} has no final component while resolving {}",
                    on_disk.display(),
                    walking.display()
                ))
            })?;
            spelling.push(name);
        }
    }
    #[cfg(not(windows))]
    {
        // R4 WR-05: a `..` after the link is physical, as the kernel resolves
        // it: the path up to the last `..` is canonicalized (following the
        // link and every later link) and the remaining normal names are
        // appended. The spelling then names where the grant really is, so it
        // can be judged like any other; if it cannot be resolved, the walk
        // errors (the caller refuses).
        let _ = hop_entry;
        let last_parent = tail
            .iter()
            .rposition(|c| matches!(c, std::path::Component::ParentDir));
        let rest = match last_parent {
            Some(i) => {
                let mut physical = location.to_path_buf();
                for component in &tail[..=i] {
                    physical.push(component.as_os_str());
                }
                spelling = physical.canonicalize().map_err(|e| {
                    NonoError::SandboxInit(format!(
                        "link walk cannot resolve {} while resolving {}: {e}",
                        physical.display(),
                        walking.display()
                    ))
                })?;
                &tail[i + 1..]
            }
            None => tail,
        };
        for component in rest {
            spelling.push(component.as_os_str());
        }
    }
    Ok(spelling)
}

/// Normalized (long-name, on-disk case) absolute path of `entry`, opened as
/// a reparse point so a final link component is NOT followed (intermediate
/// links are, as the OS does).
#[cfg(windows)]
fn windows_entry_final_path(entry: &Path) -> std::io::Result<PathBuf> {
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        GetFinalPathNameByHandleW, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
        FILE_NAME_NORMALIZED, VOLUME_NAME_DOS,
    };

    // Access 0 (attributes only), as std's canonicalize opens; BACKUP_SEMANTICS
    // allows directories, OPEN_REPARSE_POINT opens the link itself.
    let file = std::fs::OpenOptions::new()
        .access_mode(0)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(entry)?;
    let mut buf: Vec<u16> = vec![0; 512];
    // The first call reports the needed size if the buffer is too small; a
    // second call with that size succeeds unless the name changed meanwhile.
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn paths_start_with_component_boundary() {
        assert!(paths_start_with(
            Path::new("/home/x/a"),
            Path::new("/home/x")
        ));
        assert!(!paths_start_with(
            Path::new("/homeevil"),
            Path::new("/home")
        ));
        assert!(!paths_start_with(
            Path::new("/home/x"),
            Path::new("/home/x/a")
        ));
    }

    #[test]
    fn paths_eq_reflexive_and_distinct() {
        assert!(paths_eq(Path::new("/a/b"), Path::new("/a/b")));
        assert!(!paths_eq(Path::new("/a/b"), Path::new("/a/c")));
    }

    #[cfg(not(windows))]
    #[test]
    fn paths_start_with_case_sensitive_off_windows() {
        assert!(!paths_start_with(
            Path::new("/Home/X"),
            Path::new("/home/x")
        ));
        assert!(!paths_eq(Path::new("/A"), Path::new("/a")));
    }

    #[cfg(windows)]
    #[test]
    fn paths_start_with_case_variant() {
        assert!(paths_start_with(
            Path::new(r"C:\Users\X\.ssh\id"),
            Path::new(r"c:\users\x\.SSH")
        ));
        assert!(!paths_start_with(
            Path::new(r"C:\Users\X\.sshkeys"),
            Path::new(r"c:\users\x\.SSH")
        ));
        assert!(!paths_start_with(
            Path::new(r"C:\homeevil"),
            Path::new(r"C:\home")
        ));
    }

    #[cfg(windows)]
    #[test]
    fn paths_start_with_verbatim_prefix() {
        assert!(paths_start_with(
            Path::new(r"\\?\C:\Users\X"),
            Path::new(r"C:\users\x")
        ));
        assert!(paths_start_with(
            Path::new(r"C:\Users\X\a"),
            Path::new(r"\\?\c:\users\x")
        ));
    }

    /// WR-03: `..` is resolved lexically as Win32 does, so a `..` spelling
    /// cannot look inside a directory it actually escapes.
    #[cfg(windows)]
    #[test]
    fn paths_start_with_resolves_parent_dir_lexically() {
        let escaped = Path::new(r"C:\work\..\Users\X\.ssh\id_rsa");
        assert!(!paths_start_with(escaped, Path::new(r"C:\work")));
        assert!(paths_start_with(escaped, Path::new(r"C:\Users\X\.ssh")));
        // Never climbs above the root.
        assert!(paths_start_with(
            Path::new(r"C:\..\..\a\b"),
            Path::new(r"C:\a")
        ));
        // Deny spelled with `..` against a canonical grant.
        assert!(paths_start_with(
            Path::new(r"\\?\C:\Users\X\.ssh"),
            Path::new(r"C:\Users\X\tmp\..")
        ));
        assert!(paths_eq(Path::new(r"C:\a\b\..\c"), Path::new(r"c:\A\C")));
    }

    #[cfg(windows)]
    #[test]
    fn paths_start_with_unc_verbatim() {
        assert!(paths_start_with(
            Path::new(r"\\?\UNC\srv\share\a"),
            Path::new(r"\\srv\SHARE")
        ));
        assert!(!paths_start_with(
            Path::new(r"\\?\UNC\srv\share2\a"),
            Path::new(r"\\srv\SHARE")
        ));
    }

    #[cfg(windows)]
    #[test]
    fn paths_eq_spellings() {
        assert!(paths_eq(
            Path::new(r"\\?\C:\Users\X"),
            Path::new(r"c:\USERS\x")
        ));
        assert!(!paths_eq(
            Path::new(r"C:\Users\X\a"),
            Path::new(r"C:\Users\X")
        ));
    }

    #[test]
    fn syntax_violation_ads() {
        assert_eq!(
            windows_path_syntax_violation(r"C:\a\b.txt:hidden"),
            Some(WindowsPathViolation::AlternateDataStream)
        );
    }

    #[test]
    fn syntax_violation_drive_relative() {
        assert_eq!(
            windows_path_syntax_violation("C:foo"),
            Some(WindowsPathViolation::DriveRelative)
        );
        assert_eq!(
            windows_path_syntax_violation("C:"),
            Some(WindowsPathViolation::DriveRelative)
        );
    }

    #[test]
    fn syntax_violation_device_namespace() {
        for raw in [
            r"\\.\pipe\x",
            r"\\?\GLOBALROOT\Device\x",
            r"\??\C:\x",
            r"\\?\Volume{1234}\x",
        ] {
            assert_eq!(
                windows_path_syntax_violation(raw),
                Some(WindowsPathViolation::DeviceNamespace),
                "{raw}"
            );
        }
    }

    #[test]
    fn syntax_violation_short_name() {
        for raw in [r"C:\PROGRA~1\x", r"C:\a\backup~1", r"C:\a\FOO~12.TXT"] {
            assert_eq!(
                windows_path_syntax_violation(raw),
                Some(WindowsPathViolation::ShortName),
                "{raw}"
            );
        }
    }

    #[test]
    fn syntax_violation_accepts_plain_forms() {
        for raw in [
            r"C:\a\b",
            r"\\?\C:\a\b",
            r"\\?\UNC\srv\share\a",
            r"\\srv\share\a",
            r"C:\a\~tilde",
            r"C:\a\x~y",
        ] {
            assert_eq!(windows_path_syntax_violation(raw), None, "{raw}");
        }
    }

    #[test]
    fn existing_path_canonicalizes() {
        let dir = tempfile::tempdir().expect("test setup");
        let canonical = dir.path().canonicalize().expect("test setup");
        assert_eq!(try_canonicalize(dir.path()), canonical);
    }

    #[test]
    fn nonexistent_leaf_uses_ancestor() {
        let dir = tempfile::tempdir().expect("test setup");
        let canonical_dir = dir.path().canonicalize().expect("test setup");
        let nonexistent = dir.path().join("does_not_exist");
        let result = try_canonicalize(&nonexistent);
        assert_eq!(result, canonical_dir.join("does_not_exist"));
    }

    #[test]
    fn nonexistent_nested_uses_deepest_ancestor() {
        let dir = tempfile::tempdir().expect("test setup");
        let canonical_dir = dir.path().canonicalize().expect("test setup");
        let nonexistent = dir.path().join("a").join("b").join("c");
        let result = try_canonicalize(&nonexistent);
        assert_eq!(result, canonical_dir.join("a").join("b").join("c"));
    }

    #[test]
    fn existing_symlink_resolves_through() {
        let dir = tempfile::tempdir().expect("test setup");
        let real_file = dir.path().join("real.txt");
        fs::write(&real_file, "hello").expect("test setup");
        #[cfg(unix)]
        let link = dir.path().join("link.txt");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&real_file, &link).expect("test setup");
        #[cfg(unix)]
        {
            let result = try_canonicalize(&link);
            assert_eq!(result, real_file.canonicalize().expect("test setup"));
        }
    }

    fn remove_link(path: &Path) {
        #[cfg(windows)]
        std::fs::remove_dir(path).expect("remove link");
        #[cfg(not(windows))]
        std::fs::remove_file(path).expect("remove link");
    }

    fn same(a: &[PathBuf], b: &[PathBuf]) -> bool {
        a.len() == b.len() && a.iter().zip(b).all(|(x, y)| paths_eq(x, y))
    }

    /// Build `n` chained dir links: l1 -> real, l_k -> l_(k-1). Returns the head.
    fn make_chain(root: &Path, n: usize) -> (PathBuf, Vec<PathBuf>) {
        use crate::undo::link::fixtures::make_dir_link;
        let real = root.join("real");
        fs::create_dir(&real).expect("test setup");
        let mut prev = real;
        let mut links = Vec::new();
        for k in 1..=n {
            let link = root.join(format!("l{k}"));
            make_dir_link(&link, &prev);
            links.push(link.clone());
            prev = link;
        }
        (prev, links)
    }

    #[test]
    fn classify_reparse_follow_tags() {
        assert_eq!(classify_reparse_tag(0xA000_000C), ReparseKind::Follow);
        assert_eq!(classify_reparse_tag(0xA000_0003), ReparseKind::Follow);
    }

    #[test]
    fn classify_reparse_plain_file_tags() {
        for tag in [
            0x8000_001B_u32,
            0x9000_001A,
            0x9000_6013,
            0x8000_0013,
            0x8000_0017,
        ] {
            assert_eq!(
                classify_reparse_tag(tag),
                ReparseKind::PlainFile,
                "{tag:#x}"
            );
        }
    }

    #[test]
    fn classify_reparse_fail_closed_tags() {
        for tag in [
            0xA000_0019_u32,
            0xA000_001D,
            0xA000_001F,
            0xA000_0022,
            0xA000_0027,
        ] {
            assert_eq!(
                classify_reparse_tag(tag),
                ReparseKind::FailClosed,
                "{tag:#x}"
            );
        }
    }

    #[test]
    fn link_hops_chain_returns_all_hops_in_order() {
        let dir = tempfile::tempdir().expect("test setup");
        let (head, links) = make_chain(dir.path(), 3);
        let hops = collect_link_hops(&head).expect("chain resolves");
        let expected: Vec<PathBuf> = links.iter().rev().cloned().collect();
        assert!(same(&hops, &expected), "{hops:?} vs {expected:?}");
    }

    #[test]
    fn link_hop_spellings_pair_each_hop_with_the_path_through_it() {
        let dir = tempfile::tempdir().expect("test setup");
        let (head, links) = make_chain(dir.path(), 2);
        fs::create_dir_all(dir.path().join("real").join("sub").join("x")).expect("test setup");
        let target = head.join("sub").join("x");
        let pairs = collect_link_hop_spellings(&target).expect("chain resolves");
        let hops: Vec<PathBuf> = pairs.iter().map(|(h, _)| h.clone()).collect();
        let expected: Vec<PathBuf> = links.iter().rev().cloned().collect();
        assert!(same(&hops, &expected), "{hops:?} vs {expected:?}");
        for (hop, spelling) in &pairs {
            // R3 WR-02: the spelling is EXACTLY the canonical hop followed by
            // the untraversed tail (a prefix check also holds for a broken
            // spelling), and the hop is the canonical location of the link.
            assert_eq!(spelling, &hop.join("sub").join("x"));
            assert_eq!(hop, &canonical_link(hop));
        }
        // The first spelling is the input itself, in canonical form.
        assert_eq!(pairs[0].1, canonical_link(&links[1]).join("sub").join("x"));
        assert_eq!(collect_link_hops(&target).expect("ok"), hops);
    }

    /// Canonical location of a link entry: canonical parent + its name.
    fn canonical_link(link: &Path) -> PathBuf {
        let parent = link
            .parent()
            .expect("parent")
            .canonicalize()
            .expect("parent");
        parent.join(link.file_name().expect("name"))
    }

    /// R3 CR-01: hops and spellings are canonical however the input is
    /// spelled. A case-variant spelling (ASCII and non-ASCII) and, where the
    /// volume generates them, an 8.3 short-name spelling all yield exactly
    /// the hop and spelling of the canonical input, so a component-wise
    /// comparison against a canonical deny root cannot miss them.
    #[cfg(windows)]
    #[test]
    fn link_hops_are_canonical_for_case_and_short_name_spellings() {
        use crate::undo::link::fixtures::make_dir_link;
        let dir = tempfile::tempdir().expect("test setup");
        let region = dir.path().join("ProjectLongName\u{d6}rt");
        let target = dir.path().join("other").join("app");
        fs::create_dir_all(&region).expect("test setup");
        fs::create_dir_all(target.join("sub")).expect("test setup");
        let link = region.join("AppLinkLongName");
        make_dir_link(&link, &target);
        let canonical_hop = canonical_link(&link);
        let expected = collect_link_hop_spellings(&link.join("sub")).expect("canonical");
        assert_eq!(expected.len(), 1);
        assert_eq!(expected[0].0, canonical_hop);
        assert_eq!(expected[0].1, canonical_hop.join("sub"));

        // Case variants: ASCII upper case, and non-ASCII lower case (Ö -> ö)
        // that `eq_ignore_ascii_case` does not fold.
        let lower = dir
            .path()
            .join("projectlongname\u{f6}rt")
            .join("applinklongname")
            .join("SUB");
        let upper = PathBuf::from(link.join("sub").to_string_lossy().to_uppercase());
        let mut spellings = vec![lower, upper];
        // Only a spelling whose region AND link names are short exercises
        // the class (an ancestor's short name alone would not).
        let short = short_path(&link.join("sub")).filter(|s| {
            let text = s.to_string_lossy().to_lowercase();
            !text.contains("projectlongname") && !text.contains("applinklongname")
        });
        match short {
            Some(short) => spellings.push(short),
            None => eprintln!(
                "SKIP 8.3 spelling: the volume did not generate a short name for {}",
                link.display()
            ),
        }
        for spelling in spellings {
            let pairs = collect_link_hop_spellings(&spelling).expect("walk");
            assert_eq!(pairs, expected, "{spelling:?}");
        }
    }

    /// The 8.3 short form of `path`, or `None` if the volume does not
    /// generate one (8.3 creation disabled).
    #[cfg(windows)]
    fn short_path(path: &Path) -> Option<PathBuf> {
        use std::ffi::OsString;
        use std::os::windows::ffi::{OsStrExt, OsStringExt};
        use windows_sys::Win32::Storage::FileSystem::GetShortPathNameW;
        let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
        let mut buf = vec![0u16; 1024];
        // SAFETY: `wide` is NUL-terminated, `buf` holds `buf.len()` u16s.
        let n = unsafe { GetShortPathNameW(wide.as_ptr(), buf.as_mut_ptr(), 1024) };
        let n = usize::try_from(n).ok()?;
        if n == 0 || n >= buf.len() {
            return None;
        }
        buf.truncate(n);
        let short = PathBuf::from(OsString::from_wide(&buf));
        let has_short_segment = short
            .components()
            .any(|c| c.as_os_str().to_string_lossy().contains('~'));
        has_short_segment.then_some(short)
    }

    #[test]
    fn link_hops_non_link_is_empty() {
        let dir = tempfile::tempdir().expect("test setup");
        fs::create_dir_all(dir.path().join("plain").join("dir")).expect("test setup");
        let hops = collect_link_hops(&dir.path().join("plain").join("dir")).expect("ok");
        assert!(hops.is_empty());
        let hops = collect_link_hops(dir.path()).expect("ok");
        assert!(hops.is_empty());
    }

    /// R3 CR-02: a missing component is never "no more hops". The callers
    /// walk paths that were just canonicalized, so a missing component means
    /// the walk diverged from the OS (or the path vanished): refuse.
    #[test]
    fn link_hops_missing_component_fails_closed() {
        let dir = tempfile::tempdir().expect("test setup");
        let err = collect_link_hops(&dir.path().join("nothing").join("here"))
            .expect_err("a missing component must fail closed");
        assert!(err.to_string().contains("link walk"), "{err}");
        // Missing tail behind a real hop: the hop alone is not returned.
        let (head, _) = make_chain(dir.path(), 1);
        collect_link_hops(&head.join("missing").join("x"))
            .expect_err("a missing tail behind a hop must fail closed");
    }

    /// R4 WR-03 (Windows): in verbatim form `lnk.` and `lnk` are distinct
    /// names, but the walk's Win32 form drops the trailing dot. With `lnk.`
    /// a junction and `lnk` a plain directory, the walk inspects the plain
    /// directory and sees no hop; it must compare its end with where the
    /// caller's own spelling resolves (through the junction) and refuse.
    #[cfg(windows)]
    #[test]
    fn link_hops_verbatim_trailing_dot_divergence_fails_closed() {
        use crate::undo::link::fixtures::make_dir_link;
        let dir = tempfile::tempdir().expect("test setup");
        let root = dir.path().canonicalize().expect("test setup");
        let root = normalize_verbatim(&root);
        let target = root.join("target");
        fs::create_dir(&target).expect("test setup");
        make_dir_link(&root.join("junction"), &target);
        let verbatim = |name: &str| PathBuf::from(format!(r"\\?\{}\{name}", root.display()));
        fs::rename(verbatim("junction"), verbatim("lnk.")).expect("rename to trailing dot");
        fs::create_dir(root.join("lnk")).expect("test setup");
        let grant = verbatim("lnk.");
        assert!(
            paths_eq(&grant.canonicalize().expect("test setup"), &target),
            "fixture: the verbatim name must resolve through the junction"
        );
        let err = collect_link_hops(&grant).expect_err("divergence must refuse");
        assert!(err.to_string().contains("diverged"), "{err}");
    }

    /// R3 CR-02: a walk that ends somewhere other than where the OS resolves
    /// the path refuses (here a link target is misreported).
    #[test]
    fn link_hops_walk_diverging_from_os_fails_closed() {
        let dir = tempfile::tempdir().expect("test setup");
        let (head, _) = make_chain(dir.path(), 1);
        let elsewhere = dir.path().join("elsewhere");
        fs::create_dir(&elsewhere).expect("test setup");
        let lying = move |_: &Path| -> std::io::Result<PathBuf> { Ok(elsewhere.clone()) };
        let err = collect_link_hops_with(&head, &lying).expect_err("divergence must refuse");
        assert!(err.to_string().contains("diverged"), "{err}");
    }

    /// R3 CR-02 (Windows): Win32 removes `x\..` lexically, so
    /// `outside\x\..\lj` opens `outside\lj` and never traverses the junction
    /// `x`. The walk must agree: no spurious hop at `x`, and the real chain
    /// `outside\lj -> proj\l2 -> other\app` is fully recorded.
    #[cfg(windows)]
    #[test]
    fn link_hops_follow_win32_lexical_parent_dir_removal() {
        use crate::undo::link::fixtures::make_dir_link;
        let dir = tempfile::tempdir().expect("test setup");
        let root = dir.path();
        let deep = root.join("elsewhere").join("deep");
        let app = root.join("other").join("app");
        let proj = root.join("proj");
        let outside = root.join("outside");
        for d in [&deep, &app, &proj, &outside] {
            fs::create_dir_all(d).expect("test setup");
        }
        make_dir_link(&outside.join("x"), &deep);
        make_dir_link(&proj.join("l2"), &app);
        make_dir_link(&outside.join("lj"), &proj.join("l2"));
        let grant = outside.join("x").join("..").join("lj");
        let hops = collect_link_hops(&grant).expect("walk agrees with Win32");
        assert!(
            !hops.iter().any(|h| paths_eq(h, &outside.join("x"))),
            "spurious hop at x: {hops:?}"
        );
        assert!(
            hops.iter().any(|h| paths_eq(h, &outside.join("lj"))),
            "{hops:?}"
        );
        assert!(
            hops.iter().any(|h| paths_eq(h, &proj.join("l2"))),
            "{hops:?}"
        );
    }

    /// R3 CR-02 (Unix): `..` after a symlink is physical, so the walk keeps
    /// it and resolves it component by component, ending where the OS does.
    #[cfg(unix)]
    #[test]
    fn link_hops_resolve_parent_dir_physically_on_unix() {
        let dir = tempfile::tempdir().expect("test setup");
        let root = dir.path();
        let deep = root.join("b").join("deep");
        fs::create_dir_all(&deep).expect("test setup");
        fs::create_dir_all(root.join("b").join("t")).expect("test setup");
        fs::create_dir_all(root.join("a")).expect("test setup");
        std::os::unix::fs::symlink(&deep, root.join("a").join("l")).expect("test setup");
        // a/l/.. is b (physical), so a/l/../t is b/t.
        let grant = root.join("a").join("l").join("..").join("t");
        let hops = collect_link_hop_spellings(&grant).expect("physical walk agrees with the OS");
        assert_eq!(hops.len(), 1, "{hops:?}");
        // R4 WR-05: the spelling through the hop is the physical path (b/t),
        // not `a/l/../t`, so it can be judged without refusing.
        let physical = root.join("b").join("t").canonicalize().expect("test setup");
        assert_eq!(hops[0].1, physical, "{hops:?}");
    }

    #[test]
    fn link_hops_canonical_path_prefix_is_not_inspected() {
        // On Windows a canonical path starts with a verbatim drive prefix whose
        // bare form cannot be stat'ed; the walk must still succeed.
        let dir = tempfile::tempdir().expect("test setup");
        let canonical = dir.path().canonicalize().expect("canonicalize");
        let hops = collect_link_hops(&canonical).expect("canonical path walks");
        assert!(hops.is_empty());
    }

    #[test]
    fn link_hops_cap_accepts_40() {
        let dir = tempfile::tempdir().expect("test setup");
        let (head, _) = make_chain(dir.path(), MAX_SYMLINK_HOPS);
        let hops = collect_link_hops(&head).expect("40 hops are accepted");
        assert_eq!(hops.len(), MAX_SYMLINK_HOPS);
    }

    #[test]
    fn link_hops_cap_rejects_41() {
        let dir = tempfile::tempdir().expect("test setup");
        let (head, _) = make_chain(dir.path(), MAX_SYMLINK_HOPS + 1);
        let err = collect_link_hops(&head).expect_err("41 hops must fail closed");
        assert!(err.to_string().contains("40"), "got: {err}");
    }

    #[test]
    fn link_hops_cycle_fails_closed() {
        use crate::undo::link::fixtures::make_dir_link;
        let dir = tempfile::tempdir().expect("test setup");
        let real = dir.path().join("real");
        fs::create_dir(&real).expect("test setup");
        let a = dir.path().join("a");
        let b = dir.path().join("b");
        make_dir_link(&a, &real);
        make_dir_link(&b, &a);
        remove_link(&a);
        make_dir_link(&a, &b);
        assert!(collect_link_hops(&a).is_err());
    }

    #[test]
    fn link_hops_unreadable_surrogate_fails_closed() {
        let dir = tempfile::tempdir().expect("test setup");
        let (head, _) = make_chain(dir.path(), 1);
        let failing = |_: &Path| -> std::io::Result<PathBuf> {
            Err(std::io::Error::other("unreadable surrogate"))
        };
        assert!(collect_link_hops_with(&head, &failing).is_err());
    }
}
