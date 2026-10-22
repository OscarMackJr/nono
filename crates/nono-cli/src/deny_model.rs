//! The deny data model: literal deny paths plus glob-root rules (WPATH-01, D-22).
//!
//! This file is deliberately lean (std, `nono` and `globset` only, no `crate::`
//! imports) so the `nono-agentd` binary can `#[path]`-include it.
//!
//! A glob deny entry is a launch-time safety assertion (D-11): the matches
//! that exist at launch become literal deny paths, and the entry's literal
//! non-wildcard prefix is recorded as a distinct [`GlobDenyRoot`] so later
//! checks can reason about files created after expansion. The root is never
//! pushed into the literal path list (that would make the whole prefix
//! directory look denied).

use globset::{GlobBuilder, GlobMatcher};
use nono::{CapabilitySet, NonoError, Result};
use std::path::{Component, Path, PathBuf};

/// A glob deny rule: the original (expanded, absolute) pattern and the
/// canonical literal prefix directory it is rooted at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GlobDenyRoot {
    /// The absolute pattern, after `~`/`$HOME`/`$TMPDIR` expansion.
    pub pattern: String,
    /// Canonical form of the pattern's literal prefix directory.
    pub root: PathBuf,
    /// For a rule derived from a directory link found under another glob
    /// root (R3 CR-04): the link's location. The rule then covers the link's
    /// canonical target with the rest of the pattern, because a path under
    /// the target is reachable at a matching name through the link.
    pub via_link: Option<PathBuf>,
}

/// Why a link-derived deny exists (R4 IN-03): the primary glob root it was
/// derived from and every directory link followed to reach it, outermost
/// first. A bypass of a path at or above any of them lifts the derived deny.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkProvenance {
    /// Canonical root of the glob entry the derivation started from.
    pub primary_root: PathBuf,
    /// Link locations followed, outermost first (never empty).
    pub links: Vec<PathBuf>,
}

impl LinkProvenance {
    fn lifted_by(&self, bypassed: &[&Path]) -> bool {
        bypassed.iter().any(|b| {
            nono::paths_start_with(&self.primary_root, b)
                || self.links.iter().any(|l| nono::paths_start_with(l, b))
        })
    }
}

/// Literal deny paths plus glob-root rules.
#[derive(Debug, Clone, Default)]
pub struct DenySet {
    paths: Vec<PathBuf>,
    glob_roots: Vec<GlobDenyRoot>,
    /// Every push of a link-derived glob root, with its provenance.
    derived_roots: Vec<(GlobDenyRoot, LinkProvenance)>,
    /// Every literal path pushed by a link derivation (one entry per push).
    derived_literals: Vec<(PathBuf, LinkProvenance)>,
}

impl DenySet {
    /// Build a set from its literal paths and glob roots.
    #[must_use]
    pub fn from_parts(paths: Vec<PathBuf>, glob_roots: Vec<GlobDenyRoot>) -> Self {
        Self {
            paths,
            glob_roots,
            ..Self::default()
        }
    }

    /// Literal deny paths (the view serialized to sandbox state and `why`).
    #[must_use]
    pub fn paths(&self) -> &[PathBuf] {
        &self.paths
    }

    /// Mutable access to the literal deny path list.
    pub fn paths_mut(&mut self) -> &mut Vec<PathBuf> {
        &mut self.paths
    }

    /// Glob-root rules.
    #[must_use]
    pub fn glob_roots(&self) -> &[GlobDenyRoot] {
        &self.glob_roots
    }

    /// Record a glob-root rule (never added to the literal paths).
    pub fn push_glob_root(&mut self, root: GlobDenyRoot) {
        if !self.glob_roots.contains(&root) {
            self.glob_roots.push(root);
        }
    }

    /// True when there are neither literal paths nor glob roots.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.paths.is_empty() && self.glob_roots.is_empty()
    }

    /// Consume the set, returning only the literal path view.
    #[must_use]
    pub fn into_paths(self) -> Vec<PathBuf> {
        self.paths
    }

    /// Keep only the literal paths for which `keep` returns true.
    pub fn retain_paths<F: FnMut(&PathBuf) -> bool>(&mut self, keep: F) {
        self.paths.retain(keep);
    }

    /// Keep only the glob roots for which `keep` returns true.
    pub fn retain_glob_roots<F: FnMut(&GlobDenyRoot) -> bool>(&mut self, keep: F) {
        self.glob_roots.retain(keep);
    }

    /// Record a glob root derived through a link (R3 CR-04) with its
    /// provenance (R4 IN-03).
    pub fn push_derived_glob_root(&mut self, root: GlobDenyRoot, provenance: LinkProvenance) {
        self.push_glob_root(root.clone());
        self.derived_roots.push((root, provenance));
    }

    /// Record every literal path pushed since `from_len` as link-derived
    /// (R4 IN-03).
    pub fn record_derived_literals(&mut self, from_len: usize, provenance: &LinkProvenance) {
        for path in self.paths.iter().skip(from_len) {
            self.derived_literals
                .push((path.clone(), provenance.clone()));
        }
    }

    /// R4 IN-03: lift the link-derived denies a bypass of `bypassed` covers,
    /// i.e. those whose primary root or any followed link lies at or under
    /// a bypassed path. A derived glob root is removed only when every push
    /// of it is lifted; a derived literal loses only its own occurrence, so
    /// the same path denied by another source (an explicit entry, a
    /// derivation not lifted) stays denied.
    ///
    /// With `lift_literals` false (macOS: the derived literals already have
    /// Seatbelt deny rules, which a bypass does not retract) literals are
    /// kept; the lifted-but-kept paths are returned so the caller can say
    /// so.
    pub fn lift_link_derived(&mut self, bypassed: &[&Path], lift_literals: bool) -> Vec<PathBuf> {
        let derived_roots = &self.derived_roots;
        self.glob_roots.retain(|g| {
            let mut sources = derived_roots.iter().filter(|(r, _)| r == g).peekable();
            sources.peek().is_none() || !sources.all(|(_, p)| p.lifted_by(bypassed))
        });
        self.derived_roots.retain(|(_, p)| !p.lifted_by(bypassed));

        let mut kept = Vec::new();
        let mut remaining = Vec::new();
        for (path, provenance) in std::mem::take(&mut self.derived_literals) {
            if !provenance.lifted_by(bypassed) {
                remaining.push((path, provenance));
            } else if !lift_literals {
                if self.paths.contains(&path) && !kept.contains(&path) {
                    kept.push(path.clone());
                }
                remaining.push((path, provenance));
            } else if let Some(i) = self.paths.iter().position(|p| *p == path) {
                self.paths.remove(i);
            }
        }
        self.derived_literals = remaining;
        kept
    }
}

/// Glob syntax a deny entry may not use: only `*` and `**` are wildcards
/// (D-11). Shared by every deny-entry gate (CLI groups/profile/manifest and
/// the daemon resolver) so their character sets cannot drift (R2 IN-04).
pub const DENY_REJECTED_META: [char; 5] = ['?', '[', ']', '{', '}'];

/// Every glob character: `*` plus [`DENY_REJECTED_META`].
pub const GLOB_META: [char; 6] = ['*', '?', '[', ']', '{', '}'];

/// Strip a `\\?\` (or `//?/`) verbatim prefix, whose `?` is not a wildcard.
#[must_use]
pub fn strip_verbatim_text(raw: &str) -> &str {
    raw.strip_prefix(r"\\?\")
        .or_else(|| raw.strip_prefix("//?/"))
        .unwrap_or(raw)
}

/// True when a raw deny entry uses glob syntax other than `*` / `**`
/// (a verbatim prefix is ignored).
#[must_use]
pub fn deny_body_has_rejected_meta(raw: &str) -> bool {
    strip_verbatim_text(raw).contains(DENY_REJECTED_META)
}

/// True when a raw entry contains any glob character, `*` included (a
/// verbatim prefix is ignored).
#[must_use]
pub fn body_has_glob_meta(raw: &str) -> bool {
    strip_verbatim_text(raw).contains(GLOB_META)
}

/// True when `c` is a path separator for glob purposes.
fn is_sep(c: char, windows: bool) -> bool {
    c == '/' || (windows && c == '\\')
}

/// Split an absolute pattern into `(literal prefix including its trailing
/// separator, remainder)` at the last separator before the first `*`.
///
/// Returns `None` when there is no `*` or no separator precedes it.
#[must_use]
pub fn split_literal_prefix(pattern: &str, windows: bool) -> Option<(&str, &str)> {
    let star = pattern.find('*')?;
    let idx = pattern[..star]
        .char_indices()
        .rev()
        .find(|(_, c)| is_sep(*c, windows))
        .map(|(i, _)| i)?;
    // Separators are single-byte ASCII.
    Some((&pattern[..=idx], &pattern[idx + 1..]))
}

/// Compile the wildcard remainder of a glob deny pattern.
///
/// Only `*` and `**` are wildcards. `*` never crosses a separator. On Windows
/// matching is case-insensitive and `\` is normalized to `/`.
///
/// # Errors
/// Returns an error if the pattern uses `? [ ] { }` or fails to compile.
pub fn compile_remainder(remainder: &str, windows: bool) -> Result<GlobMatcher> {
    if remainder.contains(['?', '[', ']', '{', '}']) {
        return Err(NonoError::ConfigParse(format!(
            "glob deny pattern {remainder:?}: only '*' and '**' are supported wildcards"
        )));
    }
    let normalized = if windows {
        remainder.replace('\\', "/")
    } else {
        remainder.to_string()
    };
    let glob = GlobBuilder::new(&normalized)
        .literal_separator(true)
        .case_insensitive(windows)
        .backslash_escape(false)
        .build()
        .map_err(|e| NonoError::ConfigParse(format!("glob deny pattern {remainder:?}: {e}")))?;
    Ok(glob.compile_matcher())
}

/// True when `path` has a `.` or `..` component (R3 CR-03).
///
/// Such a spelling cannot be judged lexically: the glob matcher counts
/// normal components to find the path relative to a root, and on Unix a
/// `..` after a link is resolved physically, so no lexical reading is
/// correct. Every glob predicate treats such a candidate as matching (fail
/// closed), and `validate_deny_overlaps` refuses such a hop spelling outright.
#[must_use]
pub fn has_dot_components(path: &Path) -> bool {
    path.components()
        .any(|c| matches!(c, Component::ParentDir | Component::CurDir))
}

/// True when `path` is a Windows UNC or device-namespace form rather than a
/// local drive path (R4 CR-01): `\\server\share`, `\\?\UNC\...`, `\\.\...`,
/// or a non-drive verbatim form such as `\\?\GLOBALROOT\...` or
/// `\\?\Volume{...}\...`.
///
/// Such a form can alias a local object (`\\localhost\C$\...`) while sharing
/// no components with the local spelling every deny root uses, so no
/// path comparison can relate the two. Only `C:\` and `\\?\C:\` count as
/// local. Classified on parsed path prefixes, never on text; on non-Windows
/// targets paths have no prefix and this is always false.
#[must_use]
pub fn is_unc_or_device_form(path: &Path) -> bool {
    use std::path::Prefix;
    match path.components().next() {
        Some(Component::Prefix(p)) => {
            !matches!(p.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_))
        }
        _ => false,
    }
}

/// Number of normal (non prefix, non root) components in `path`.
fn normal_component_count(path: &Path) -> usize {
    path.components()
        .filter(|c| matches!(c, Component::Normal(_)))
        .count()
}

/// The `/`-joined normal components of `candidate` after skipping the first
/// `skip` of them, or `None` if the result would be empty or non-UTF-8.
#[must_use]
pub fn relative_after(candidate: &Path, skip: usize) -> Option<String> {
    let mut parts = Vec::new();
    for comp in candidate
        .components()
        .filter(|c| matches!(c, Component::Normal(_)))
        .skip(skip)
    {
        parts.push(comp.as_os_str().to_str()?.to_string());
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("/"))
    }
}

impl GlobDenyRoot {
    /// Whether `candidate` is covered by this glob rule.
    ///
    /// Uses the same matcher and separator/case normalization as the launch
    /// expansion walk. The candidate may be spelled under either the
    /// canonical root or the pattern's original literal prefix.
    #[must_use]
    pub fn matches(&self, candidate: &Path) -> bool {
        self.matches_with(candidate, cfg!(target_os = "windows"))
    }

    /// [`Self::matches`] with an explicit platform flag (testable anywhere).
    ///
    /// Fails closed (WR-07): an unparseable or uncompilable pattern matches
    /// every candidate, and so does a candidate under the root whose relative
    /// part is not valid UTF-8 (the matcher cannot evaluate it), and so does
    /// a candidate with a `.`/`..` component (R3 CR-03,
    /// [`has_dot_components`]). A base spelled with `.`/`..` (the pattern's
    /// original prefix) is skipped: its normal-component count does not give
    /// the candidate's path relative to it; the canonical root (dot-free)
    /// still covers every canonical candidate.
    #[must_use]
    pub fn matches_with(&self, candidate: &Path, windows: bool) -> bool {
        if has_dot_components(candidate) {
            return true;
        }
        let Some((prefix, remainder)) = split_literal_prefix(&self.pattern, windows) else {
            return true;
        };
        let Ok(matcher) = compile_remainder(remainder, windows) else {
            return true;
        };
        let original = if cfg!(target_os = "windows") {
            PathBuf::from(prefix.replace('/', "\\"))
        } else {
            PathBuf::from(prefix)
        };
        for base in [self.root.as_path(), original.as_path()] {
            if has_dot_components(base) {
                continue;
            }
            if nono::paths_start_with(candidate, base) {
                let skip = normal_component_count(base);
                let non_utf8 = candidate
                    .components()
                    .filter(|c| matches!(c, Component::Normal(_)))
                    .skip(skip)
                    .any(|c| c.as_os_str().to_str().is_none());
                if non_utf8 {
                    return true;
                }
                if let Some(rel) = relative_after(candidate, skip) {
                    if matcher.is_match(&rel) {
                        return true;
                    }
                }
            }
        }
        false
    }

    /// Whether a DIRECTORY grant at `dir` could expose a path matching this
    /// glob, now or after files are created mid-session (D-10, CR-02).
    #[must_use]
    pub fn may_match_under_dir(&self, dir: &Path) -> bool {
        self.may_match_under_dir_with(dir, cfg!(target_os = "windows"))
    }

    /// [`Self::may_match_under_dir`] with an explicit platform flag.
    ///
    /// Conservative: a directory at or above the root always refuses; a
    /// directory strictly inside the root refuses unless no path under it can
    /// match. That is provable only when the pattern has no `**` and either
    /// has fewer segments below the root than the directory's depth (every
    /// descendant is deeper than any match), or exactly as many and the
    /// directory itself does not match (every descendant is one level too
    /// deep). An unparseable pattern refuses (fail closed), and so does a
    /// directory spelled with `.`/`..` (R3 CR-03, [`has_dot_components`]).
    #[must_use]
    pub fn may_match_under_dir_with(&self, dir: &Path, windows: bool) -> bool {
        if has_dot_components(dir) || has_dot_components(&self.root) {
            return true;
        }
        if nono::paths_start_with(&self.root, dir) {
            return true;
        }
        if !nono::paths_start_with(dir, &self.root) {
            return false;
        }
        let Some((_, remainder)) = split_literal_prefix(&self.pattern, windows) else {
            return true;
        };
        if remainder.contains("**") {
            return true;
        }
        let depth = normal_component_count(dir).saturating_sub(normal_component_count(&self.root));
        let segments = remainder
            .split(|c| is_sep(c, windows))
            .filter(|s| !s.is_empty())
            .count();
        match segments.cmp(&depth) {
            std::cmp::Ordering::Greater => true,
            std::cmp::Ordering::Equal => self.matches_with(dir, windows),
            std::cmp::Ordering::Less => false,
        }
    }
}

/// The ONE grant-overlaps-deny predicate (D-08), shared by the refuse path
/// (`validate_deny_overlaps`, Linux/Windows) and the report path
/// (`find_denied_user_grants`, macOS).
///
/// A directory grant overlaps in BOTH directions: when the deny lies at or
/// under it (equality included, F-6), and when the grant itself lies inside
/// the denied path (a subtree of a denied directory is still denied). A file
/// grant overlaps when it lies at or under the deny (equality included,
/// D-05/D-22). Comparison is component-wise and Windows-aware via
/// [`nono::paths_start_with`].
///
/// This is the single classification rule for "does a grant overlap a
/// deny"; `query_ext::grant_target_overlaps_deny` delegates here.
#[must_use]
pub fn grant_overlaps_deny(grant: &Path, grant_is_file: bool, deny: &Path) -> bool {
    if grant_is_file {
        nono::paths_start_with(grant, deny)
    } else {
        // Deny at/under the allowed dir, OR the allowed dir at/under the deny.
        nono::paths_start_with(deny, grant) || nono::paths_start_with(grant, deny)
    }
}

/// Whether glob deny rule `glob` covers a grant reachable at `spelling`
/// (R2 WR-01): the ONE glob classification rule for every location a grant
/// is reachable at, the resolved path and each link-hop spelling alike.
///
/// - A file grant is covered when its spelling matches the glob.
/// - A directory grant is covered when a path under its spelling could match
///   now or after mid-session creation ([`GlobDenyRoot::may_match_under_dir`]).
/// - A link hop (`is_hop`, `loc` the link location) is additionally covered
///   when the link name itself matches (the literal rule treats a hop at a
///   deny as covered, D-13).
#[must_use]
pub fn glob_covers_grant(
    glob: &GlobDenyRoot,
    grant_is_file: bool,
    loc: &Path,
    is_hop: bool,
    spelling: &Path,
) -> bool {
    if is_hop && glob.matches(loc) {
        return true;
    }
    if grant_is_file {
        glob.matches(spelling)
    } else {
        glob.may_match_under_dir(spelling)
    }
}

/// Max conflicts printed before folding the rest into "... and N more".
const PREVIEW_LIMIT: usize = 5;

/// Assert that no grant sits under a deny (or covers one) on platforms that
/// cannot express deny-within-allow: Linux (Landlock is allow-list only) and
/// Windows (no deny ACEs; the backend cannot carve a child out of an allow).
///
/// Refusing to start is the enforcement: nono does not start with a deny it
/// cannot apply. On macOS this returns `Ok` (Seatbelt enforces natively).
///
/// Covers literal deny paths, file grants, grants equal to a deny, every
/// link hop of each grant (D-13, a hop-collection error refuses), and glob
/// deny roots (D-10, a launch-time assertion per D-11): an allowed directory
/// containing a glob's root refuses, a file grant matching the glob refuses,
/// and an allowed directory inside the root refuses whenever a file created
/// beneath it mid-session could match (see
/// [`GlobDenyRoot::may_match_under_dir`]). The glob rules apply at every
/// location a grant is reachable at: the grant spelled through each link hop
/// is judged exactly like the resolved grant ([`glob_covers_grant`]).
///
/// **Must be called after all paths are finalized** (groups + profile + CLI overrides + CWD).
///
/// # Errors
/// Returns `NonoError::SandboxInit` listing the conflicts, or the error from
/// link-hop collection.
pub fn validate_deny_overlaps(deny: &DenySet, caps: &CapabilitySet) -> Result<()> {
    if !cfg!(any(target_os = "linux", target_os = "windows")) || deny.is_empty() {
        return Ok(());
    }

    let mut fatal_conflicts = Vec::new();

    for cap in caps.fs_capabilities() {
        // Every location through which this grant is reachable: the resolved
        // path plus each link hop of the original spelling (D-13).
        //
        // Each entry is `(location, hop, spelling)`: for the resolved path the
        // spelling is the location itself; for a hop it is the full path of
        // the grant spelled through that hop (the grant is reachable there).
        //
        // R3 CR-01: the walk resolves `cap.original` as the OS does now
        // (a relative spelling against the current directory). It must land
        // on the object the grant was minted for, or its hops describe some
        // other path (e.g. the current directory changed since the grant was
        // created): refuse rather than judge the wrong hops.
        let now = cap.original.canonicalize().map_err(|e| {
            NonoError::SandboxInit(format!(
                "grant '{}' cannot be re-resolved for the deny check: {e}",
                cap.original.display()
            ))
        })?;
        if !nono::paths_eq(&now, &cap.resolved) {
            return Err(NonoError::SandboxInit(format!(
                "grant '{}' now resolves to '{}', not '{}' as when it was granted; \
                 refusing to judge its link hops",
                cap.original.display(),
                now.display(),
                cap.resolved.display()
            )));
        }
        // R4 CR-01: a grant that resolves to a UNC or device form (e.g. the
        // loopback share `\\localhost\C$\proj`) can be a local object under
        // another name; no deny root shares its components, so it cannot be
        // judged. Refuse it under any deny, judged on the resolved form.
        if is_unc_or_device_form(&cap.resolved) {
            fatal_conflicts.push(unc_grant_conflict(cap, &cap.resolved, None));
            continue;
        }
        let mut locations: Vec<(PathBuf, Option<PathBuf>, PathBuf)> =
            vec![(cap.resolved.clone(), None, cap.resolved.clone())];
        for (hop, spelling) in nono::path::collect_link_hop_spellings(&cap.original)? {
            // R4 CR-01: the same for every location the grant is reachable
            // at (a link in the grant's spelling whose target, or a later
            // hop, is on a UNC or device path).
            if is_unc_or_device_form(&hop) || is_unc_or_device_form(&spelling) {
                fatal_conflicts.push(unc_grant_conflict(cap, &spelling, Some(&hop)));
                continue;
            }
            // R3 CR-03 / R4 WR-05: hop locations and spellings are
            // canonical (on Unix a `..` after a link is resolved physically
            // by the walk), so a dotted one is never expected here. If one
            // still appears it cannot be judged, so it refuses under every
            // deny, literal and glob alike (fail closed).
            if has_dot_components(&hop) || has_dot_components(&spelling) {
                fatal_conflicts.push(format!(
                    "allowed '{}' is spelled through link '{}' with a '.' or '..' after the link \
                     ('{}'); it cannot be judged against the deny rules, spell the grant without \
                     '..' (source: {})",
                    cap.original.display(),
                    hop.display(),
                    spelling.display(),
                    cap.source,
                ));
                continue;
            }
            locations.push((hop.clone(), Some(hop), spelling));
        }

        for (loc, via, spelling) in &locations {
            // A file grant, or a link hop of any grant, is a single location:
            // it conflicts when it lies at or under a deny. (A hop that is an
            // ancestor of a deny is already caught by the resolved target.)
            let point_like = cap.is_file || via.is_some();
            let via_note = via
                .as_ref()
                .map(|h| format!(" via link '{}'", h.display()))
                .unwrap_or_default();

            for deny_path in deny.paths() {
                if !grant_overlaps_deny(loc, point_like, deny_path) {
                    continue;
                }
                // No source-based exemption here (CR-03): a non-user file
                // grant exactly equal to a deny must already have been dropped
                // by `remove_exact_file_caps_for_paths` (finalize_caps, and the
                // `enforce_deny_within_allow` mint on every revalidate path).
                // If one is still present, it refuses.
                if point_like {
                    fatal_conflicts.push(format!(
                        "deny '{}' covers granted path '{}'{} (source: {})",
                        deny_path.display(),
                        loc.display(),
                        via_note,
                        cap.source,
                    ));
                } else if nono::paths_start_with(loc, deny_path) && !nono::paths_eq(loc, deny_path)
                {
                    fatal_conflicts.push(format!(
                        "deny '{}' covers allowed directory '{}'{} (source: {})",
                        deny_path.display(),
                        loc.display(),
                        via_note,
                        cap.source,
                    ));
                } else {
                    fatal_conflicts.push(format!(
                        "deny '{}' overlaps allowed parent '{}'{} (source: {})",
                        deny_path.display(),
                        loc.display(),
                        via_note,
                        cap.source,
                    ));
                }
            }

            for glob in deny.glob_roots() {
                // The glob analogue of the literal rule above, applied to the
                // grant at every location it is reachable (R2 WR-01): a hop
                // refuses when the link itself matches, and the grant spelled
                // through the hop is judged exactly like the resolved grant,
                // so a DIRECTORY reached through a link inside the glob root
                // gets the directory rule (CR-02), not the point rule.
                //
                // R4 WR-05: on Unix a `..` after the link is physical, so the
                // spelling can leave the link (`l/../x`). The grant still
                // traversed the link, and the literal rule refuses whenever
                // the hop lies in a deny region whatever follows it; the glob
                // analogue is a hop through which a match could exist.
                let escaped = via.is_some() && !nono::paths_start_with(spelling, loc);
                let covers = glob_covers_grant(glob, cap.is_file, loc, via.is_some(), spelling)
                    || (escaped && glob.may_match_under_dir(loc));
                if covers {
                    let root_note = glob
                        .via_link
                        .as_ref()
                        .map(|l| format!(", reached through link '{}'", l.display()))
                        .unwrap_or_default();
                    fatal_conflicts.push(format!(
                        "deny glob '{}' (root '{}'{}) overlaps allowed '{}'{} (source: {}); \
                         narrow the allow so it cannot expose a path matching the glob",
                        glob.pattern,
                        glob.root.display(),
                        root_note,
                        loc.display(),
                        via_note,
                        cap.source,
                    ));
                }
            }
        }
    }

    if fatal_conflicts.is_empty() {
        return Ok(());
    }

    fatal_conflicts.sort();
    fatal_conflicts.dedup();

    let count = fatal_conflicts.len();
    let preview = fatal_conflicts
        .iter()
        .take(PREVIEW_LIMIT)
        .map(|conflict| format!("- {conflict}"))
        .collect::<Vec<_>>()
        .join("\n");

    let remainder = count.saturating_sub(PREVIEW_LIMIT);
    let more = if remainder > 0 {
        format!("\n- ... and {remainder} more conflict(s)")
    } else {
        String::new()
    };

    Err(NonoError::SandboxInit(overlap_message(
        count, &preview, &more,
    )))
}

/// The refusal line for a grant reachable at a UNC or device path (R4 CR-01).
fn unc_grant_conflict(cap: &nono::FsCapability, at: &Path, via: Option<&Path>) -> String {
    let via_note = via
        .map(|h| format!(" via link '{}'", h.display()))
        .unwrap_or_default();
    format!(
        "allowed '{}' resolves to UNC or device path '{}'{}; UNC grants cannot be judged \
         against local denies, grant the local drive path instead (source: {})",
        cap.original.display(),
        at.display(),
        via_note,
        cap.source,
    )
}

/// How to resolve a deny-overlap refusal, shared by the Linux and Windows
/// messages (R2 WR-02). It states what `bypass_protection` actually does in
/// `policy::apply_deny_overrides`: it lifts only denies at or under the
/// bypassed path, and only when a user allow covers that path. So it resolves
/// a deny inside an allowed directory, but an allowed path inside a denied
/// directory (or inside a glob root) is not resolved by bypassing a subpath;
/// the whole deny has to be allowed and bypassed, the grant narrowed, or the
/// deny's group excluded.
const OVERLAP_REMEDY: &str = "Narrow or remove the allow so it neither contains a denied path nor lies inside one, \
or exclude the group that contributes the deny.\n\
bypass_protection lifts only denies at or under the bypassed path, and only when an allow covers that path. \
Bypassing the denied path resolves an 'overlaps allowed parent' conflict. \
An allowed path inside a denied directory or glob root is not resolved by bypassing a subpath: \
the whole denied path must be allowed and bypassed.";

#[cfg(not(windows))]
fn overlap_message(count: usize, preview: &str, more: &str) -> String {
    format!(
        "Landlock deny-overlap is not enforceable on Linux. Refusing to start with conflicting policy.\n\
         {count} deny rule(s) conflict with an allowed path.\n\
         Conflicts:\n{preview}{more}\n\
         {OVERLAP_REMEDY}"
    )
}

#[cfg(windows)]
fn overlap_message(count: usize, preview: &str, more: &str) -> String {
    format!(
        "Deny-within-allow is not enforceable on Windows. nono refuses to start rather than run with a deny it cannot apply.\n\
         {count} deny rule(s) conflict with an allowed path.\n\
         Conflicts:\n{preview}{more}\n\
         {OVERLAP_REMEDY}"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn root(pattern: &str, root: &str) -> GlobDenyRoot {
        GlobDenyRoot {
            pattern: pattern.to_string(),
            root: PathBuf::from(root),
            via_link: None,
        }
    }

    #[test]
    fn split_prefix_at_last_separator_before_star() {
        assert_eq!(
            split_literal_prefix("/a/b/*.key", false),
            Some(("/a/b/", "*.key"))
        );
        assert_eq!(
            split_literal_prefix("/a/b/c*/d", false),
            Some(("/a/b/", "c*/d"))
        );
        assert_eq!(split_literal_prefix("/a/b", false), None);
        assert_eq!(split_literal_prefix("*.key", false), None);
        assert_eq!(
            split_literal_prefix(r"C:\a\b*", true),
            Some((r"C:\a\", "b*"))
        );
        // Backslash is not a separator off Windows.
        assert_eq!(split_literal_prefix(r"C:\a\b*", false), None);
    }

    #[test]
    fn matcher_star_does_not_cross_separator_and_globstar_does() {
        let single = compile_remainder("*.key", false).expect("compile");
        assert!(single.is_match("a.key"));
        assert!(!single.is_match("sub/a.key"));
        let deep = compile_remainder("**/*.key", false).expect("compile");
        assert!(deep.is_match("sub/deeper/a.key"));
    }

    #[test]
    fn matcher_windows_is_case_insensitive_and_normalizes_backslash() {
        let m = compile_remainder(r"Sub\*.KEY", true).expect("compile");
        assert!(m.is_match("sub/a.key"));
        let m = compile_remainder("*.KEY", false).expect("compile");
        assert!(!m.is_match("a.key"));
    }

    #[test]
    fn matcher_rejects_unsupported_metacharacters() {
        for bad in ["a?b", "a[b]", "a{b,c}"] {
            assert!(compile_remainder(bad, false).is_err(), "{bad}");
        }
    }

    #[test]
    fn root_matches_files_under_root_only() {
        let r = root("/srv/secrets/*.key", "/srv/secrets");
        assert!(r.matches_with(Path::new("/srv/secrets/a.key"), false));
        assert!(!r.matches_with(Path::new("/srv/secrets/a.txt"), false));
        assert!(!r.matches_with(Path::new("/srv/secrets/sub/a.key"), false));
        assert!(!r.matches_with(Path::new("/srv/secrets"), false));
        assert!(!r.matches_with(Path::new("/srv/other/a.key"), false));
    }

    #[test]
    fn root_matches_via_original_prefix_spelling() {
        // Canonical root differs from the original (symlinked) prefix.
        let r = root("/var/secrets/*.key", "/private/var/secrets");
        assert!(r.matches_with(Path::new("/var/secrets/a.key"), false));
        assert!(r.matches_with(Path::new("/private/var/secrets/a.key"), false));
    }

    /// WR-07: internal errors make the glob predicate answer "matches".
    #[test]
    fn root_matching_fails_closed_on_bad_pattern() {
        // Uncompilable remainder (unsupported metacharacter).
        assert!(root("/srv/secrets/*.k?y", "/srv/secrets")
            .matches_with(Path::new("/srv/secrets/a.txt"), false));
        // No wildcard / no literal prefix: cannot be split.
        assert!(root("/srv/secrets/plain", "/srv/secrets")
            .matches_with(Path::new("/srv/secrets/a.txt"), false));
    }

    /// WR-07: a non-UTF-8 name under the root cannot be evaluated, so it
    /// matches (fail closed); outside the root it does not.
    #[test]
    fn root_matching_fails_closed_on_non_utf8_candidate() {
        #[cfg(unix)]
        let bad: std::ffi::OsString = {
            use std::os::unix::ffi::OsStrExt;
            std::ffi::OsStr::from_bytes(b"a\xff.txt").to_os_string()
        };
        #[cfg(windows)]
        let bad: std::ffi::OsString = {
            use std::os::windows::ffi::OsStringExt;
            std::ffi::OsString::from_wide(&[0x61, 0xD800, 0x2E, 0x74])
        };
        let r = root("/srv/secrets/*.key", "/srv/secrets");
        assert!(r.matches_with(&Path::new("/srv/secrets").join(&bad), false));
        assert!(!r.matches_with(&Path::new("/srv/other").join(&bad), false));
    }

    #[test]
    fn denyset_keeps_roots_out_of_paths() {
        let mut set = DenySet::default();
        assert!(set.is_empty());
        set.push_glob_root(root("/a/*.k", "/a"));
        set.push_glob_root(root("/a/*.k", "/a"));
        assert_eq!(set.glob_roots().len(), 1);
        assert!(set.paths().is_empty());
        assert!(!set.is_empty());
        set.paths_mut().push(PathBuf::from("/a/x.k"));
        set.retain_paths(|p| p != Path::new("/a/x.k"));
        set.retain_glob_roots(|_| false);
        assert!(set.is_empty());
    }

    // ------------------------------------------------------------------
    // Overlap assertion (plan 126-03). Lean-file tests: std, nono, tempfile.
    // ------------------------------------------------------------------

    use nono::{AccessMode, CapabilitySet, CapabilitySource, FsCapability};

    /// The refusal only runs where deny-within-allow is unenforceable.
    const REFUSES: bool = cfg!(any(target_os = "linux", target_os = "windows"));

    fn canon_dir() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().expect("tempdir");
        let canon = dir.path().canonicalize().expect("canonicalize");
        (dir, canon)
    }

    fn dir_cap(path: &Path) -> FsCapability {
        FsCapability::new_dir(path, AccessMode::Read).expect("dir cap")
    }

    fn file_cap(path: &Path) -> FsCapability {
        FsCapability::new_file(path, AccessMode::Read).expect("file cap")
    }

    fn caps_of(caps: Vec<FsCapability>) -> CapabilitySet {
        let mut set = CapabilitySet::new();
        for c in caps {
            set.add_fs(c);
        }
        set
    }

    fn deny_of(paths: Vec<PathBuf>) -> DenySet {
        DenySet::from_parts(paths, Vec::new())
    }

    fn root_of(pattern: &str, r: &Path) -> GlobDenyRoot {
        GlobDenyRoot {
            pattern: pattern.to_string(),
            root: r.to_path_buf(),
            via_link: None,
        }
    }

    /// Assert the check refuses where it is enforced and is a no-op elsewhere.
    fn expect_conflict(deny: &DenySet, caps: &CapabilitySet) -> Option<String> {
        let result = validate_deny_overlaps(deny, caps);
        if REFUSES {
            Some(result.expect_err("overlap must refuse").to_string())
        } else {
            result.expect("macOS: Seatbelt enforces, check is a no-op");
            None
        }
    }

    #[test]
    fn predicate_dir_grant_covers_deny_at_or_under_it() {
        let a = Path::new("/srv/a");
        assert!(grant_overlaps_deny(a, false, Path::new("/srv/a/sub")));
        assert!(grant_overlaps_deny(a, false, Path::new("/srv/a")));
        assert!(!grant_overlaps_deny(a, false, Path::new("/srv/a-other")));
        assert!(!grant_overlaps_deny(a, false, Path::new("/srv/b")));
    }

    /// CR-01: a directory grant strictly inside a denied directory overlaps
    /// (the other direction of the directory rule).
    #[test]
    fn predicate_dir_grant_inside_deny_overlaps() {
        let deny = Path::new("/srv/a");
        assert!(grant_overlaps_deny(Path::new("/srv/a/keys"), false, deny));
        assert!(grant_overlaps_deny(
            Path::new("/srv/a/keys/deep"),
            false,
            deny
        ));
        assert!(!grant_overlaps_deny(
            Path::new("/srv/a-other/keys"),
            false,
            deny
        ));
    }

    /// CR-01 end to end: a directory grant inside a denied directory refuses.
    #[test]
    fn dir_grant_inside_denied_dir_conflicts() {
        let (_t, root) = canon_dir();
        let denied = root.join("denied");
        let keys = denied.join("keys");
        std::fs::create_dir_all(&keys).expect("mkdir");
        if let Some(msg) = expect_conflict(
            &deny_of(vec![denied.clone()]),
            &caps_of(vec![dir_cap(&keys)]),
        ) {
            assert!(msg.contains("keys"), "{msg}");
            // IN-07 (R2): the conflict is classified as the CR-01 kind, not
            // as a deny under an allowed parent.
            assert!(
                msg.contains(&format!(
                    "deny '{}' covers allowed directory '{}'",
                    denied.display(),
                    keys.display()
                )),
                "{msg}"
            );
            assert!(!msg.contains("overlaps allowed parent '"), "{msg}");
        }
    }

    #[test]
    fn predicate_file_grant_under_or_equal_deny() {
        let deny = Path::new("/srv/a/secrets");
        assert!(grant_overlaps_deny(
            Path::new("/srv/a/secrets/token"),
            true,
            deny
        ));
        assert!(grant_overlaps_deny(deny, true, deny));
        assert!(!grant_overlaps_deny(
            Path::new("/srv/a/secrets-x/token"),
            true,
            deny
        ));
        assert!(!grant_overlaps_deny(Path::new("/srv/a"), true, deny));
    }

    /// IN-01: the refusal text has no stray whitespace runs or indented
    /// lines (lost `\n\` continuations), including the glob conflict line and
    /// the "... and N more" fold.
    #[test]
    fn refusal_text_has_no_whitespace_runs() {
        let (_t, root) = canon_dir();
        let r = root.join("r");
        std::fs::create_dir_all(&r).expect("mkdir");
        let check = |msg: &str| {
            assert!(!msg.contains("  "), "whitespace run in refusal: {msg:?}");
            for line in msg.lines() {
                assert!(!line.starts_with(' '), "indented line {line:?} in {msg:?}");
            }
        };
        // A glob conflict plus one literal (both shown in the preview).
        let glob = DenySet::from_parts(
            vec![root.join("deny0")],
            vec![root_of(&format!("{}/*.key", r.display()), &r)],
        );
        if let Some(msg) = expect_conflict(&glob, &caps_of(vec![dir_cap(&root)])) {
            assert!(msg.contains("deny glob"), "{msg}");
            check(&msg);
        }
        // More conflicts than the preview limit (the "... and N more" fold).
        let mut paths = Vec::new();
        for i in 0..PREVIEW_LIMIT + 1 {
            paths.push(root.join(format!("deny{i}")));
        }
        let many = DenySet::from_parts(paths, Vec::new());
        if let Some(msg) = expect_conflict(&many, &caps_of(vec![dir_cap(&root)])) {
            assert!(msg.contains("more conflict(s)"), "{msg}");
            check(&msg);
        }
    }

    #[cfg(windows)]
    #[test]
    fn predicate_windows_case_and_verbatim_spellings_overlap() {
        assert!(grant_overlaps_deny(
            Path::new(r"C:\Users\X"),
            false,
            Path::new(r"c:\USERS\x\.ssh")
        ));
        assert!(grant_overlaps_deny(
            Path::new(r"\\?\C:\Users\X"),
            false,
            Path::new(r"C:\users\x\.ssh")
        ));
        assert!(grant_overlaps_deny(
            Path::new(r"\\?\UNC\Srv\Share\d"),
            false,
            Path::new(r"\\srv\share\D\sub")
        ));
    }

    #[test]
    fn dir_grant_with_deny_child_conflicts() {
        let (_t, root) = canon_dir();
        let deny = deny_of(vec![root.join("sub")]);
        let caps = caps_of(vec![dir_cap(&root)]);
        if let Some(msg) = expect_conflict(&deny, &caps) {
            if cfg!(windows) {
                assert!(msg.contains("Windows"), "{msg}");
                assert!(!msg.contains("Landlock"), "{msg}");
            } else {
                assert!(msg.contains("Landlock deny-overlap"), "{msg}");
            }
            // R2 WR-02: both platforms carry the same accurate remedy.
            assert!(msg.contains(OVERLAP_REMEDY), "{msg}");
            assert!(msg.contains("Narrow or remove the allow"), "{msg}");
            assert!(msg.contains("bypass_protection lifts only denies"), "{msg}");
            // IN-01 (R2): the header covers every conflict kind on both
            // platforms, not only "under an allowed parent".
            assert!(msg.contains("conflict with an allowed path"), "{msg}");
            assert!(!msg.contains("under an allowed parent directory"), "{msg}");
            assert!(msg.contains("overlaps allowed parent"), "{msg}");
        }
    }

    #[test]
    fn dir_grant_equal_to_deny_conflicts() {
        let (_t, root) = canon_dir();
        let deny = deny_of(vec![root.clone()]);
        expect_conflict(&deny, &caps_of(vec![dir_cap(&root)]));
    }

    #[cfg(windows)]
    #[test]
    fn windows_case_variant_deny_conflicts() {
        let (_t, root) = canon_dir();
        let upper = PathBuf::from(root.join("sub").to_string_lossy().to_uppercase());
        let deny = deny_of(vec![upper]);
        expect_conflict(&deny, &caps_of(vec![dir_cap(&root)]));
    }

    #[test]
    fn file_grant_under_denied_dir_conflicts() {
        let (_t, root) = canon_dir();
        let secrets = root.join("secrets");
        std::fs::create_dir_all(&secrets).expect("mkdir");
        let token = secrets.join("token");
        std::fs::write(&token, b"x").expect("write");
        let caps = caps_of(vec![file_cap(&token)]);
        if let Some(msg) = expect_conflict(&deny_of(vec![secrets.clone()]), &caps) {
            assert!(msg.contains("covers granted path"), "{msg}");
            assert!(msg.contains("token"), "{msg}");
        }
    }

    #[test]
    fn file_grant_exact_equal_deny_refuses_for_every_source() {
        let (_t, root) = canon_dir();
        let token = root.join("token");
        std::fs::write(&token, b"x").expect("write");
        let deny = deny_of(vec![token.clone()]);

        let user = caps_of(vec![file_cap(&token)]);
        expect_conflict(&deny, &user);

        // CR-03: the check itself has no source exemption. Group/System
        // exact matches are dropped by remove_exact_file_caps_for_paths
        // before the check (finalize_caps and the mint); if one reaches the
        // check it refuses.
        for source in [
            CapabilitySource::Group("g".to_string()),
            CapabilitySource::System,
        ] {
            let mut cap = file_cap(&token);
            cap.source = source;
            expect_conflict(&deny, &caps_of(vec![cap]));
        }
    }

    #[test]
    fn unrelated_and_sibling_grants_do_not_conflict() {
        let (_t, root) = canon_dir();
        let a = root.join("a");
        let a_other = root.join("a-other");
        let b = root.join("b");
        for d in [&a, &a_other, &b] {
            std::fs::create_dir_all(d).expect("mkdir");
        }
        let deny = deny_of(vec![a.join("secret")]);
        validate_deny_overlaps(&deny, &caps_of(vec![dir_cap(&a_other), dir_cap(&b)]))
            .expect("siblings must not conflict");
    }

    #[test]
    fn glob_root_covered_by_allowed_dir_conflicts_and_names_glob() {
        let (_t, root) = canon_dir();
        let r = root.join("r");
        std::fs::create_dir_all(&r).expect("mkdir");
        let pattern = format!("{}/*.key", r.display());
        let deny = DenySet::from_parts(Vec::new(), vec![root_of(&pattern, &r)]);
        if let Some(msg) = expect_conflict(&deny, &caps_of(vec![dir_cap(&root)])) {
            assert!(msg.contains("*.key"), "{msg}");
            assert!(msg.contains("narrow the allow"), "{msg}");
        }
    }

    #[test]
    fn glob_root_file_grant_matching_glob_conflicts_nonmatching_does_not() {
        let (_t, root) = canon_dir();
        let r = root.join("r");
        std::fs::create_dir_all(&r).expect("mkdir");
        let key = r.join("x.key");
        let txt = r.join("x.txt");
        std::fs::write(&key, b"x").expect("write");
        std::fs::write(&txt, b"x").expect("write");
        let pattern = format!("{}/*.key", r.display());
        let deny = DenySet::from_parts(Vec::new(), vec![root_of(&pattern, &r)]);
        expect_conflict(&deny, &caps_of(vec![file_cap(&key)]));
        validate_deny_overlaps(&deny, &caps_of(vec![file_cap(&txt)]))
            .expect("non-matching file must not conflict");
    }

    #[test]
    fn glob_root_globstar_refuses_inside_root_single_star_does_not() {
        let (_t, root) = canon_dir();
        let r = root.join("r");
        let sub = r.join("sub");
        std::fs::create_dir_all(&sub).expect("mkdir");

        let deep = DenySet::from_parts(
            Vec::new(),
            vec![root_of(&format!("{}/**/*.key", r.display()), &r)],
        );
        expect_conflict(&deep, &caps_of(vec![dir_cap(&sub)]));

        let shallow = DenySet::from_parts(
            Vec::new(),
            vec![root_of(&format!("{}/*.key", r.display()), &r)],
        );
        validate_deny_overlaps(&shallow, &caps_of(vec![dir_cap(&sub)]))
            .expect("single-star glob does not reach into a sub directory grant");
    }

    /// CR-02: a single-`*` pattern with more than one segment below the root
    /// can match files created later under a directory grant inside the
    /// root, so that grant refuses.
    #[test]
    fn glob_root_multi_segment_single_star_refuses_inside_root() {
        let (_t, root) = canon_dir();
        let r = root.join("proj");
        let app = r.join("app");
        let deep = app.join("secrets").join("deeper");
        std::fs::create_dir_all(&deep).expect("mkdir");

        let deny = DenySet::from_parts(
            Vec::new(),
            vec![root_of(&format!("{}/*/secrets/*.key", r.display()), &r)],
        );
        // `proj/app/secrets/new.key` (created mid-session) would match.
        expect_conflict(&deny, &caps_of(vec![dir_cap(&app)]));
        expect_conflict(&deny, &caps_of(vec![dir_cap(&app.join("secrets"))]));
        // Too deep for any match: every descendant has more segments.
        validate_deny_overlaps(&deny, &caps_of(vec![dir_cap(&deep)]))
            .expect("directory deeper than the pattern cannot expose a match");
    }

    #[test]
    fn may_match_under_dir_rule_table() {
        let g = root("/p/*/secrets/*.key", "/p");
        assert!(g.may_match_under_dir_with(Path::new("/"), false));
        assert!(g.may_match_under_dir_with(Path::new("/p"), false));
        assert!(g.may_match_under_dir_with(Path::new("/p/app"), false));
        assert!(g.may_match_under_dir_with(Path::new("/p/app/secrets"), false));
        assert!(!g.may_match_under_dir_with(Path::new("/p/app/secrets/x"), false));
        assert!(!g.may_match_under_dir_with(Path::new("/q/app"), false));
        let g = root("/p/*", "/p");
        // The directory itself matches the pattern.
        assert!(g.may_match_under_dir_with(Path::new("/p/app"), false));
        let g = root("/p/*.key", "/p");
        assert!(!g.may_match_under_dir_with(Path::new("/p/app"), false));
        let g = root("/p/a/**/x", "/p/a");
        assert!(g.may_match_under_dir_with(Path::new("/p/a/b/c/d"), false));
    }

    #[cfg(unix)]
    #[test]
    fn link_hop_location_under_deny_conflicts() {
        let (_t, root) = canon_dir();
        let denied = root.join("denied");
        let elsewhere = root.join("elsewhere");
        std::fs::create_dir_all(&denied).expect("mkdir");
        std::fs::create_dir_all(&elsewhere).expect("mkdir");
        let link = denied.join("link");
        std::os::unix::fs::symlink(&elsewhere, &link).expect("symlink");
        // The grant resolves outside the deny, but is reached through a hop
        // that lives under it (D-13).
        let cap = dir_cap(&link);
        assert!(!nono::paths_start_with(&cap.resolved, &denied));
        expect_conflict(&deny_of(vec![denied.clone()]), &caps_of(vec![cap]));
    }

    #[cfg(windows)]
    #[test]
    fn junction_hop_location_under_deny_conflicts() {
        let (_t, root) = canon_dir();
        let denied = root.join("denied");
        let elsewhere = root.join("elsewhere");
        std::fs::create_dir_all(&denied).expect("mkdir");
        std::fs::create_dir_all(&elsewhere).expect("mkdir");
        let link = denied.join("link");
        let status = std::process::Command::new("cmd")
            .arg("/C")
            .arg("mklink")
            .arg("/J")
            .arg(&link)
            .arg(&elsewhere)
            .output()
            .expect("run mklink");
        assert!(status.status.success(), "mklink /J failed");
        let cap = dir_cap(&link);
        assert!(!nono::paths_start_with(&cap.resolved, &denied));
        expect_conflict(&deny_of(vec![denied.clone()]), &caps_of(vec![cap]));
    }

    /// Create a directory link `link -> target` (symlink on Unix, junction
    /// on Windows), the two link kinds `collect_link_hop_spellings` follows.
    fn make_dir_link(link: &Path, target: &Path) {
        #[cfg(unix)]
        std::os::unix::fs::symlink(target, link).expect("symlink");
        #[cfg(windows)]
        {
            let out = std::process::Command::new("cmd")
                .arg("/C")
                .arg("mklink")
                .arg("/J")
                .arg(link)
                .arg(target)
                .output()
                .expect("run mklink");
            assert!(out.status.success(), "mklink /J failed: {out:?}");
        }
    }

    /// Fixture for R2 WR-01: `root/proj` is a glob root, `root/other/app` a
    /// real directory, and `<link_parent>/app` a directory link to it.
    /// Returns `(temp guard, root, proj, link)`.
    fn hop_fixture(link_in_proj: bool) -> (tempfile::TempDir, PathBuf, PathBuf, PathBuf) {
        let (t, root) = canon_dir();
        let proj = root.join("proj");
        let outside = root.join("outside");
        let target = root.join("other").join("app");
        for d in [&proj, &outside, &target.join("secrets")] {
            std::fs::create_dir_all(d).expect("mkdir");
        }
        let link = if link_in_proj { &proj } else { &outside }.join("app");
        make_dir_link(&link, &target);
        (t, root, proj, link)
    }

    /// R2 WR-01: a DIRECTORY grant reached through a link inside a glob root
    /// gets the directory rule at the link spelling. Deny
    /// `proj/*/secrets/*.key` with a grant of `proj/app -> other/app`: the
    /// resolved location is outside the root and the link name `app` does not
    /// match, yet `proj/app/secrets/new.key` is reachable and matches.
    #[test]
    fn glob_root_dir_grant_through_link_inside_root_refuses() {
        let (_t, _root, proj, link) = hop_fixture(true);
        let cap = dir_cap(&link);
        assert!(!nono::paths_start_with(&cap.resolved, &proj));
        let glob = root_of(&format!("{}/*/secrets/*.key", proj.display()), &proj);
        assert!(!glob.matches(&link), "the link name alone does not match");
        let deny = DenySet::from_parts(Vec::new(), vec![glob]);
        if let Some(msg) = expect_conflict(&deny, &caps_of(vec![cap])) {
            assert!(msg.contains("deny glob"), "{msg}");
            assert!(msg.contains("via link"), "{msg}");
        }
    }

    /// R2 WR-01 class sibling: a FILE grant reached through a directory link
    /// inside the glob root is judged at its spelling through the link.
    #[test]
    fn glob_root_file_grant_through_dir_link_inside_root_refuses() {
        let (_t, root, proj, link) = hop_fixture(true);
        let key = root.join("other").join("app").join("secrets").join("a.key");
        std::fs::write(&key, b"x").expect("write");
        let cap = file_cap(&link.join("secrets").join("a.key"));
        let glob = root_of(&format!("{}/*/secrets/*.key", proj.display()), &proj);
        let deny = DenySet::from_parts(Vec::new(), vec![glob.clone()]);
        expect_conflict(&deny, &caps_of(vec![cap]));
        // A non-matching file through the same link does not refuse.
        let txt = root.join("other").join("app").join("secrets").join("a.txt");
        std::fs::write(&txt, b"x").expect("write");
        let deny = DenySet::from_parts(Vec::new(), vec![glob]);
        validate_deny_overlaps(
            &deny,
            &caps_of(vec![file_cap(&link.join("secrets").join("a.txt"))]),
        )
        .expect("non-matching file through the link must not conflict");
    }

    /// R2 WR-01 mirror agreement: for one directory grant reached through a
    /// link, the literal check and the glob check agree on the hop. The
    /// deny region is `proj`, expressed once as a literal deny and once as a
    /// glob rooted at it; a link inside the region refuses under BOTH, and a
    /// link outside it refuses under NEITHER.
    #[test]
    fn literal_and_glob_checks_agree_on_directory_link_hops() {
        for link_in_proj in [true, false] {
            let (_t, _root, proj, link) = hop_fixture(link_in_proj);
            let literal = deny_of(vec![proj.clone()]);
            let glob = DenySet::from_parts(
                Vec::new(),
                vec![root_of(
                    &format!("{}/*/secrets/*.key", proj.display()),
                    &proj,
                )],
            );
            let caps = caps_of(vec![dir_cap(&link)]);
            let lit = validate_deny_overlaps(&literal, &caps).is_err();
            let glb = validate_deny_overlaps(&glob, &caps).is_err();
            assert_eq!(
                lit, glb,
                "literal={lit} glob={glb} (link in proj: {link_in_proj})"
            );
            assert_eq!(lit, REFUSES && link_in_proj, "link in proj: {link_in_proj}");
            // Same agreement through the shared glob rule directly.
            for (loc, hop, spelling) in nono::path::collect_link_hop_spellings(&link)
                .expect("hops")
                .into_iter()
                .map(|(h, sp)| (h, true, sp))
            {
                let lit_hop = grant_overlaps_deny(&loc, true, &proj);
                let glb_hop = glob_covers_grant(&glob.glob_roots()[0], false, &loc, hop, &spelling);
                assert_eq!(lit_hop, glb_hop, "hop {loc:?}");
            }
        }
    }

    /// R3 CR-02 (Windows): `outside\x\..\lj` is opened by Win32 as
    /// `outside\lj` (the junction `x` is never traversed). The overlap check
    /// must see the real chain `outside\lj -> proj\l2 -> other\app`, so a grant
    /// spelled this way refuses under BOTH the literal and the glob deny of
    /// `proj`, exactly like a grant of `proj\l2` itself.
    #[cfg(windows)]
    #[test]
    fn grant_spelled_through_lexically_removed_link_refuses_under_both_mirrors() {
        // A NON-verbatim base: `PathBuf::join("..")` on a verbatim (`\\?\`)
        // path pops lexically, which would hide the spelling under test.
        let (t, canon_root) = canon_dir();
        let root = t.path().to_path_buf();
        assert!(!root.to_string_lossy().starts_with(r"\\?\"), "{root:?}");
        let deep = root.join("elsewhere").join("deep");
        let app = root.join("other").join("app");
        let proj = root.join("proj");
        let outside = root.join("outside");
        for d in [&deep, &app, &proj, &outside] {
            std::fs::create_dir_all(d).expect("mkdir");
        }
        make_dir_link(&outside.join("x"), &deep);
        make_dir_link(&proj.join("l2"), &app);
        make_dir_link(&outside.join("lj"), &proj.join("l2"));
        // Deny roots are canonical, as add_deny_entry_inner records them.
        let canon_proj = canon_root.join("proj");
        let literal = deny_of(vec![canon_proj.clone()]);
        let glob = DenySet::from_parts(
            Vec::new(),
            vec![root_of(
                &format!(r"{}\*\*.key", canon_proj.display()),
                &canon_proj,
            )],
        );
        let spelled = outside.join("x").join("..").join("lj");
        assert!(
            spelled.components().any(|c| c == Component::ParentDir),
            "{spelled:?}"
        );
        for grant in [spelled, proj.join("l2")] {
            let caps = caps_of(vec![dir_cap(&grant)]);
            for (label, deny) in [("literal", &literal), ("glob", &glob)] {
                let msg = validate_deny_overlaps(deny, &caps)
                    .expect_err("grant through proj\\l2 must refuse")
                    .to_string();
                // Refused as a deny CONFLICT naming the real hop, not as a
                // walk error (a walk that diverged also refuses, but for the
                // wrong reason and without finding the hop).
                assert!(
                    msg.contains("conflict with an allowed path"),
                    "{label} {grant:?}: {msg}"
                );
                assert!(msg.contains("l2"), "{label} {grant:?}: {msg}");
            }
        }
    }

    /// The 8.3 short form of `path` (test helper), or `None` when the volume
    /// did not generate short names for it.
    #[cfg(windows)]
    fn short_path(path: &Path) -> Option<PathBuf> {
        use std::ffi::OsString;
        use std::os::windows::ffi::{OsStrExt, OsStringExt};
        use windows_sys::Win32::Storage::FileSystem::GetShortPathNameW;
        let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
        let mut buf = vec![0u16; 1024];
        // SAFETY: `wide` is NUL-terminated, `buf` holds 1024 u16s.
        let n = unsafe { GetShortPathNameW(wide.as_ptr(), buf.as_mut_ptr(), 1024) };
        let n = usize::try_from(n).ok()?;
        if n == 0 || n >= buf.len() {
            return None;
        }
        buf.truncate(n);
        Some(PathBuf::from(OsString::from_wide(&buf)))
    }

    /// R3 CR-01 (Windows): a grant reached through a link inside the deny
    /// region refuses under BOTH the literal and the glob deny however the
    /// grant is spelled: canonical, ASCII upper case, non-ASCII case variant
    /// (`Ö`/`ö`, not folded by `eq_ignore_ascii_case`), and 8.3 short names
    /// (skipped with a message if the volume generates none).
    #[cfg(windows)]
    #[test]
    fn grant_spelling_variants_through_link_in_region_refuse_under_both_mirrors() {
        let (t, canon_root) = canon_dir();
        let root = t.path().to_path_buf();
        let region = root.join("ProjectLongName\u{d6}rt");
        let target = root.join("other").join("app");
        std::fs::create_dir_all(&region).expect("mkdir");
        std::fs::create_dir_all(target.join("secrets")).expect("mkdir");
        let link = region.join("AppLinkLongName");
        make_dir_link(&link, &target);
        let canon_region = canon_root.join("ProjectLongName\u{d6}rt");
        let literal = deny_of(vec![canon_region.clone()]);
        let glob = DenySet::from_parts(
            Vec::new(),
            vec![root_of(
                &format!(r"{}\*\secrets\*.key", canon_region.display()),
                &canon_region,
            )],
        );

        let mut spellings = vec![
            link.clone(),
            PathBuf::from(link.to_string_lossy().to_uppercase()),
            root.join("projectlongname\u{f6}rt").join("applinklongname"),
        ];
        match short_path(&link).filter(|s| {
            let text = s.to_string_lossy().to_lowercase();
            !text.contains("projectlongname") && !text.contains("applinklongname")
        }) {
            Some(short) => spellings.push(short),
            None => eprintln!(
                "SKIP 8.3 spelling: no short name generated for {}",
                link.display()
            ),
        }
        for grant in spellings {
            let caps = caps_of(vec![dir_cap(&grant)]);
            for (label, deny) in [("literal", &literal), ("glob", &glob)] {
                let msg = validate_deny_overlaps(deny, &caps)
                    .expect_err("a grant through a link in the region must refuse")
                    .to_string();
                assert!(
                    msg.contains("conflict with an allowed path"),
                    "{label} {grant:?}: {msg}"
                );
                assert!(msg.contains("via link"), "{label} {grant:?}: {msg}");
            }
        }
    }

    /// R3 CR-01: the hop walk re-resolves `cap.original` now (a relative
    /// spelling against the current directory). If that no longer lands on
    /// the granted object (e.g. the current directory changed), the hops
    /// would describe a different path, so the check refuses.
    #[test]
    fn grant_that_no_longer_resolves_to_its_target_refuses() {
        let (_t, root) = canon_dir();
        let a = root.join("a");
        let b = root.join("b");
        std::fs::create_dir_all(&a).expect("mkdir");
        std::fs::create_dir_all(&b).expect("mkdir");
        let mut cap = dir_cap(&a);
        cap.resolved = b.clone();
        let deny = deny_of(vec![root.join("unrelated")]);
        let result = validate_deny_overlaps(&deny, &caps_of(vec![cap]));
        if REFUSES {
            let msg = result.expect_err("mismatch must refuse").to_string();
            assert!(msg.contains("now resolves to"), "{msg}");
        } else {
            result.expect("macOS: check is a no-op");
        }
    }

    /// R3 CR-03: a candidate spelled with `.`/`..` cannot be read lexically
    /// (on Unix `..` after a link is physical), so every glob predicate
    /// answers "matches" for it (fail closed), wherever it seems to point.
    #[test]
    fn glob_predicates_fail_closed_on_dot_candidates() {
        let g = root("/p/*/secrets/*.key", "/p");
        for candidate in [
            "/x/outside/../p/l2/secrets/a.key",
            "/p/app/../app/secrets/a.key",
            "/q/a/../b",
        ] {
            assert!(g.matches_with(Path::new(candidate), false), "{candidate}");
            assert!(
                g.may_match_under_dir_with(Path::new(candidate), false),
                "{candidate}"
            );
        }
        // Dot-free spellings are still judged precisely.
        assert!(!g.matches_with(Path::new("/q/b"), false));
        assert!(!g.may_match_under_dir_with(Path::new("/q/b"), false));
    }

    /// R3 CR-03 (Windows): a pattern whose original prefix carries `..` is
    /// lexically "under" that base, but the base's normal-component count
    /// (`w`, `p`) skips the wrong number of candidate components, so
    /// `p\sub\a.key` was read as `a.key` and matched `*.key`. The dotted base
    /// is skipped; the canonical root decides.
    #[cfg(windows)]
    #[test]
    fn glob_match_ignores_dotted_original_prefix_base() {
        let g = GlobDenyRoot {
            pattern: r"C:\w\..\p\*.key".to_string(),
            root: PathBuf::from(r"C:\p"),
            via_link: None,
        };
        assert!(g.matches_with(Path::new(r"C:\p\a.key"), true));
        assert!(!g.matches_with(Path::new(r"C:\p\sub\a.key"), true));
    }

    /// R3 CR-03 (the review's repro): `outside/l1` is a RELATIVE symlink
    /// `../proj/l2`, and `proj/l2` links to `other/app`. A grant of
    /// `outside/l1` is reachable at `proj/l2`, so it refuses under both the
    /// literal deny of `proj` and the glob `proj/*/*.key`; the same holds for
    /// a grant spelled `proj/l2/../l2` (Windows: lexical, Unix: physical).
    /// Windows needs the symlink privilege for a relative symlink; without
    /// it that half is skipped with a message.
    #[test]
    fn relative_link_target_chain_refuses_under_both_mirrors() {
        // Grants are spelled from the NON-canonical temp path (on Windows a
        // verbatim (`\\?\`) base would make `PathBuf::join("..")` pop
        // lexically and hide the spelling); deny roots are canonical, as
        // add_deny_entry_inner records them.
        let (t, canon_root) = canon_dir();
        let root = t.path().to_path_buf();
        let proj = root.join("proj");
        let outside = root.join("outside");
        let app = root.join("other").join("app");
        for d in [&proj, &outside, &app] {
            std::fs::create_dir_all(d).expect("mkdir");
        }
        make_dir_link(&proj.join("l2"), &app);
        let canon_proj = canon_root.join("proj");
        let literal = deny_of(vec![canon_proj.clone()]);
        let glob = DenySet::from_parts(
            Vec::new(),
            vec![root_of(
                &format!(
                    "{}{}*{}*.key",
                    canon_proj.display(),
                    std::path::MAIN_SEPARATOR,
                    std::path::MAIN_SEPARATOR
                ),
                &canon_proj,
            )],
        );
        let relative_target = Path::new("..").join("proj").join("l2");
        #[cfg(unix)]
        let made = std::os::unix::fs::symlink(&relative_target, outside.join("l1"));
        #[cfg(windows)]
        let made = std::os::windows::fs::symlink_dir(&relative_target, outside.join("l1"));
        let mut grants = vec![proj.join("l2")];
        // Windows removes `l2\..` lexically, so this names proj\l2 itself
        // (on Unix it would name other/l2, which does not exist).
        #[cfg(windows)]
        grants.push(proj.join("l2").join("..").join("l2"));
        match made {
            Ok(()) => grants.push(outside.join("l1")),
            Err(e) => eprintln!("SKIP relative symlink half: cannot create symlink: {e}"),
        }
        for grant in grants {
            let caps = caps_of(vec![dir_cap(&grant)]);
            let lit = validate_deny_overlaps(&literal, &caps).is_err();
            let glb = validate_deny_overlaps(&glob, &caps).is_err();
            assert_eq!(lit, glb, "{grant:?}: literal={lit} glob={glb}");
            assert_eq!(lit, REFUSES, "{grant:?}");
        }
    }

    /// R4 WR-05 (Unix): a `..` that follows a link in the grant's spelling
    /// is resolved physically, as the kernel does, and judged like any other
    /// spelling: unrelated to the deny it is accepted (it used to refuse
    /// under every deny); through a link in the deny region, or landing in
    /// it, it refuses. Literal and glob agree on every row.
    #[cfg(unix)]
    #[test]
    fn dot_after_link_spelling_is_judged_physically_under_both_mirrors() {
        let (_t, root) = canon_dir();
        let proj = root.join("proj");
        let outside = root.join("outside");
        let app = root.join("other").join("app");
        for d in [
            &proj.join("inner"),
            &proj.join("y"),
            &outside,
            &app,
            &root.join("other").join("x"),
        ] {
            std::fs::create_dir_all(d).expect("mkdir");
        }
        std::os::unix::fs::symlink(&app, outside.join("l")).expect("symlink");
        std::os::unix::fs::symlink(&app, proj.join("l")).expect("symlink");
        std::os::unix::fs::symlink(proj.join("inner"), outside.join("m")).expect("symlink");
        let literal = deny_of(vec![proj.clone()]);
        let glob = DenySet::from_parts(
            Vec::new(),
            vec![root_of(&format!("{}/*/*.key", proj.display()), &proj)],
        );
        let rows = [
            ("unrelated", outside.join("l").join("..").join("x"), false),
            (
                "through a link in the region",
                proj.join("l").join("..").join("x"),
                true,
            ),
            (
                "landing in the region",
                outside.join("m").join("..").join("y"),
                true,
            ),
        ];
        for (label, grant, expected) in rows {
            let caps = caps_of(vec![dir_cap(&grant)]);
            let lit = validate_deny_overlaps(&literal, &caps);
            let glb = validate_deny_overlaps(&glob, &caps);
            for (mirror, result) in [("literal", &lit), ("glob", &glb)] {
                assert_eq!(result.is_err(), expected, "{label} {mirror}: {result:?}");
                if let Err(e) = result {
                    assert!(
                        !e.to_string().contains("cannot be judged"),
                        "{label} {mirror}: {e}"
                    );
                }
            }
        }
    }

    /// R4 CR-01: only local drive forms are local; every UNC and device form
    /// (including non-drive verbatim forms) is classified as non-local.
    #[test]
    fn unc_and_device_forms_are_classified_on_prefixes() {
        #[cfg(windows)]
        {
            for p in [
                r"\\localhost\C$\proj",
                r"\\127.0.0.1\C$\proj",
                r"\\?\UNC\localhost\C$\proj",
                r"\\.\C:\proj",
                r"\\?\GLOBALROOT\Device\HarddiskVolume3\proj",
                r"\\?\Volume{01234567-89ab-cdef-0123-456789abcdef}\proj",
            ] {
                assert!(is_unc_or_device_form(Path::new(p)), "{p}");
            }
            for p in [r"C:\proj", r"\\?\C:\proj", r"c:/proj"] {
                assert!(!is_unc_or_device_form(Path::new(p)), "{p}");
            }
        }
        for p in ["/proj", "proj"] {
            assert!(!is_unc_or_device_form(Path::new(p)), "{p}");
        }
    }

    #[test]
    fn empty_deny_set_never_conflicts() {
        let (_t, root) = canon_dir();
        validate_deny_overlaps(&DenySet::default(), &caps_of(vec![dir_cap(&root)])).expect("ok");
    }
}
