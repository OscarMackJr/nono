//! Typestate proving the deny-within-allow check ran on a capability set (D-03).
//!
//! [`ValidatedCaps`] can only be built by [`enforce_deny_within_allow`], which
//! runs the shared [`crate::deny_model::validate_deny_overlaps`] check. The
//! launch plan and the prepared sandbox carry this type, so a launch path that
//! skips the check does not compile. There is deliberately no `DerefMut`: a
//! grant added after validation must go through [`ValidatedCaps::revalidate_with`]
//! (or [`ValidatedCaps::revalidate_in_place`]), which re-runs the check.
//!
//! This file is deliberately lean (std, `nono` and `crate::deny_model` only)
//! so the `nono-agentd` binary can `#[path]`-include it.

use crate::deny_model::{validate_deny_overlaps, DenySet};
use nono::{CapabilitySet, Result};
use std::ops::Deref;

/// A capability set that has passed the deny-within-allow check against the
/// deny set it carries. Fields are private; see the module docs.
#[derive(Debug, Clone)]
pub struct ValidatedCaps {
    caps: CapabilitySet,
    deny: DenySet,
}

/// Run the shared deny-within-allow check and mint a [`ValidatedCaps`].
///
/// Refuses on Linux and Windows when a grant conflicts with a deny; a no-op
/// check on macOS (Seatbelt enforces natively).
///
/// # Errors
/// Returns the error from [`validate_deny_overlaps`].
#[must_use = "the Result carries the refusal"]
pub fn enforce_deny_within_allow(deny: DenySet, caps: CapabilitySet) -> Result<ValidatedCaps> {
    validate_deny_overlaps(&deny, &caps)?;
    Ok(ValidatedCaps { caps, deny })
}

impl ValidatedCaps {
    /// The deny set the capabilities were validated against.
    #[must_use]
    pub fn deny(&self) -> &DenySet {
        &self.deny
    }

    /// Consume the wrapper, returning the bare capability set.
    ///
    /// The result carries no proof; use only at a terminal consumer.
    #[must_use]
    pub fn into_inner(self) -> CapabilitySet {
        self.caps
    }

    /// Apply a mutation and re-run the check against the same deny set.
    ///
    /// # Errors
    /// Returns the mutation's error, or the refusal if the mutated set now
    /// conflicts with a deny.
    #[must_use = "the Result carries the refusal"]
    pub fn revalidate_with(
        self,
        f: impl FnOnce(&mut CapabilitySet) -> Result<()>,
    ) -> Result<ValidatedCaps> {
        let Self { mut caps, deny } = self;
        f(&mut caps)?;
        enforce_deny_within_allow(deny, caps)
    }

    /// In-place form of [`Self::revalidate_with`]: on error `self` is left
    /// unchanged (the mutation is applied to a copy).
    ///
    /// # Errors
    /// Same as [`Self::revalidate_with`].
    #[must_use = "the Result carries the refusal"]
    pub fn revalidate_in_place(
        &mut self,
        f: impl FnOnce(&mut CapabilitySet) -> Result<()>,
    ) -> Result<()> {
        let next = self.clone().revalidate_with(f)?;
        *self = next;
        Ok(())
    }
}

impl Deref for ValidatedCaps {
    type Target = CapabilitySet;

    fn deref(&self) -> &CapabilitySet {
        &self.caps
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nono::{AccessMode, FsCapability};
    use std::path::PathBuf;

    const REFUSES: bool = cfg!(any(target_os = "linux", target_os = "windows"));

    fn canon_dir() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().expect("tempdir");
        let canon = dir.path().canonicalize().expect("canonicalize");
        (dir, canon)
    }

    fn caps_with(dir: &std::path::Path) -> CapabilitySet {
        let mut set = CapabilitySet::new();
        set.add_fs(FsCapability::new_dir(dir, AccessMode::Read).expect("cap"));
        set
    }

    #[test]
    fn enforce_refuses_conflicting_pair_where_unenforceable() {
        let (_t, root) = canon_dir();
        let deny = DenySet::from_parts(vec![root.join("sub")], Vec::new());
        let result = enforce_deny_within_allow(deny, caps_with(&root));
        assert_eq!(result.is_err(), REFUSES);
    }

    #[test]
    fn enforce_accepts_disjoint_pair_and_exposes_both_halves() {
        let (_t, root) = canon_dir();
        let (_t2, other) = canon_dir();
        let deny = DenySet::from_parts(vec![other.join("x")], Vec::new());
        let v = enforce_deny_within_allow(deny, caps_with(&root)).expect("disjoint ok");
        assert_eq!(v.fs_capabilities().len(), 1);
        assert_eq!(v.deny().paths().len(), 1);
        assert_eq!(v.into_inner().fs_capabilities().len(), 1);
    }

    #[test]
    fn revalidate_with_reruns_the_check_on_added_grants() {
        let (_t, root) = canon_dir();
        let (_t2, other) = canon_dir();
        let denied = other.join("secret");
        std::fs::create_dir_all(&denied).expect("mkdir");
        let deny = DenySet::from_parts(vec![denied], Vec::new());
        let v = enforce_deny_within_allow(deny, caps_with(&root)).expect("ok");

        // A grant added after minting that covers the deny must be refused.
        let other_clone = other.clone();
        let result = v.revalidate_with(move |caps| {
            caps.add_fs(FsCapability::new_dir(&other_clone, AccessMode::Read)?);
            Ok(())
        });
        assert_eq!(result.is_err(), REFUSES);
    }

    #[test]
    fn revalidate_in_place_leaves_self_unchanged_on_refusal() {
        let (_t, root) = canon_dir();
        let (_t2, other) = canon_dir();
        let denied = other.join("secret");
        std::fs::create_dir_all(&denied).expect("mkdir");
        let deny = DenySet::from_parts(vec![denied], Vec::new());
        let mut v = enforce_deny_within_allow(deny, caps_with(&root)).expect("ok");
        let before = v.fs_capabilities().len();
        let res = v.revalidate_in_place(|caps| {
            caps.add_fs(FsCapability::new_dir(&other, AccessMode::Read)?);
            Ok(())
        });
        if REFUSES {
            assert!(res.is_err());
            assert_eq!(v.fs_capabilities().len(), before);
        } else {
            assert!(res.is_ok());
            assert_eq!(v.fs_capabilities().len(), before + 1);
        }
    }
}
