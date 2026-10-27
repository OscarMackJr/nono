//! Operator-ACL'd receipt sink (D-06/D-08) — the primary channel `nono.exe`
//! and `nono-agentd.exe` both write per-session [`nono::EnforcementReceipt`]
//! records through.
//!
//! # Hardened sink (Phase 126.1 plan 45, R4-B-CR-01): read this first
//!
//! The sink has ONE hardened shape, defined by a predicate over its owner,
//! DACL and label ([`sink_verdict`]), not by an owner identity:
//!
//! - the DACL is protected;
//! - every allow ACE is for SYSTEM, Administrators or TrustedInstaller (any
//!   rights), or for `BUILTIN\Users` with exactly
//!   [`HARDENED_SINK_USERS_RIGHTS`] (list, traverse, read attributes and EA,
//!   read control, synchronize, add file, add subdirectory) and NO
//!   inheritance flags, or is a non-inheritable OWNER RIGHTS ACE with
//!   read/traverse only;
//! - the owner is a trusted SID, or it is the CURRENT user and its implicit
//!   rights are capped by that OWNER RIGHTS ACE (plan 126.1-55, R5-B-CR-01
//!   fix 2): a capped sink owned by another user is Legacy, because the cap
//!   stops only NEW `WRITE_DAC` opens and that user may hold a handle from
//!   before the cap (plan 54 premise 3);
//! - there is no CREATOR OWNER ACE;
//! - EVERY mandatory-label ACE is read (plan 126.1-55, R5-B-IN-01): any label
//!   below Medium, or any label without `NO_WRITE_UP`, effective or
//!   inheritable (inherit-only included), is Legacy (plan 126.1-73,
//!   R6-B-WR-03: an inheritable label reaches every chain file as an
//!   EFFECTIVE label, plan 54 premise 4). No label is fine (implicit Medium,
//!   `NO_WRITE_UP`).
//!
//! Deny ACEs never disqualify. Anything else is [`SinkShape::Legacy`], with a
//! fixed [`LegacyReason`]. SDDL aliases (SY, BA, BU, OW, WD, AU, IU, CO) are
//! normalized to full SIDs before any comparison. The rule is pinned as
//! data in `sink_rule_rows.txt`.
//!
//! **The verdict is read from the actual object, over the whole chain (plan
//! 126.1-56, R5-B-CR-01).** The sink is opened with
//! [`nono::open_directory_holding`] (no-follow; a reparse point is an error)
//! and every read goes through that handle. Every ancestor is opened
//! top-down, no-follow, by [`nono::walk_ancestors_no_follow`], and the sink
//! handle's final path must equal the walked parent joined with the sink's
//! name, by component, so a junction at ANY component is an error, never
//! classified through. Each ancestor must then pass the ONE Ancestor rule,
//! [`classify_ancestor_sddl`] (owner trusted; no other trustee holds a right
//! in [`REACL_OR_DELETE_CLASS`]), which the agent-profile trust test shares;
//! a failing ancestor makes the sink Legacy
//! ([`LegacyReason::UntrustedAncestor`]), because whoever controls
//! `<ProgramData>\nono` can rename the sink away and put another in its place.
//!
//! **Accepted residual (contract section 8, plan 71):** a sink capped to the
//! current user is Hardened for that user even if one of that user's OWN
//! processes kept a `WRITE_DAC` handle from before the cap. Only same-user
//! processes from before the cap can hold one, and the current user is not
//! the attacker this rule defends against.
//!
//! **Why the writer needs no descriptor write on it.** The WriteRestricted
//! child's only restricting SID is its per-session SID, and an AppContainer
//! child is checked against its package SID (or ALL APPLICATION PACKAGES).
//! The hardened predicate admits an allow ACE for none of them, so the
//! restricted / AppContainer pass already denies those children every right
//! on the sink: the per-session DENY ACE is redundant for writes. It was the
//! only reason the writer needed WRITE_DAC. No label is written on a hardened
//! sink either: an unlabelled directory is already implicitly Medium with
//! NO_WRITE_UP, which denies a Low-IL creator, and a Low label without
//! NO_WRITE_UP would REMOVE that implicit label, admitting Low-IL creators on
//! a sink where Users may add entries (R6-B-CR-01).
//!
//! **Auto-create.** A sink that does not exist is created atomically in the
//! hardened shape by the non-elevated writer (SYSTEM and Administrators full
//! and inheritable, Users [`HARDENED_SINK_USERS_RIGHTS`] not inheritable,
//! OWNER RIGHTS read/traverse not inheritable), so the writer never holds
//! WRITE_DAC, WRITE_OWNER, DELETE or FILE_DELETE_CHILD on a sink it created.
//! An existing sink is brought to the hardened shape by an administrator
//! ([`sink_setup_block`], printed in every guarding-failure hint).
//!
//! **Chain files.** Every `<session_id>.jsonl` is created atomically with its
//! own protected DACL (SYSTEM full, Administrators full, the writing user
//! read + append, OWNER RIGHTS read) and reopened for append only, never with
//! FILE_WRITE_DATA; [`ReceiptWriter::new`] refuses to resume a segment of any
//! other owner or shape. No inherited sink ACE reaches a chain record.
//!
//! **Legacy shape.** A sink in any other shape (every host provisioned
//! before plan 45) gets the phase-118 guard: a per-session DENY ACE plus a
//! mandatory label, which needs WRITE_DAC and WRITE_OWNER on the sink. Since
//! plan 126.1-74 (round 7, R6-B-CR-01) the label is MEDIUM with NO_WRITE_UP
//! ([`LEGACY_SINK_LABEL_MASK`]), not the phase-118 Low NO_READ_UP |
//! NO_EXECUTE_UP label: the Low label removed the implicit Medium
//! NO_WRITE_UP and so admitted a same-user Low-IL creator, which could plant
//! a forged chain file. The guard replaces any Low label already on the sink
//! and reads the labels back through the held sink handle; a label set that
//! does not pass [`labels_hardened`] is an error (fail closed). Agent sessions
//! refuse to start on a legacy sink (plan 126.1-46). Non-agent sessions keep
//! writing on a Legacy sink the guard can write, and, since plan 126.1-75
//! (R6-B-WR-01), on a `ForeignOwner` or `UntrustedAncestor` sink whose labels
//! pass, where the guard makes NO write ([`legacy_guard_action`]): the leaf
//! already denies every confined child there, and on the capped DACL of a
//! writer-created sink the writer could not make the writes anyway. Those
//! receipts are written but not protected from whoever owns the sink or
//! controls the failing ancestor. The premise "the leaf denies every
//! confined child" is TIME-OF-CHECK (plan 126.1-90, R7-B-IN-01): it holds
//! when the verdict is read; the owning user can add an ACE afterwards, and
//! Unguarded skips the per-session DENY ACEs that would have overridden it.
//! A post-write DACL re-read is not implemented (deferred, plan 126.1-98).
//!
//! **Whose verdict.** The writer and guard path's verdict
//! ([`HeldVerdict::verdict`]) is relative to the CURRENT user: a capped sink
//! the current user owns passes the owner rule (plan 54 premise 3, writer
//! protection). The verify verdict ([`HeldVerdict::verify_verdict`], plan
//! 126.1-90, R7-B-WR-02) is ACCOUNT-INDEPENDENT: no account passes the owner
//! rule, so a user-owned sink is Legacy(ForeignOwner) for every verifier, its
//! owner included, and only a sink owned by SYSTEM, Administrators or
//! TrustedInstaller can verify Hardened.
//!
//! # Shared plumbing, not a call site (Phase 118 Plan 05)
//!
//! This module builds the sink Plans 118-07 (`nono.exe` wiring) and 118-08
//! (`nono-agentd.exe` wiring) both call — see
//! `crates/nono-cli/src/exec_strategy_windows/attestation_downgrade_event.rs`'s
//! module header for why `nono-cli` has no `[lib]` target and why a symbol
//! reachable from only ONE binary's real call graph trips a `-D
//! warnings`-fatal `dead_code` lint on the other. Nothing in this file may be
//! added for only one binary's benefit; if such a need arises, it belongs in
//! that binary's own module instead.
//!
//! `nono-shell-broker.exe` does NOT use this module (Plan 118-06 gives it its
//! own sink code) — `nono-shell-broker` depends only on `nono` core, not
//! `nono-cli`, and cannot `#[path]`-include this file.
//!
//! # D-06: dedicated sink, primary — not the Windows Event Log
//!
//! The Windows Event Log's readability from a confined child was measured
//! (117/118 D-07) and NOT cleared either way. This sink sidesteps that
//! question entirely: it is a dedicated, directly-guarded directory, and it
//! is the PRIMARY channel a governance consumer retrieves receipts from — the
//! Event Log, if used at all, is at most a coarse pointer, never load-bearing
//! for RCPT-02's tamper-evidence claim (that pointer is not built by this
//! plan).
//!
//! # Sink location: `%PROGRAMDATA%\nono\receipts` (Claude's discretion, D-06)
//!
//! `%PROGRAMDATA%` (machine-wide) was chosen over `%LOCALAPPDATA%` (per-user)
//! because D-09's governance consumer is the operator/fleet admin — a
//! machine-wide location is what that consumer actually retrieves from,
//! matching `%PROGRAMDATA%\nono\nono-poc-root.pem`'s existing precedent
//! (`provision_windows.rs`).
//!
//! **Labelability was verified live on this development host** (per
//! `118-VALIDATION.md`'s Manual-Only table, which flagged
//! `%PROGRAMDATA%\nono\receipts` labelability as host-dependent and
//! undecided): creating a subdirectory under `C:\ProgramData` as the current
//! (non-elevated) user makes that user the NTFS owner of the new object
//! (standard Windows object-creation semantics — ownership is assigned to
//! the creating principal's token, not inherited from the parent), which
//! grants the implicit `WRITE_OWNER` [`nono::try_set_mandatory_label_at`]
//! needs. Verified with `icacls C:\ProgramData\<probe-dir> /setintegritylevel
//! Low`, which exercises the identical `SetNamedSecurityInfoW
//! (LABEL_SECURITY_INFORMATION)` privilege requirement and succeeded
//! (`Successfully processed 1 files`). This does **not** guarantee every
//! fleet host behaves identically (a host where `%ProgramData%\nono` is
//! pre-provisioned with a different owner, e.g. by an MSI running as
//! SYSTEM, could differ) — [`ensure_sink_guarded`] still fails closed
//! (returns `Err`, never silently proceeds unguarded) if labeling fails on
//! any given host, per D-04/T-118-15.
//!
//! # D-08 SCOPE CORRECTION (Phase 118 Plan 10, Task 3): WRITE-integrity only
//!
//! **The guard below protects the INTEGRITY of the sink, not the
//! CONFIDENTIALITY of the receipts in it. A confined child CAN read every
//! receipt file in the sink. This is measured, not theorised** — see
//! `118-10-SUMMARY.md` for the full Task 3 record. Read this section before
//! the historical account that follows it; the account describes what was
//! believed while the guard was built, and parts of it are now falsified.
//!
//! Measured on a real host, 2026-09-05, on BOTH confined arms:
//!
//! - `nono run --read <sink> -- cmd /c type <receipt>.jsonl` on the
//!   `WriteRestricted` arm printed the receipt (child confirmed confined:
//!   `token_arm: WriteRestricted`, `RestrictedToken: Confirmed`).
//! - `nono run -p claude-code --allow <sink> -- cmd /c type <receipt>.jsonl`
//!   on the broker/AppContainer arm printed the receipt
//!   (`app_container=true`, `child_exit_code=0`).
//! - WRITE was denied on both arms even with the sink granted writable, and
//!   no file was created. The supervisor retained read+write throughout.
//!
//! Why reads get through, in one line: **both guards are scoped to the sink
//! DIRECTORY OBJECT and neither reaches the files inside it.**
//! [`nono::deny_sid_on_path`] applies its ACE with `NO_INHERITANCE`, and the
//! mandatory label carries no `(OI)(CI)`, so `icacls` on a receipt file shows
//! no DENY ACE and no `Mandatory Label` line at all — only allow-ACEs
//! inherited from `%PROGRAMDATA%`, including the invoking user, which is the
//! same user the confined child runs as. Creating a file, by contrast, is an
//! operation on the DIRECTORY, where the DENY ACE does apply — which is
//! exactly why write-denial holds and read-denial does not.
//!
//! **What D-08 therefore claims, and only this:** a confined child cannot
//! CREATE, overwrite, or delete entries in the sink, so it cannot forge or
//! destroy the enforcement record. That is the property RCPT-02's
//! tamper-evidence rests on, and it is intact. **What D-08 does NOT claim:**
//! that receipts are unreadable from inside containment. A confined child can
//! read every session's layer census, `session_id`, `pid`, `entry_path` and
//! `token_arm` — content-free by construction (D-05/D-14), so no user data is
//! exposed, but "which layers are inert on this host" is legible to it.
//! Narrowing the claim rather than widening the guard was the operator's
//! decision at the Task 3 checkpoint; widening it (an `(OI)(CI)` deny at this
//! call site, or per-file guards) remains available and unimplemented.
//!
//! # D-08 as built: BOTH a DENY ACE and a `NO_READ_UP` mandatory label
//!
//! *(Historical account — read the SCOPE CORRECTION above first. The
//! read-protection claims in this section and the next are the ones Task 3
//! falsified; they are kept because they record what the guard was designed
//! to do and why, which the correction above is otherwise unintelligible
//! without.)*
//!
//! The supervisor and the confined child run as the **same user**, so an
//! ordinary allow-only DACL cannot structurally separate them. Neither
//! mechanism alone covers every arm (see
//! [`nono::deny_sid_on_path`]'s doc for the authoritative, empirically
//! corrected account of exactly what each mechanism blocks — Phase 118 Plan
//! 05 disproved that module's original claim about the mandatory label
//! covering a Medium-IL broker child; it does not). [`ensure_sink_guarded`]
//! therefore applies BOTH guards to the sink DIRECTORY, unconditionally,
//! regardless of which SIDs the CURRENT launch happens to have minted — the
//! directory is shared across every launch, so a session that minted no SID
//! must not leave it unguarded for the next session that does.
//!
//! **⚠ The paragraph immediately below is the claim Task 3 falsified for the
//! shipped guard.** Its probe result is not disputed, but it does not
//! generalise to this sink: the probe's labeled object was the object being
//! read, whereas the sink's label sits on the DIRECTORY with no `(OI)(CI)`
//! and so never attaches to a receipt file. The probe's exact object and
//! inheritance shape were not recorded at the time, so the discrepancy
//! cannot be fully reconstructed — which is itself the lesson: a probe that
//! does not pin the object shape it measured cannot be relied on to describe
//! a differently-shaped production object.
//!
//! **What is empirically proven** (live probe during this plan's design,
//! `CreateProcessAsUserW` with a real Low-IL primary token spawned via
//! [`nono::create_low_integrity_primary_token`], reading a file in a
//! directory labeled with this module's exact mask): a Low-IL subject's
//! read attempt fails (`cmd /c type` exits non-zero, "Access is denied"),
//! while the same test process at Medium IL reads the identical file
//! without restriction. The mandatory label protects against Low-IL-or-below
//! readers (the `WriteRestricted`/`LowIlPrimary`/`BrokerLaunchNoPty` arms'
//! eventual confined-child integrity level); it does **not** protect against
//! a Medium-IL reader — see [`nono::deny_sid_on_path`]'s doc for why that
//! residual boundary (a semi-trusted Medium-IL co-supervisor) is named and
//! accepted rather than silently assumed closed.
//!
//! # D-25: keyless chain, mutex discipline mirrors `advance_and_emit` (WR-21/WR-09)
//!
//! [`ReceiptWriter`]'s chain state ([`ReceiptChainState`]) carries no `key`
//! field — see `crates/nono/src/receipt_chain.rs`'s module doc for the exact
//! integrity claim this makes (tamper-evident, NOT "only the key holder
//! could have produced this"). [`ReceiptWriter::write_receipt`] locks the
//! chain-state mutex ONCE and holds it across the full build-event-bytes →
//! advance-chain → append-to-file sequence, mirroring
//! `crates/nono-cli/src/telemetry/mod.rs::advance_and_emit`'s WR-21
//! hardening (mutex held across the full sequence) and WR-09 (chain fields
//! private behind a single accessor).
//!
//! # Per-session file naming (D-15's "per-writer segment", this plan's scope)
//!
//! [`ReceiptWriter::new`] derives the sink file's name from `session_id`
//! alone (`<session_id>.jsonl`), which is exactly what this plan's
//! `nono.exe`/`nono-agentd.exe` scope needs: a `nono.exe` DirectCli session
//! and an `nono-agentd.exe` Daemon session are never the same session_id
//! (the daemon is its own supervisor for its own sessions — D-15 — and never
//! shares a session_id with a `nono.exe`-family launch). The broker's TWO-
//! receipts-per-session story (D-15) is Plan 118-06's own module and its own
//! sink code, not this file's concern; if a future plan ever calls this
//! module's [`ReceiptWriter::new`] twice with the SAME `session_id` from
//! TWO DIFFERENT PROCESSES concurrently, both processes append to the SAME
//! file with no cross-process locking beyond the OS's own
//! `OpenOptions::append` atomicity guarantee for a single `write` syscall —
//! that is a real, named limitation of this plan's scope, not a silently
//! assumed non-issue.
//!
//! # Discretionary decisions (Phase 118 closeout)
//!
//! Plan 118-10 consolidates the record of every item `118-CONTEXT.md`'s
//! "Claude's Discretion" list left open, so a future reader does not have
//! to reconstruct them from SUMMARYs across Plans 118-01/05/06/09.
//!
//! **1. Sink location and layout:** `%PROGRAMDATA%\nono\receipts`
//! (machine-wide), one JSONL file per session (`<session_id>.jsonl` for
//! `nono.exe`/`nono-agentd.exe`, `<session_id>.broker.jsonl` for the
//! broker — 118-06). Chosen over `%LOCALAPPDATA%` because D-09's
//! governance consumer is the operator/fleet admin, who retrieves from a
//! machine-wide location, not a per-user one — see the "Sink location"
//! section above for the live labelability check that confirmed this
//! choice is actually viable on this host, not merely convenient.
//!
//! **2. Retention and rotation policy: NONE — unbounded growth, deferred.**
//! No file-size cap, no age-based pruning, and no `nono receipt cleanup`
//! command were built in this phase (contrast `AuditCommands::Cleanup`,
//! which the receipt command family — D-10 — deliberately did NOT mirror
//! for this reason). This is an explicit choice, not an oversight: every
//! session appends exactly one small JSONL line to its own per-session
//! file, so growth is bounded by session count, not by a single
//! unboundedly-growing log — the operational pressure a rotation policy
//! would normally exist to relieve is comparatively low. **Constraint on
//! any FUTURE rotation implementation, stated here so it cannot be missed**
//! (per `118-CONTEXT.md`'s explicit instruction): rotation must never
//! silently truncate a chain segment in a way that makes a retained
//! receipt unverifiable. Concretely, that means a future rotation design
//! may delete an ENTIRE per-session segment (verify already treats a
//! missing segment as a fail-closed error, not a pass — see
//! `receipt_commands.rs`), but must never truncate a segment mid-chain,
//! since [`ReceiptWriter::write_receipt`]'s `prev_head` linkage would then
//! make every record AFTER the truncation point unverifiable while still
//! appearing on disk as if it were.
//!
//! **3. The coarse Windows Event Log pointer (D-06) was NOT implemented —
//! this is deliberate, not an oversight.** No code in this codebase
//! registers a receipt-specific Event Log source or writes a "receipt N
//! emitted, chain head X" pointer event anywhere. D-06 named this pointer
//! as *at most* a coarse aid, explicitly never load-bearing for RCPT-02's
//! tamper-evidence claim — the dedicated sink built by this module is
//! what actually carries that claim. Justification for dropping it
//! entirely rather than building a best-effort version: it carries three
//! independent conditional dependencies (`SECURITY_LAYER` initialized,
//! telemetry enabled, `RegisterEventSourceW` succeeding) for a benefit
//! that, per D-07's live measurement on this host, is *itself* of
//! unresolved value — the `INTERACTIVE` SID's `0x3` (read+write) access
//! bit on the Application channel means the Event Log's readability
//! boundary from a confined child was never cleared as safe in the first
//! place (see D-07's full account above), so a pointer event would point a
//! governance consumer at a channel this phase never proved is
//! appropriately access-controlled. Building it anyway would have added
//! real complexity to close a gap that, per D-06's own reasoning, this
//! sink module already closes by a different, verified route. The
//! open question this drops (empirical proof of Event Log readability from
//! a real confined child) remains a tracked deferred item, not a lapsed
//! one — see `118-CONTEXT.md`'s `<deferred>` section.
//!
//! **4. `entry_path` and `token_arm` ARE first-class fields on
//! [`nono::EnforcementReceipt`]** (`crates/nono/src/receipt.rs`), closing
//! this discretion item explicitly: `entry_path: EntryPath` is mandatory
//! on every receipt (`DirectCli` / `Broker` / `Daemon`, the same identity
//! vocabulary D-15's cross-binary correlation story depends on), and
//! `token_arm: Option<TokenArm>` is `None` specifically for
//! `EntryPath::Broker`/`EntryPath::Daemon` (which bypass the token-arm
//! construction this field names) and `Some` otherwise. Both fields are
//! populated by the supervisor from its own observed control flow, never
//! from confined-process input (D-19).

use std::collections::BTreeSet;
use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use nono::undo::ContentHash;
use nono::{
    create_dir_with_protected_dacl, create_file_with_protected_dacl, current_user_sid_string,
    deny_sid_on_path, final_path_of_handle, hash_receipt_chain, hash_receipt_event, long_path_name,
    mandatory_label_aces_of_file, open_directory_holding, owner_dacl_sddl_of_file,
    try_set_mandatory_label_at, walk_ancestors_no_follow, EnforcementReceipt, MandatoryLevel,
    NonoError, ProtectedAce, Result, OWNER_RIGHTS_SID, PROTECTED_ACE_FULL_CONTROL,
};
use serde::{Deserialize, Serialize};
use windows_sys::Win32::Foundation::{
    ERROR_ALREADY_EXISTS, ERROR_FILE_EXISTS, GENERIC_ALL, GENERIC_WRITE,
};
use windows_sys::Win32::Storage::FileSystem::{
    DELETE, FILE_ADD_FILE, FILE_ADD_SUBDIRECTORY, FILE_APPEND_DATA, FILE_DELETE_CHILD,
    FILE_EXECUTE, FILE_GENERIC_READ, FILE_GENERIC_WRITE, FILE_LIST_DIRECTORY, FILE_READ_ATTRIBUTES,
    FILE_READ_EA, FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_TRAVERSE, READ_CONTROL, SYNCHRONIZE,
    WRITE_DAC, WRITE_OWNER,
};
use windows_sys::Win32::System::SystemServices::SYSTEM_MANDATORY_LABEL_NO_WRITE_UP;

/// The subdirectory `%PROGRAMDATA%` hosts the receipt sink under.
pub(crate) const RECEIPT_SINK_DIRNAME: &str = "receipts";

/// Deny-ACE access mask applied to the sink directory for each named SID
/// (D-08's DACL half). The mask requests read, write/delete and execute,
/// since no confined child has any legitimate reason to touch the shared sink
/// directory. Mirrors `SESSION_SID_WRITE_MASK`'s shape
/// (`crates/nono/src/sandbox/windows.rs`, private to that module) but is a
/// DENY mask here, not a grant mask.
///
/// **⚠ What this mask REQUESTS is not what the guard DELIVERS (Phase 118 Plan
/// 10 Task 3).** This doc previously claimed the deny was "Comprehensive —
/// read (reconnaissance, T-118-14), write/delete (tampering, T-118-15)". The
/// read half was measured false: [`nono::deny_sid_on_path`] applies this mask
/// with `NO_INHERITANCE`, so the ACE lands on the sink DIRECTORY OBJECT only
/// and never reaches the receipt FILES inside it. A confined child reads
/// every receipt on both arms; `icacls` on a receipt file shows no DENY ACE
/// at all. **Only the write/delete half (T-118-15) is actually enforced** —
/// creating a file is an operation on the directory, where the ACE does
/// apply. T-118-14 (read/reconnaissance) is NOT closed by this mask. See the
/// module doc's "D-08 SCOPE CORRECTION" section.
const RECEIPT_SINK_DENY_MASK: u32 = FILE_GENERIC_READ | FILE_GENERIC_WRITE | FILE_EXECUTE | DELETE;

/// Mandatory-label mask the Legacy guard applies to the sink directory, at
/// the MEDIUM level ([`nono::MandatoryLevel::Medium`]): `NO_WRITE_UP` only
/// (plan 126.1-74, R6-B-CR-01).
///
/// A Medium label with `NO_WRITE_UP` is the explicit form of the implicit
/// label every unlabelled object has, and the setup block's
/// `icacls /setintegritylevel M` writes the same label. Writing it REPLACES
/// the phase-118 Low `NO_READ_UP | NO_EXECUTE_UP` label: that label removed
/// the implicit Medium `NO_WRITE_UP`, so a same-user Low-IL process (the PTY
/// broker arm's child) could create, rename and delete entries in a Legacy
/// sink, and plant a forged chain file there (R6-B-CR-01; measured in plan
/// 126.1-61: `own_rename_denied=false`). The Medium label denies that child
/// every write-class right on the sink by integrity. The supervisor and the
/// writer run at Medium IL or above, so they keep writing.
///
/// `NO_READ_UP` is not claimed: reads of receipts were never protected (the
/// module doc's "D-08 SCOPE CORRECTION"), and the label carries no
/// `(OI)(CI)`, so it never reaches the receipt files.
const LEGACY_SINK_LABEL_MASK: u32 = SYSTEM_MANDATORY_LABEL_NO_WRITE_UP;

// ── The hardened sink shape (Phase 126.1 plan 45, R4-B-CR-01 part 1) ──

/// `BUILTIN\Users`' rights on a hardened sink: list, traverse, read
/// attributes and extended attributes, read control, synchronize, add file
/// and add subdirectory (0x001200AF). No WRITE_DAC, WRITE_OWNER, DELETE or
/// FILE_DELETE_CHILD, and in the hardened shape this ACE carries NO
/// inheritance flags.
pub(crate) const HARDENED_SINK_USERS_RIGHTS: u32 = FILE_LIST_DIRECTORY
    | FILE_ADD_FILE
    | FILE_ADD_SUBDIRECTORY
    | FILE_READ_EA
    | FILE_TRAVERSE
    | FILE_READ_ATTRIBUTES
    | READ_CONTROL
    | SYNCHRONIZE;

/// What the non-elevated writer needs on the sink DIRECTORY OBJECT itself:
/// create a chain file (`FILE_ADD_FILE`), create a per-session directory
/// (`FILE_ADD_SUBDIRECTORY`), reach entries (`FILE_TRAVERSE`,
/// `FILE_READ_ATTRIBUTES`, `SYNCHRONIZE`), read the sink's own descriptor
/// for [`sink_verdict`] (`READ_CONTROL`), and open it with
/// [`nono::open_directory_holding`] (`FILE_LIST_DIRECTORY`: the data right
/// that makes that handle hold the sink, plan 126.1-56). A subset of
/// [`HARDENED_SINK_USERS_RIGHTS`] (asserted at compile time below).
pub(crate) const HARDENED_SINK_WRITER_REQUIRED_RIGHTS: u32 = FILE_LIST_DIRECTORY
    | FILE_ADD_FILE
    | FILE_ADD_SUBDIRECTORY
    | FILE_TRAVERSE
    | FILE_READ_ATTRIBUTES
    | READ_CONTROL
    | SYNCHRONIZE;

/// Rights that re-ACL, re-own or delete. None of them may reach a
/// non-trusted principal on a hardened sink.
const SINK_FORBIDDEN_RIGHTS: u32 = WRITE_DAC | WRITE_OWNER | DELETE | FILE_DELETE_CHILD;

/// The ONE rights class for "can re-ACL or delete" (plan 126.1-56, plan
/// checker blocker 3): `FILE_DELETE_CHILD`, `DELETE`, `WRITE_DAC`,
/// `WRITE_OWNER`, `GENERIC_WRITE` and `GENERIC_ALL`. No principal other than
/// SYSTEM, Administrators or TrustedInstaller may hold any of them on an
/// ancestor of the sink ([`classify_ancestor_sddl`]) or of the agent profile
/// directory (`profile::agent_acl`, which uses this constant and delegates its
/// Ancestor rule here), so the two cannot state two rules for one condition.
///
/// FILE_ADD_FILE / FILE_ADD_SUBDIRECTORY / FILE_WRITE_EA /
/// FILE_WRITE_ATTRIBUTES are deliberately NOT in it: stock `C:\` and
/// `C:\ProgramData` grant them to Users, and they cannot rename, delete,
/// re-ACL or re-own anything already in the chain. What would let a user
/// substitute the chain is deleting or renaming a link (DELETE on the
/// ancestor, FILE_DELETE_CHILD on its parent, which is itself an ancestor) or
/// changing its ACL or owner (WRITE_DAC, WRITE_OWNER, GENERIC_*).
pub(crate) const REACL_OR_DELETE_CLASS: u32 =
    FILE_DELETE_CHILD | DELETE | WRITE_DAC | WRITE_OWNER | GENERIC_WRITE | GENERIC_ALL;

const _: () = assert!(REACL_OR_DELETE_CLASS & SINK_FORBIDDEN_RIGHTS == SINK_FORBIDDEN_RIGHTS);

const _: () = assert!(HARDENED_SINK_USERS_RIGHTS == 0x0012_00AF);
const _: () = assert!(HARDENED_SINK_WRITER_REQUIRED_RIGHTS & !HARDENED_SINK_USERS_RIGHTS == 0);
const _: () = assert!(HARDENED_SINK_USERS_RIGHTS & SINK_FORBIDDEN_RIGHTS == 0);

/// The most an OWNER RIGHTS ACE may carry on a hardened sink: read and
/// traverse (0x001200A9). It replaces the owner's implicit
/// `READ_CONTROL | WRITE_DAC` (spike A14), so a user-owned sink carrying it
/// gives its owner no WRITE_DAC.
const HARDENED_SINK_OWNER_RIGHTS_MAX: u32 = FILE_GENERIC_READ | FILE_TRAVERSE;

/// The writing user's rights on its own chain file: read and append, never
/// `FILE_WRITE_DATA` (0x0012008D).
const CHAIN_FILE_USER_RIGHTS: u32 = FILE_GENERIC_READ | FILE_APPEND_DATA;

/// OWNER RIGHTS on a chain file: read only (strips the owner's implicit
/// WRITE_DAC).
const CHAIN_FILE_OWNER_RIGHTS: u32 = FILE_GENERIC_READ;

/// The access every chain-file handle the writer opens for writing carries:
/// append only.
const CHAIN_FILE_APPEND_ACCESS: u32 = FILE_APPEND_DATA | SYNCHRONIZE;

const SYSTEM_SID: &str = "S-1-5-18";
const ADMINISTRATORS_SID: &str = "S-1-5-32-544";
const USERS_SID: &str = "S-1-5-32-545";
const TRUSTED_INSTALLER_SID: &str =
    "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464";
const EVERYONE_SID: &str = "S-1-1-0";
const AUTHENTICATED_USERS_SID: &str = "S-1-5-11";
const INTERACTIVE_SID: &str = "S-1-5-4";
const CREATOR_OWNER_SID: &str = "S-1-3-0";

/// `SECURITY_MANDATORY_MEDIUM_RID`: a label below this is "Low" (or
/// Untrusted) for [`sink_verdict`].
const MEDIUM_INTEGRITY_RID: u32 = 0x2000;

/// The receipt sink's protection shape.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SinkShape {
    /// Protected DACL; only SYSTEM, Administrators and TrustedInstaller hold
    /// rights beyond [`HARDENED_SINK_USERS_RIGHTS`]; no CREATOR OWNER; owner
    /// trusted or capped by OWNER RIGHTS; no Low label. The writer performs
    /// no descriptor write on it.
    Hardened,
    /// Anything else (pre-plan-45 hosts, the CR-01 `(OI)(CI)(M,WDAC,WO)`
    /// grant, an inheriting DACL, ...). The phase-118 DENY ACE + label path
    /// applies.
    Legacy,
}

/// Why a sink is [`SinkShape::Legacy`] (plan 126.1-55). Each variant has one
/// fixed [`Display`](std::fmt::Display) text; no SID is interpolated, and the
/// only path shown is the failing ancestor of
/// [`LegacyReason::UntrustedAncestor`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum LegacyReason {
    /// The sink is Hardened.
    None,
    /// The owner or DACL is not in the hardened shape (unparseable, not
    /// protected, a NULL DACL, an unknown ACE type, an untrusted or
    /// inheritable allow ACE, or a non-trusted owner without the OWNER RIGHTS
    /// cap).
    Descriptor,
    /// The DACL is hardened and capped by OWNER RIGHTS, but the owner is not
    /// the current user (R5-B-CR-01 fix 2). In the verify verdict (plan
    /// 126.1-90) there is no reference account: every capped sink whose
    /// owner is not trusted gets this reason.
    ForeignOwner,
    /// A mandatory label below Medium, or any label without `NO_WRITE_UP`,
    /// effective or inheritable (R5-B-IN-01, R6-B-WR-03).
    Label,
    /// The sink itself is hardened, but this ancestor (the first, top-down,
    /// that fails [`classify_ancestor_sddl`]) is owned by, or grants a right
    /// in [`REACL_OR_DELETE_CLASS`] to, a principal other than SYSTEM,
    /// Administrators or TrustedInstaller, who could rename the sink away or
    /// substitute the chain (R5-B-CR-01, plan 126.1-56).
    UntrustedAncestor(PathBuf),
}

impl std::fmt::Display for LegacyReason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LegacyReason::None => f.write_str("the sink is in the hardened shape"),
            LegacyReason::Descriptor => {
                f.write_str("its owner or DACL is not in the hardened shape")
            }
            LegacyReason::ForeignOwner => f.write_str(
                "it is capped by OWNER RIGHTS but owned by a user other than the current user",
            ),
            LegacyReason::Label => f.write_str(
                "it carries a mandatory label below Medium, or any label without NO_WRITE_UP \
                 (effective or inheritable)",
            ),
            LegacyReason::UntrustedAncestor(ancestor) => write!(
                f,
                "its ancestor {} is not owned by SYSTEM, Administrators or TrustedInstaller, or \
                 lets another principal re-ACL, re-own, rename or delete it",
                ancestor.display()
            ),
        }
    }
}

/// The sink verdict: the shape plus, for [`SinkShape::Legacy`], why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SinkVerdict {
    /// Hardened or Legacy.
    pub(crate) shape: SinkShape,
    /// [`LegacyReason::None`] exactly when `shape` is Hardened.
    pub(crate) reason: LegacyReason,
}

impl SinkVerdict {
    const HARDENED: SinkVerdict = SinkVerdict {
        shape: SinkShape::Hardened,
        reason: LegacyReason::None,
    };

    fn legacy(reason: LegacyReason) -> SinkVerdict {
        SinkVerdict {
            shape: SinkShape::Legacy,
            reason,
        }
    }
}

/// Map every SDDL alias the sink and ancestor rules can meet to its full SID:
/// SY, BA, BU, OW, WD (Everyone), AU (Authenticated Users), IU (Interactive)
/// and CO (Creator Owner). Every other alias is returned unchanged, so it can
/// never equal one of the full SIDs it is compared with (fail closed).
pub(crate) fn alias_to_sid(trustee: &str) -> &str {
    match trustee {
        "SY" => SYSTEM_SID,
        "BA" => ADMINISTRATORS_SID,
        "BU" => USERS_SID,
        "OW" => OWNER_RIGHTS_SID,
        "WD" => EVERYONE_SID,
        "AU" => AUTHENTICATED_USERS_SID,
        "IU" => INTERACTIVE_SID,
        "CO" => CREATOR_OWNER_SID,
        other => other,
    }
}

/// The principals that may hold rights beyond the Users mask on a hardened
/// sink, and may own it. `nono-shell-broker` mirrors this list by hand
/// (`MIRROR_TRUSTED_SIDS`); `tests::broker_sink_rule_matches_cli` fails on any
/// difference.
const TRUSTED_SINK_SIDS: [&str; 3] = [SYSTEM_SID, ADMINISTRATORS_SID, TRUSTED_INSTALLER_SID];

/// SYSTEM, Administrators or TrustedInstaller (alias or full SID).
fn is_trusted_sid(trustee: &str) -> bool {
    TRUSTED_SINK_SIDS.contains(&alias_to_sid(trustee))
}

/// Split an `O:<owner>D:<dacl>` SDDL (the [`nono::owner_dacl_sddl`] shape)
/// into the owner token and the DACL part (`D:...`). `None` on any other
/// shape. A `G:` group part between them is tolerated and ignored.
pub(crate) fn split_owner_dacl(sddl: &str) -> Option<(&str, &str)> {
    let rest = sddl.strip_prefix("O:")?;
    // Owner tokens are a 2-letter alias or an `S-...` string; neither holds
    // `D:` or `G:`, so the first of either ends the owner.
    let dacl_at = rest.find("D:")?;
    let owner_end = rest.find("G:").filter(|g| *g < dacl_at).unwrap_or(dacl_at);
    let owner = &rest[..owner_end];
    if owner.is_empty() {
        return None;
    }
    Some((owner, &rest[dacl_at..]))
}

/// `true` when the DACL control flags are exactly a combination of `P`,
/// `AI` and `AR` and include `P`. `NO_ACCESS_CONTROL` (a NULL DACL, which
/// grants everyone everything) or any unknown token is `false`.
///
/// `pub(crate)` since plan 126.1-78: `nono receipt verify` uses it for the
/// frozen-legacy segment shape (`receipt_commands.rs`).
pub(crate) fn dacl_flags_protected(flags: &str) -> bool {
    let mut rest = flags;
    let mut protected = false;
    while !rest.is_empty() {
        if let Some(r) = rest.strip_prefix('P') {
            protected = true;
            rest = r;
        } else if let Some(r) = rest.strip_prefix("AI").or_else(|| rest.strip_prefix("AR")) {
            rest = r;
        } else {
            return false;
        }
    }
    protected
}

/// The label rule (R5-B-IN-01, plan 126.1-73 R6-B-WR-03): `true` when EVERY
/// label ACE, effective, inheritable or inherit-only, is at least Medium AND
/// carries `NO_WRITE_UP`. The ACE flags play no part: an inheritable label
/// reaches every chain file created in the sink as an EFFECTIVE label (plan
/// 54 premise 4), so an inherit-only label without `NO_WRITE_UP` is as weak
/// as an effective one. No legitimate sink label lacks the bit (the setup
/// block's `icacls /setintegritylevel M` writes Medium `NO_WRITE_UP`). No
/// label at all passes: an unlabelled object is implicitly Medium with
/// `NO_WRITE_UP`.
fn labels_hardened(labels: &[nono::MandatoryLabelAce]) -> bool {
    labels.iter().all(|ace| {
        ace.rid >= MEDIUM_INTEGRITY_RID && ace.mask & SYSTEM_MANDATORY_LABEL_NO_WRITE_UP != 0
    })
}

/// The pure sink rule over an owner+DACL SDDL, EVERY mandatory-label ACE and
/// the current user's SID. See [`SinkShape`] and the module doc's "Hardened
/// sink" section. Deny ACEs never disqualify (they only subtract). Anything
/// unparseable is Legacy.
///
/// Checked in this order, the first failure giving the reason:
/// 1. the DACL ([`LegacyReason::Descriptor`]), including a non-trusted owner
///    without the OWNER RIGHTS cap;
/// 2. the owner of a capped sink must be trusted or the CURRENT user
///    ([`LegacyReason::ForeignOwner`]): the cap stops only NEW `WRITE_DAC`
///    opens, so another user's handle from before the cap would survive it
///    (plan 54 premise 3);
/// 3. the labels ([`LegacyReason::Label`], [`labels_hardened`]).
fn classify_sink_sddl(
    sddl: &str,
    labels: &[nono::MandatoryLabelAce],
    current_user_sid: &str,
) -> SinkVerdict {
    classify_sink_sddl_for(sddl, labels, Some(current_user_sid))
}

/// [`classify_sink_sddl`] with the owner rule's reference SID optional (plan
/// 126.1-90, R7-B-WR-02). `Some(sid)`: a capped sink owned by `sid` passes the
/// owner rule (the writer path, relative to the current user). `None`: NO
/// account passes it, so every capped sink whose owner is not trusted is
/// [`LegacyReason::ForeignOwner`] (the account-independent verify verdict,
/// [`verify_verdict_of`]). No magic SID stands in for "nobody".
fn classify_sink_sddl_for(
    sddl: &str,
    labels: &[nono::MandatoryLabelAce],
    reference_sid: Option<&str>,
) -> SinkVerdict {
    let Some((owner, dacl)) = split_owner_dacl(sddl) else {
        return SinkVerdict::legacy(LegacyReason::Descriptor);
    };
    let Ok((flags, aces)) = parse_dacl_sddl(dacl) else {
        return SinkVerdict::legacy(LegacyReason::Descriptor);
    };
    if !dacl_flags_protected(flags) {
        return SinkVerdict::legacy(LegacyReason::Descriptor);
    }
    let mut owner_capped = false;
    for ace in &aces {
        match ace.ace_type {
            "D" => continue,
            "A" => {}
            _ => return SinkVerdict::legacy(LegacyReason::Descriptor),
        }
        if is_trusted_sid(ace.trustee) {
            continue;
        }
        let sid = alias_to_sid(ace.trustee);
        let mask = sddl_rights_to_mask(ace.rights);
        if !ace.flags.is_empty() {
            return SinkVerdict::legacy(LegacyReason::Descriptor);
        }
        if sid == USERS_SID && mask == HARDENED_SINK_USERS_RIGHTS {
            continue;
        }
        if sid == OWNER_RIGHTS_SID && mask & !HARDENED_SINK_OWNER_RIGHTS_MAX == 0 {
            owner_capped = true;
            continue;
        }
        return SinkVerdict::legacy(LegacyReason::Descriptor);
    }
    if !is_trusted_sid(owner) {
        if !owner_capped {
            return SinkVerdict::legacy(LegacyReason::Descriptor);
        }
        if Some(alias_to_sid(owner)) != reference_sid {
            return SinkVerdict::legacy(LegacyReason::ForeignOwner);
        }
    }
    if !labels_hardened(labels) {
        return SinkVerdict::legacy(LegacyReason::Label);
    }
    SinkVerdict::HARDENED
}

/// True when an SDDL ACE flag string carries INHERIT_ONLY (`IO`). Flags are
/// two-letter tokens (`OI`, `CI`, `NP`, `IO`, `ID`).
pub(crate) fn sddl_flags_inherit_only(flags: &str) -> bool {
    flags.as_bytes().chunks(2).any(|t| t == b"IO")
}

/// The ONE Ancestor rule (plan 126.1-56, plan checker blocker 3), over an
/// `O:<owner>D:<dacl>` SDDL as [`nono::walk_ancestors_no_follow`] reads it.
/// The sink's ancestors ([`sink_verdict`]) and the agent profile's ancestors
/// (`profile::agent_acl::classify_owner_dacl(_, AclRole::Ancestor)`, which
/// delegates here) are judged by this function and nothing else.
///
/// - the owner must be SYSTEM, Administrators or TrustedInstaller (an owner
///   holds implicit `WRITE_DAC`);
/// - a missing DACL or a NULL DACL fails (everyone has full access);
/// - an ACE type other than allow (`A`) or deny (`D`) fails (fail closed);
/// - deny ACEs and inherit-only ACEs are skipped (neither grants on this
///   object);
/// - no other trustee may hold a right in [`REACL_OR_DELETE_CLASS`].
///
/// # Errors
///
/// The violated rule, as text.
pub(crate) fn classify_ancestor_sddl(sddl: &str) -> std::result::Result<(), String> {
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
    let (flags, aces) = parse_dacl_sddl(&owner_start[d_at..])?;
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
        if is_trusted_sid(ace.trustee) || sddl_flags_inherit_only(ace.flags) {
            continue;
        }
        let bad = sddl_rights_to_mask(ace.rights) & REACL_OR_DELETE_CLASS;
        if bad != 0 {
            return Err(format!(
                "trustee {} holds write-class rights 0x{bad:08X} (ACE rights {})",
                ace.trustee, ace.rights
            ));
        }
    }
    Ok(())
}

/// The broad principals of the broad-grant rule: Everyone, Authenticated
/// Users, Users and Interactive (full SIDs; trustees are normalized with
/// [`alias_to_sid`] before the compare).
const BROAD_PRINCIPAL_SIDS: [&str; 4] = [
    EVERYONE_SID,
    AUTHENTICATED_USERS_SID,
    USERS_SID,
    INTERACTIVE_SID,
];

/// The broad-grant rule (plan 126.1-57, plan checker blocker 3): `true` when
/// Everyone, Authenticated Users, Users or Interactive holds any right in
/// [`REACL_OR_DELETE_CLASS`] on the object through an allow ACE that applies
/// to it (not inherit-only). Any user on the machine could then re-ACL,
/// re-own, rename or delete the sink, so [`ensure_sink_guarded`] writes no
/// receipt into it.
///
/// Deny ACEs never count (they only subtract). Fail closed: an unparseable
/// descriptor, a NULL DACL, or an ACE of any type other than allow/deny for
/// a broad principal counts as a broad grant.
pub(crate) fn broad_principal_can_reacl_or_delete(sddl: &str) -> bool {
    let Some((_, dacl)) = split_owner_dacl(sddl) else {
        return true;
    };
    let Ok((flags, aces)) = parse_dacl_sddl(dacl) else {
        return true;
    };
    if flags.contains("NO_ACCESS_CONTROL") {
        return true;
    }
    aces.iter().any(|ace| {
        if ace.ace_type == "D" || sddl_flags_inherit_only(ace.flags) {
            return false;
        }
        if !BROAD_PRINCIPAL_SIDS.contains(&alias_to_sid(ace.trustee)) {
            return false;
        }
        ace.ace_type != "A" || sddl_rights_to_mask(ace.rights) & REACL_OR_DELETE_CLASS != 0
    })
}

/// The fixed refusal text of the broad-grant rule (no SID, no contents).
const BROAD_GRANT_REFUSAL: &str = "grants Everyone, Authenticated Users, Users or Interactive a \
     right to re-ACL, re-own, rename or delete it (a broad grant); refusing to write receipts \
     into it";

/// The broad-grant refusal's ancestor form (plan 126.1-73, R6-B-IN-02): the
/// broad grant is on an ancestor of the sink, named before this text.
/// Mirrored by the broker (`MIRROR_BROAD_GRANT_ANCESTOR_REFUSAL`).
const BROAD_GRANT_ANCESTOR_REFUSAL: &str = "grants Everyone, Authenticated Users, Users or \
     Interactive a right to re-ACL, re-own, rename or delete it (a broad grant); refusing to \
     write receipts into the sink";

/// The note an ancestor broad grant carries when that ancestor is above the
/// sink's parent (the setup block changes only the sink and its parent),
/// after the ancestor's path. Mirrored by the broker
/// (`MIRROR_BROAD_GRANT_ABOVE_PARENT_NOTE`).
const BROAD_GRANT_ABOVE_PARENT_NOTE: &str = " is above the sink's parent; the commands below do \
     not change it: restore its stock ACL first.";

/// Whether two paths name the same object, by component (plan 126.1-56):
/// a verbatim prefix (`\\?\C:`, `\\?\UNC\`) compares equal to its plain
/// form, the drive letter and every `Normal` component compare ASCII
/// case-insensitively, everything else exactly, and the component counts
/// must agree. Never a string comparison.
fn same_path_by_component(a: &Path, b: &Path) -> bool {
    use std::path::{Component, Prefix};

    fn plain(p: Prefix<'_>) -> Prefix<'_> {
        match p {
            Prefix::VerbatimDisk(d) => Prefix::Disk(d),
            Prefix::VerbatimUNC(server, share) => Prefix::UNC(server, share),
            other => other,
        }
    }
    let mut left = a.components();
    let mut right = b.components();
    loop {
        match (left.next(), right.next()) {
            (None, None) => return true,
            (Some(Component::Prefix(x)), Some(Component::Prefix(y))) => {
                let same = match (plain(x.kind()), plain(y.kind())) {
                    (Prefix::Disk(p), Prefix::Disk(q)) => p.eq_ignore_ascii_case(&q),
                    (Prefix::UNC(s1, h1), Prefix::UNC(s2, h2)) => {
                        s1.eq_ignore_ascii_case(s2) && h1.eq_ignore_ascii_case(h2)
                    }
                    (p, q) => p == q,
                };
                if !same {
                    return false;
                }
            }
            (Some(Component::Normal(x)), Some(Component::Normal(y))) => {
                if !x.eq_ignore_ascii_case(y) {
                    return false;
                }
            }
            (Some(x), Some(y)) => {
                if x != y {
                    return false;
                }
            }
            _ => return false,
        }
    }
}

/// The sink verdict, read from the actual object (plan 126.1-56,
/// R5-B-CR-01):
///
/// 1. `dir` is opened with [`nono::open_directory_holding`] (a reparse point
///    at the sink, or a non-directory, is `Err`), and its owner, DACL and
///    every mandatory-label ACE are read through THAT handle and classified
///    for the current user ([`classify_sink_sddl`]);
/// 2. every ancestor is opened top-down, no-follow, by
///    [`nono::walk_ancestors_no_follow`] (a reparse point at ANY component,
///    or an ancestor whose final path differs, is `Err`), and the final path
///    of the sink handle must equal the walk's last entry joined with the
///    sink's name, by component: a redirected component is refused, never
///    followed;
/// 3. a Legacy leaf keeps its own reason (the leaf reason takes priority);
///    otherwise the first ancestor, top-down, that fails
///    [`classify_ancestor_sddl`] makes the sink
///    Legacy([`LegacyReason::UntrustedAncestor`]).
///
/// `dir` must be absolute. It is first brought to its long-form spelling
/// (`sink_long_form`, [`nono::long_path_name`]): the walk fails closed on an
/// 8.3 component. The conversion fixes spelling only.
///
/// # Errors
///
/// `Err` (never Legacy-by-default, and never "no label") on a relative path,
/// a path whose long form cannot be read, a reparse point or a
/// non-directory anywhere in the chain, a final path elsewhere, or a
/// descriptor, label, final path or current-user SID that cannot be read.
///
/// Test-only since plan 126.1-57: production callers take the holds with the
/// verdict ([`held_sink_verdict`]), so a verdict is never read and then
/// dropped before a write.
#[cfg(test)]
pub(crate) fn sink_verdict(dir: &Path) -> Result<SinkVerdict> {
    sink_verdict_with(dir, mandatory_label_aces_of_file).map(|held| held.verdict)
}

/// The sink and its parent, both opened with [`nono::open_directory_holding`]
/// (`FILE_LIST_DIRECTORY`, no `FILE_SHARE_DELETE`; plan 54 premise 2), so
/// neither can be renamed, deleted or swapped while this lives (plan
/// 126.1-57, R5-B-CR-01 hold half). Ancestors above the parent are only
/// walked (the non-holding open); plan 54 measured that holding the child
/// also pins its parent's name. `path` is the verified long-form spelling
/// that every write into the sink uses while this is held.
#[derive(Debug)]
pub(crate) struct HeldSink {
    path: PathBuf,
    sink: std::fs::File,
    _parent: std::fs::File,
}

impl HeldSink {
    /// The verified long-form sink path the holds name.
    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    /// Every mandatory-label ACE of the HELD sink, read through the holding
    /// handle (plan 126.1-74: the Legacy guard's label read-back), so the
    /// object read is the object classified and written.
    fn labels(&self) -> Result<Vec<nono::MandatoryLabelAce>> {
        mandatory_label_aces_of_file(&self.sink, &self.path)
    }
}

/// A [`SinkVerdict`] read from the held sink, with the owner+DACL SDDL it
/// was read from, the first walked ancestor carrying a broad grant, and the
/// holds themselves.
#[derive(Debug)]
pub(crate) struct HeldVerdict {
    pub(crate) verdict: SinkVerdict,
    sddl: String,
    /// Every mandatory-label ACE the verdict was read from (plan 126.1-75):
    /// [`legacy_guard_action`] needs them for `ForeignOwner`, which
    /// [`classify_sink_sddl`] decides BEFORE its label step.
    labels: Vec<nono::MandatoryLabelAce>,
    /// The first walked ancestor, top-down, on which
    /// [`broad_principal_can_reacl_or_delete`] holds (plan 126.1-73,
    /// R6-B-IN-02). The broad-grant rule is separate from the Ancestor rule,
    /// so this is computed for every verdict, Legacy leaf or not, and also
    /// under the test-only trusted-chain seam.
    broad_ancestor: Option<PathBuf>,
    /// The first walked ancestor, top-down, that fails
    /// [`classify_ancestor_sddl`] (`None` under the test-only trusted-chain
    /// seam), computed for EVERY verdict, whatever the leaf (plan 126.1-90):
    /// the verify verdict ([`HeldVerdict::verify_verdict`]) re-applies it
    /// without a second walk. The writer `verdict` composes it exactly as
    /// before (only over a Hardened leaf).
    ancestor: Option<PathBuf>,
    /// The test-only ForeignOwner seam's outcome for this sink (always
    /// `false` in a non-test build), kept for the verify verdict.
    forced_foreign_owner: bool,
    /// The test-only verify-owner seam's outcome for this sink (always
    /// `false` in a non-test build; plan 126.1-90).
    owner_trusted_by_seam: bool,
    pub(crate) held: HeldSink,
}

// The verify-side accessors (plan 126.1-90). `nono receipt verify`
// (`receipt_commands.rs`, the `nono` binary) is their only caller; this file
// is also `#[path]`-included by `nono-agentd`, which has no verify command, so
// that binary alone would see them as unused. The allow is scoped to this one
// impl block (rustc treats an allowed item as live, so the private helpers it
// calls are not masked), and the methods are exercised by the `nono` binary
// and by the tests of both modules.
#[allow(dead_code)]
impl HeldVerdict {
    /// The held sink's owner SID, read from the SDDL the verdict was read
    /// from (an alias is expanded to its full SID). `None` when the SDDL has
    /// no owner part. Information only (plan 126.1-90): `nono receipt verify`
    /// reports it as `sink_owner_sid`.
    pub(crate) fn owner_sid(&self) -> Option<String> {
        split_owner_dacl(&self.sddl).map(|(owner, _)| alias_to_sid(owner).to_string())
    }

    /// The ACCOUNT-INDEPENDENT verify-time verdict of the held sink (plan
    /// 126.1-90, R7-B-WR-02): [`verify_verdict_of`] over the stored SDDL,
    /// labels and Ancestor outcome. Nothing is re-read or re-walked. Unlike
    /// [`HeldVerdict::verdict`] (relative to the current user, plan 54
    /// premise 3), this is the same for every account that runs verify, the
    /// sink's owner included.
    pub(crate) fn verify_verdict(&self) -> SinkVerdict {
        verify_verdict_of(
            &self.sddl,
            &self.labels,
            self.ancestor.as_deref(),
            self.forced_foreign_owner,
            self.owner_trusted_by_seam,
        )
    }
}

// Verify-only, as the `impl HeldVerdict` block above (plan 126.1-90).
#[allow(dead_code)]
impl SinkVerdict {
    /// The `nono receipt verify` exit code (plan 126.1-90): 0 ONLY when every
    /// expected segment verified AND the verify-time sink verdict is
    /// Hardened; 2 when every segment verified on a sink that is not; 1 when
    /// a segment did not verify (an unclassified sink is always 1, decided
    /// by the caller, which has no verdict for it).
    pub(crate) fn verify_exit_code(all_verified: bool, sink_hardened: bool) -> u8 {
        match (all_verified, sink_hardened) {
            (true, true) => 0,
            (true, false) => 2,
            (false, _) => 1,
        }
    }
}

/// The account-independent verify-time sink verdict (plan 126.1-90,
/// R7-B-WR-02; the orchestrator's more restrictive option after plan check
/// 1), as a pure function over a held descriptor, so the production method
/// and the synthetic-descriptor test share one path:
///
/// 1. the leaf rule with NO reference SID ([`classify_sink_sddl_for`] with
///    `None`): any OWNER-RIGHTS-capped sink whose owner is not SYSTEM,
///    Administrators or TrustedInstaller is `ForeignOwner`, for every
///    verifier, the creator included. The writer SID is NOT a safe
///    reference: owner == writer is exactly the ForeignOwner case (a user B
///    who owns a capped sink and holds a pre-cap WRITE_DAC handle, plan 54
///    premise 3, can replace V's segment with a chain-valid one of B's, which
///    a writer-relative rule would call Hardened);
/// 2. the stored Ancestor outcome: over a Hardened or `ForeignOwner` leaf, a
///    failing ancestor gives `UntrustedAncestor` (both are Legacy; the
///    ancestor finding names a path, and the owner finding is now the
///    default for every user-owned sink). A `Descriptor` or `Label` leaf
///    keeps its reason;
/// 3. the test-only ForeignOwner seam, last, as in the writer verdict.
///
/// `owner_trusted_by_seam` is the test-only verify-owner seam (constant
/// `false` in a non-test build): it lets a Hardened-path test treat its own
/// scratch sink's owner as trusted.
fn verify_verdict_of(
    sddl: &str,
    labels: &[nono::MandatoryLabelAce],
    ancestor: Option<&Path>,
    forced_foreign: bool,
    owner_trusted_by_seam: bool,
) -> SinkVerdict {
    let mut verdict = classify_sink_sddl_for(sddl, labels, None);
    if owner_trusted_by_seam && verdict.reason == LegacyReason::ForeignOwner {
        let owner = split_owner_dacl(sddl).map(|(owner, _)| alias_to_sid(owner));
        verdict = classify_sink_sddl_for(sddl, labels, owner);
    }
    if matches!(
        verdict.reason,
        LegacyReason::None | LegacyReason::ForeignOwner
    ) {
        if let Some(ancestor) = ancestor {
            verdict = SinkVerdict::legacy(LegacyReason::UntrustedAncestor(ancestor.to_path_buf()));
        }
    }
    if forced_foreign {
        verdict = SinkVerdict::legacy(LegacyReason::ForeignOwner);
    }
    verdict
}

/// The SID the writer-relative sink rule compares a capped sink's owner with:
/// the current user's, or, in a test build only, the SID a
/// [`verifier_sid_seam::As`] injects on this thread (plan 126.1-90). The
/// verify verdict ([`verify_verdict_of`]) never reads it.
fn classification_user_sid() -> Result<String> {
    #[cfg(test)]
    if let Some(sid) = verifier_sid_seam::injected() {
        return Ok(sid);
    }
    current_user_sid_string()
}

/// TEST-ONLY verifier-SID seam (plan 126.1-90): while a
/// [`verifier_sid_seam::As`] lives, every verdict read ON THIS THREAD
/// classifies the writer-relative rule as if the current user were the
/// injected SID, so a test can show the verify verdict is the same for two
/// accounts (and that the writer verdict is not). It has no effect on the
/// verify verdict. Compiled only under `cfg(test)`.
#[cfg(test)]
pub(crate) mod verifier_sid_seam {
    use std::cell::RefCell;

    thread_local! {
        static SID: RefCell<Option<String>> = const { RefCell::new(None) };
    }

    /// The injected SID, if any.
    pub(crate) fn injected() -> Option<String> {
        SID.with(|s| s.borrow().clone())
    }

    /// RAII: the SID is injected while this lives.
    pub(crate) struct As;

    impl As {
        /// Inject `sid` on this thread.
        pub(crate) fn sid(sid: &str) -> Self {
            SID.with(|s| *s.borrow_mut() = Some(sid.to_string()));
            Self
        }
    }

    impl Drop for As {
        fn drop(&mut self) {
            SID.with(|s| *s.borrow_mut() = None);
        }
    }
}

/// TEST-ONLY verify-owner seam (plan 126.1-90): while a
/// [`verify_trusted_owner_seam::Trust`] for a scratch root lives, the VERIFY
/// verdict of a sink under that root ON THIS THREAD treats the sink's owner
/// as trusted, so a test of a Hardened-path verify property can run on a
/// scratch sink the test user owns. It never changes the writer verdict, it
/// has no feature flag or environment switch, and the non-test build has the
/// constant `false` in its place.
#[cfg(test)]
pub(crate) mod verify_trusted_owner_seam {
    use std::cell::RefCell;
    use std::path::{Path, PathBuf};

    thread_local! {
        static ROOT: RefCell<Option<PathBuf>> = const { RefCell::new(None) };
    }

    /// True when `dir` (the long-form sink path) lies under the trusted
    /// root, by component.
    pub(crate) fn trusts(dir: &Path) -> bool {
        ROOT.with(|r| {
            r.borrow()
                .as_deref()
                .is_some_and(|root| dir.starts_with(root))
        })
    }

    /// RAII: the root is trusted while this lives.
    pub(crate) struct Trust;

    impl Trust {
        /// Trust sinks under `root` (kept in long form, as the verdict reads
        /// the sink path).
        pub(crate) fn root(root: &Path) -> Self {
            let root = nono::long_path_name(root).unwrap_or_else(|_| root.to_path_buf());
            ROOT.with(|r| *r.borrow_mut() = Some(root));
            Self
        }
    }

    impl Drop for Trust {
        fn drop(&mut self) {
            ROOT.with(|r| *r.borrow_mut() = None);
        }
    }
}

/// [`sink_verdict`], returning the holding handles (sink and parent) and the
/// sink's SDDL, with the label reader injected so the fail-closed label rule
/// is testable (a readable DACL and an unreadable label need the same
/// `READ_CONTROL`, so no on-disk object separates them).
fn sink_verdict_with(
    dir: &Path,
    read_labels: impl FnOnce(&std::fs::File, &Path) -> Result<Vec<nono::MandatoryLabelAce>>,
) -> Result<HeldVerdict> {
    let long = sink_long_form(dir)?;
    let dir = long.as_path();
    // TEST-ONLY trusted-chain seam (plan 126.1-56, plan checker blocker 2):
    // a scratch sink under %TEMP% has user-owned ancestors, so the Ancestor
    // RULE is skipped for a sink under a `with_trusted_chain` root. The walk
    // (reparse refusal, final-path check) still runs. No such seam exists in
    // a non-test build.
    #[cfg(test)]
    let chain_trusted_by_seam = test_sink_root::trusts_chain_of(dir);
    #[cfg(not(test))]
    let chain_trusted_by_seam = false;

    let sink = open_directory_holding(dir)?;
    let sddl = owner_dacl_sddl_of_file(&sink, dir)?;
    let labels = read_labels(&sink, dir)?;
    let current_user = classification_user_sid()?;
    let leaf = classify_sink_sddl(&sddl, &labels, &current_user);

    let walked = walk_ancestors_no_follow(dir)?;
    check_sink_final_path(&sink, dir, &walked)?;
    let parent = hold_walked_parent(&walked)?;

    // The Ancestor rule's outcome, computed whatever the leaf (plan
    // 126.1-90: the verify verdict needs it for a ForeignOwner leaf too).
    let ancestor = if chain_trusted_by_seam {
        None
    } else {
        walked
            .iter()
            .find(|(_, ancestor_sddl)| classify_ancestor_sddl(ancestor_sddl).is_err())
            .map(|(ancestor, _)| ancestor.clone())
    };
    // The writer verdict composes it as before: only over a Hardened leaf.
    let mut verdict = leaf;
    if verdict.shape == SinkShape::Hardened {
        if let Some(ancestor) = &ancestor {
            verdict = SinkVerdict::legacy(LegacyReason::UntrustedAncestor(ancestor.clone()));
        }
    }
    // TEST-ONLY verdict seam (plan 126.1-75): a foreign owner cannot be set
    // without elevation, so a test can force `Legacy(ForeignOwner)` on a sink
    // it created. No such seam exists in a non-test build.
    #[cfg(test)]
    let forced_foreign_owner = foreign_owner_seam::forces(dir);
    #[cfg(not(test))]
    let forced_foreign_owner = false;
    if forced_foreign_owner {
        verdict = SinkVerdict::legacy(LegacyReason::ForeignOwner);
    }
    // TEST-ONLY verify-owner seam (plan 126.1-90): read by the verify verdict
    // only. No such seam exists in a non-test build.
    #[cfg(test)]
    let owner_trusted_by_seam = verify_trusted_owner_seam::trusts(dir);
    #[cfg(not(test))]
    let owner_trusted_by_seam = false;
    // The broad-grant rule over every walked ancestor (plan 126.1-73): not
    // skipped by the trusted-chain seam, which covers the Ancestor rule only.
    let broad_ancestor = walked
        .iter()
        .find(|(_, ancestor_sddl)| broad_principal_can_reacl_or_delete(ancestor_sddl))
        .map(|(ancestor, _)| ancestor.clone());
    Ok(HeldVerdict {
        verdict,
        sddl,
        labels,
        broad_ancestor,
        ancestor,
        forced_foreign_owner,
        owner_trusted_by_seam,
        held: HeldSink {
            path: long,
            sink,
            _parent: parent,
        },
    })
}

/// The sink path the verdict and the writes use: `dir` (which must be
/// absolute) in long form ([`nono::long_path_name`], orchestrator addendum to
/// plan 126.1-57). The walk fails closed on an 8.3 component, so a short
/// `%TEMP%` (a CI runner's `C:\Users\RUNNER~1`) or a short `%PROGRAMDATA%`
/// would otherwise make every verdict `Err`. The conversion fixes spelling
/// only: a junction keeps its name and the no-follow opens refuse it, and the
/// walk's final-path check stays the authority. A conversion failure is
/// `Err`, never the input spelling.
fn sink_long_form(dir: &Path) -> Result<PathBuf> {
    if !dir.is_absolute() {
        return Err(NonoError::Io(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("the sink path {} is not absolute", dir.display()),
        )));
    }
    long_path_name(dir)
}

/// Hold the sink's parent (the walk's last entry) with
/// [`nono::open_directory_holding`], and require its final path to be the
/// walked parent, by component.
fn hold_walked_parent(walked: &[(PathBuf, String)]) -> Result<std::fs::File> {
    let invalid =
        |what: String| NonoError::Io(std::io::Error::new(std::io::ErrorKind::InvalidData, what));
    let (parent, _) = walked
        .last()
        .ok_or_else(|| invalid("the sink path has no parent directory".to_string()))?;
    let held = open_directory_holding(parent)?;
    let final_path = final_path_of_handle(&held).map_err(|e| {
        NonoError::Io(std::io::Error::new(
            e.kind(),
            format!(
                "reading the final path of the sink parent {}: {e}",
                parent.display()
            ),
        ))
    })?;
    if !same_path_by_component(&final_path, parent) {
        return Err(invalid(format!(
            "the sink parent {} resolves elsewhere: it opens as {}",
            parent.display(),
            final_path.display()
        )));
    }
    Ok(held)
}

/// The final path of the held sink handle must be the walk's last entry (the
/// sink's parent, opened no-follow) joined with the sink's own name,
/// compared by component.
fn check_sink_final_path(
    sink: &std::fs::File,
    dir: &Path,
    walked: &[(PathBuf, String)],
) -> Result<()> {
    let invalid =
        |what: String| NonoError::Io(std::io::Error::new(std::io::ErrorKind::InvalidData, what));
    let name = dir
        .file_name()
        .ok_or_else(|| invalid(format!("the sink path {} has no final name", dir.display())))?;
    let (parent, _) = walked.last().ok_or_else(|| {
        invalid(format!(
            "the sink path {} has no parent directory",
            dir.display()
        ))
    })?;
    let final_path = final_path_of_handle(sink).map_err(|e| {
        NonoError::Io(std::io::Error::new(
            e.kind(),
            format!("reading the final path of the sink {}: {e}", dir.display()),
        ))
    })?;
    let expected = parent.join(name);
    if !same_path_by_component(&final_path, &expected) {
        return Err(invalid(format!(
            "the sink {} resolves elsewhere: it opens as {}",
            dir.display(),
            final_path.display()
        )));
    }
    Ok(())
}

/// The DACL a sink the writer creates itself gets, atomically: SYSTEM and
/// Administrators full and inheritable, Users [`HARDENED_SINK_USERS_RIGHTS`]
/// not inheritable, OWNER RIGHTS read/traverse not inheritable (so the
/// creating user holds no WRITE_DAC on it).
///
/// `pub(crate)` since plan 126.1-78: `receipt_commands`' tests build a
/// Hardened scratch sink with this exact shape.
pub(crate) fn hardened_sink_entries() -> Vec<ProtectedAce> {
    vec![
        ProtectedAce {
            sid: SYSTEM_SID.to_string(),
            mask: PROTECTED_ACE_FULL_CONTROL,
            inherit: true,
        },
        ProtectedAce {
            sid: ADMINISTRATORS_SID.to_string(),
            mask: PROTECTED_ACE_FULL_CONTROL,
            inherit: true,
        },
        ProtectedAce {
            sid: USERS_SID.to_string(),
            mask: HARDENED_SINK_USERS_RIGHTS,
            inherit: false,
        },
        ProtectedAce {
            sid: OWNER_RIGHTS_SID.to_string(),
            mask: HARDENED_SINK_OWNER_RIGHTS_MAX,
            inherit: false,
        },
    ]
}

/// The exact protected DACL of every chain file `<session_id>.jsonl`.
pub(crate) fn chain_file_entries(user_sid: &str) -> Vec<ProtectedAce> {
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
            sid: user_sid.to_string(),
            mask: CHAIN_FILE_USER_RIGHTS,
            inherit: false,
        },
        ProtectedAce {
            sid: OWNER_RIGHTS_SID.to_string(),
            mask: CHAIN_FILE_OWNER_RIGHTS,
            inherit: false,
        },
    ]
}

/// Check an existing chain file's owner+DACL SDDL against the exact
/// [`chain_file_entries`] shape. The owner must be the current user, or
/// SYSTEM/Administrators (the default owner of objects an elevated
/// administrator creates; those principals hold full control anyway).
///
/// `pub(crate)` since plan 126.1-62: `nono receipt verify` checks every
/// segment it reads with this same rule, passing the writer SID named by the
/// file's single non-trusted ACE (`receipt_commands.rs`).
///
/// # Errors
///
/// A short reason naming what differs.
pub(crate) fn check_chain_file_shape(
    sddl: &str,
    user_sid: &str,
) -> std::result::Result<(), String> {
    let (owner, dacl) =
        split_owner_dacl(sddl).ok_or_else(|| "not an owner+DACL descriptor".to_string())?;
    let owner_sid = alias_to_sid(owner);
    if owner_sid != user_sid && owner_sid != SYSTEM_SID && owner_sid != ADMINISTRATORS_SID {
        return Err(format!("owner {owner} is not the current user"));
    }
    let (flags, aces) = parse_dacl_sddl(dacl)?;
    if !dacl_flags_protected(flags) {
        return Err("the DACL is not protected".to_string());
    }
    let mut want: Vec<(String, u32)> = chain_file_entries(user_sid)
        .into_iter()
        .map(|e| (e.sid, e.mask))
        .collect();
    if aces.len() != want.len() {
        return Err(format!(
            "{} ACEs, expected exactly {}",
            aces.len(),
            want.len()
        ));
    }
    for ace in &aces {
        if ace.ace_type != "A" || !ace.flags.is_empty() {
            return Err(format!(
                "unexpected ACE type/flags {:?}/{:?}",
                ace.ace_type, ace.flags
            ));
        }
        let key = (
            alias_to_sid(ace.trustee).to_string(),
            sddl_rights_to_mask(ace.rights),
        );
        match want.iter().position(|w| *w == key) {
            Some(i) => {
                want.swap_remove(i);
            }
            None => {
                return Err(format!(
                    "unexpected ACE for {} with rights {}",
                    ace.trustee, ace.rights
                ))
            }
        }
    }
    Ok(())
}

/// `true` when the sink's owner+DACL SDDL (read by the holding handle, see
/// [`HeldVerdict`]) holds any ACE (allow or deny) for `sid`.
fn sink_dacl_has_ace_for(sddl: &str, dir: &Path, sid: &str) -> Result<bool> {
    let (_, dacl) = split_owner_dacl(sddl).ok_or_else(|| {
        NonoError::Snapshot(format!(
            "receipt_sink: unexpected descriptor shape on {}",
            dir.display()
        ))
    })?;
    let (_, aces) = parse_dacl_sddl(dacl).map_err(|e| {
        NonoError::Snapshot(format!(
            "receipt_sink: cannot parse the DACL of {}: {e}",
            dir.display()
        ))
    })?;
    Ok(aces.iter().any(|a| alias_to_sid(a.trustee) == sid))
}

/// Characters that end or alter a PowerShell single-quoted string, or a
/// command line, so a sink path holding one is refused, never escaped. Besides
/// `'`, PowerShell treats the Unicode single quotation marks as quotes, and
/// `New-Item -Path` treats `[`/`]` as wildcards.
fn is_unsafe_command_char(c: char) -> bool {
    matches!(
        c,
        '\'' | '\u{2018}' | '\u{2019}' | '\u{201A}' | '\u{201B}' | '[' | ']'
    ) || c.is_control()
}

/// `path` as text to place inside PowerShell single quotes in a printed
/// elevated command: the `\\?\` (or `\\?\UNC\`) prefix of a canonical path is
/// dropped for display only (never compared). The one quoting rule for every
/// printed remedy (the sink setup block and the agent-profile ACL remedies).
///
/// # Errors
///
/// `Err` when the path is empty, not valid Unicode, or holds a character
/// [`is_unsafe_command_char`] refuses.
pub(crate) fn command_path_text(path: &Path) -> Result<String> {
    let raw = path.to_str().ok_or_else(|| {
        NonoError::Snapshot("receipt_sink: the path is not valid Unicode".to_string())
    })?;
    let shown = if let Some(unc) = raw.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{unc}")
    } else if let Some(local) = raw.strip_prefix(r"\\?\") {
        local.to_string()
    } else {
        raw.to_string()
    };
    if shown.is_empty() || shown.chars().any(is_unsafe_command_char) {
        return Err(NonoError::Snapshot(format!(
            "receipt_sink: the path {shown:?} holds a quote, bracket or control character; \
             refusing to render commands for it"
        )));
    }
    Ok(shown)
}

/// The header line of every printed remedy block (the sink setup block and
/// the agent-profile ACL remedies). Each line after it, up to
/// [`REMEDY_TERMINATOR`], is one command meant to be pasted into an elevated
/// PowerShell (R4-B-WR-02).
pub(crate) const REMEDY_HEADER: &str = "Run from an ELEVATED PowerShell, one line at a time:";

/// The prose line that ends every printed remedy block (plan 126.1-58,
/// R5-B-IN-03 / R5-C-IN-12). Whatever a caller appends to the rendered error
/// (`NonoError`'s ` (HRESULT: 0x..)` suffix, a wrapping reason) lands on THIS
/// line, never on a command line.
pub(crate) const REMEDY_TERMINATOR: &str =
    "End of the elevated commands; nothing on or after this line is a command. Re-run nono \
     once every line above has completed.";

/// icacls rights Users keep on an ancestor (and on the sink's parent) so a
/// non-elevated receipt writer can still create the sink under it: `WD` =
/// FILE_ADD_FILE, `AD` = FILE_ADD_SUBDIRECTORY. Both are in the tolerated set
/// of the Ancestor rule (asserted by
/// `agent_acl_ancestor_hint_passes_ancestor_rule`).
pub(crate) const ANCESTOR_USERS_CREATE_ICACLS: &str = "(CI)(WD,AD)";

/// [`REMEDY_HEADER`], one command per line, then [`REMEDY_TERMINATOR`]. No
/// command line carries prose, and the block always ends on prose.
pub(crate) fn render_command_block(commands: &[String]) -> String {
    let mut block = String::from(REMEDY_HEADER);
    for command in commands {
        block.push('\n');
        block.push_str(command);
    }
    block.push('\n');
    block.push_str(REMEDY_TERMINATOR);
    block
}

/// The elevated commands that bring a NON-system directory `a` (already
/// rendered by [`command_path_text`]) to the shape the Ancestor rule accepts,
/// from any starting state: owned by Administrators, inheritance removed,
/// SYSTEM/Administrators full, Users read plus
/// [`ANCESTOR_USERS_CREATE_ICACLS`]. The one text for the agent-profile
/// ancestor remedy and the sink's parent lines.
///
/// `/reset` runs before `/inheritance:r /grant:r` (plan 126.1-79,
/// R6-B-WR-04): `/inheritance:r` drops only INHERITED ACEs and `/grant:r`
/// replaces only the named SIDs' grants, so without it an explicit ACE for
/// any other principal (a foreign user, Everyone, CREATOR OWNER) survives.
/// `/reset` without `/T` rewrites only `a`'s own ACL; it does not walk the
/// subtree. Its inheritable ACEs still propagate to the children of `a` that
/// inherit (Windows auto-inheritance), exactly as the next line's do. In the
/// sink setup block the records are frozen before these lines run and the
/// sink is then set `/inheritance:r`, so no record's access changes.
pub(crate) fn ancestor_commands(a: &str) -> Vec<String> {
    vec![
        format!("takeown /F '{a}' /A"),
        format!("icacls '{a}' /reset"),
        format!(
            "icacls '{a}' /inheritance:r /grant:r \"*S-1-5-18:(OI)(CI)F\" \
             \"*S-1-5-32-544:(OI)(CI)F\" \"*S-1-5-32-545:(OI)(CI)RX\""
        ),
        format!("icacls '{a}' /grant \"*S-1-5-32-545:{ANCESTOR_USERS_CREATE_ICACLS}\""),
    ]
}

/// A volume root or a direct child of one (`C:\`, `C:\ProgramData`): a
/// system object no printed remedy re-owns or re-ACLs.
pub(crate) fn is_system_directory(dir: &Path) -> bool {
    dir.components().count() <= 3
}

/// The elevated command that stops the paste when `p` is a link (any
/// reparse point): a pipeline, so it is one parseable line.
fn link_check_command(p: &str) -> String {
    [
        "Get-Item -LiteralPath '",
        p,
        "' -Force -ErrorAction SilentlyContinue | Where-Object { $_.Attributes -match \
         'ReparsePoint' \x7d | ForEach-Object { throw ('stop: ' + $_.FullName + ' is a link or \
         reparse point; run none of the remaining lines') \x7d",
    ]
    .concat()
}

/// The sink setup block in its parts (plan 126.1-58). [`Self::commands`]
/// orders them: `preflight`, `parent`, `sink`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SinkSetupBlock {
    /// Prose, printed before the header; never a command.
    pub(crate) notes: Vec<String>,
    /// Refuse a link at the parent and at the sink, create the sink, FREEZE
    /// its existing direct children (reparse-point children skipped;
    /// hard-linked records are frozen), list the skipped reparse points.
    pub(crate) preflight: Vec<String>,
    /// Harden the sink's parent ([`ancestor_commands`]: take ownership,
    /// `/reset`, the protected grants, the Users create grant), clearing
    /// any explicit ACE on it; empty when the parent is a system directory
    /// ([`is_system_directory`]).
    pub(crate) parent: Vec<String>,
    /// The four sink commands: take ownership, reset, the protected
    /// three-ACE DACL, replace any Low label with Medium.
    pub(crate) sink: Vec<String>,
}

impl SinkSetupBlock {
    /// Every command, in the order they must run.
    pub(crate) fn commands(&self) -> Vec<String> {
        self.preflight
            .iter()
            .chain(&self.parent)
            .chain(&self.sink)
            .cloned()
            .collect()
    }
}

/// The elevated PowerShell commands, in parts, that bring `sink` to the
/// hardened shape from any starting state (plan 126.1-58, R5-B-IN-05,
/// R5-C-IN-01):
///
/// 1. stop when the parent or the sink is a link (`throw`);
/// 2. create the sink;
/// 3. FREEZE each existing direct child that is not a reparse point
///    (inherited ACEs copied to explicit), then list the skipped reparse
///    points. The filter is the ReparsePoint ATTRIBUTE, the same test as
///    the link checks, so a hard-linked record (PowerShell's
///    `LinkType = HardLink`) is frozen like any other (plan 126.1-79,
///    R6-B-IN-05); freezing it also freezes the same file under its other
///    names, wherever they are, since a DACL belongs to the file, not the
///    name (plan 126.1-90, R7-B-IN-02, stated in the notes). Running the freeze FIRST means no later command changes
///    an existing record's effective access, and no record is moved,
///    rewritten or deleted;
/// 4. harden the parent ([`ancestor_commands`], `/reset` included, so an
///    explicit foreign ACE on it is removed) unless it is a system
///    directory;
/// 5. take ownership of the sink for Administrators, reset, set the
///    three-ACE protected DACL, and replace any Low label with Medium.
///
/// Paths are rendered without a `\\?\` prefix (display only, never compared)
/// and single-quoted.
///
/// # Errors
///
/// `Err` when a path is not valid Unicode or holds a character
/// [`is_unsafe_command_char`] refuses.
pub(crate) fn sink_setup_block(sink: &Path) -> Result<SinkSetupBlock> {
    let shown = command_path_text(sink)?;
    let p = shown.as_str();
    let parent = sink.parent().filter(|d| !is_system_directory(d));
    let parent_text = parent.map(command_path_text).transpose()?;

    let mut notes = vec![
        "If a line stops with an error, run none of the remaining lines; inspect the path it \
         names first."
            .to_string(),
        "Existing records are frozen first (their inherited access is copied to explicit \
         access), so no record is moved, rewritten or deleted and none changes effective \
         access; hard-linked records are frozen too, and freezing one also freezes the same \
         file under its other names, wherever they are (a DACL belongs to the file, not the \
         name); only reparse-point children (junctions, symbolic links) are skipped and \
         listed, never frozen."
            .to_string(),
        "These commands cannot revoke a handle another user opened on the sink or a record \
         before they ran; end those sessions before relying on the hardened shape."
            .to_string(),
        "A sink an administrator did not create may instead be replaced by a fresh one: rename \
         it (the old one keeps its records under the new name) and let nono create the new sink \
         hardened. That is the operator's choice; the commands below harden it in place."
            .to_string(),
    ];
    let mut preflight = Vec::new();
    match (&parent_text, sink.parent()) {
        (Some(pt), _) => preflight.push(link_check_command(pt)),
        (None, Some(sys)) => notes.push(format!(
            "The sink's parent {} is a system directory (a volume root or a direct child of \
             one); nono prints no ownership or ACL change for it.",
            sys.display()
        )),
        (None, None) => {}
    }
    preflight.push(link_check_command(p));
    preflight.push(format!(
        "New-Item -ItemType Directory -Force -Path '{p}' | Out-Null"
    ));
    preflight.push(
        [
            "Get-ChildItem -LiteralPath '",
            p,
            "' -Force | Where-Object { -not ($_.Attributes -match 'ReparsePoint') \x7d | \
             ForEach-Object { icacls $_.FullName /inheritance:d /Q \x7d",
        ]
        .concat(),
    );
    preflight.push(
        [
            "Get-ChildItem -LiteralPath '",
            p,
            "' -Force | Where-Object { $_.Attributes -match 'ReparsePoint' \x7d | ForEach-Object \
             { 'skipped link (not frozen): ' + $_.FullName \x7d",
        ]
        .concat(),
    );
    Ok(SinkSetupBlock {
        notes,
        preflight,
        parent: parent_text
            .as_deref()
            .map_or_else(Vec::new, ancestor_commands),
        sink: vec![
            format!("takeown /F '{p}' /A"),
            format!("icacls '{p}' /reset"),
            format!(
                "icacls '{p}' /inheritance:r /grant:r \"*S-1-5-18:(OI)(CI)(F)\" \
                 \"*S-1-5-32-544:(OI)(CI)(F)\" \"*S-1-5-32-545:(RD,X,RA,REA,RC,S,WD,AD)\""
            ),
            format!("icacls '{p}' /setintegritylevel M"),
        ],
    })
}

/// Every command of [`sink_setup_block`], in order (tests; production
/// renders the block with its notes).
///
/// # Errors
///
/// As [`sink_setup_block`].
#[cfg(test)]
pub(crate) fn sink_setup_commands(sink: &Path) -> Result<Vec<String>> {
    Ok(sink_setup_block(sink)?.commands())
}

/// Run ONE printed remedy line exactly as rendered, in Windows PowerShell
/// (tests, plan 126.1-79). The line goes through `-EncodedCommand`
/// (UTF-16LE, base64), so no argv quoting can alter the printed text: the
/// live tests prove the PRINTED commands, not a re-typed equivalent.
///
/// # Errors
///
/// `Err` when powershell.exe cannot be started (a failure, never a skip).
#[cfg(test)]
pub(crate) fn run_printed_line(line: &str) -> std::io::Result<std::process::Output> {
    let utf16: Vec<u8> = line.encode_utf16().flat_map(u16::to_le_bytes).collect();
    std::process::Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-EncodedCommand"])
        .arg(nono::trust::base64::base64_encode(&utf16))
        .output()
}

/// Why a sink hint is printed (plan 126.1-58, R5-B-IN-03, plan checker
/// warning 8). Each cause has its own first sentence; all share the setup
/// block and the prose terminator.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SinkHintCause {
    /// A missing sink (or its parent) could not be created.
    CreateFailed,
    /// The sink could not be held, or its descriptor or label could not be
    /// READ (never reported as an "apply" failure).
    DescriptorUnreadable,
    /// A Legacy sink whose DENY ACE or label this account could not write.
    LegacyGuardFailed,
    /// A Legacy sink with a broad grant ([`broad_principal_can_reacl_or_delete`]).
    BroadGrant,
    /// A Legacy sink the guard does not write ([`legacy_guard_action`] says
    /// `Unguarded`, plan 126.1-75): the receipt IS written, with this warning
    /// and the remedy. Not an error.
    LegacyUnguarded,
}

impl SinkHintCause {
    /// The cause's first sentence, naming the sink.
    fn first_sentence(self, shown: &str) -> String {
        self.first_sentence_with(shown, None)
    }

    /// [`SinkHintCause::first_sentence`], with the [`LegacyReason`] the
    /// LegacyUnguarded cause names (plan 126.1-75; production always gives
    /// it, and every other cause ignores it).
    fn first_sentence_with(self, shown: &str, reason: Option<&LegacyReason>) -> String {
        match self {
            Self::CreateFailed => {
                format!("the receipt sink {shown} could not be created in the hardened shape.")
            }
            Self::DescriptorUnreadable => format!(
                "the receipt sink {shown} could not be read: it could not be held, or its \
                 security descriptor or label could not be read, so it cannot be classified."
            ),
            Self::LegacyGuardFailed => format!(
                "the receipt sink {shown} is not in the hardened shape, and this account cannot \
                 guard it."
            ),
            Self::BroadGrant => format!(
                "any local user can re-ACL or delete records on this sink; nono does not write \
                 there. The receipt sink {shown} {BROAD_GRANT_REFUSAL}."
            ),
            Self::LegacyUnguarded => {
                let why = reason.map(|r| format!(" ({r})")).unwrap_or_default();
                format!(
                    "the receipt sink {shown} is not in the hardened shape{why}; \
                     {LEGACY_UNGUARDED_CONSEQUENCE}"
                )
            }
        }
    }

    /// The BroadGrant cause's second first-sentence form (plan 126.1-73,
    /// R6-B-IN-02): the broad grant is on `ancestor`, an ancestor of the
    /// sink. Same lead as [`SinkHintCause::BroadGrant`]'s own form, so the
    /// cause stays one cause.
    fn broad_ancestor_first_sentence(shown: &str, ancestor: &str) -> String {
        format!(
            "any local user can re-ACL or delete records on this sink; nono does not write \
             there. An ancestor of the receipt sink {shown}, {ancestor}, \
             {BROAD_GRANT_ANCESTOR_REFUSAL}."
        )
    }
}

/// The sink-specific remedy text (R4-B-WR-03, plan 126.1-58): the cause's
/// first sentence, prose notes, [`REMEDY_HEADER`], one command per line,
/// then [`REMEDY_TERMINATOR`], so whatever the caller appends (the
/// ` (HRESULT: 0x..)` suffix, a RequireReceipts wrapping) lands on prose.
/// Never suggests a per-user grant and never mentions the user profile or
/// the working directory.
fn sink_hint_text(sink: &Path, cause: SinkHintCause) -> String {
    render_sink_hint(
        sink,
        cause.first_sentence(&sink.display().to_string()),
        None,
    )
}

/// What a LegacyUnguarded sink does not give (plan 126.1-75): the second
/// half of the cause's first sentence. Mirrored by the broker
/// (`MIRROR_LEGACY_UNGUARDED_CONSEQUENCE`).
const LEGACY_UNGUARDED_CONSEQUENCE: &str = "receipts are still written to it, but whoever owns \
     the sink or controls an ancestor of it can rename or delete them, and the sink was judged to \
     deny every confined child only when nono read it: its owner can add an access entry \
     afterwards, and no per-session deny entry is written to override it.";

/// The LegacyUnguarded hint (plan 126.1-75, R6-B-WR-01): the first sentence
/// naming the sink and `reason`, then the pointer, the notes, the setup
/// block and the terminator, like every other cause.
fn legacy_unguarded_hint_text(sink: &Path, reason: &LegacyReason) -> String {
    render_sink_hint(
        sink,
        SinkHintCause::LegacyUnguarded
            .first_sentence_with(&sink.display().to_string(), Some(reason)),
        None,
    )
}

/// The BroadGrant hint for a broad grant on `ancestor`, an ancestor of
/// `sink` (plan 126.1-73): the ancestor first sentence, then, when the
/// ancestor is not the sink's parent (compared by component), a prose line
/// saying the commands below do not change it. The commands are the
/// unchanged setup block.
fn broad_ancestor_hint_text(sink: &Path, ancestor: &Path) -> String {
    let shown_ancestor = ancestor.display().to_string();
    let first =
        SinkHintCause::broad_ancestor_first_sentence(&sink.display().to_string(), &shown_ancestor);
    let is_parent = sink
        .parent()
        .is_some_and(|parent| same_path_by_component(parent, ancestor));
    let note = (!is_parent).then(|| format!("{shown_ancestor}{BROAD_GRANT_ABOVE_PARENT_NOTE}"));
    render_sink_hint(sink, first, note.as_deref())
}

/// A sink hint: `first` (the cause's first sentence), the pointer, an
/// optional extra prose line, the setup block's notes, then the block.
fn render_sink_hint(sink: &Path, first: String, extra_note: Option<&str>) -> String {
    let mut text = first;
    text.push_str(SINK_HINT_POINTER);
    if let Some(note) = extra_note {
        text.push('\n');
        text.push_str(note);
    }
    push_setup_block(&mut text, sink);
    text
}

/// Append the setup block's notes, then [`render_command_block`] (header,
/// commands, [`REMEDY_TERMINATOR`]); or [`SINK_HINT_NO_COMMANDS`] when no
/// command can be rendered for `sink`. Also the remedy of the Low-IL arm
/// refusal (plan 126.1-76, `launch.rs` `low_il_arm_sink_remedy`), so the
/// block is never re-typed there.
pub(crate) fn push_setup_block(text: &mut String, sink: &Path) {
    match sink_setup_block(sink) {
        Ok(block) => {
            for note in &block.notes {
                text.push('\n');
                text.push_str(note);
            }
            text.push('\n');
            text.push_str(&render_command_block(&block.commands()));
        }
        Err(_) => text.push_str(SINK_HINT_NO_COMMANDS),
    }
}

/// The sentence every sink hint carries after its cause (plan 126.1-58).
/// Mirrored by the broker (`MIRROR_SINK_HINT_POINTER`, plan 126.1-60).
pub(crate) const SINK_HINT_POINTER: &str =
    " See proj/AGENT-KEY-SESSION-CONTRACT.md section 6.4 'Receipt \
     sink'. An administrator can bring it to the hardened shape, without moving, rewriting or \
     deleting any existing record, by running the commands below in an elevated PowerShell.";

/// The sink hint's tail when no command can be rendered for the path.
/// Mirrored by the broker (`MIRROR_SINK_HINT_NO_COMMANDS`).
const SINK_HINT_NO_COMMANDS: &str = " No commands are printed: the sink path holds a character \
     that cannot be quoted safely; provision the shape from section 6.4 by hand.";

/// Re-raise a `LabelApplyFailed`/`DaclApplyFailed` raised while creating or
/// guarding the sink as the SAME variant (path and code kept) with the
/// sink-specific hint for `cause`. Every other error passes through
/// unchanged. No new `NonoError` variant: nono-ffi matches the enum
/// exhaustively.
fn sink_error_hint(err: NonoError, sink: &Path, cause: SinkHintCause) -> NonoError {
    match err {
        NonoError::LabelApplyFailed { path, hresult, .. } => NonoError::LabelApplyFailed {
            path,
            hresult,
            hint: sink_hint_text(sink, cause),
        },
        NonoError::DaclApplyFailed { path, hresult, .. } => NonoError::DaclApplyFailed {
            path,
            hresult,
            hint: sink_hint_text(sink, cause),
        },
        other => other,
    }
}

/// The one-line detail of a verdict READ failure (an `Io` error from the
/// holding open or the walk, or a descriptor/label read the core reports as
/// `DaclApplyFailed`/`LabelApplyFailed`), never worded as an "apply"
/// failure. `None` for any other error.
fn verdict_read_detail(err: &NonoError) -> Option<String> {
    match err {
        NonoError::Io(io) => Some(io.to_string()),
        NonoError::LabelApplyFailed { hresult, .. }
        | NonoError::DaclApplyFailed { hresult, .. } => Some(format!(
            "a security descriptor read failed with OS error 0x{hresult:08X}"
        )),
        _ => None,
    }
}

/// A verdict read failure as `Snapshot`, with the DescriptorUnreadable hint.
fn descriptor_unreadable_error(err: NonoError, dir: &Path) -> NonoError {
    match verdict_read_detail(&err) {
        Some(detail) => NonoError::Snapshot(format!(
            "receipt_sink: cannot hold and classify the sink ({detail}): {}",
            sink_hint_text(dir, SinkHintCause::DescriptorUnreadable)
        )),
        None => err,
    }
}

/// The broad-grant refusal (plan 126.1-57) with its remedy (plan 126.1-58,
/// plan checker warning 8). `ancestor` names the ancestor that carries the
/// broad grant (plan 126.1-73); `None` when it is on the sink itself.
fn broad_grant_error(sink: &Path, ancestor: Option<&Path>) -> NonoError {
    let hint = match ancestor {
        Some(ancestor) => broad_ancestor_hint_text(sink, ancestor),
        None => sink_hint_text(sink, SinkHintCause::BroadGrant),
    };
    NonoError::Snapshot(format!("receipt_sink: {hint}"))
}

/// One error of each cause, built by the production mapping functions, for
/// the hint tests (receipt_sink and `main.rs`'s PowerShell parser test):
/// the four error causes, the Io read form, the BroadGrant ancestor form for
/// the sink's parent and grandparent (plan 126.1-73), and the LegacyUnguarded
/// warning text for ForeignOwner and for UntrustedAncestor(parent) (plan
/// 126.1-75).
#[cfg(test)]
pub(crate) fn sink_cause_errors(sink: &Path) -> Vec<(SinkHintCause, NonoError)> {
    let core_hint = "grant S-1-5-21-1:(OI)(CI)F on the path".to_string();
    let mut errors = vec![
        (
            SinkHintCause::CreateFailed,
            sink_error_hint(
                NonoError::DaclApplyFailed {
                    path: sink.to_path_buf(),
                    hresult: 5,
                    hint: core_hint.clone(),
                },
                sink,
                SinkHintCause::CreateFailed,
            ),
        ),
        (
            SinkHintCause::DescriptorUnreadable,
            descriptor_unreadable_error(
                NonoError::DaclApplyFailed {
                    path: sink.to_path_buf(),
                    hresult: 5,
                    hint: core_hint.clone(),
                },
                sink,
            ),
        ),
        (
            SinkHintCause::DescriptorUnreadable,
            descriptor_unreadable_error(
                NonoError::Io(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "the sink is a reparse point",
                )),
                sink,
            ),
        ),
        (
            SinkHintCause::LegacyGuardFailed,
            sink_error_hint(
                NonoError::LabelApplyFailed {
                    path: sink.to_path_buf(),
                    hresult: 5,
                    hint: core_hint,
                },
                sink,
                SinkHintCause::LegacyGuardFailed,
            ),
        ),
        (SinkHintCause::BroadGrant, broad_grant_error(sink, None)),
    ];
    // Plan 126.1-73: the ancestor form, for the parent and for an ancestor
    // above it (the second carries the above-the-parent note).
    let mut ancestors = sink.ancestors().skip(1);
    for ancestor in [ancestors.next(), ancestors.next()].into_iter().flatten() {
        errors.push((
            SinkHintCause::BroadGrant,
            broad_grant_error(sink, Some(ancestor)),
        ));
    }
    // Plan 126.1-75: the LegacyUnguarded hint is a warning, not an error;
    // it is carried here as `Snapshot` (the text the warning logs as its last
    // field) so the hint tests cover it, for both of its reasons.
    let mut reasons = vec![LegacyReason::ForeignOwner];
    if let Some(parent) = sink.parent() {
        reasons.push(LegacyReason::UntrustedAncestor(parent.to_path_buf()));
    }
    for reason in &reasons {
        errors.push((
            SinkHintCause::LegacyUnguarded,
            NonoError::Snapshot(format!(
                "receipt_sink: {}",
                legacy_unguarded_hint_text(sink, reason)
            )),
        ));
    }
    errors
}

/// Resolve the receipt sink directory: `%PROGRAMDATA%\nono\receipts`.
///
/// Falls back to the conventional `C:\ProgramData` literal if `%PROGRAMDATA%`
/// is unset — the same fallback shape `provision_windows.rs::programdata_pem_path`
/// already uses for the sibling POC-cert path. See this module's doc for the
/// live labelability check that decided `%PROGRAMDATA%` over `%LOCALAPPDATA%`.
///
/// # CLAUDE.md Path Handling / Phase 118 review CR-04
///
/// `%PROGRAMDATA%` is a **user-settable environment variable** — CLAUDE.md's
/// Path Handling section is explicit that such values must never be trusted
/// raw ("Validate environment variables before use. Never assume `HOME`,
/// `TMPDIR`, etc. are trustworthy."). Trusting it raw here would let a user
/// relocate the guard, the writer, AND the write together (all three would
/// then succeed against the redirected path), so `record_receipt_write_outcome`
/// — the ONLY place that consults the admin-only
/// `HKLM\SOFTWARE\Policies\nono\RequireReceipts` control — would never even
/// run. This function therefore validates the resolved base before using it,
/// and FAILS CLOSED (`Err`, never a silent fallback to the untrusted value)
/// when validation does not hold:
///
/// - the resolved base must be an absolute path,
/// - the resolved base must BE the OS-resolved machine-wide ProgramData root
///   ([`nono::known_folder_program_data`], i.e.
///   `SHGetKnownFolderPath(FOLDERID_ProgramData)`), compared after canonicalizing
///   both sides, and
/// - as defense in depth, the resolved base must NOT be owned by the current
///   (invoking) user.
///
/// # History — why the ownership check is no longer the primary test
///
/// Until quick task `260906-q7n` the ownership check was the ONLY test, with a
/// documented rationale that read:
///
/// > A directory the CURRENT user owns is, by definition, one that user (or any
/// > process running as them) could have created themselves — exactly the
/// > redirection this check exists to catch.
///
/// That reasoning has an unstated premise: *a redirection target will be
/// current-user-owned*. CI falsified it. `path_is_owned_by_current_user`
/// compares against the token USER SID, and under elevation the default owner
/// of newly created objects is `BUILTIN\Administrators` — so a redirect made by
/// an elevated process is not current-user-owned and passed straight through.
/// The `windows-layer-fault-injection` job caught it live: a `tempdir()`
/// standing in for a hostile redirect returned `Ok`, not `Err`.
///
/// The predicate covered only the non-elevated subset of the class it claimed
/// to cover. `SHGetKnownFolderPath` was named in the original review as "a
/// future hardening step"; that step is now taken, because the environment
/// variable is attacker-controlled input and the known-folder table is not.
/// The ownership check is retained below it as a second, independent signal.
///
/// # Errors
///
/// Returns `Err` if `%PROGRAMDATA%` (or its `C:\ProgramData` fallback)
/// resolves to a relative path, if its ownership cannot be determined, or if
/// it is owned by the current user (a redirection signal).
pub fn resolve_sink_dir() -> Result<PathBuf> {
    #[cfg(test)]
    if let Some(root) = test_sink_root::current() {
        return Ok(root.join("nono").join(RECEIPT_SINK_DIRNAME));
    }
    Ok(resolve_sink_base()?.join("nono").join(RECEIPT_SINK_DIRNAME))
}

/// TEST-ONLY scratch-sink seam (plan 46): the ignored live agent tests set it
/// from `NONO_LIVE_SINK_ROOT` so they never write under `C:\ProgramData\nono`.
/// Compiled only under `cfg(test)`: no such seam exists in a non-test build.
///
/// The override is process-global (the launch path may resolve the sink on a
/// thread other than the test's), set and cleared through
/// [`test_sink_root::Override`], which also holds [`test_sink_root::serial`]
/// for its whole lifetime so a test that asserts the REAL sink can take the
/// same lock and never observe an override.
///
/// **Trusted-chain seam (plan 126.1-56, plan checker blocker 2).** A scratch
/// sink under %TEMP% has user-owned ancestors (`<root>\nono`, the tempdir,
/// the user profile), so [`sink_verdict`] makes it
/// Legacy(UntrustedAncestor). [`test_sink_root::Override::with_trusted_chain`]
/// installs the override AND marks every ancestor of any sink under `root`,
/// from the sink's parent up to the volume root, as trusted for the Ancestor
/// RULE only: [`sink_verdict`] still opens each of them no-follow, refuses a
/// reparse point and checks the final path. Use it only on a %TEMP% scratch
/// root, never on a tree whose real chain is the evidence.
#[cfg(test)]
pub(crate) mod test_sink_root {
    use std::path::{Path, PathBuf};
    use std::sync::{Mutex, MutexGuard, PoisonError};

    /// The override root, and whether its chain is trusted for the Ancestor
    /// rule.
    static ROOT: Mutex<Option<(PathBuf, bool)>> = Mutex::new(None);
    static SERIAL: Mutex<()> = Mutex::new(());

    /// The override root, if one is installed.
    pub(crate) fn current() -> Option<PathBuf> {
        ROOT.lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .map(|(root, _)| root.clone())
    }

    /// True when a `with_trusted_chain` override is installed and `dir` lies
    /// under its root, compared by component (`Path::starts_with`).
    pub(crate) fn trusts_chain_of(dir: &Path) -> bool {
        ROOT.lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .is_some_and(|(root, trusted)| *trusted && dir.starts_with(root))
    }

    /// Held by every [`Override`] and by tests that assert the real sink.
    pub(crate) fn serial() -> MutexGuard<'static, ()> {
        SERIAL.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// RAII: `resolve_sink_dir()` returns `<root>\nono\receipts` while this
    /// lives; dropping it (also on unwind) clears the override.
    pub(crate) struct Override {
        _serial: MutexGuard<'static, ()>,
    }

    impl Override {
        /// The override alone: the sink's real chain is still judged.
        pub(crate) fn install(root: PathBuf) -> Self {
            Self::set(root, false)
        }

        /// The override plus the trusted-chain seam (see the module doc).
        /// For %TEMP% scratch roots only.
        pub(crate) fn with_trusted_chain(root: PathBuf) -> Self {
            Self::set(root, true)
        }

        fn set(root: PathBuf, trusted_chain: bool) -> Self {
            let serial = serial();
            // Orchestrator addendum (plan 126.1-57): the root is kept in long
            // form, so it compares with the long-form sink path the verdict
            // uses even on an 8.3 %TEMP%. A root that does not exist yet keeps
            // its spelling; the seam then simply does not match (stricter).
            let root = nono::long_path_name(&root).unwrap_or(root);
            *ROOT.lock().unwrap_or_else(PoisonError::into_inner) = Some((root, trusted_chain));
            Self { _serial: serial }
        }
    }

    impl Drop for Override {
        fn drop(&mut self) {
            *ROOT.lock().unwrap_or_else(PoisonError::into_inner) = None;
        }
    }
}

/// TEST-ONLY reader of the shared rule table `sink_rule_rows.txt` (plans
/// 126.1-55 and 56). Shared by this module's tests and by
/// `profile::agent_acl`'s `ancestor_rule_single_implementation`, so both
/// read the same rows. Compiled only under `cfg(test)`.
#[cfg(test)]
pub(crate) mod rule_table {
    /// The row kinds a reader knows. Any other kind panics.
    const KNOWN_KINDS: [&str; 4] = ["sink", "ancestor", "broad", "guard"];

    /// Every data row of `kind` in `table`, as (line number, its 7 trimmed
    /// columns). Panics on a malformed row or an unknown kind, so a typo can
    /// never silently drop a row.
    pub(crate) fn rows<'a>(table: &'a str, kind: &str) -> Vec<(usize, Vec<&'a str>)> {
        let mut out = Vec::new();
        for (i, raw) in table.lines().enumerate() {
            let line = i + 1;
            let text = raw.trim();
            if text.is_empty() || text.starts_with('#') {
                continue;
            }
            let cols: Vec<&str> = text.split('|').map(str::trim).collect();
            assert_eq!(cols.len(), 7, "line {line}: 7 columns expected: {raw}");
            assert!(
                KNOWN_KINDS.contains(&cols[0]),
                "line {line}: unknown row kind {:?}",
                cols[0]
            );
            if cols[0] == kind {
                out.push((line, cols));
            }
        }
        out
    }

    /// One `ancestor` row: the SDDL and whether the Ancestor rule accepts it.
    pub(crate) struct AncestorRow {
        pub(crate) line: usize,
        pub(crate) ok: bool,
        pub(crate) sddl: String,
        pub(crate) note: String,
    }

    /// Every `ancestor` row of the shared table. Columns 3-5 must be `-`.
    pub(crate) fn ancestor_rows() -> Vec<AncestorRow> {
        rows(include_str!("sink_rule_rows.txt"), "ancestor")
            .into_iter()
            .map(|(line, cols)| {
                let ok = match cols[1] {
                    "Ok" => true,
                    "Err" => false,
                    other => panic!("line {line}: ancestor verdict {other:?} is not Ok or Err"),
                };
                assert!(
                    cols[2..5].iter().all(|c| *c == "-"),
                    "line {line}: an ancestor row has no reason, user or labels"
                );
                AncestorRow {
                    line,
                    ok,
                    sddl: cols[5].to_string(),
                    note: cols[6].to_string(),
                }
            })
            .collect()
    }

    /// Every `broad` row (plan 57) as (line, expected, sddl, note). The
    /// verdict column is `true` or `false`; columns 3-5 must be `-`.
    pub(crate) fn broad_rows() -> Vec<(usize, bool, String, String)> {
        rows(include_str!("sink_rule_rows.txt"), "broad")
            .into_iter()
            .map(|(line, cols)| {
                let want = match cols[1] {
                    "true" => true,
                    "false" => false,
                    other => panic!("line {line}: broad verdict {other:?} is not true or false"),
                };
                assert!(
                    cols[2..5].iter().all(|c| *c == "-"),
                    "line {line}: a broad row has no reason, user or labels"
                );
                (line, want, cols[5].to_string(), cols[6].to_string())
            })
            .collect()
    }

    /// One `guard` row (plan 126.1-75): the expected action for a Legacy
    /// reason and a label set.
    pub(crate) struct GuardRow {
        pub(crate) line: usize,
        pub(crate) unguarded: bool,
        pub(crate) reason: super::LegacyReason,
        pub(crate) labels: Vec<nono::MandatoryLabelAce>,
        pub(crate) note: String,
    }

    fn hex(field: &str, line: usize) -> u32 {
        u32::from_str_radix(field, 16)
            .unwrap_or_else(|_| panic!("line {line}: {field:?} is not hex"))
    }

    /// Every `guard` row of the shared table. Columns 4 and 6 must be `-`;
    /// an UntrustedAncestor row gets the ancestor `C:\ProgramData\nono`.
    pub(crate) fn guard_rows() -> Vec<GuardRow> {
        rows(include_str!("sink_rule_rows.txt"), "guard")
            .into_iter()
            .map(|(line, cols)| {
                let unguarded = match cols[1] {
                    "Unguarded" => true,
                    "Guard" => false,
                    other => {
                        panic!("line {line}: guard action {other:?} is not Guard or Unguarded")
                    }
                };
                let reason = match cols[2] {
                    "Descriptor" => super::LegacyReason::Descriptor,
                    "ForeignOwner" => super::LegacyReason::ForeignOwner,
                    "Label" => super::LegacyReason::Label,
                    "UntrustedAncestor" => super::LegacyReason::UntrustedAncestor(
                        std::path::PathBuf::from(r"C:\ProgramData\nono"),
                    ),
                    other => panic!("line {line}: unknown guard reason {other:?}"),
                };
                assert!(
                    cols[3] == "-" && cols[5] == "-",
                    "line {line}: a guard row has no user or SDDL"
                );
                let labels = if cols[4] == "-" {
                    Vec::new()
                } else {
                    cols[4]
                        .split(',')
                        .map(|ace| {
                            let parts: Vec<&str> = ace.split(':').collect();
                            assert_eq!(parts.len(), 3, "line {line}: label {ace:?}");
                            nono::MandatoryLabelAce {
                                rid: hex(parts[0], line),
                                mask: hex(parts[1], line),
                                flags: u8::try_from(hex(parts[2], line))
                                    .unwrap_or_else(|_| panic!("line {line}: flags {ace:?}")),
                            }
                        })
                        .collect()
                };
                GuardRow {
                    line,
                    unguarded,
                    reason,
                    labels,
                    note: cols[6].to_string(),
                }
            })
            .collect()
    }
}

/// TEST-ONLY race hook (plan 126.1-57): runs between a sink's `NotFound` and
/// its atomic create in [`create_missing_sink`], on the calling thread only,
/// so a test can plant a concurrent creator's directory there. Compiled only
/// under `cfg(test)`.
#[cfg(test)]
pub(crate) mod sink_race_hook {
    use std::cell::RefCell;
    use std::path::Path;

    type Hook = Box<dyn FnOnce(&Path)>;

    thread_local! {
        static HOOK: RefCell<Option<Hook>> = const { RefCell::new(None) };
    }

    /// Install `hook` for the next missing-sink create on this thread.
    pub(crate) fn set(hook: impl FnOnce(&Path) + 'static) {
        HOOK.with(|h| *h.borrow_mut() = Some(Box::new(hook)));
    }

    /// Run (and clear) the installed hook, if any.
    pub(crate) fn run(dir: &Path) {
        if let Some(hook) = HOOK.with(|h| h.borrow_mut().take()) {
            hook(dir);
        }
    }
}

/// The process-global set of sink paths a Legacy warning was already emitted
/// for (plan 126.1-57, R5-B-WR-04): ONE `nono_security` warning per sink path
/// per process. In the long-lived `nono-agentd` that is once per sink path
/// per daemon lifetime.
static LEGACY_SINK_WARNED: Mutex<BTreeSet<PathBuf>> = Mutex::new(BTreeSet::new());

/// Serializes the tests that reset [`LEGACY_SINK_WARNED`] (plan checker
/// warning 5), so a "warns once" test never depends on test order.
#[cfg(test)]
static LEGACY_WARNING_SERIAL: Mutex<()> = Mutex::new(());

/// Clear [`LEGACY_SINK_WARNED`] and [`LEGACY_UNGUARDED_WARNED`]. The caller
/// holds [`LEGACY_WARNING_SERIAL`].
#[cfg(test)]
fn reset_legacy_sink_warnings() {
    LEGACY_SINK_WARNED
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clear();
    LEGACY_UNGUARDED_WARNED
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clear();
}

/// The process-global set of sink paths the LegacyUnguarded warning was
/// already emitted for (plan 126.1-75): once per sink path per process.
static LEGACY_UNGUARDED_WARNED: Mutex<BTreeSet<PathBuf>> = Mutex::new(BTreeSet::new());

/// The LegacyUnguarded warning's fixed message. The hint naming the sink,
/// the reason and the remedy is the LAST field (`remedy`), so the logged
/// line ends on [`REMEDY_TERMINATOR`]. Mirrored by the broker
/// (`MIRROR_LEGACY_UNGUARDED_WARNING`).
const LEGACY_UNGUARDED_WARNING: &str = "the receipt sink is not in the hardened shape and the \
     phase-118 guard adds nothing there; writing the receipt unguarded";

/// Emit the LegacyUnguarded warning for `dir` unless it was already emitted
/// for that path in this process (plan 126.1-75, R6-B-WR-01: the visible
/// degrade with the remedy).
fn warn_legacy_unguarded_once(dir: &Path, reason: &LegacyReason) {
    let first = LEGACY_UNGUARDED_WARNED
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(dir.to_path_buf());
    if first {
        tracing::warn!(
            remedy = %legacy_unguarded_hint_text(dir, reason),
            "receipt_sink: {LEGACY_UNGUARDED_WARNING}"
        );
    }
}

/// Emit the Legacy-sink warning for `dir` unless it was already emitted for
/// that path in this process. It names the sink and the fixed reason, never
/// any contents.
fn warn_legacy_sink_once(dir: &Path, reason: &LegacyReason) {
    let first = LEGACY_SINK_WARNED
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(dir.to_path_buf());
    if first {
        tracing::warn!(
            target: "nono_security",
            sink = %dir.display(),
            reason = %reason,
            "receipt_sink: {LEGACY_SINK_WARNING}"
        );
    }
}

/// The Legacy-sink warning text (no path, no contents). Mirrored by the
/// broker (`MIRROR_LEGACY_SINK_WARNING`, plan 126.1-60).
const LEGACY_SINK_WARNING: &str = "the receipt sink is in the legacy (pre-hardening) shape; \
     applying the phase-118 guard. An administrator can bring it to the hardened shape with the \
     setup commands";

/// Create a MISSING sink: `create_dir_all` the parent, then create the sink
/// ATOMICALLY in the hardened shape ([`nono::create_dir_with_protected_dacl`]
/// with [`hardened_sink_entries`]). A concurrent creator that wins the race
/// (`ERROR_ALREADY_EXISTS`) is not adopted: the caller classifies whatever
/// is there with the full verdict. Shared by [`ensure_sink_guarded`] and the
/// agent path (`agent_session_files::ensure_hardened_sink`).
///
/// **The parent is held no-follow before the create (plan 126.1-74,
/// R6-B-IN-04).** After `create_dir_all`, the parent is brought to long form
/// ([`nono::long_path_name`]; it must exist first, and an 8.3 component would
/// make the later walk fail closed), opened with
/// [`nono::open_directory_holding`] (a reparse point at the parent is
/// refused), and its final path must equal the long-form parent by
/// component. Because the final path resolves every component, a junction at
/// the parent OR above it makes the check fail, so the sink is never created
/// through a link (a junction at `<ProgramData>\nono` is refused before any
/// directory is created through it). The parent stays held across the create.
/// The ancestors' ACLs are not judged here: the verdict's no-follow walk does
/// that afterwards, unchanged. `create_dir_all` itself may still create a
/// missing parent through a link ABOVE it; the check then refuses before the
/// sink is created.
///
/// # Errors
///
/// `Err` when the parent or the sink cannot be created (other than
/// `ERROR_ALREADY_EXISTS`), or when the parent is a link or resolves
/// elsewhere.
pub(crate) fn create_missing_sink(dir: &Path) -> Result<()> {
    let (parent, name) = match (dir.parent(), dir.file_name()) {
        (Some(parent), Some(name)) => (parent, name),
        _ => {
            return Err(NonoError::Snapshot(format!(
                "receipt_sink: the sink path {} has no parent directory or no final name: {}",
                dir.display(),
                sink_hint_text(dir, SinkHintCause::CreateFailed)
            )))
        }
    };
    std::fs::create_dir_all(parent).map_err(|e| {
        NonoError::Snapshot(format!(
            "receipt_sink: failed to create the sink's parent directory {} ({e}): {}",
            parent.display(),
            sink_hint_text(dir, SinkHintCause::CreateFailed)
        ))
    })?;
    let parent_link_error = |detail: String| {
        NonoError::Snapshot(format!(
            "receipt_sink: the sink's parent is a link or resolves elsewhere ({detail}): {}",
            sink_hint_text(dir, SinkHintCause::CreateFailed)
        ))
    };
    let long_parent = sink_long_form(parent).map_err(|e| parent_link_error(e.to_string()))?;
    let held_parent =
        open_directory_holding(&long_parent).map_err(|e| parent_link_error(e.to_string()))?;
    let final_parent = final_path_of_handle(&held_parent).map_err(|e| {
        parent_link_error(format!(
            "reading the final path of {}: {e}",
            long_parent.display()
        ))
    })?;
    if !same_path_by_component(&final_parent, &long_parent) {
        return Err(parent_link_error(format!(
            "{} opens as {}",
            long_parent.display(),
            final_parent.display()
        )));
    }
    let sink = long_parent.join(name);
    #[cfg(test)]
    sink_race_hook::run(dir);
    let created = match create_dir_with_protected_dacl(&sink, &hardened_sink_entries()) {
        Ok(()) => Ok(()),
        // A concurrent creator won the race: the caller classifies it.
        Err(NonoError::DaclApplyFailed { hresult, .. }) if hresult == ERROR_ALREADY_EXISTS => {
            Ok(())
        }
        Err(e) => Err(sink_error_hint(e, dir, SinkHintCause::CreateFailed)),
    };
    drop(held_parent);
    created
}

/// The holding verdict as the guard and the writer use it. Every READ
/// failure (an `Io` error: a reparse point, a non-directory, a path that
/// resolves elsewhere; or a descriptor/label read the core reports as
/// `DaclApplyFailed`/`LabelApplyFailed`) is re-raised as `Snapshot` naming
/// the sink, with the DescriptorUnreadable hint (plan 126.1-58: a read is
/// never reported as "apply"). The production entry point of the verdict:
/// the caller keeps the returned holds across its writes.
pub(crate) fn held_sink_verdict(dir: &Path) -> Result<HeldVerdict> {
    sink_verdict_with(dir, mandatory_label_aces_of_file)
        .map_err(|e| descriptor_unreadable_error(e, dir))
}

/// [`held_sink_verdict`] for callers that print their own remedy (the agent
/// path's refusal) or only log (the revoke): a read failure becomes a
/// one-line `Snapshot` naming the sink, with no setup block.
pub(crate) fn held_sink_verdict_unhinted(dir: &Path) -> Result<HeldVerdict> {
    sink_verdict_with(dir, mandatory_label_aces_of_file).map_err(|e| {
        match verdict_read_detail(&e) {
            Some(detail) => NonoError::Snapshot(format!(
                "receipt_sink: cannot hold and classify the sink {} ({detail})",
                dir.display()
            )),
            None => e,
        }
    })
}

/// Refuse a Legacy sink that carries a broad grant
/// ([`broad_principal_can_reacl_or_delete`]) on itself or on any walked
/// ancestor (plan 126.1-73, R6-B-IN-02), with the BroadGrant remedy. The
/// sink's own grant is reported first; otherwise the first broad ancestor,
/// top-down, is named.
fn refuse_broad_grant(held: &HeldVerdict) -> Result<()> {
    if held.verdict.shape != SinkShape::Legacy {
        return Ok(());
    }
    if broad_principal_can_reacl_or_delete(&held.sddl) {
        return Err(broad_grant_error(held.held.path(), None));
    }
    if let Some(ancestor) = &held.broad_ancestor {
        return Err(broad_grant_error(held.held.path(), Some(ancestor)));
    }
    Ok(())
}

/// The validation half of [`resolve_sink_dir`], split out so it is
/// unit-testable against ARBITRARY candidate base paths (a real
/// `%ProgramData%`-shaped path, and a user-owned tempdir standing in for a
/// hostile redirection) without mutating the real `PROGRAMDATA` process
/// environment variable — CLAUDE.md's env-var test discipline requires
/// saving/restoring any such mutation, and Rust's parallel test runner makes
/// that fragile for a value this many other tests could transitively read.
/// See [`resolve_sink_dir`]'s doc for the exact validation this performs and
/// why.
fn validate_and_join_sink_base(base: PathBuf) -> Result<PathBuf> {
    if !base.is_absolute() {
        return Err(NonoError::Snapshot(format!(
            "receipt_sink: %PROGRAMDATA% did not resolve to an absolute path ({}) — refusing to \
             write receipts to a relative, redirectable location",
            base.display()
        )));
    }
    // PRIMARY CHECK (260906-q7n): the candidate must BE the OS-resolved
    // machine-wide ProgramData root. `%PROGRAMDATA%` is an ordinary environment
    // variable and therefore attacker-controlled; `SHGetKnownFolderPath` reads
    // the registry-backed known-folder table, which an unprivileged user cannot
    // rewrite. Comparing against it is what actually answers "has this been
    // redirected?".
    let known = nono::known_folder_program_data().map_err(|e| {
        NonoError::Snapshot(format!(
            "receipt_sink: could not resolve the machine-wide ProgramData root from the OS: {e} \
             — refusing to fall back to the %PROGRAMDATA% environment variable"
        ))
    })?;
    if !same_existing_dir(&base, &known)? {
        return Err(NonoError::Snapshot(format!(
            "receipt_sink: %PROGRAMDATA% ({}) is not the OS-resolved machine-wide ProgramData \
             root ({}) — a user-set environment variable would silently relocate the receipt \
             sink and defeat the admin-only RequireReceipts control; refusing to write receipts \
             there",
            base.display(),
            known.display()
        )));
    }

    // SECONDARY CHECK (defense in depth): the real root is provisioned by the OS
    // installer and owned by a system principal. This is deliberately NOT the
    // primary test — see `path_is_owned_by_current_user`'s scope-limit note: it
    // compares against the token USER SID, and under elevation newly created
    // objects are owned by BUILTIN\Administrators, so a redirect made by an
    // elevated process reads as "not current-user-owned" and slips through. It
    // was the sole check until 260906-q7n and CI proved that gap live.
    let owned_by_current_user = nono::path_is_owned_by_current_user(&base).map_err(|e| {
        NonoError::Snapshot(format!(
            "receipt_sink: could not determine the owner of %PROGRAMDATA% ({}): {e} — refusing \
             to trust an unverifiable machine-wide root",
            base.display()
        ))
    })?;
    if owned_by_current_user {
        return Err(NonoError::Snapshot(format!(
            "receipt_sink: %PROGRAMDATA% ({}) is owned by the current user, not a system \
             principal — this is not the real, machine-wide ProgramData root and would let a \
             user-set environment variable silently relocate the receipt sink (defeating the \
             admin-only RequireReceipts control); refusing to write receipts there",
            base.display()
        )));
    }
    Ok(base.join("nono").join(RECEIPT_SINK_DIRNAME))
}

/// Compare two directory paths for identity, resolving links and 8.3 short
/// names so cosmetic spelling differences cannot be mistaken for a redirection
/// (and, more importantly, so a redirection cannot be disguised as a match).
///
/// Uses `std::fs::canonicalize` on BOTH sides rather than string comparison:
/// CLAUDE.md's path rule forbids string operations on paths, and the CI runner
/// resolves `%PROGRAMDATA%` through a short-name form (`C:\Users\RUNNER~1\...`)
/// that a byte comparison would spuriously reject.
///
/// Fail-closed: if either side cannot be canonicalized, that is an `Err`, never
/// a `false`-that-looks-like-a-mismatch or a `true`-that-waves-it-through.
fn same_existing_dir(a: &Path, b: &Path) -> Result<bool> {
    let ca = std::fs::canonicalize(a).map_err(|e| {
        NonoError::Snapshot(format!(
            "receipt_sink: cannot canonicalize {} for comparison against the OS-resolved \
             ProgramData root: {e}",
            a.display()
        ))
    })?;
    let cb = std::fs::canonicalize(b).map_err(|e| {
        NonoError::Snapshot(format!(
            "receipt_sink: cannot canonicalize the OS-resolved ProgramData root {}: {e}",
            b.display()
        ))
    })?;
    Ok(ca == cb)
}

/// The VALIDATED machine-wide `%ProgramData%` base — i.e. exactly what
/// [`resolve_sink_dir`] resolves and checks, but WITHOUT the
/// `nono\receipts` suffix.
///
/// # Phase 118 debug `broker-receipt-not-written`
///
/// `nono-shell-broker.exe` writes the second of D-15's two per-session
/// receipts and must land in the SAME directory this crate's writer uses. It
/// used to re-derive that directory from its own `%PROGRAMDATA%` — but
/// `exec_strategy_windows::launch` gives the broker a clone of the CONFINED
/// CHILD's sanitized environment, in which `PROGRAMDATA` has been rewritten to
/// the sandbox-local redirect `<runtime_root>\programdata`, so every broker
/// receipt was written to a workdir-local path instead of the machine-wide
/// sink. The redirect cannot be undone on the broker's environment because the
/// broker forwards that environment verbatim to the confined child
/// (`lpEnvironment = NULL`).
///
/// This function is therefore the single source of truth: `nono.exe` resolves
/// and validates the base ONCE and hands it to the broker on argv
/// (`--receipt-sink-base`), which makes D-15's same-directory invariant
/// structural rather than coincidental. The broker re-runs the same
/// absolute/ownership validation on receipt as defense in depth.
///
/// # The OS path, never the environment text (plan 126.1-57, R5-B-WR-05)
///
/// The environment value is only VALIDATED (it must name the OS-resolved
/// root). The path returned is [`nono::known_folder_program_data`] in long
/// form ([`nono::long_path_name`]), never the environment text: a `\\?\`
/// spelling, a different case or an 8.3 spelling of ProgramData that passes
/// the canonicalizing compare is not what the sink is built from, so the
/// no-follow walk always starts from the OS path.
///
/// # Errors
///
/// Same as [`resolve_sink_dir`]: `Err` if `%PROGRAMDATA%` (or its
/// `C:\ProgramData` fallback) is relative, if its ownership cannot be
/// determined, or if it is owned by the current user (a redirection signal);
/// also `Err` if the known folder cannot be resolved or put in long form.
pub fn resolve_sink_base() -> Result<PathBuf> {
    resolve_sink_base_from(std::env::var("PROGRAMDATA").ok())
}

/// [`resolve_sink_base`] over an explicit environment value, so the
/// known-folder return is testable without mutating the process
/// environment.
fn resolve_sink_base_from(env_value: Option<String>) -> Result<PathBuf> {
    let base = PathBuf::from(env_value.unwrap_or_else(|| r"C:\ProgramData".to_string()));
    // Validate the environment value. The `nono\receipts` join belongs to
    // each writer: this crate's own [`resolve_sink_dir`] performs it, and the
    // broker performs its own (D-15: same directory, never shared code).
    validate_and_join_sink_base(base)?;
    let known = nono::known_folder_program_data().map_err(|e| {
        NonoError::Snapshot(format!(
            "receipt_sink: could not resolve the machine-wide ProgramData root from the OS: {e}"
        ))
    })?;
    // Orchestrator addendum (plan 126.1-57): long form, so the walk from this
    // base never meets an 8.3 component (a conversion error is an error).
    let long = long_path_name(&known)?;
    debug_assert!(long.is_absolute(), "the known folder is absolute");
    Ok(long)
}

/// Make sure the sink exists, then guard it according to its shape.
///
/// - **Missing:** `create_dir_all` the parent (`<ProgramData>\nono`), then
///   create the sink ATOMICALLY in the hardened shape
///   ([`nono::create_dir_with_protected_dacl`] with the hardened entries, so
///   the creating user never holds WRITE_DAC, WRITE_OWNER, DELETE or
///   FILE_DELETE_CHILD on it). A concurrent creator winning the race
///   (`ERROR_ALREADY_EXISTS`) falls through to classification.
/// - **[`SinkShape::Hardened`]:** NO write to the descriptor at all: no
///   per-session DENY ACE and no label. Nothing on a hardened sink allows a
///   WriteRestricted child's session SID, an AppContainer package SID or ALL
///   APPLICATION PACKAGES, so the restricted pass already denies it every
///   right (module doc, "Hardened sink").
/// - **[`SinkShape::Legacy`]:** phase 118's BOTH-not-either guard: a DENY
///   ACE ([`RECEIPT_SINK_DENY_MASK`]) for each `Some` SID via
///   [`nono::deny_sid_on_path`], and, unconditionally, the MEDIUM
///   `NO_WRITE_UP` mandatory label ([`LEGACY_SINK_LABEL_MASK`]) via
///   [`nono::try_set_mandatory_label_at`] (plan 126.1-74, R6-B-CR-01; it
///   replaces the phase-118 Low label, which admitted Low-IL creators). The
///   labels are then read back through the held sink handle, and the guard
///   returns `Err` (the LegacyGuardFailed hint) unless a label is present and
///   every label passes [`labels_hardened`].
/// - **Legacy, but no write adds anything (plan 126.1-75, R6-B-WR-01):** when
///   [`legacy_guard_action`] says `Unguarded` (a `ForeignOwner` or
///   `UntrustedAncestor` sink whose labels pass), NO descriptor write is
///   made, not even the DENY ACE for a `Some` SID, and the guard returns
///   `Ok`; the writer then writes the receipt.
///
/// **Writes against the object decided on (plan 126.1-57).** After the
/// (optional) create, the sink and its parent are opened with
/// [`nono::open_directory_holding`] and the verdict is read through those
/// handles ([`HeldVerdict`]); the holds live to the end of this function, so
/// every DENY ACE and label write below lands on the classified object (it
/// cannot be renamed, deleted or swapped in between). The existence check
/// only decides whether to create; it is not a trust decision. A Legacy sink
/// with a broad grant ([`broad_principal_can_reacl_or_delete`]) is refused
/// with no write; any other Legacy sink first emits the once-per-path
/// `nono_security` warning ([`warn_legacy_sink_once`]).
///
/// Fails closed: any I/O or ACL/label failure returns `Err` and never
/// silently leaves the directory created-but-unguarded for a caller to
/// mistake as safe (T-118-15). A `LabelApplyFailed`/`DaclApplyFailed` is
/// re-raised as the same variant with the sink-specific hint
/// ([`sink_setup_block`], R4-B-WR-03). The caller is responsible for D-04's
/// "degrade visibly" behaviour around this `Err`.
///
/// # Errors
///
/// Returns `Err` if the directory cannot be created, exists but is not a
/// directory (or is a reparse point anywhere in its chain), has an
/// unreadable descriptor, is Legacy with a broad grant, or (legacy shape) a
/// DENY ACE or the mandatory label cannot be applied, or the label does not
/// read back as Medium `NO_WRITE_UP`.
pub fn ensure_sink_guarded(
    dir: &Path,
    session_sid: Option<&str>,
    package_sid: Option<&str>,
) -> Result<()> {
    match std::fs::symlink_metadata(dir) {
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => create_missing_sink(dir)?,
        Err(e) => {
            return Err(NonoError::Snapshot(format!(
                "receipt_sink: cannot inspect sink directory {}: {e}",
                dir.display()
            )))
        }
    }

    // The holds (sink and parent) live until this function returns.
    let held = held_sink_verdict(dir)?;
    if held.verdict.shape == SinkShape::Hardened {
        return Ok(());
    }
    refuse_broad_grant(&held)?;
    let sink = held.held.path();
    warn_legacy_sink_once(sink, &held.verdict.reason);

    // Plan 126.1-75 (R6-B-WR-01): on a ForeignOwner or UntrustedAncestor sink
    // whose labels pass, the phase-118 writes add nothing (the leaf already
    // denies every confined child) and on a capped sink this account cannot
    // make them. No descriptor write; the visible degrade with the remedy.
    match legacy_guard_action(&held.verdict.reason, &held.labels) {
        LegacyGuardAction::Unguarded => {
            warn_legacy_unguarded_once(sink, &held.verdict.reason);
            drop(held);
            return Ok(());
        }
        LegacyGuardAction::Guard => {}
    }

    if let Some(sid) = session_sid {
        deny_sid_on_path(sink, sid, RECEIPT_SINK_DENY_MASK)
            .map_err(|e| sink_error_hint(e, dir, SinkHintCause::LegacyGuardFailed))?;
    }
    if let Some(sid) = package_sid {
        deny_sid_on_path(sink, sid, RECEIPT_SINK_DENY_MASK)
            .map_err(|e| sink_error_hint(e, dir, SinkHintCause::LegacyGuardFailed))?;
    }

    // Plan 126.1-74 (R6-B-CR-01): the Medium NO_WRITE_UP label, which
    // replaces any Low label already on the sink. TEST-ONLY seam: a test can
    // skip the write to prove the read-back below fails closed; no such seam
    // exists in a non-test build.
    #[cfg(test)]
    let skip_label_write = legacy_label_seam::take_skip();
    #[cfg(not(test))]
    let skip_label_write = false;
    if !skip_label_write {
        try_set_mandatory_label_at(sink, MandatoryLevel::Medium, LEGACY_SINK_LABEL_MASK)
            .map_err(|e| sink_error_hint(e, dir, SinkHintCause::LegacyGuardFailed))?;
    }
    // Read the labels back through the HELD sink handle: the guard returns Ok
    // only when the sink's labels pass the one label rule and a label is
    // present.
    let labels = held
        .held
        .labels()
        .map_err(|e| sink_error_hint(e, dir, SinkHintCause::LegacyGuardFailed))?;
    if labels.is_empty() || !labels_hardened(&labels) {
        return Err(legacy_label_read_back_error(dir, &labels));
    }

    drop(held);
    Ok(())
}

/// What the Legacy guard does on a Legacy sink (plan 126.1-75, R6-B-WR-01).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LegacyGuardAction {
    /// The phase-118 guard: the DENY ACEs and the Medium `NO_WRITE_UP` label,
    /// read back (plan 126.1-74); a failure is D-04's visible degrade.
    Guard,
    /// No descriptor write: the leaf already denies every confined child, so
    /// the receipt is written with the LegacyUnguarded warning and remedy.
    Unguarded,
}

/// The ONE decision whether the Legacy guard writes (plan 126.1-75,
/// R6-B-WR-01), pinned by the `guard` rows of `sink_rule_rows.txt` and
/// mirrored by the broker (`broker_legacy_guard_action`).
///
/// `Unguarded` exactly when the reason is [`LegacyReason::ForeignOwner`] or
/// [`LegacyReason::UntrustedAncestor`] AND every label passes
/// [`labels_hardened`]. For both reasons the owner+DACL is the hardened
/// predicate's (no allow ACE for a session SID, a package SID or ALL
/// APPLICATION PACKAGES, so the WriteRestricted and AppContainer children are
/// denied by the DACL), and passing labels admit no Low-IL creator, so the
/// DENY ACEs and the label add nothing; on the capped DACL the writer holds
/// neither WRITE_DAC nor WRITE_OWNER, so it could not write them anyway.
/// `ForeignOwner` is decided before the label step of
/// [`classify_sink_sddl`], so its labels are checked here.
///
/// What this does NOT give, and the warning says: whoever owns the sink, or
/// controls the failing ancestor, can rename or delete the records.
///
/// For `ForeignOwner` the premise "the leaf already denies every confined
/// child" is TIME-OF-CHECK (plan 126.1-90, R7-B-IN-01): it holds when the
/// verdict is read. The owning user may add an ACE afterwards, and
/// `Unguarded` skips the per-session DENY ACEs that would have overridden it.
/// The warning says so ([`LEGACY_UNGUARDED_CONSEQUENCE`]). An optional
/// post-write DACL re-read is not implemented; plan 126.1-98 records it as
/// deferred.
///
/// No wildcard: a new [`LegacyReason`] fails to compile until it is
/// classified here.
pub(crate) fn legacy_guard_action(
    reason: &LegacyReason,
    labels: &[nono::MandatoryLabelAce],
) -> LegacyGuardAction {
    match reason {
        LegacyReason::ForeignOwner | LegacyReason::UntrustedAncestor(_) => {
            if labels_hardened(labels) {
                LegacyGuardAction::Unguarded
            } else {
                LegacyGuardAction::Guard
            }
        }
        LegacyReason::None | LegacyReason::Descriptor | LegacyReason::Label => {
            LegacyGuardAction::Guard
        }
    }
}

/// The Legacy guard's read-back failure (plan 126.1-74): the label written
/// did not read back as Medium `NO_WRITE_UP`. `Snapshot` naming the sink and
/// the labels read, with the LegacyGuardFailed hint.
fn legacy_label_read_back_error(dir: &Path, labels: &[nono::MandatoryLabelAce]) -> NonoError {
    let read: Vec<String> = labels
        .iter()
        .map(|ace| {
            format!(
                "rid=0x{:x} mask=0x{:x} flags=0x{:x}",
                ace.rid, ace.mask, ace.flags
            )
        })
        .collect();
    NonoError::Snapshot(format!(
        "receipt_sink: {}\nthe label did not read back as Medium NO_WRITE_UP (read [{}]).",
        sink_hint_text(dir, SinkHintCause::LegacyGuardFailed),
        read.join(", ")
    ))
}

/// TEST-ONLY seam (plan 126.1-74, in the style of [`sink_race_hook`]): makes
/// the next Legacy guard on this thread skip its label write, so a test can
/// prove the read-back catches a label that did not land. Compiled only
/// under `cfg(test)`.
#[cfg(test)]
pub(crate) mod legacy_label_seam {
    use std::cell::Cell;

    thread_local! {
        static SKIP: Cell<bool> = const { Cell::new(false) };
    }

    /// Skip the label write of the next Legacy guard on this thread.
    pub(crate) fn skip_next() {
        SKIP.with(|s| s.set(true));
    }

    /// Read (and clear) the skip flag.
    pub(crate) fn take_skip() -> bool {
        SKIP.with(|s| s.replace(false))
    }
}

/// TEST-ONLY verdict seam (plan 126.1-75): while a [`foreign_owner_seam::Force`]
/// for a sink lives, every verdict read of that sink ON THIS THREAD is
/// `Legacy(ForeignOwner)`, so a test can drive the ForeignOwner shape on a
/// sink it created (a foreign owner cannot be set without elevation). The
/// labels are still the ones read from disk. Compiled only under `cfg(test)`;
/// the non-test build has the constant `false` in its place.
#[cfg(test)]
pub(crate) mod foreign_owner_seam {
    use std::cell::RefCell;
    use std::path::{Path, PathBuf};

    thread_local! {
        static FORCED: RefCell<Option<PathBuf>> = const { RefCell::new(None) };
    }

    /// True when `dir` (the long-form sink path) is forced, by component.
    pub(crate) fn forces(dir: &Path) -> bool {
        FORCED.with(|f| f.borrow().as_deref().is_some_and(|forced| forced == dir))
    }

    /// RAII: the sink is forced while this lives.
    pub(crate) struct Force;

    impl Force {
        /// Force `sink` (give its long form, as the verdict reads it).
        pub(crate) fn sink(sink: &Path) -> Self {
            FORCED.with(|f| *f.borrow_mut() = Some(sink.to_path_buf()));
            Self
        }
    }

    impl Drop for Force {
        fn drop(&mut self) {
            FORCED.with(|f| *f.borrow_mut() = None);
        }
    }
}

/// RAII guard that revokes a per-launch synthetic SID's sink-directory DENY
/// ACE when the confined session that minted it ends.
///
/// # Why this exists — Phase 118 review CR-05
///
/// [`ensure_sink_guarded`] adds a DENY ACE for a caller-supplied SID to the
/// SHARED, PERMANENT sink directory on every receipt emission. Every SID it
/// is ever called with is unique per launch — `generate_session_sid()`'s
/// UUID-derived session SID on the CLI producer
/// (`exec_strategy_windows::launch::spawn_windows_child`), and the daemon's
/// per-run AppContainer package SID, derived from a `getrandom`-seeded tenant
/// id (`agent_daemon::launch::launch_agent`) — so with nothing ever calling
/// [`nono::revoke_sid_on_path`] for this directory, the sink's DACL grows one
/// ACE per launch, forever, until the Win32 `AclSize` (`u16`) ceiling is hit.
/// `revoke_sid_on_path` already exists and is tested
/// (`deny_then_revoke_sid_round_trips_on_tempdir`) to remove both allow and
/// deny ACEs for a trustee; nothing called it for this directory. This guard
/// is that missing caller, scoped to exactly the SID this session applied.
///
/// # Own-only, by construction
///
/// Both source SIDs this guard is ever constructed with (the CLI's session
/// SID, the daemon's package SID) are minted fresh per launch from a
/// UUID/`getrandom` source — no two launches ever share a SID. Revoking "this
/// session's own SID" can therefore never touch an ACE a DIFFERENT,
/// concurrent session depends on: there is no SID-collision case to guard
/// against here, unlike `labels_guard::AppliedLabelsGuard`'s adopt-vs-apply
/// distinction (which exists because that guard's mandatory label targets
/// caller-supplied, potentially SHARED workspace paths). This guard never
/// walks the sink's DACL looking for SIDs to clean up — it only ever revokes
/// the one SID string it was constructed with.
///
/// # Session lifetime, not call lifetime
///
/// [`ensure_sink_guarded`] is called once per receipt EMISSION, and a single
/// confined session can emit more than one receipt with the SAME SID (a
/// `Ran` receipt followed by a corrective `Refused` record on a failed
/// `ResumeThread`, for example — re-applying the identical DENY ACE is an
/// idempotent no-op, not a duplicate). This guard must therefore be
/// constructed exactly ONCE per session, as early as the SID is known —
/// before the first possible emission — and kept alive for the session's
/// full duration by its caller: moved into the long-lived session owner
/// (`exec_strategy_windows::supervisor::WindowsSupervisedChild` on the CLI
/// producer, `agent_daemon::reap::AgentTenant` on the daemon producer) once
/// the session is confirmed to actually run, or left as a local variable
/// that reverts automatically via `Drop` on any of that session's
/// early-return failure paths (Rust drops locals at every `return`,
/// including from inside a `match` arm or an `if let Err` block) — the
/// confined child never runs (or was already terminated) on every such path,
/// so revoking immediately is correct.
///
/// # Fail-secure, unconditional revoke
///
/// [`nono::revoke_sid_on_path`] on a SID that was never actually applied
/// (e.g. because the sink directory could not be resolved, created, or
/// labeled at all, so the DENY ACE this guard exists to clean up was never
/// written) is a documented no-op: it walks the DACL, finds no matching ACE,
/// and writes the unchanged DACL back successfully. This guard's `Drop` is
/// therefore safe to run unconditionally, without first proving the ACE was
/// written.
///
/// A revoke failure never panics and never fails the session: the session's
/// outcome is already decided by the time it ends, so `Drop` only warns
/// (D-04's "degrade visibly, never fatally" posture) — a stale DENY ACE is
/// fail-secure on its own ([`nono::revoke_sid_on_path`]'s own doc: "it can
/// only keep denying, never grant something it shouldn't").
#[derive(Debug)]
pub struct SinkSidGuard {
    dir: PathBuf,
    sid: String,
}

impl SinkSidGuard {
    /// Construct a guard that will revoke `sid`'s DENY ACE from `dir` when
    /// dropped. Does not itself apply anything — [`ensure_sink_guarded`]
    /// remains the sole apply site; this is purely the missing revoke half
    /// CR-05 found absent.
    pub fn new(dir: PathBuf, sid: String) -> Self {
        Self { dir, sid }
    }
}

impl Drop for SinkSidGuard {
    /// Phase 126.1 plan 45: READ FIRST. Revoke only when the sink's DACL
    /// actually holds an ACE for this SID; on a hardened sink (where
    /// [`ensure_sink_guarded`] applies nothing) this performs no DACL write
    /// and logs nothing.
    ///
    /// Plan 126.1-57: the sink and its parent are held
    /// ([`nono::open_directory_holding`]) and the DACL is read through the
    /// sink handle, so the revoke lands on the object that was read.
    fn drop(&mut self) {
        let read = held_sink_verdict_unhinted(&self.dir).and_then(|held| {
            let has_ace = sink_dacl_has_ace_for(&held.sddl, held.held.path(), &self.sid)?;
            Ok((held, has_ace))
        });
        match read {
            Ok((_, false)) => {}
            Ok((held, true)) => {
                // `held` keeps the sink and its parent held across the revoke.
                if let Err(e) = nono::revoke_sid_on_path(held.held.path(), &self.sid) {
                    tracing::warn!(
                        dir = %self.dir.display(),
                        sid = %self.sid,
                        error = %e,
                        "receipt_sink: failed to revoke this session's sink DENY ACE on session \
                         end; it may remain on the sink directory's DACL (Phase 118 review CR-05)"
                    );
                }
            }
            Err(e) => {
                tracing::warn!(
                    dir = %self.dir.display(),
                    sid = %self.sid,
                    error = %e,
                    "receipt_sink: could not read the sink directory's DACL on session end, so \
                     this session's DENY ACE (if any) was not revoked (Phase 118 review CR-05)"
                );
            }
        }
    }
}

/// Mutable per-writer chain state (D-25: KEYLESS — no `key` field, unlike
/// the CLI telemetry module's HMAC `ChainState`). See this module's doc and
/// `crates/nono/src/receipt_chain.rs`'s module doc for the exact integrity
/// claim this makes.
#[derive(Debug)]
struct ReceiptChainState {
    /// Current chain head (genesis = all-zero, mirroring
    /// `crate::audit::hash_chain`'s genesis behavior — `hash_receipt_chain`
    /// only ever sees this value via `Some` once `sequence > 0`).
    head: [u8; 32],
    /// Monotonically increasing per-writer event sequence number.
    sequence: u64,
}

/// One JSONL line's envelope: the receipt plus the chain-linkage fields a
/// consumer needs to recompute-and-compare (`nono receipt verify`, D-10).
/// Mirrors `crate::audit::AuditEventRecord`'s shape
/// (`crates/nono/src/audit.rs`).
#[derive(Debug, Clone, Serialize, Deserialize)]
struct ReceiptRecord {
    /// Zero-based, monotonically increasing per-writer sequence number.
    sequence: u64,
    /// The chain head immediately BEFORE this record (`None` at genesis,
    /// `sequence == 0`).
    prev_head: Option<ContentHash>,
    /// `hash_receipt_event` of this record's canonical receipt JSON bytes.
    leaf_hash: ContentHash,
    /// The chain head immediately AFTER this record —
    /// `hash_receipt_chain(prev_head, leaf_hash)`.
    chain_head: ContentHash,
    /// The receipt itself.
    receipt: EnforcementReceipt,
}

/// A mutex-guarded, per-writer, KEYLESS chain-advance-and-append receipt
/// sink writer. One instance per session per writing process (D-15's
/// "per-writer segment", scoped to this plan's `nono.exe`/`nono-agentd.exe`
/// callers — see module doc).
/// No `session_id` field: it is consumed by [`ReceiptWriter::new`] solely to
/// derive `file_path` (via [`session_file_path`]), and `file_path` already
/// encodes it — storing it as well gave every build a field nothing read.
/// A `session_id()`/`file_path()` accessor pair existed here through Plans
/// 118-05..118-09 on the hypothesis (named in `118-07-SUMMARY.md`) that the
/// read side would need to recover them from a writer instance. Plan 118-09
/// built that read side and took [`session_file_path`] instead — a pure
/// function both sides share — because `receipt_commands.rs` is handed a
/// `session_id` string by the CLI and never holds a `ReceiptWriter` at all.
/// The accessors were removed at phase close-out rather than carried as
/// permanently-dead production surface.
#[derive(Debug)]
pub struct ReceiptWriter {
    inner: Mutex<ReceiptChainState>,
    file_path: PathBuf,
    /// The sink and its parent, held for the writer's whole life (plan
    /// 126.1-57): opened in [`ReceiptWriter::new`] before any read or create,
    /// so the chain-file create or resume and every append land in the sink
    /// that was classified.
    _held: HeldSink,
}

/// Validates that `session_id` is safe to embed directly in a filename:
/// ASCII alphanumeric, `-`, or `_` only, and non-empty. `session_id` is
/// D-05's opaque, never-path-derived identifier — this is defense in depth
/// (CLAUDE.md's path-security rule), not a claim that a malicious
/// `session_id` is expected in practice.
///
/// `pub(crate)` (not private): Plan 118-09's `receipt_commands.rs` reuses
/// this SAME check for the read-side `nono receipt show`/`verify`
/// `session_id` CLI argument, rather than re-deriving an independent
/// filename-safety rule that could drift from this one — a CLI-provided
/// `session_id` is exactly as untrusted as a supervisor-generated one from
/// this module's own path-security standpoint.
pub(crate) fn validate_session_id_for_filename(session_id: &str) -> Result<()> {
    if session_id.is_empty()
        || !session_id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err(NonoError::Snapshot(format!(
            "receipt_sink: session_id is not safe for use as a filename: {session_id:?}"
        )));
    }
    Ok(())
}

/// Compute (without any I/O) the sink file path for `session_id` under
/// `sink_dir`, validating `session_id` is filename-safe first. Pure and
/// side-effect-free — unlike [`ReceiptWriter::new`], never creates the file.
///
/// `pub(crate)`: shared by [`ReceiptWriter::new`] (the write side, below)
/// and `receipt_commands.rs` (Plan 118-09's read side, D-10), so both agree
/// on the exact `<session_id>.jsonl` naming convention from ONE place
/// instead of two independently-maintained copies that could drift.
///
/// # Errors
///
/// Returns `Err` if `session_id` is not filename-safe.
pub(crate) fn session_file_path(session_id: &str, sink_dir: &Path) -> Result<PathBuf> {
    validate_session_id_for_filename(session_id)?;
    Ok(sink_dir.join(format!("{session_id}.jsonl")))
}

/// The share mode of every chain-file open (plan 126.1-77): READ and WRITE,
/// never DELETE, so a supervisor's chain hold (which shares READ and WRITE
/// only) and the writer's own opens coexist.
const CHAIN_FILE_SHARE: u32 = FILE_SHARE_READ | FILE_SHARE_WRITE;

/// Mirrored by the broker (`MIRROR_CHAIN_FILE_DESCRIPTOR_READ_PREFIX`).
const CHAIN_FILE_DESCRIPTOR_READ_PREFIX: &str = "cannot read the descriptor of chain file";
/// Mirrored by the broker (`MIRROR_CHAIN_FILE_CONTENTS_READ_PREFIX`).
const CHAIN_FILE_CONTENTS_READ_PREFIX: &str = "cannot read the contents of chain file";
/// Mirrored by the broker (`MIRROR_CHAIN_FILE_CREATE_PREFIX`).
const CHAIN_FILE_CREATE_PREFIX: &str = "cannot create chain file";

/// The sink a chain file lives in (its parent), for the remedy block.
fn chain_file_sink(path: &Path) -> &Path {
    path.parent().unwrap_or(path)
}

/// Plan 126.1-77 (R6-B-IN-03): a chain-file READ failure as `Snapshot`.
/// `prefix` names what was read (the descriptor or the contents). The text
/// names the file and says "read", never "apply" (the core reports a
/// descriptor read failure as `DaclApplyFailed`, whose Display says "Failed
/// to apply"), and carries the sink remedy: [`SINK_HINT_POINTER`], then the
/// setup block of the sink the file lives in, ending on [`REMEDY_TERMINATOR`]
/// (so the pointer's "commands below" are below).
fn chain_file_read_error(err: NonoError, path: &Path, prefix: &str) -> NonoError {
    let detail = verdict_read_detail(&err).unwrap_or_else(|| err.to_string());
    NonoError::Snapshot(render_sink_hint(
        chain_file_sink(path),
        format!("receipt_sink: {prefix} {} ({detail}).", path.display()),
        None,
    ))
}

/// Plan 126.1-77 (R6-B-IN-03): a chain-file CREATE failure other than
/// "already exists" as `Snapshot`, naming the file and the OS code, with the
/// sink remedy as in [`chain_file_read_error`].
fn chain_file_create_error(err: NonoError, path: &Path) -> NonoError {
    let detail = match &err {
        NonoError::DaclApplyFailed { hresult, .. }
        | NonoError::LabelApplyFailed { hresult, .. } => {
            format!("OS error 0x{hresult:08X}")
        }
        other => other.to_string(),
    };
    NonoError::Snapshot(render_sink_hint(
        chain_file_sink(path),
        format!(
            "receipt_sink: {CHAIN_FILE_CREATE_PREFIX} {} ({detail}).",
            path.display()
        ),
        None,
    ))
}

/// Test-only fault injection for the chain-file descriptor read and create
/// (plan 126.1-77): neither a descriptor-read failure on a file the caller
/// has just opened nor a non-EXISTS create failure in a writable scratch
/// sink can be produced non-elevated. Thread-local, so a parallel test never
/// sees another test's fault; the returned guard clears it.
#[cfg(test)]
pub(crate) mod chain_file_fault {
    use std::cell::Cell;

    thread_local! {
        static DESCRIPTOR_READ: Cell<Option<u32>> = const { Cell::new(None) };
        static CREATE: Cell<Option<u32>> = const { Cell::new(None) };
    }

    /// Clears both faults on drop.
    pub(crate) struct Injected;

    impl Drop for Injected {
        fn drop(&mut self) {
            DESCRIPTOR_READ.with(|c| c.set(None));
            CREATE.with(|c| c.set(None));
        }
    }

    /// The next chain-file descriptor reads on this thread fail with `code`.
    pub(crate) fn descriptor_read(code: u32) -> Injected {
        DESCRIPTOR_READ.with(|c| c.set(Some(code)));
        Injected
    }

    /// The next chain-file creates on this thread fail with `code`.
    pub(crate) fn create(code: u32) -> Injected {
        CREATE.with(|c| c.set(Some(code)));
        Injected
    }

    pub(super) fn descriptor_read_code() -> Option<u32> {
        DESCRIPTOR_READ.with(Cell::get)
    }

    pub(super) fn create_code() -> Option<u32> {
        CREATE.with(Cell::get)
    }
}

/// An injected fault in the shape the core reports (`DaclApplyFailed`).
#[cfg(test)]
fn injected_chain_file_fault(code: Option<u32>, path: &Path) -> Result<()> {
    match code {
        Some(hresult) => Err(NonoError::DaclApplyFailed {
            path: path.to_path_buf(),
            hresult,
            hint: "injected chain-file fault".to_string(),
        }),
        None => Ok(()),
    }
}

/// The production twin: no fault.
#[cfg(not(test))]
fn injected_chain_file_fault(_code: Option<u32>, _path: &Path) -> Result<()> {
    Ok(())
}

#[cfg(test)]
fn injected_descriptor_read_code() -> Option<u32> {
    chain_file_fault::descriptor_read_code()
}

#[cfg(not(test))]
fn injected_descriptor_read_code() -> Option<u32> {
    None
}

#[cfg(test)]
fn injected_create_code() -> Option<u32> {
    chain_file_fault::create_code()
}

#[cfg(not(test))]
fn injected_create_code() -> Option<u32> {
    None
}

/// The owner and DACL of an open chain file, read through its handle.
fn chain_file_descriptor(file: &std::fs::File, path: &Path) -> Result<String> {
    injected_chain_file_fault(injected_descriptor_read_code(), path)?;
    owner_dacl_sddl_of_file(file, path)
}

/// Create a chain file atomically with its protected DACL (`CREATE_NEW`).
fn create_chain_file(path: &Path, user_sid: &str) -> Result<std::fs::File> {
    injected_chain_file_fault(injected_create_code(), path)?;
    create_file_with_protected_dacl(
        path,
        &chain_file_entries(user_sid),
        CHAIN_FILE_APPEND_ACCESS,
    )
}

/// Open an existing segment for READ, verify its owner and exact protected
/// DACL through THAT handle, then read it through the same handle (no
/// check-then-reopen window). `Ok(None)` when it does not exist.
///
/// Plan 126.1-77 (R6-B-WR-02): the open is [`nono::open_file_no_follow`], so
/// a file symlink, a junction or a directory at `<sid>.jsonl` is opened as
/// itself and refused through the handle, never followed to another segment.
/// A hard link is not a reparse point and is not refused here: creating one
/// to a protected chain file needs FILE_WRITE_ATTRIBUTES on the target, which
/// the protected DACL grants no non-trusted principal (the user holds
/// [`CHAIN_FILE_USER_RIGHTS`], 0x0012008D).
///
/// # Errors
///
/// `Err` when the segment exists but is a link or a directory, cannot be
/// opened or read, or its owner/DACL is not the [`chain_file_entries`] shape
/// (a planted or inherited file is refused before its tail is read).
fn read_existing_segment(file_path: &Path, user_sid: &str) -> Result<Option<String>> {
    let mut file = match nono::open_file_no_follow(file_path, FILE_GENERIC_READ, CHAIN_FILE_SHARE) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => {
            return Err(NonoError::Snapshot(format!(
                "receipt_sink: failed to open existing sink file {} to resume its chain: {e}",
                file_path.display()
            )))
        }
    };
    let sddl = chain_file_descriptor(&file, file_path)
        .map_err(|e| chain_file_read_error(e, file_path, CHAIN_FILE_DESCRIPTOR_READ_PREFIX))?;
    check_chain_file_shape(&sddl, user_sid).map_err(|reason| {
        NonoError::Snapshot(format!(
            "receipt_sink: refusing to resume {}: its owner/DACL is not the protected chain-file \
             shape ({reason})",
            file_path.display()
        ))
    })?;
    let mut existing = String::new();
    file.read_to_string(&mut existing).map_err(|e| {
        chain_file_read_error(NonoError::Io(e), file_path, CHAIN_FILE_CONTENTS_READ_PREFIX)
    })?;
    Ok(Some(existing))
}

/// The `(head, next sequence)` to resume from, given a segment's contents
/// (Phase 118 review CR-02).
///
/// Plan 126.1-77 (R6-B-WR-02): the segment is bound to its session. The last
/// record's `receipt.session_id` must be `session_id`, so a segment of
/// another session (renamed, or reached by a link) is never resumed and
/// appended to. An empty file is genesis.
///
/// # Errors
///
/// `Err` if the last non-blank line cannot be parsed or does not name
/// `session_id`. The error never echoes the file's contents.
fn resume_point(existing: &str, file_path: &Path, session_id: &str) -> Result<([u8; 32], u64)> {
    match existing.lines().rev().find(|l| !l.trim().is_empty()) {
        Some(last_line) => {
            let last: ReceiptRecord = serde_json::from_str(last_line).map_err(|e| {
                NonoError::Snapshot(format!(
                    "receipt_sink: refusing to append to {}: its last record could not be \
                     parsed (truncated or corrupt): {e}",
                    file_path.display()
                ))
            })?;
            if last.receipt.session_id != session_id {
                return Err(NonoError::Snapshot(format!(
                    "receipt_sink: refusing to resume {}: its last record does not name this \
                     session",
                    file_path.display()
                )));
            }
            Ok((*last.chain_head.as_bytes(), last.sequence.saturating_add(1)))
        }
        // File exists but is empty (or all-blank lines): genesis.
        None => Ok(([0u8; 32], 0)),
    }
}

impl ReceiptWriter {
    /// Build a writer for `session_id`, whose records land in
    /// `<sink_dir>/<session_id>.jsonl`. Creates the segment if absent, to fail
    /// fast if the sink is unwritable; the handle itself is not retained, and
    /// [`Self::write_receipt`] reopens the resolved `file_path` (append only)
    /// under the chain-state mutex on every call (this struct holds no live
    /// chain-file handle, only the resolved path).
    ///
    /// # Phase 126.1 plan 57: the sink is held for the writer's life
    ///
    /// Before any read or create, the sink and its parent are opened with
    /// [`nono::open_directory_holding`] and the verdict is re-read through
    /// the held sink ([`HeldVerdict`]); a reparse point anywhere in the chain
    /// is `Err`, and a Legacy sink with a broad grant is refused, as in
    /// [`ensure_sink_guarded`]. The holds stay in the writer, so the
    /// chain-file create or resume and every append land in that sink.
    ///
    /// # Phase 126.1 plan 45 (R4-B-CR-01): protected chain files
    ///
    /// A new segment is created ATOMICALLY with its own protected DACL
    /// ([`nono::create_file_with_protected_dacl`], `CREATE_NEW`): SYSTEM and
    /// Administrators full, the writing user read + append, OWNER RIGHTS read.
    /// No inherited sink ACE ever reaches a chain record. An EXISTING segment
    /// is opened for read and its owner (the current user, or
    /// SYSTEM/Administrators for an elevated writer) and exact DACL are checked
    /// through that same handle BEFORE its tail is read; any other shape
    /// (a planted file, a segment with an inherited DACL, an extra ACE) is
    /// refused, never resumed.
    ///
    /// # Phase 118 review CR-02: RESUME the existing chain, never assume genesis
    ///
    /// Previously this always initialised `ReceiptChainState { head: [0; 32],
    /// sequence: 0 }` unconditionally — correct for a brand-new segment, but
    /// WRONG for any segment a prior `ReceiptWriter` instance already wrote
    /// to (every real emission site constructs a fresh writer per call, so
    /// this was every second-or-later record on any segment). The SECOND
    /// record on an existing segment would then re-emit `sequence: 0,
    /// prev_head: null`, which `receipt_commands.rs::verify_records` reports
    /// as `"a record was reordered or deleted"` — an honest, system-generated
    /// record indistinguishable from tampering.
    ///
    /// This now reads the segment's LAST record (if any) before opening for
    /// append, and resumes from its `sequence + 1` / `chain_head` — the exact
    /// state [`Self::write_receipt`] would have left in memory had the SAME
    /// writer instance produced every prior record. Fails CLOSED
    /// (`Err`) if an existing segment's tail line cannot be parsed: silently
    /// restarting at genesis on a corrupt tail would re-introduce the exact
    /// ambiguity this fix exists to remove (a fresh `sequence: 0` record
    /// appended after unparseable bytes is just as tamper-shaped as the
    /// original bug). D-25's keyless discipline is preserved — this reads
    /// only `sequence` and `chain_head`, never a `key` field (none exists).
    ///
    /// # Errors
    ///
    /// Returns `Err` if `session_id` is not filename-safe, if an existing
    /// segment cannot be read for a reason other than "does not exist yet",
    /// if an existing segment's owner/DACL is not the protected chain-file
    /// shape, if its last record cannot be parsed, or if the sink file cannot
    /// be created.
    pub fn new(session_id: String, sink_dir: &Path) -> Result<Self> {
        validate_session_id_for_filename(&session_id)?;
        // Plan 126.1-57: hold the sink and its parent BEFORE any read or
        // create, re-read the verdict through the held sink, and refuse the
        // broad-grant shape the guard refuses (the sink cannot be swapped
        // between the guard and this writer without the verdict seeing it).
        let held = held_sink_verdict(sink_dir)?;
        refuse_broad_grant(&held)?;
        let held = held.held;
        let file_path = session_file_path(&session_id, held.path())?;
        let user_sid = current_user_sid_string()?;

        let (head, sequence) = match read_existing_segment(&file_path, &user_sid)? {
            Some(existing) => resume_point(&existing, &file_path, &session_id)?,
            // CREATE_NEW: fails on any existing name, a link included, and
            // the race branch then reads it through the no-follow open.
            None => match create_chain_file(&file_path, &user_sid) {
                // The creating handle is not retained (see above).
                Ok(_file) => ([0u8; 32], 0),
                // A concurrent writer created it first: resume through the
                // same shape check.
                Err(NonoError::DaclApplyFailed { hresult, .. })
                    if hresult == ERROR_FILE_EXISTS || hresult == ERROR_ALREADY_EXISTS =>
                {
                    match read_existing_segment(&file_path, &user_sid)? {
                        Some(existing) => resume_point(&existing, &file_path, &session_id)?,
                        None => {
                            return Err(NonoError::Snapshot(format!(
                                "receipt_sink: sink file {} vanished while being created",
                                file_path.display()
                            )))
                        }
                    }
                }
                Err(e) => return Err(chain_file_create_error(e, &file_path)),
            },
        };

        Ok(Self {
            inner: Mutex::new(ReceiptChainState { head, sequence }),
            file_path,
            _held: held,
        })
    }

    /// Serialize `receipt`, advance the keyless chain, and append one JSONL
    /// record — all under a SINGLE mutex acquisition held across the full
    /// build+advance+write sequence (WR-21 discipline, D-25).
    ///
    /// On any serialization, chain, or I/O failure, returns `Err` and never
    /// panics; the chain state is only mutated AFTER the file write
    /// succeeds, so a failed write never advances `sequence`/`head` out of
    /// sync with what is actually durable on disk.
    ///
    /// # Errors
    ///
    /// Returns `Err` if the chain-state mutex is poisoned, if `receipt`
    /// cannot be serialized, or if the sink file cannot be opened, written,
    /// or flushed.
    pub fn write_receipt(&self, receipt: &EnforcementReceipt) -> Result<()> {
        let mut state = self.inner.lock().map_err(|_| {
            NonoError::Snapshot("receipt_sink: chain-state mutex poisoned".to_string())
        })?;

        let event_bytes = serde_json::to_vec(receipt).map_err(|e| {
            NonoError::Snapshot(format!(
                "receipt_sink: failed to serialize enforcement receipt: {e}"
            ))
        })?;
        let leaf_hash = hash_receipt_event(&event_bytes);
        let prev_head = if state.sequence == 0 {
            None
        } else {
            Some(ContentHash::from_bytes(state.head))
        };
        let chain_head = hash_receipt_chain(prev_head.as_ref(), &leaf_hash);

        let record = ReceiptRecord {
            sequence: state.sequence,
            prev_head,
            leaf_hash,
            chain_head,
            receipt: receipt.clone(),
        };
        let mut line = serde_json::to_vec(&record).map_err(|e| {
            NonoError::Snapshot(format!(
                "receipt_sink: failed to serialize receipt record: {e}"
            ))
        })?;
        line.push(b'\n');

        // Append only: the segment already exists ([`Self::new`] created it
        // with its protected DACL), and the handle never holds
        // FILE_WRITE_DATA, so no byte already on disk can be rewritten. A
        // handle whose only data right is FILE_APPEND_DATA writes at
        // end-of-file. Plan 126.1-77 (R6-B-WR-02): the open is no-follow, so
        // a link at the name is refused, never appended through
        // ([`nono::open_file_no_follow`] adds only FILE_READ_ATTRIBUTES, which
        // the protected DACL grants the writing user).
        let mut file =
            nono::open_file_no_follow(&self.file_path, CHAIN_FILE_APPEND_ACCESS, CHAIN_FILE_SHARE)
                .map_err(|e| {
                    NonoError::Snapshot(format!(
                        "receipt_sink: failed to open sink file {} for append: {e}",
                        self.file_path.display()
                    ))
                })?;
        file.write_all(&line)
            .and_then(|()| file.flush())
            .map_err(|e| {
                NonoError::Snapshot(format!(
                    "receipt_sink: failed to append receipt record to {}: {e}",
                    self.file_path.display()
                ))
            })?;

        // Only advance in-memory state AFTER the write durably succeeded —
        // the MutexGuard (`state`) stays alive across the entire build,
        // hash, and write sequence above (WR-21 discipline).
        state.head = *chain_head.as_bytes();
        state.sequence = state.sequence.saturating_add(1);
        Ok(())
    }
}

#[cfg(test)]
impl ReceiptWriter {
    /// Plan 126.1-77: a writer at genesis whose `file_path` is `file_path`
    /// (for example a link), holding `sink_dir`. A protected segment cannot
    /// be deleted by its user, so a link cannot be swapped in after
    /// [`Self::new`]; this builds the post-swap state directly.
    fn at_path_for_test(sink_dir: &Path, file_path: PathBuf) -> Result<Self> {
        let held = held_sink_verdict(sink_dir)?.held;
        Ok(Self {
            inner: Mutex::new(ReceiptChainState {
                head: [0u8; 32],
                sequence: 0,
            }),
            file_path,
            _held: held,
        })
    }
}

// ── SDDL parsing (moved from agent_session_files.rs, plan 126.1-45) ──

/// One parsed ACE string `type;flags;rights;object;inherit_object;trustee`.
pub(crate) struct SddlAce<'a> {
    pub(crate) ace_type: &'a str,
    pub(crate) flags: &'a str,
    pub(crate) rights: &'a str,
    pub(crate) trustee: &'a str,
}

/// Parse a DACL-only SDDL string into its control flags and ACEs. Anything
/// that is not the plain `D:<flags>(..)(..)` shape is an error (fail closed).
pub(crate) fn parse_dacl_sddl(sddl: &str) -> std::result::Result<(&str, Vec<SddlAce<'_>>), String> {
    let body = sddl
        .strip_prefix("D:")
        .ok_or_else(|| format!("not a DACL SDDL: {sddl}"))?;
    let (flags, mut rest) = match body.find('(') {
        Some(i) => (&body[..i], &body[i..]),
        None => (body, ""),
    };
    let mut aces = Vec::new();
    while !rest.is_empty() {
        let inner = rest
            .strip_prefix('(')
            .ok_or_else(|| "malformed ACE list".to_string())?;
        let close = inner
            .find(')')
            .ok_or_else(|| "unterminated ACE".to_string())?;
        let ace = &inner[..close];
        if ace.contains('(') {
            return Err("nested parenthesis in an ACE (conditional ACE)".to_string());
        }
        let fields: Vec<&str> = ace.split(';').collect();
        if fields.len() != 6 {
            return Err(format!("ACE with {} fields: ({ace})", fields.len()));
        }
        aces.push(SddlAce {
            ace_type: fields[0],
            flags: fields[1],
            rights: fields[2],
            trustee: fields[5],
        });
        rest = &inner[close + 1..];
    }
    Ok((flags, aces))
}

/// Map one SDDL rights token string (`FA`, `0x1301bf`, `FRFX`, `DCLCRPCR`,
/// ...) to a mask. Unknown symbols are treated as every right (fail closed).
pub(crate) fn sddl_rights_to_mask(rights: &str) -> u32 {
    if let Some(hex) = rights
        .strip_prefix("0x")
        .or_else(|| rights.strip_prefix("0X"))
    {
        return u32::from_str_radix(hex, 16).unwrap_or(u32::MAX);
    }
    let bytes = rights.as_bytes();
    if bytes.is_empty() || bytes.len() & 1 == 1 {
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
            // Object-specific bits rendered with the directory-service names.
            b"CC" => 0x0000_0001,
            b"DC" => 0x0000_0002,
            b"LC" => 0x0000_0004,
            b"SW" => 0x0000_0008,
            b"RP" => 0x0000_0010,
            b"WP" => 0x0000_0020,
            b"DT" => 0x0000_0040,
            b"LO" => 0x0000_0080,
            b"CR" => 0x0000_0100,
            _ => u32::MAX,
        };
    }
    mask
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use nono::{EntryPath, LayerAttestationStatus, LayerId, LayerReceiptRow, SessionOutcome};
    use std::os::windows::ffi::OsStrExt;
    use tempfile::{tempdir, TempDir};
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Authorization::{
        ConvertStringSidToSidW, GetNamedSecurityInfoW, SE_FILE_OBJECT,
    };
    use windows_sys::Win32::Security::{
        EqualSid, GetAce, ACCESS_DENIED_ACE, ACL, DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR,
        PSID,
    };
    use windows_sys::Win32::System::SystemServices::ACCESS_DENIED_ACE_TYPE;

    // A unique synthetic SID for tests, shaped like `generate_session_sid`'s
    // `S-1-5-117-...` output (mirrors `dacl_guard.rs`'s `TEST_SESSION_SID`
    // convention). Pre-exists in NO real ACE.
    const TEST_SESSION_SID: &str = "S-1-5-117-55-66-77-88";

    // A SECOND, DISTINCT synthetic SID standing in for a different session's
    // (or a concurrent process's) own DENY ACE on the shared sink directory —
    // used by `SinkSidGuard`'s own-only regression test below (CR-05 rule 1).
    const TEST_OTHER_SESSION_SID: &str = "S-1-5-117-11-22-33-44";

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

    /// Returns `true` iff `path`'s DACL contains a DENY-type ACE for `sid`.
    /// Explicitly checks `AceType == ACCESS_DENIED_ACE_TYPE` before reading
    /// the embedded SID — a bare `SidStart` read without this check would
    /// also match an ALLOW ACE at the same struct offset (the exact bug
    /// Phase 118 Plan 02 found and fixed in the core crate's own test
    /// helper).
    fn dacl_contains_deny_ace_for_sid(path: &Path, sid: &str) -> bool {
        let wide_path: Vec<u16> = path
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let wide_sid: Vec<u16> = sid.encode_utf16().chain(std::iter::once(0)).collect();

        let mut want_sid: PSID = std::ptr::null_mut();
        // SAFETY: valid nul-terminated UTF-16 SID string + valid out-pointer.
        let ok = unsafe { ConvertStringSidToSidW(wide_sid.as_ptr(), &mut want_sid) };
        assert!(ok != 0 && !want_sid.is_null(), "parse test SID");

        let mut dacl: *mut ACL = std::ptr::null_mut();
        let mut sd: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
        // SAFETY: valid path buffer + valid out-pointers; SD freed below.
        let status = unsafe {
            GetNamedSecurityInfoW(
                wide_path.as_ptr(),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut dacl,
                std::ptr::null_mut(),
                &mut sd,
            )
        };
        assert_eq!(status, 0, "GetNamedSecurityInfoW(DACL) must succeed");

        let mut found = false;
        if !dacl.is_null() {
            // SAFETY: `dacl` points into the SD we own until LocalFree below.
            let ace_count = unsafe { (*dacl).AceCount };
            for index in 0..ace_count {
                let mut ace = std::ptr::null_mut();
                // SAFETY: `dacl` is valid; `ace` is a valid out-pointer.
                let got = unsafe { GetAce(dacl, u32::from(index), &mut ace) };
                if got == 0 || ace.is_null() {
                    continue;
                }
                // SAFETY: `ace` was populated by GetAce above.
                let header = unsafe { &*(ace as *const windows_sys::Win32::Security::ACE_HEADER) };
                if u32::from(header.AceType) != ACCESS_DENIED_ACE_TYPE {
                    continue;
                }
                // SAFETY: AceType checked above; bytes are an ACCESS_DENIED_ACE.
                let ace_sid = unsafe {
                    (&(*(ace as *const ACCESS_DENIED_ACE)).SidStart) as *const u32 as PSID
                };
                // SAFETY: both SIDs are valid for the duration of the call.
                if unsafe { EqualSid(ace_sid, want_sid) } != 0 {
                    found = true;
                    break;
                }
            }
        }

        // SAFETY: both allocations came from Win32 and must be LocalFree'd.
        unsafe {
            if !want_sid.is_null() {
                let _ = LocalFree(want_sid as _);
            }
            if !sd.is_null() {
                let _ = LocalFree(sd as _);
            }
        }
        found
    }

    #[test]
    fn resolve_sink_dir_is_under_programdata_nono_receipts() {
        let _serial = test_sink_root::serial();
        let dir = resolve_sink_dir()
            .expect("the real, machine-wide %PROGRAMDATA% root on this host must validate");
        assert!(
            dir.ends_with(Path::new("nono").join("receipts")),
            "sink dir must end in nono\\receipts, got {}",
            dir.display()
        );
    }

    /// Phase 118 review CR-04: a user-owned directory standing in for a
    /// hostile `%PROGRAMDATA%` redirection (`set
    /// PROGRAMDATA=C:\Users\me\fake`) must be REJECTED, not silently
    /// accepted.
    ///
    /// A `tempdir()` is not the OS-resolved ProgramData root, so it must be
    /// refused. This holds regardless of who owns it — which is the point of
    /// `260906-q7n`. The previous version of this test relied on the tempdir
    /// being *current-user-owned*, and that premise fails under elevation
    /// (`BUILTIN\Administrators` owns newly created objects), which is exactly
    /// how CI caught the guard passing a hostile base.
    #[test]
    fn validate_and_join_sink_base_rejects_a_redirection() {
        let dir = tempdir().expect("tempdir");
        let err = validate_and_join_sink_base(dir.path().to_path_buf())
            .expect_err("a base that is not the OS-resolved ProgramData root must be rejected");
        assert!(matches!(err, NonoError::Snapshot(_)));
    }

    /// The positive half: the genuine OS-resolved root must be ACCEPTED, and
    /// must join to `<ProgramData>\nono\receipts`.
    ///
    /// Without this, a guard that rejected everything unconditionally would
    /// satisfy every other test in this module — the rejection tests alone
    /// cannot tell "correctly discriminating" from "broken shut".
    #[test]
    fn validate_and_join_sink_base_accepts_the_os_resolved_root() {
        let known = nono::known_folder_program_data().expect("OS must resolve ProgramData");
        let joined = validate_and_join_sink_base(known.clone())
            .expect("the genuine OS-resolved ProgramData root must be accepted");
        assert_eq!(joined, known.join("nono").join(RECEIPT_SINK_DIRNAME));
    }

    /// An elevation-independent restatement of the CI failure: a base that is
    /// NOT the known root is refused even when it is not current-user-owned.
    /// `C:\Windows` is owned by TrustedInstaller/SYSTEM on every Windows host,
    /// so the old ownership-only predicate would have waved it through.
    #[test]
    fn validate_and_join_sink_base_rejects_a_system_owned_non_root() {
        let system_owned = PathBuf::from(r"C:\Windows");
        if !system_owned.is_dir() {
            return; // not a standard Windows layout; nothing to assert
        }
        assert!(
            !nono::path_is_owned_by_current_user(&system_owned).unwrap_or(true),
            "precondition: C:\\Windows must not be current-user-owned, else this test proves nothing"
        );
        let err = validate_and_join_sink_base(system_owned).expect_err(
            "a system-owned directory that is not the ProgramData root must still be rejected",
        );
        assert!(matches!(err, NonoError::Snapshot(_)));
    }

    /// Perturbation proof for the test above: a RELATIVE base must also be
    /// rejected outright (never silently joined onto the current directory),
    /// independent of the ownership check.
    #[test]
    fn validate_and_join_sink_base_rejects_a_relative_path() {
        let err = validate_and_join_sink_base(PathBuf::from("relative\\path"))
            .expect_err("a relative base must be rejected");
        assert!(matches!(err, NonoError::Snapshot(_)));
    }

    #[test]
    fn ensure_sink_guarded_applies_both_deny_ace_and_medium_label() {
        let dir = tempdir().expect("tempdir");
        let path = dir.path();

        ensure_sink_guarded(path, Some(TEST_SESSION_SID), None).expect("guard must apply");

        assert!(
            dacl_contains_deny_ace_for_sid(path, TEST_SESSION_SID),
            "sink dir DACL must contain a DENY ACE for the session SID"
        );

        // Plan 126.1-74: the Medium NO_WRITE_UP label, never the phase-118
        // Low NO_READ_UP | NO_EXECUTE_UP one.
        let (rid, mask) = nono::low_integrity_label_and_mask(path)
            .expect("sink dir must carry a mandatory label");
        assert_eq!(
            (rid, mask),
            (0x2000, SYSTEM_MANDATORY_LABEL_NO_WRITE_UP),
            "sink dir mandatory label must be Medium NO_WRITE_UP"
        );
    }

    /// The Low label the phase-118 guard wrote: `NO_READ_UP | NO_EXECUTE_UP`.
    const PHASE_118_LOW_LABEL_MASK: u32 = 0x6;

    /// A `legacy_real`-shaped scratch sink (plan 126.1-61's fixture): the
    /// parent rebuilt with icacls in the operator host's
    /// `C:\ProgramData\nono` shape (CREATOR OWNER full inherit-only, SYSTEM
    /// and Administrators full, Users read/execute and add-entries), and a
    /// user-created, inheriting, user-owned `receipts` under it. Asserted
    /// Legacy before any guard.
    fn legacy_real_sink(root: &Path) -> PathBuf {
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
        assert_eq!(sink_verdict(&sink).unwrap().shape, SinkShape::Legacy);
        sink
    }

    /// The label ACEs of `dir`, read no-follow by handle.
    fn label_aces(dir: &Path) -> Vec<nono::MandatoryLabelAce> {
        sink_descriptor_and_labels(dir).1
    }

    const MEDIUM_NO_WRITE_UP: nono::MandatoryLabelAce = nono::MandatoryLabelAce {
        rid: 0x2000,
        mask: 0x1,
        flags: 0,
    };

    /// `ensure_sink_guarded(sink, session_sid, None)` under a thread-local
    /// log capture (output discarded). The plan-74 tests emit the Legacy
    /// warning; hitting that tracing callsite for the first time on a thread
    /// with NO subscriber, while a log-capturing test registers its own, can
    /// cache the callsite's interest as "never", and that test then captures
    /// nothing (measured on the broker mirror in plan 126.1-74).
    fn guard_captured(sink: &Path, session_sid: Option<&str>) -> Result<()> {
        let mut out = None;
        capture_logs(|| out = Some(ensure_sink_guarded(sink, session_sid, None)));
        out.unwrap()
    }

    /// Plan 126.1-74 (R6-B-CR-01): on a `legacy_real` sink the Legacy guard
    /// writes exactly the Medium NO_WRITE_UP label (the setup block's
    /// `/setintegritylevel M` shape) and the DENY ACE.
    #[test]
    fn legacy_guard_writes_medium_no_write_up() {
        let scratch = tempdir().unwrap();
        let sink = legacy_real_sink(&long_form(scratch.path()));
        assert!(label_aces(&sink).is_empty(), "precondition: no label");

        guard_captured(&sink, Some(TEST_SESSION_SID)).unwrap();

        assert_eq!(label_aces(&sink), vec![MEDIUM_NO_WRITE_UP]);
        assert!(
            dacl_contains_deny_ace_for_sid(&sink, TEST_SESSION_SID),
            "the DENY ACE for the session SID is present"
        );
        // The label now passes the one label rule.
        assert!(labels_hardened(&label_aces(&sink)));
    }

    /// Plan 126.1-74: the guard REPLACES the phase-118 Low label: exactly
    /// one ACE remains, Medium NO_WRITE_UP.
    #[test]
    fn legacy_guard_replaces_low_label() {
        let scratch = tempdir().unwrap();
        let sink = legacy_real_sink(&long_form(scratch.path()));
        nono::try_set_mandatory_label_at(&sink, MandatoryLevel::Low, PHASE_118_LOW_LABEL_MASK)
            .unwrap();
        assert_eq!(
            label_aces(&sink),
            vec![nono::MandatoryLabelAce {
                rid: 0x1000,
                mask: PHASE_118_LOW_LABEL_MASK,
                flags: 0,
            }],
            "precondition: the old guard's Low label"
        );
        assert!(
            !labels_hardened(&label_aces(&sink)),
            "the Low label fails the rule"
        );

        guard_captured(&sink, None).unwrap();

        assert_eq!(label_aces(&sink), vec![MEDIUM_NO_WRITE_UP]);
    }

    /// Plan 126.1-74: with the label write skipped through the test seam,
    /// the read-back through the held handle catches the label that did not
    /// land: the guard returns `Err` with the LegacyGuardFailed first
    /// sentence, both over the old Low label and over no label. Positive
    /// control: without the seam the same sink is guarded.
    #[test]
    fn legacy_guard_read_back_fails_closed() {
        let scratch = tempdir().unwrap();
        let sink = legacy_real_sink(&long_form(scratch.path()));
        let first = SinkHintCause::LegacyGuardFailed.first_sentence(&sink.display().to_string());

        // No label at all.
        legacy_label_seam::skip_next();
        let err = guard_captured(&sink, None).unwrap_err();
        let text = err.to_string();
        assert!(matches!(err, NonoError::Snapshot(_)), "{err:?}");
        assert!(
            text.lines().next().unwrap().contains(&first),
            "the LegacyGuardFailed first sentence: {text}"
        );
        assert!(
            text.contains("the label did not read back as Medium NO_WRITE_UP (read [])"),
            "{text}"
        );

        // The old Low label.
        nono::try_set_mandatory_label_at(&sink, MandatoryLevel::Low, PHASE_118_LOW_LABEL_MASK)
            .unwrap();
        legacy_label_seam::skip_next();
        let text = guard_captured(&sink, None).unwrap_err().to_string();
        assert!(text.lines().next().unwrap().contains(&first), "{text}");
        assert!(
            text.contains("(read [rid=0x1000 mask=0x6 flags=0x0])"),
            "{text}"
        );

        // Positive control: the seam is consumed, so the guard now writes.
        assert!(!legacy_label_seam::take_skip(), "the seam is one-shot");
        guard_captured(&sink, None).unwrap();
        assert_eq!(label_aces(&sink), vec![MEDIUM_NO_WRITE_UP]);
    }

    /// Perturbation proof: WITHOUT calling `ensure_sink_guarded`, a fresh
    /// tempdir carries neither guard — proving the assertions above are
    /// actually exercising the guard, not a tautology.
    #[test]
    fn unguarded_dir_carries_neither_guard() {
        let dir = tempdir().expect("tempdir");
        let path = dir.path();
        assert!(!dacl_contains_deny_ace_for_sid(path, TEST_SESSION_SID));
        assert!(nono::low_integrity_label_and_mask(path).is_none());
    }

    #[test]
    fn ensure_sink_guarded_applies_label_even_with_no_sids() {
        let dir = tempdir().expect("tempdir");
        let path = dir.path();
        ensure_sink_guarded(path, None, None).expect("guard must apply label unconditionally");
        assert_eq!(
            nono::low_integrity_label_and_mask(path),
            Some((0x2000, SYSTEM_MANDATORY_LABEL_NO_WRITE_UP)),
            "the Medium NO_WRITE_UP label must be applied even when no SIDs were minted for \
             this launch"
        );
    }

    /// CR-05: a session's own DENY ACE is present while its `SinkSidGuard` is
    /// alive, and GONE once the guard drops — proving `SinkSidGuard` actually
    /// performs the missing revoke `ensure_sink_guarded` never did on its
    /// own.
    #[test]
    fn sink_sid_guard_revokes_its_own_deny_ace_on_drop() {
        let dir = tempdir().expect("tempdir");
        let path = dir.path();

        ensure_sink_guarded(path, Some(TEST_SESSION_SID), None).expect("guard must apply");
        assert!(
            dacl_contains_deny_ace_for_sid(path, TEST_SESSION_SID),
            "sink dir DACL must contain the session's DENY ACE while the session is live"
        );

        {
            let _guard = SinkSidGuard::new(path.to_path_buf(), TEST_SESSION_SID.to_string());
            assert!(
                dacl_contains_deny_ace_for_sid(path, TEST_SESSION_SID),
                "the ACE must still be present for the guard's entire lifetime"
            );
        }
        // `_guard` has dropped here.

        assert!(
            !dacl_contains_deny_ace_for_sid(path, TEST_SESSION_SID),
            "CR-05: the session's own DENY ACE must be revoked once its SinkSidGuard drops \
             (this is the regression this fix closes — without it, the ACE accumulates forever)"
        );
    }

    /// CR-05 rule 1 (own-only): revoking THIS session's SID must never touch
    /// a DIFFERENT SID's pre-existing DENY ACE on the same shared directory —
    /// simulating a concurrent session (or residue from a prior one) whose
    /// guard has not yet run. Without this test, an implementation that
    /// (incorrectly) walked the whole DACL revoking every deny ACE it found
    /// would pass `sink_sid_guard_revokes_its_own_deny_ace_on_drop` above
    /// while silently un-guarding every OTHER session sharing the directory.
    #[test]
    fn sink_sid_guard_drop_never_touches_a_different_sids_deny_ace() {
        let dir = tempdir().expect("tempdir");
        let path = dir.path();

        // Simulate a different session's own, still-live DENY ACE.
        ensure_sink_guarded(path, Some(TEST_OTHER_SESSION_SID), None)
            .expect("other session's guard must apply");
        // This session's own DENY ACE, on the same directory.
        ensure_sink_guarded(path, Some(TEST_SESSION_SID), None)
            .expect("this session's guard must apply");

        assert!(dacl_contains_deny_ace_for_sid(path, TEST_OTHER_SESSION_SID));
        assert!(dacl_contains_deny_ace_for_sid(path, TEST_SESSION_SID));

        drop(SinkSidGuard::new(
            path.to_path_buf(),
            TEST_SESSION_SID.to_string(),
        ));

        assert!(
            !dacl_contains_deny_ace_for_sid(path, TEST_SESSION_SID),
            "this session's own ACE must be gone after its guard drops"
        );
        assert!(
            dacl_contains_deny_ace_for_sid(path, TEST_OTHER_SESSION_SID),
            "own-only (CR-05 rule 1): a DIFFERENT session's DENY ACE must SURVIVE this guard's \
             drop — this guard must revoke ONLY the SID it was constructed with"
        );
    }

    /// Perturbation proof for the own-only test above: without it, a
    /// same-shaped defect (revoking by walking the DACL instead of by exact
    /// SID) would still pass `sink_sid_guard_revokes_its_own_deny_ace_on_drop`
    /// alone. This test independently confirms `SinkSidGuard::new` is a pure
    /// constructor with NO apply side effect of its own — constructing (and
    /// immediately dropping) a guard for a SID that was NEVER granted an ACE
    /// must be a safe no-op, never an error and never a panic (D-04: a
    /// revoke-time failure only warns).
    #[test]
    fn sink_sid_guard_drop_is_a_safe_no_op_when_nothing_was_ever_applied() {
        let dir = tempdir().expect("tempdir");
        let path = dir.path();
        assert!(!dacl_contains_deny_ace_for_sid(path, TEST_SESSION_SID));

        drop(SinkSidGuard::new(
            path.to_path_buf(),
            TEST_SESSION_SID.to_string(),
        ));

        assert!(!dacl_contains_deny_ace_for_sid(path, TEST_SESSION_SID));
    }

    #[test]
    fn write_receipt_chains_two_records_and_recomputes_from_disk() {
        let sink_dir = tempdir().expect("tempdir");
        let writer = ReceiptWriter::new("test-session-writeloop".to_string(), sink_dir.path())
            .expect("writer must construct");
        // Asserts BEHAVIOR (the writer derived its sink file from the
        // session id it was given, pinning the `<session_id>.jsonl`
        // convention `receipt_commands.rs`'s read side resolves
        // independently via `session_file_path`) rather than merely that a
        // getter returns its constructor argument, which is what the removed
        // `session_id()` accessor's assertion did. Perturbation-proved:
        // changing the production naming convention to `.PERTURBED` fails
        // this assertion with left/right shown.
        assert_eq!(
            writer.file_path.file_name().and_then(|n| n.to_str()),
            Some("test-session-writeloop.jsonl"),
        );

        let receipt_a = sample_receipt("test-session-writeloop", SessionOutcome::Ran);
        let receipt_b = sample_receipt("test-session-writeloop", SessionOutcome::Refused);
        writer.write_receipt(&receipt_a).expect("write 1");
        writer.write_receipt(&receipt_b).expect("write 2");

        let contents = std::fs::read_to_string(&writer.file_path).expect("read sink file");
        let lines: Vec<&str> = contents.lines().collect();
        assert_eq!(lines.len(), 2, "expected exactly 2 JSONL records");

        let record_a: ReceiptRecord = serde_json::from_str(lines[0]).expect("parse record 1");
        let record_b: ReceiptRecord = serde_json::from_str(lines[1]).expect("parse record 2");

        assert_eq!(record_a.sequence, 0);
        assert!(record_a.prev_head.is_none());
        assert_eq!(record_b.sequence, 1);
        assert_eq!(record_b.prev_head, Some(record_a.chain_head));

        // Recompute the chain independently from the on-disk leaf hashes and
        // confirm it matches what was stored — the fail-closed
        // recompute-and-compare shape `nono receipt verify` will use later
        // (D-10).
        let recomputed_head_a = hash_receipt_chain(None, &record_a.leaf_hash);
        assert_eq!(recomputed_head_a, record_a.chain_head);
        let recomputed_head_b = hash_receipt_chain(Some(&record_a.chain_head), &record_b.leaf_hash);
        assert_eq!(recomputed_head_b, record_b.chain_head);

        assert_eq!(record_a.receipt, receipt_a);
        assert_eq!(record_b.receipt, receipt_b);
    }

    /// Phase 118 review CR-02: a SECOND, independently-constructed
    /// [`ReceiptWriter`] over an EXISTING segment must resume the chain
    /// (`sequence: 1`, `prev_head` = the first writer's `chain_head`) rather
    /// than restarting at genesis — the exact bug this fix closes. This is
    /// the perturbation the pre-fix test
    /// (`write_receipt_chains_two_records_and_recomputes_from_disk`) could
    /// not catch, since it reuses ONE writer for both writes.
    ///
    /// `receipt_commands.rs::verify_records` is the read side's own
    /// recompute-and-compare check, but it is a module-private function in a
    /// different module (`receipt_commands.rs`, not `pub(crate)`) — not
    /// reachable from this module without either widening its visibility or
    /// duplicating its logic, both of which are out of this fix's scope. This
    /// test instead mirrors `write_receipt_chains_two_records_and_recomputes_from_disk`'s
    /// own recompute-and-compare pattern, which exercises the identical
    /// chain-linkage invariant `verify_records` checks.
    #[test]
    fn second_writer_over_existing_segment_resumes_the_chain() {
        let sink_dir = tempdir().expect("tempdir");
        let session_id = "test-session-tworiters";

        // Writer 1: writes the segment's first (genesis) record, then is
        // dropped — simulating one process's `ReceiptWriter::new` call.
        let writer_1 =
            ReceiptWriter::new(session_id.to_string(), sink_dir.path()).expect("writer 1");
        let receipt_a = sample_receipt(session_id, SessionOutcome::Ran);
        writer_1.write_receipt(&receipt_a).expect("write 1");
        drop(writer_1);

        // Writer 2: a SEPARATE `ReceiptWriter::new` call over the SAME
        // existing segment — e.g. a corrective `Refused` record from a later
        // call site, or (per CR-03's now-fixed correlation) a broker/daemon
        // writer landing on the same session_id. Pre-fix, this would
        // initialise `sequence: 0` again; post-fix, it must resume.
        let writer_2 =
            ReceiptWriter::new(session_id.to_string(), sink_dir.path()).expect("writer 2");
        let receipt_b = sample_receipt(session_id, SessionOutcome::Refused);
        writer_2.write_receipt(&receipt_b).expect("write 2");

        let contents = std::fs::read_to_string(&writer_2.file_path).expect("read sink file");
        let lines: Vec<&str> = contents.lines().collect();
        assert_eq!(lines.len(), 2, "expected exactly 2 JSONL records");

        let record_a: ReceiptRecord = serde_json::from_str(lines[0]).expect("parse record 1");
        let record_b: ReceiptRecord = serde_json::from_str(lines[1]).expect("parse record 2");

        assert_eq!(record_a.sequence, 0);
        assert!(record_a.prev_head.is_none());
        // The crux of this fix: writer 2 must NOT re-emit `sequence: 0,
        // prev_head: None` — it must resume from writer 1's tail.
        assert_eq!(
            record_b.sequence, 1,
            "a second writer over an existing segment must resume sequence, not restart at 0"
        );
        assert_eq!(
            record_b.prev_head,
            Some(record_a.chain_head),
            "a second writer's prev_head must chain from the first writer's chain_head"
        );

        // Recompute-and-compare over the COMBINED file, exactly as `nono
        // receipt verify` does — this is what `verify_records` would accept
        // and what the pre-fix bug made it reject as "reordered or deleted".
        let recomputed_head_a = hash_receipt_chain(None, &record_a.leaf_hash);
        assert_eq!(recomputed_head_a, record_a.chain_head);
        let recomputed_head_b = hash_receipt_chain(Some(&record_a.chain_head), &record_b.leaf_hash);
        assert_eq!(recomputed_head_b, record_b.chain_head);
    }

    /// Perturbation proof for the recompute-and-compare check above: an
    /// edited on-disk leaf hash must NOT recompute to the stored chain head.
    #[test]
    fn tampered_leaf_hash_fails_recompute_and_compare() {
        let sink_dir = tempdir().expect("tempdir");
        let writer = ReceiptWriter::new("test-session-tamper".to_string(), sink_dir.path())
            .expect("writer must construct");
        writer
            .write_receipt(&sample_receipt("test-session-tamper", SessionOutcome::Ran))
            .expect("write");

        let contents = std::fs::read_to_string(&writer.file_path).expect("read sink file");
        let record: ReceiptRecord =
            serde_json::from_str(contents.lines().next().expect("one line")).expect("parse record");

        // Tamper: hash a DIFFERENT event, simulating an edited receipt.
        let tampered_leaf = hash_receipt_event(b"tampered-event-bytes");
        assert_ne!(tampered_leaf, record.leaf_hash);
        let recomputed_from_tampered =
            hash_receipt_chain(record.prev_head.as_ref(), &tampered_leaf);
        assert_ne!(
            recomputed_from_tampered, record.chain_head,
            "recompute-and-compare must detect a tampered leaf hash"
        );
    }

    #[test]
    fn write_receipt_rejects_unsafe_session_id_for_filename() {
        let sink_dir = tempdir().expect("tempdir");
        let err = ReceiptWriter::new("../escape".to_string(), sink_dir.path())
            .expect_err("path-traversal-shaped session_id must be rejected");
        assert!(matches!(err, NonoError::Snapshot(_)));

        let err2 = ReceiptWriter::new(String::new(), sink_dir.path())
            .expect_err("empty session_id must be rejected");
        assert!(matches!(err2, NonoError::Snapshot(_)));
    }

    /// Phase 118 review CR-02: fail CLOSED when an existing segment's tail
    /// cannot be parsed, rather than silently restarting at genesis — the
    /// review's own explicit requirement ("silently starting a new genesis on
    /// a corrupt tail would re-introduce the same ambiguity").
    #[test]
    fn new_writer_rejects_a_segment_with_an_unparseable_tail_record() {
        let sink_dir = tempdir().expect("tempdir");
        let file_path = sink_dir.path().join("test-session-corrupt.jsonl");
        // Plan 126.1-45: seed the segment through the protected-creation path,
        // so it passes the chain-file shape check and this test still reaches
        // (and pins) the PARSE refusal rather than the shape refusal.
        let user = nono::current_user_sid_string().expect("user sid");
        let mut seeded = nono::create_file_with_protected_dacl(
            &file_path,
            &chain_file_entries(&user),
            CHAIN_FILE_APPEND_ACCESS,
        )
        .expect("seed protected segment");
        seeded
            .write_all(b"{ this is not valid JSON at all\n")
            .expect("seed corrupt record");
        drop(seeded);

        let err = ReceiptWriter::new("test-session-corrupt".to_string(), sink_dir.path())
            .expect_err("a segment with an unparseable tail must be rejected, not restarted");
        assert!(matches!(err, NonoError::Snapshot(_)));
        assert!(
            err.to_string().contains("could not be parsed"),
            "the parse refusal, not the shape refusal: {err}"
        );
    }

    // ── Plan 126.1-77 (R6-B-WR-02): no-follow chain-file opens ──

    /// A protected segment `<id>.jsonl` in `sink` holding one record of
    /// session `id`; returns its path.
    fn protected_segment(sink: &Path, id: &str) -> PathBuf {
        let writer = ReceiptWriter::new(id.to_string(), sink).unwrap();
        writer
            .write_receipt(&sample_receipt(id, SessionOutcome::Ran))
            .unwrap();
        writer.file_path.clone()
    }

    /// A file symlink `link` -> `target`, or `None` when this host cannot
    /// create one non-elevated (ERROR_PRIVILEGE_NOT_HELD, 1314; the
    /// unprivileged branch is covered by UAT block R7-S). Any other error
    /// fails the test.
    fn try_symlink_file(target: &Path, link: &Path) -> Option<()> {
        match std::os::windows::fs::symlink_file(target, link) {
            Ok(()) => {
                eprintln!("symlink_privilege=true");
                Some(())
            }
            Err(e) if e.raw_os_error() == Some(1314) => {
                eprintln!("symlink_privilege=false");
                None
            }
            Err(e) => panic!("symlink_file failed unexpectedly: {e}"),
        }
    }

    /// A junction named `<sid>.jsonl` is opened as itself and refused; the
    /// directory it points at is not written.
    #[test]
    fn resume_refuses_junction_segment() {
        let sink = tempdir().unwrap();
        let sink_path = long_form(sink.path());
        let target = sink_path.join("elsewhere");
        std::fs::create_dir(&target).unwrap();
        let link = sink_path.join("resume-junction-1.jsonl");
        mklink_junction(&link, &target);

        let err = ReceiptWriter::new("resume-junction-1".to_string(), &sink_path).unwrap_err();
        let text = err.to_string();
        assert!(text.contains("reparse point"), "{text}");
        assert!(text.contains("resume-junction-1.jsonl"), "{text}");
        assert_eq!(
            std::fs::read_dir(&target).unwrap().count(),
            0,
            "nothing written through the junction"
        );
        std::fs::remove_dir(&link).unwrap();
    }

    /// The real R6-B-WR-02 vector: a file symlink `<sid>.jsonl` to another
    /// protected segment of the same user. std follows it (positive
    /// control); the writer refuses it and the target is not appended to.
    #[test]
    fn resume_refuses_symlink_segment() {
        let sink = tempdir().unwrap();
        let sink_path = long_form(sink.path());
        let victim = protected_segment(&sink_path, "resume-victim-1");
        let before = std::fs::read(&victim).unwrap();
        let link = sink_path.join("resume-symlink-1.jsonl");
        if try_symlink_file(&victim, &link).is_none() {
            return;
        }
        assert_eq!(
            std::fs::read(&link).unwrap(),
            before,
            "positive control: std follows the link"
        );

        let err = ReceiptWriter::new("resume-symlink-1".to_string(), &sink_path).unwrap_err();
        let text = err.to_string();
        assert!(text.contains("reparse point"), "{text}");
        assert!(
            !text.contains("resume-victim-1\""),
            "contents echoed: {text}"
        );
        assert_eq!(
            std::fs::read(&victim).unwrap(),
            before,
            "the link's target is unchanged"
        );
        std::fs::remove_file(&link).unwrap();
    }

    /// A protected segment `<A>.jsonl` whose last record names session B is
    /// never resumed by A's writer; the error does not echo B.
    #[test]
    fn resume_refuses_other_session_tail() {
        let sink = tempdir().unwrap();
        let a = "resume-tail-a";
        let writer = ReceiptWriter::new(a.to_string(), sink.path()).unwrap();
        writer
            .write_receipt(&sample_receipt("resume-tail-b-9", SessionOutcome::Ran))
            .unwrap();
        let path = writer.file_path.clone();
        drop(writer);
        let before = std::fs::read(&path).unwrap();

        let err = ReceiptWriter::new(a.to_string(), sink.path()).unwrap_err();
        let text = err.to_string();
        assert!(matches!(err, NonoError::Snapshot(_)), "{text}");
        assert!(text.contains("does not name this session"), "{text}");
        assert!(!text.contains("resume-tail-b-9"), "contents echoed: {text}");
        assert_eq!(std::fs::read(&path).unwrap(), before, "nothing appended");

        // Control: a segment whose tail names its own session resumes.
        let own = protected_segment(sink.path(), "resume-tail-own");
        let resumed = ReceiptWriter::new("resume-tail-own".to_string(), sink.path()).unwrap();
        assert_eq!(resumed.inner.lock().unwrap().sequence, 1);
        assert_eq!(resumed.file_path, own);
    }

    /// The append open is no-follow too: a writer whose `file_path` is a
    /// junction (and, when this host can create one, a file symlink to a
    /// protected segment) refuses to append and writes nothing.
    #[test]
    fn append_refuses_link() {
        let sink = tempdir().unwrap();
        let sink_path = long_form(sink.path());
        let target = sink_path.join("append-elsewhere");
        std::fs::create_dir(&target).unwrap();
        let junction = sink_path.join("append-junction.jsonl");
        mklink_junction(&junction, &target);
        let writer = ReceiptWriter::at_path_for_test(&sink_path, junction.clone()).unwrap();
        let err = writer
            .write_receipt(&sample_receipt("append-junction", SessionOutcome::Ran))
            .unwrap_err();
        assert!(err.to_string().contains("reparse point"), "{err}");
        assert_eq!(
            writer.inner.lock().unwrap().sequence,
            0,
            "state not advanced"
        );
        assert_eq!(std::fs::read_dir(&target).unwrap().count(), 0);
        drop(writer);
        std::fs::remove_dir(&junction).unwrap();

        let victim = protected_segment(&sink_path, "append-victim");
        let before = std::fs::read(&victim).unwrap();
        let link = sink_path.join("append-symlink.jsonl");
        if try_symlink_file(&victim, &link).is_none() {
            return;
        }
        let writer = ReceiptWriter::at_path_for_test(&sink_path, link.clone()).unwrap();
        let err = writer
            .write_receipt(&sample_receipt("append-symlink", SessionOutcome::Ran))
            .unwrap_err();
        assert!(err.to_string().contains("reparse point"), "{err}");
        assert_eq!(std::fs::read(&victim).unwrap(), before, "target unchanged");
        drop(writer);
        std::fs::remove_file(&link).unwrap();
    }

    // ── Plan 126.1-77 (R6-B-IN-03): chain-file read and create errors ──

    /// A descriptor-read failure on an existing segment is a `Snapshot` that
    /// says "read" (never "apply"), names the file and carries the sink
    /// remedy ending on the terminator.
    #[test]
    fn chain_file_read_error_says_read() {
        let sink = tempdir().unwrap();
        let path = protected_segment(sink.path(), "chain-read-1");
        let err = {
            let _fault = chain_file_fault::descriptor_read(5);
            ReceiptWriter::new("chain-read-1".to_string(), sink.path()).unwrap_err()
        };
        let text = err.to_string();
        assert!(matches!(err, NonoError::Snapshot(_)), "{text}");
        assert!(text.contains(CHAIN_FILE_DESCRIPTOR_READ_PREFIX), "{text}");
        assert!(
            text.contains(&format!(
                "cannot read the descriptor of chain file {}",
                path.display()
            )),
            "{text}"
        );
        assert!(text.contains("OS error 0x00000005"), "{text}");
        assert!(text.contains(SINK_HINT_POINTER), "{text}");
        assert!(text.trim_end().ends_with(REMEDY_TERMINATOR), "{text}");
        assert!(!text.to_lowercase().contains("apply"), "{text}");

        // The contents-read form names the contents.
        let contents = chain_file_read_error(
            NonoError::Io(std::io::Error::from_raw_os_error(33)),
            &path,
            CHAIN_FILE_CONTENTS_READ_PREFIX,
        )
        .to_string();
        assert!(
            contents.contains("cannot read the contents of chain file"),
            "{contents}"
        );
        assert!(contents.contains(SINK_HINT_POINTER), "{contents}");

        // The guard cleared the fault: the same segment now resumes.
        assert!(ReceiptWriter::new("chain-read-1".to_string(), sink.path()).is_ok());
    }

    /// A create failure other than "already exists" is a `Snapshot` naming
    /// the file and the OS code, with the sink remedy; never "apply".
    #[test]
    fn chain_file_create_error_says_create() {
        let sink = tempdir().unwrap();
        let path = sink.path().join("chain-create-1.jsonl");
        let err = {
            let _fault = chain_file_fault::create(5);
            ReceiptWriter::new("chain-create-1".to_string(), sink.path()).unwrap_err()
        };
        let text = err.to_string();
        assert!(matches!(err, NonoError::Snapshot(_)), "{text}");
        assert!(
            text.contains(&format!("cannot create chain file {}", path.display())),
            "{text}"
        );
        assert!(text.contains("OS error 0x00000005"), "{text}");
        assert!(text.contains(SINK_HINT_POINTER), "{text}");
        assert!(text.trim_end().ends_with(REMEDY_TERMINATOR), "{text}");
        assert!(!text.to_lowercase().contains("apply"), "{text}");
        assert!(!path.exists(), "nothing was created");
    }

    // ── Phase 126.1 plan 45: hardened sink shape, protected chain files ──

    const FAKE_USER: &str = "S-1-5-21-1-2-3-1001";
    const TEST_PACKAGE_SID: &str = "S-1-15-2-111-222-333-444-555-666-777";
    /// The hardened DACL's three trusted+Users ACEs (no OW).
    const HARDENED_BASE: &str = "(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;;0x1200af;;;BU)";

    /// (owner+DACL SDDL, label) of `path`: everything `ensure_sink_guarded`
    /// or `SinkSidGuard` could write.
    fn descriptor_snapshot(path: &Path) -> (String, Option<(u32, u32, u8)>) {
        (
            nono::owner_dacl_sddl(path).unwrap(),
            nono::low_integrity_label_ace(path),
        )
    }

    /// Upper bound of what `user` (non-elevated: user SID, Users, Everyone,
    /// Authenticated Users, Interactive) may do on the object, read from the
    /// SDDL: every applicable allow ACE (deny ACEs ignored, so this can only
    /// over-state), plus the owner's implicit READ_CONTROL | WRITE_DAC unless
    /// an OWNER RIGHTS ACE replaces them.
    fn user_rights_upper_bound(sddl: &str, user: &str) -> u32 {
        let (owner, dacl) = split_owner_dacl(sddl).unwrap();
        let (_, aces) = parse_dacl_sddl(dacl).unwrap();
        let owner_is_user = owner == user;
        let groups = [
            user, "BU", USERS_SID, "WD", "S-1-1-0", "AU", "S-1-5-11", "IU", "S-1-5-4",
        ];
        let mut mask = 0u32;
        let mut has_ow = false;
        for ace in &aces {
            if ace.ace_type != "A" || ace.flags.contains("IO") {
                continue;
            }
            let m = sddl_rights_to_mask(ace.rights);
            if ace.trustee == "OW" || ace.trustee == OWNER_RIGHTS_SID {
                has_ow = true;
                if owner_is_user {
                    mask |= m;
                }
            } else if groups.contains(&ace.trustee) {
                mask |= m;
            }
        }
        if owner_is_user && !has_ow {
            mask |= READ_CONTROL | WRITE_DAC;
        }
        mask
    }

    #[derive(Clone, Default)]
    struct LogBuf(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);

    impl std::io::Write for LogBuf {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    /// Everything logged (any level) while `f` runs.
    fn capture_logs(f: impl FnOnce()) -> String {
        let buf = LogBuf::default();
        let writer = buf.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_writer(move || writer.clone())
            .with_max_level(tracing::Level::TRACE)
            .with_ansi(false)
            .finish();
        tracing::subscriber::with_default(subscriber, f);
        let bytes = buf.0.lock().unwrap().clone();
        String::from_utf8_lossy(&bytes).into_owned()
    }

    /// The trusted-chain seam for a %TEMP% scratch root. Scratch sink under
    /// %TEMP% has user-owned ancestors; the chain rule is covered by
    /// sink_verdict_untrusted_ancestor_is_legacy.
    fn trusted_chain(root: &Path) -> test_sink_root::Override {
        test_sink_root::Override::with_trusted_chain(root.to_path_buf())
    }

    /// A missing `<tmp>/programdata/receipts` created by `ensure_sink_guarded`
    /// (the auto-create, hardened-with-OW shape), with the trusted-chain seam
    /// on `parent` held for the caller's lifetime (scratch sink under %TEMP%
    /// has user-owned ancestors; the chain rule is covered by
    /// sink_verdict_untrusted_ancestor_is_legacy). The sink stays EMPTY in
    /// every test that uses it: the parent tempdir's DELETE_CHILD is what
    /// lets the tempdir clean it up, since the user holds no DELETE on it.
    fn auto_created_sink(parent: &Path) -> (PathBuf, test_sink_root::Override) {
        let seam = trusted_chain(parent);
        let sink = parent.join("programdata").join("receipts");
        ensure_sink_guarded(&sink, None, None).unwrap();
        (sink, seam)
    }

    /// `p` in long form without the verbatim prefix (what `mklink` accepts
    /// and what the no-follow walk compares).
    fn long_form(p: &Path) -> PathBuf {
        let canonical = std::fs::canonicalize(p).unwrap();
        PathBuf::from(canonical.to_str().unwrap().trim_start_matches(r"\\?\"))
    }

    fn mklink_junction(link: &Path, target: &Path) {
        let status = std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .arg(link)
            .arg(target)
            .stdout(std::process::Stdio::null())
            .status()
            .unwrap();
        assert!(status.success(), "mklink /J must succeed");
    }

    /// Plan 46 residual from plan 45: a label read failure is an `Err` from
    /// `sink_verdict`, never "no Low label". Injected, because a readable DACL
    /// and an unreadable label need the same READ_CONTROL.
    #[test]
    fn sink_verdict_label_read_failure_is_err() {
        let parent = tempdir().unwrap();
        let (sink, _seam) = auto_created_sink(parent.path());
        assert_eq!(sink_verdict(&sink).unwrap().shape, SinkShape::Hardened);
        let failing = |_: &std::fs::File, p: &Path| -> Result<Vec<nono::MandatoryLabelAce>> {
            Err(NonoError::LabelApplyFailed {
                path: p.to_path_buf(),
                hresult: 5,
                hint: "injected label read failure".to_string(),
            })
        };
        let err = sink_verdict_with(&sink, failing).unwrap_err();
        assert!(err.to_string().contains("injected"), "{err}");
        // Positive control: the same sink with a readable "no label" is Hardened.
        assert_eq!(
            sink_verdict_with(&sink, |_, _| Ok(Vec::new()))
                .unwrap()
                .verdict,
            SinkVerdict::HARDENED
        );
        // Every label read reaches the rule: a second, inherit-only Low ACE
        // behind a Medium NO_WRITE_UP one makes the same sink Legacy(Label).
        let two = |_: &std::fs::File, _: &Path| -> Result<Vec<nono::MandatoryLabelAce>> {
            Ok(vec![
                nono::MandatoryLabelAce {
                    rid: 0x2000,
                    mask: 0x1,
                    flags: 0,
                },
                nono::MandatoryLabelAce {
                    rid: 0x1000,
                    mask: 0x1,
                    flags: 0x0b,
                },
            ])
        };
        assert_eq!(
            sink_verdict_with(&sink, two).unwrap().verdict,
            SinkVerdict::legacy(LegacyReason::Label)
        );
    }

    /// The owner, DACL and every label ACE of `dir`, read no-follow.
    fn sink_descriptor_and_labels(dir: &Path) -> (String, Vec<nono::MandatoryLabelAce>) {
        let handle = nono::open_directory_no_follow_read(dir).unwrap();
        (
            nono::owner_dacl_sddl_of_file(&handle, dir).unwrap(),
            nono::mandatory_label_aces_of_file(&handle, dir).unwrap(),
        )
    }

    /// Plan 56 (R5-B-CR-01): a junction at the sink path is refused by the
    /// holding open, never classified through, and the target's descriptor
    /// and labels are unchanged.
    #[test]
    fn sink_verdict_junction_is_err() {
        let scratch = tempdir().unwrap();
        let root = long_form(scratch.path());
        let (sink, _seam) = auto_created_sink(&root);
        let before = sink_descriptor_and_labels(&sink);
        let link = root.join("sink-link");
        mklink_junction(&link, &sink);
        assert!(std::fs::metadata(&link).unwrap().is_dir(), "precondition");
        let err = sink_verdict(&link).unwrap_err();
        assert!(err.to_string().contains("reparse point"), "{err}");
        assert_eq!(
            sink_descriptor_and_labels(&sink),
            before,
            "the target's SDDL and labels are unchanged"
        );
        std::fs::remove_dir(&link).unwrap();
    }

    /// Plan 56 (plan checker warning 7, sink half): a junction at the sink's
    /// PARENT is refused by the top-down walk, though the last component
    /// (the sink itself) is a plain directory the holding open accepts.
    #[test]
    fn sink_verdict_ancestor_junction_is_err() {
        let scratch = tempdir().unwrap();
        let root = long_form(scratch.path());
        let (real_sink, _seam) = auto_created_sink(&root);
        let real_parent = real_sink.parent().unwrap().to_path_buf();
        let link = root.join("parent-link");
        mklink_junction(&link, &real_parent);
        let through = link.join("receipts");
        // Precondition: the holding open of the sink path itself succeeds (the
        // junction is an intermediate component), so only the walk refuses it.
        assert!(nono::open_directory_holding(&through).is_ok());
        let err = sink_verdict(&through).unwrap_err();
        let text = err.to_string();
        assert!(text.contains("reparse point"), "{text}");
        assert!(
            text.contains("parent-link"),
            "the junction is named: {text}"
        );
        // Control: the real path is Hardened under the same seam.
        assert_eq!(sink_verdict(&real_sink).unwrap(), SinkVerdict::HARDENED);
        std::fs::remove_dir(&link).unwrap();
    }

    /// Plan 56 (R5-B-CR-01, blocker 2): a hardened scratch sink under %TEMP%
    /// is Legacy(UntrustedAncestor(first failing ancestor, top-down)) without
    /// the seam, and Hardened with it. A Legacy leaf keeps its own reason.
    #[test]
    fn sink_verdict_untrusted_ancestor_is_legacy() {
        let scratch = tempdir().unwrap();
        let root = long_form(scratch.path());
        let sink = root.join("nono").join(RECEIPT_SINK_DIRNAME);
        {
            let _seam = trusted_chain(&root);
            ensure_sink_guarded(&sink, None, None).unwrap();
            assert_eq!(sink_verdict(&sink).unwrap(), SinkVerdict::HARDENED);
        }
        let serial = test_sink_root::serial();
        let first_failing = walk_ancestors_no_follow(&sink)
            .unwrap()
            .into_iter()
            .find(|(_, sddl)| classify_ancestor_sddl(sddl).is_err())
            .map(|(p, _)| p)
            .expect("a %TEMP% tree has a user-owned ancestor");
        assert!(
            root.starts_with(&first_failing),
            "the first failing ancestor ({}) is at or above the scratch root",
            first_failing.display()
        );
        let verdict = sink_verdict(&sink).unwrap();
        assert_eq!(
            verdict,
            SinkVerdict::legacy(LegacyReason::UntrustedAncestor(first_failing.clone()))
        );
        assert!(
            verdict
                .reason
                .to_string()
                .contains(&first_failing.display().to_string()),
            "{}",
            verdict.reason
        );
        // The leaf reason takes priority: a plain (inheriting) directory in
        // the same untrusted chain is Legacy(Descriptor).
        let plain = root.join("plain");
        std::fs::create_dir(&plain).unwrap();
        assert_eq!(
            sink_verdict(&plain).unwrap(),
            SinkVerdict::legacy(LegacyReason::Descriptor)
        );
        drop(serial);
        // With the seam: Hardened again.
        let _seam = trusted_chain(&root);
        assert_eq!(sink_verdict(&sink).unwrap(), SinkVerdict::HARDENED);
    }

    /// Plan 56 (blocker 2): the seam skips only the Ancestor RULE. With it on,
    /// a junction at `<root>\nono` is still refused by the walk.
    #[test]
    fn seam_still_refuses_reparse() {
        let scratch = tempdir().unwrap();
        let root = long_form(scratch.path());
        let _seam = trusted_chain(&root);
        let real = root.join("real");
        let real_sink = real.join(RECEIPT_SINK_DIRNAME);
        ensure_sink_guarded(&real_sink, None, None).unwrap();
        assert_eq!(sink_verdict(&real_sink).unwrap(), SinkVerdict::HARDENED);
        let nono_link = root.join("nono");
        mklink_junction(&nono_link, &real);
        let sink = nono_link.join(RECEIPT_SINK_DIRNAME);
        assert!(
            test_sink_root::trusts_chain_of(&sink),
            "precondition: the seam covers the sink"
        );
        let err = sink_verdict(&sink).unwrap_err();
        assert!(err.to_string().contains("reparse point"), "{err}");
        std::fs::remove_dir(&nono_link).unwrap();
    }

    /// Plan 56 (secondary structural guard): `sink_verdict_with` reads by the
    /// holding handle and the walk, and never by path.
    #[test]
    fn sink_verdict_reads_by_handle() {
        let src = include_str!("receipt_sink.rs");
        let start = src.find("\nfn sink_verdict_with(").unwrap();
        let body = &src[start..];
        let body = &body[..body.find("\n\x7d\n").unwrap()];
        for needle in [
            "open_directory_holding(dir)",
            "walk_ancestors_no_follow(dir)",
            "check_sink_final_path(&sink, dir, &walked)",
            "owner_dacl_sddl_of_file(&sink, dir)",
            "classify_ancestor_sddl(ancestor_sddl)",
        ] {
            assert!(body.contains(needle), "{needle} missing: {body}");
        }
        let by_path = format!("{}(", "owner_dacl_sddl");
        assert!(
            !body.contains(&format!(" {by_path}")) && !body.contains(&format!("({by_path}")),
            "a by-path descriptor read: {body}"
        );
        let check = &src[src.find("\nfn check_sink_final_path(").unwrap()..];
        let check = &check[..check.find("\n\x7d\n").unwrap()];
        assert!(check.contains("final_path_of_handle(sink)"), "{check}");
        assert!(
            check.contains("same_path_by_component(&final_path, &expected)"),
            "{check}"
        );
    }

    /// The by-component compare: a verbatim prefix equals its plain form,
    /// names compare case-insensitively, counts must agree.
    #[test]
    fn sink_verdict_same_path_by_component() {
        let p = |s: &str| PathBuf::from(s);
        assert!(same_path_by_component(
            &p(r"\\?\C:\ProgramData\nono\receipts"),
            &p(r"c:\programdata\NONO\receipts")
        ));
        assert!(same_path_by_component(
            &p(r"\\?\UNC\srv\share\x"),
            &p(r"\\SRV\share\x")
        ));
        assert!(!same_path_by_component(
            &p(r"C:\ProgramData\nono\receipts"),
            &p(r"C:\ProgramData\nono\receipts\x")
        ));
        assert!(!same_path_by_component(
            &p(r"C:\ProgramData\nono\receipts"),
            &p(r"D:\ProgramData\nono\receipts")
        ));
        assert!(!same_path_by_component(
            &p(r"C:\ProgramData\nonoevil"),
            &p(r"C:\ProgramData\nono")
        ));
    }

    /// Plan 55 (blocker 3, alias half): every alias the sink and ancestor
    /// rules can meet maps to its full SID.
    #[test]
    fn alias_normalization_complete() {
        for (alias, sid) in [
            ("SY", "S-1-5-18"),
            ("BA", "S-1-5-32-544"),
            ("BU", "S-1-5-32-545"),
            ("OW", "S-1-3-4"),
            ("WD", "S-1-1-0"),
            ("AU", "S-1-5-11"),
            ("IU", "S-1-5-4"),
            ("CO", "S-1-3-0"),
        ] {
            assert_eq!(alias_to_sid(alias), sid, "{alias}");
        }
        // An unknown alias passes through unchanged and matches nothing.
        assert_eq!(alias_to_sid("AC"), "AC");
        // The same allow ACE written as an alias and as a full SID gets the
        // same verdict.
        for (alias, sid) in [
            ("WD", "S-1-1-0"),
            ("AU", "S-1-5-11"),
            ("IU", "S-1-5-4"),
            ("CO", "S-1-3-0"),
        ] {
            let a = classify_sink_sddl(
                &format!("O:BAD:P{HARDENED_BASE}(A;;FR;;;{alias})"),
                &[],
                FAKE_USER,
            );
            let s = classify_sink_sddl(
                &format!("O:BAD:P{HARDENED_BASE}(A;;FR;;;{sid})"),
                &[],
                FAKE_USER,
            );
            assert_eq!(a, s, "{alias} vs {sid}");
            assert_eq!(a, SinkVerdict::legacy(LegacyReason::Descriptor), "{alias}");
        }
    }

    /// Plan 55 (R5-B-CR-01 fix 2): a capped sink owned by another user is
    /// Legacy(ForeignOwner); owned by the current user it is Hardened.
    #[test]
    fn foreign_capped_owner_is_legacy() {
        // The plan-46 `hardened_ow` shape: the writer's own auto-create.
        let hardened_ow = format!("O:{FAKE_USER}D:P{HARDENED_BASE}(A;;0x1200a9;;;OW)");
        assert_eq!(
            classify_sink_sddl(&hardened_ow, &[], "S-1-5-21-1-2-3-1002"),
            SinkVerdict::legacy(LegacyReason::ForeignOwner)
        );
        assert_eq!(
            classify_sink_sddl(&hardened_ow, &[], FAKE_USER),
            SinkVerdict::HARDENED
        );
        // The Display texts are fixed and distinct.
        let texts: Vec<String> = [
            LegacyReason::None,
            LegacyReason::Descriptor,
            LegacyReason::ForeignOwner,
            LegacyReason::Label,
            LegacyReason::UntrustedAncestor(PathBuf::from(r"C:\ProgramData\nono")),
        ]
        .iter()
        .map(|r| r.to_string())
        .collect();
        for (i, t) in texts.iter().enumerate() {
            assert!(!t.is_empty());
            assert!(!texts[i + 1..].contains(t), "duplicate text {t}");
        }
        assert!(texts[2].contains("current user"), "{}", texts[2]);
        assert!(texts[4].contains(r"C:\ProgramData\nono"), "{}", texts[4]);
    }

    /// One parsed `sink` row of `sink_rule_rows.txt`.
    struct SinkRow {
        line: usize,
        shape: SinkShape,
        reason: LegacyReason,
        user: String,
        labels: Vec<nono::MandatoryLabelAce>,
        sddl: String,
        note: String,
    }

    fn parse_hex(field: &str, line: usize) -> u32 {
        u32::from_str_radix(field, 16)
            .unwrap_or_else(|_| panic!("line {line}: {field:?} is not hex"))
    }

    /// Every `sink` row of the shared rule table, through
    /// [`rule_table::rows`] (which panics on a malformed row or an unknown
    /// kind, so a typo can never silently drop a row).
    fn sink_rows(table: &str) -> Vec<SinkRow> {
        let mut rows = Vec::new();
        for (line, cols) in rule_table::rows(table, "sink") {
            let shape = match cols[1] {
                "Hardened" => SinkShape::Hardened,
                "Legacy" => SinkShape::Legacy,
                other => panic!("line {line}: unknown verdict {other:?}"),
            };
            let reason = match cols[2] {
                "None" => LegacyReason::None,
                "Descriptor" => LegacyReason::Descriptor,
                "ForeignOwner" => LegacyReason::ForeignOwner,
                "Label" => LegacyReason::Label,
                other => panic!("line {line}: unknown sink reason {other:?}"),
            };
            let labels = if cols[4] == "-" {
                Vec::new()
            } else {
                cols[4]
                    .split(',')
                    .map(|ace| {
                        let parts: Vec<&str> = ace.split(':').collect();
                        assert_eq!(parts.len(), 3, "line {line}: label {ace:?}");
                        nono::MandatoryLabelAce {
                            rid: parse_hex(parts[0], line),
                            mask: parse_hex(parts[1], line),
                            flags: u8::try_from(parse_hex(parts[2], line))
                                .unwrap_or_else(|_| panic!("line {line}: flags {ace:?}")),
                        }
                    })
                    .collect()
            };
            rows.push(SinkRow {
                line,
                shape,
                reason,
                user: cols[3].to_string(),
                labels,
                sddl: cols[5].to_string(),
                note: cols[6].to_string(),
            });
        }
        rows
    }

    /// Plan 55: the sink rule is data. Every `sink` row of
    /// `sink_rule_rows.txt` gives its expected verdict and reason.
    #[test]
    fn sink_rule_rows_cli() {
        let rows = sink_rows(include_str!("sink_rule_rows.txt"));
        assert!(
            rows.len() >= 34,
            "at least 34 sink rows, got {}",
            rows.len()
        );
        let mut failures = Vec::new();
        for row in &rows {
            assert_eq!(
                row.shape == SinkShape::Hardened,
                row.reason == LegacyReason::None,
                "line {}: Hardened exactly when the reason is None",
                row.line
            );
            let got = classify_sink_sddl(&row.sddl, &row.labels, &row.user);
            let want = SinkVerdict {
                shape: row.shape,
                reason: row.reason.clone(),
            };
            if got != want {
                failures.push(format!(
                    "line {} ({}): want {want:?}, got {got:?}",
                    row.line, row.note
                ));
            }
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
        for reason in [
            LegacyReason::None,
            LegacyReason::Descriptor,
            LegacyReason::ForeignOwner,
            LegacyReason::Label,
        ] {
            assert!(
                rows.iter().any(|r| r.reason == reason),
                "no row covers {reason:?}"
            );
        }
    }

    /// Plan 56: the Ancestor rule is data too. Every `ancestor` row of
    /// `sink_rule_rows.txt` gives its expected Ok/Err from
    /// `classify_ancestor_sddl`, and the table covers both outcomes.
    #[test]
    fn sink_rule_rows_ancestor() {
        let rows = rule_table::ancestor_rows();
        assert!(
            rows.len() >= 7,
            "at least 7 ancestor rows, got {}",
            rows.len()
        );
        let failures: Vec<String> = rows
            .iter()
            .filter(|row| classify_ancestor_sddl(&row.sddl).is_ok() != row.ok)
            .map(|row| {
                format!(
                    "line {} ({}): want ok={}, got {:?}",
                    row.line,
                    row.note,
                    row.ok,
                    classify_ancestor_sddl(&row.sddl)
                )
            })
            .collect();
        assert!(failures.is_empty(), "{}", failures.join("\n"));
        assert!(rows.iter().any(|r| r.ok) && rows.iter().any(|r| !r.ok));
    }

    /// A kind no reader knows panics instead of being skipped.
    #[test]
    #[should_panic(expected = "unknown row kind")]
    fn sink_rule_rows_unknown_kind_panics() {
        let _ = rule_table::rows("bogus | Ok | - | - | - | O:BAD:P | x\n", "sink");
    }

    /// Plan 126.1-75 (R6-B-WR-01): the Legacy guard's decision is data. Every
    /// `guard` row gives its action from `legacy_guard_action`, and the rows
    /// cover both actions and every Legacy reason.
    #[test]
    fn guard_rows_cli() {
        let rows = rule_table::guard_rows();
        assert!(rows.len() >= 6, "at least 6 guard rows, got {}", rows.len());
        let failures: Vec<String> = rows
            .iter()
            .filter_map(|row| {
                let want = if row.unguarded {
                    LegacyGuardAction::Unguarded
                } else {
                    LegacyGuardAction::Guard
                };
                let got = legacy_guard_action(&row.reason, &row.labels);
                (got != want).then(|| {
                    format!(
                        "line {} ({}): want {want:?}, got {got:?}",
                        row.line, row.note
                    )
                })
            })
            .collect();
        assert!(failures.is_empty(), "{}", failures.join("\n"));
        assert!(rows.iter().any(|r| r.unguarded) && rows.iter().any(|r| !r.unguarded));
        for reason in ["Descriptor", "ForeignOwner", "Label", "UntrustedAncestor"] {
            assert!(
                rows.iter()
                    .any(|r| format!("{:?}", r.reason).starts_with(reason)),
                "no guard row covers {reason}"
            );
        }
        println!("guard_rows_cli checked={}", rows.len());
    }

    /// A writer-created (capped, current-user-owned) sink under a %TEMP%
    /// scratch root, long form, empty (so the scratch tempdir removes it).
    fn capped_scratch_sink() -> (TempDir, PathBuf) {
        let scratch = tempdir().unwrap();
        let sink = long_form(scratch.path())
            .join("nono")
            .join(RECEIPT_SINK_DIRNAME);
        create_missing_sink(&sink).unwrap();
        (scratch, sink)
    }

    /// Plan 126.1-90: the writer path keeps its current-user verdict. On a
    /// writer-created capped sink under a trusted chain, `held_sink_verdict`
    /// is Hardened for its creator and `Legacy(ForeignOwner)` when the seam
    /// forces it, while the verify verdict of the same held sink is
    /// `Legacy(ForeignOwner)` either way (account-independent).
    #[test]
    fn writer_path_unchanged() {
        let (scratch, sink) = capped_scratch_sink();
        let _seam = test_sink_root::Override::with_trusted_chain(long_form(scratch.path()));
        let held = held_sink_verdict(&sink).unwrap();
        assert_eq!(held.verdict, SinkVerdict::HARDENED, "creator: Hardened");
        assert_eq!(
            held.verify_verdict(),
            SinkVerdict::legacy(LegacyReason::ForeignOwner),
            "verify: ForeignOwner for the creator too"
        );
        drop(held);
        let force = foreign_owner_seam::Force::sink(&sink);
        let held = held_sink_verdict(&sink).unwrap();
        assert_eq!(
            held.verdict,
            SinkVerdict::legacy(LegacyReason::ForeignOwner),
            "the seam forces ForeignOwner"
        );
        assert_eq!(
            held.verify_verdict(),
            SinkVerdict::legacy(LegacyReason::ForeignOwner)
        );
        drop(held);
        drop(force);
    }

    /// Plan 126.1-90 test b (R7-B-WR-02): a pure classification over a
    /// synthetic held descriptor owned by Administrators (`BA`), in the real
    /// sink's Hardened leaf shape, with reference None. A non-elevated test
    /// cannot create an Administrators-owned directory, so the descriptor is
    /// synthetic. Fixture: plan 126.1-89 recorded the real sink's descriptor
    /// only as a hash, so this is the real `C:\ProgramData\nono\receipts` as
    /// read read-only with `icacls` on 2026-10-27 (`BUILTIN\Users:(RX,WD,AD)`
    /// = `0x1200af`, Administrators and SYSTEM `(OI)(CI)(F)`, Medium `NW`
    /// label), with the owner the setup block's `takeown /A` sets. Under both
    /// injected verifier SIDs it is Hardened and the exit-0 decision; the same
    /// leaf owned by a user and capped by OWNER RIGHTS is ForeignOwner and
    /// exit 2 under both.
    #[test]
    fn verify_admin_owned_sink_hardened_for_every_verifier() {
        const REAL_SINK_LEAF_SDDL: &str =
            "O:BAD:PAI(A;;0x1200af;;;BU)(A;OICI;FA;;;BA)(A;OICI;FA;;;SY)";
        let labels = [nono::MandatoryLabelAce {
            rid: MEDIUM_INTEGRITY_RID,
            mask: SYSTEM_MANDATORY_LABEL_NO_WRITE_UP,
            flags: 0,
        }];
        let w = current_user_sid_string().unwrap();
        let user_owned = format!(
            "O:{w}D:PAI(A;;0x1200af;;;BU)(A;OICI;FA;;;BA)(A;OICI;FA;;;SY)(A;;0x1200a9;;;OW)"
        );
        for verifier in [w.as_str(), FAKE_USER] {
            let _as = verifier_sid_seam::As::sid(verifier);
            let verdict = verify_verdict_of(REAL_SINK_LEAF_SDDL, &labels, None, false, false);
            assert_eq!(verdict, SinkVerdict::HARDENED, "as {verifier}");
            assert_eq!(
                SinkVerdict::verify_exit_code(true, verdict.shape == SinkShape::Hardened),
                0,
                "as {verifier}"
            );
            let verdict = verify_verdict_of(&user_owned, &labels, None, false, false);
            assert_eq!(
                verdict,
                SinkVerdict::legacy(LegacyReason::ForeignOwner),
                "as {verifier}"
            );
            assert_eq!(
                SinkVerdict::verify_exit_code(true, verdict.shape == SinkShape::Hardened),
                2,
                "as {verifier}"
            );
        }
        // The writer rule over the user-owned leaf is the one that varies.
        assert_eq!(
            classify_sink_sddl(&user_owned, &labels, &w),
            SinkVerdict::HARDENED
        );
    }

    /// Plan 126.1-90: the verify-owner seam changes only the VERIFY verdict
    /// (Hardened instead of ForeignOwner), never the writer verdict, under
    /// either injected account.
    #[test]
    fn verify_owner_seam_scoped_to_verify() {
        let (scratch, sink) = capped_scratch_sink();
        let _seam = test_sink_root::Override::with_trusted_chain(long_form(scratch.path()));
        let w = current_user_sid_string().unwrap();
        for (verifier, writer) in [
            (w.as_str(), SinkVerdict::HARDENED),
            (FAKE_USER, SinkVerdict::legacy(LegacyReason::ForeignOwner)),
        ] {
            let _as = verifier_sid_seam::As::sid(verifier);
            let held = held_sink_verdict(&sink).unwrap();
            assert_eq!(held.verdict, writer, "as {verifier}");
            assert_eq!(
                held.verify_verdict(),
                SinkVerdict::legacy(LegacyReason::ForeignOwner),
                "as {verifier}"
            );
            drop(held);
            let _owner = verify_trusted_owner_seam::Trust::root(scratch.path());
            let held = held_sink_verdict(&sink).unwrap();
            assert_eq!(held.verdict, writer, "as {verifier}, seam");
            assert_eq!(
                held.verify_verdict(),
                SinkVerdict::HARDENED,
                "as {verifier}, seam"
            );
        }
    }

    /// Plan 126.1-90 operator row (ignored; read-only): the real
    /// `C:\ProgramData\nono\receipts` verify verdict is Hardened under both
    /// injected verifier SIDs. Opens the sink and its ancestors read-only;
    /// writes nothing.
    #[test]
    #[ignore = "operator row: reads the real receipt sink (read-only)"]
    fn verify_real_sink_hardened_readonly() {
        let _serial = test_sink_root::serial();
        let sink = resolve_sink_dir().unwrap();
        let w = current_user_sid_string().unwrap();
        for verifier in [w.as_str(), FAKE_USER] {
            let _as = verifier_sid_seam::As::sid(verifier);
            let held = held_sink_verdict_unhinted(&sink).unwrap();
            println!(
                "verify_real_sink as={verifier} verify_verdict={:?} writer_verdict={:?}",
                held.verify_verdict(),
                held.verdict
            );
            assert_eq!(
                held.verify_verdict(),
                SinkVerdict::HARDENED,
                "as {verifier}"
            );
        }
    }

    /// Plan 126.1-75 (R6-B-WR-01): on a `Legacy(ForeignOwner)` sink (forced
    /// through the test-only verdict seam on a writer-created capped sink: a
    /// foreign owner cannot be set without elevation) whose labels pass, the
    /// guard returns Ok and writes NOTHING: owner+DACL SDDL and label ACEs
    /// byte-equal before and after, no DENY ACE for the session SID.
    #[test]
    fn unguarded_sink_no_descriptor_write() {
        let (_scratch, sink) = capped_scratch_sink();
        let force = foreign_owner_seam::Force::sink(&sink);
        let held = held_sink_verdict(&sink).unwrap();
        assert_eq!(
            held.verdict,
            SinkVerdict::legacy(LegacyReason::ForeignOwner),
            "the seam forces ForeignOwner"
        );
        assert!(held.labels.is_empty(), "no label: {:?}", held.labels);
        drop(held);
        let before = sink_descriptor_and_labels(&sink);

        guard_captured(&sink, Some(TEST_SESSION_SID)).unwrap();

        assert_eq!(
            sink_descriptor_and_labels(&sink),
            before,
            "owner+DACL SDDL and labels unchanged"
        );
        assert!(!dacl_contains_deny_ace_for_sid(&sink, TEST_SESSION_SID));
        // The same sink without the seam is Legacy(UntrustedAncestor) (its
        // %TEMP% ancestors are user-owned): also unguarded, also no write.
        drop(force);
        let _serial = test_sink_root::serial();
        assert!(matches!(
            sink_verdict(&sink).unwrap().reason,
            LegacyReason::UntrustedAncestor(_)
        ));
        guard_captured(&sink, Some(TEST_SESSION_SID)).unwrap();
        assert_eq!(sink_descriptor_and_labels(&sink), before);
    }

    /// Plan 126.1-75: dropping a `SinkSidGuard` on an unguarded sink makes no
    /// write (no ACE was added, so there is nothing to revoke) and logs
    /// nothing.
    #[test]
    fn unguarded_revoke_writes_nothing() {
        let (_scratch, sink) = capped_scratch_sink();
        let _force = foreign_owner_seam::Force::sink(&sink);
        guard_captured(&sink, Some(TEST_SESSION_SID)).unwrap();
        let before = sink_descriptor_and_labels(&sink);
        let logs = capture_logs(|| {
            drop(SinkSidGuard::new(
                sink.clone(),
                TEST_SESSION_SID.to_string(),
            ));
        });
        assert!(logs.is_empty(), "nothing logged: {logs}");
        assert_eq!(sink_descriptor_and_labels(&sink), before, "no revoke write");
    }

    /// Plan 126.1-75 (R6-B-WR-01, the visible degrade): two guards on the
    /// same unguarded sink give exactly ONE LegacyUnguarded warning (the
    /// remedy naming the sink and the reason, the log ending on the
    /// terminator) and ONE `nono_security` Legacy warning.
    #[test]
    fn unguarded_hint_once_per_path() {
        let _serial = LEGACY_WARNING_SERIAL
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        reset_legacy_sink_warnings();
        let (_scratch, sink) = capped_scratch_sink();
        let logs = capture_logs(|| {
            ensure_sink_guarded(&sink, None, None).unwrap();
            ensure_sink_guarded(&sink, None, None).unwrap();
        });
        assert_eq!(
            logs.matches(LEGACY_UNGUARDED_WARNING).count(),
            1,
            "one LegacyUnguarded warning: {logs}"
        );
        assert_eq!(
            logs.matches(phrase_of(SinkHintCause::LegacyUnguarded))
                .count(),
            1,
            "{logs}"
        );
        let first = format!(
            "the receipt sink {} is not in the hardened shape (its ancestor ",
            sink.display()
        );
        assert!(
            logs.contains(&first),
            "names the sink and the reason: {logs}"
        );
        assert_eq!(
            logs.matches("legacy (pre-hardening) shape").count(),
            1,
            "one nono_security Legacy warning: {logs}"
        );
        assert_eq!(
            logs.lines()
                .filter(|l| l.contains("nono_security") && l.contains("legacy (pre-hardening)"))
                .count(),
            1,
            "{logs}"
        );
        assert_eq!(
            logs.lines().rev().find(|l| !l.trim().is_empty()),
            Some(REMEDY_TERMINATOR),
            "the log ends on the terminator: {logs}"
        );
    }

    /// Plan 126.1-75 (R6-B-WR-01, the unseamed fresh-host path, live in
    /// %TEMP%, NO trusted-chain seam): a missing `<scratch>\nono\receipts` is
    /// created (parent and capped sink) by the guard, classified
    /// `Legacy(UntrustedAncestor)`, left without any descriptor write (its
    /// owner+DACL SDDL and labels equal a twin made by `create_missing_sink`
    /// alone), and the writer then writes one chained record. The chain file
    /// cannot be deleted by its non-elevated creator (by design), so the
    /// scratch root stays and is printed as `residue_path`.
    #[test]
    fn fresh_host_sink_unseamed() {
        let scratch = tempfile::Builder::new()
            .prefix(".tmpfresh")
            .tempdir()
            .unwrap();
        let root = long_form(scratch.path());
        let parent = root.join("nono");
        let sink = parent.join(RECEIPT_SINK_DIRNAME);
        assert!(!parent.exists(), "precondition: a fresh host has no parent");
        // No seam may be installed while this runs.
        let serial = test_sink_root::serial();

        let mut out = None;
        capture_logs(|| out = Some(ensure_sink_guarded(&sink, None, None)));
        out.unwrap().unwrap();
        let after_create = sink_descriptor_and_labels(&sink);
        let verdict = held_sink_verdict(&sink).unwrap().verdict;
        assert!(
            verdict.shape == SinkShape::Legacy
                && matches!(verdict.reason, LegacyReason::UntrustedAncestor(_)),
            "{verdict:?}"
        );
        // What creation alone gives: a twin made by `create_missing_sink`.
        let twin = parent.join("receipts-twin");
        create_missing_sink(&twin).unwrap();
        let twin_descriptor = sink_descriptor_and_labels(&twin);
        std::fs::remove_dir(&twin).unwrap();
        assert_eq!(
            after_create, twin_descriptor,
            "the guard wrote nothing beyond the create"
        );

        let id = "fresh-host-unseamed";
        let writer = ReceiptWriter::new(id.to_string(), &sink).unwrap();
        writer
            .write_receipt(&sample_receipt(id, SessionOutcome::Ran))
            .unwrap();
        drop(writer);
        let text = std::fs::read_to_string(sink.join(format!("{id}.jsonl"))).unwrap();
        let records: Vec<serde_json::Value> = text
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(records.len(), 1, "{text}");
        assert_eq!(records[0]["sequence"], 0, "{text}");
        assert!(records[0]["prev_head"].is_null(), "{text}");
        assert!(records[0]["chain_head"].is_string(), "{text}");
        let receipt_written = true;
        let descriptor_unchanged = sink_descriptor_and_labels(&sink) == after_create;
        drop(serial);
        println!(
            "fresh_host_unseamed verdict={verdict:?} receipt_written={receipt_written} \
             descriptor_unchanged={descriptor_unchanged}"
        );
        let path = scratch.path().to_path_buf();
        if let Err(e) = scratch.close() {
            println!(
                "fresh_host_unseamed scratch root NOT removed ({e}): residue_path='{}'",
                path.display()
            );
        }
        assert!(
            descriptor_unchanged,
            "the write flow made a descriptor write"
        );
    }

    /// Value of `const NAME: <ty> = <value>;` in `src`, whitespace removed.
    fn mirrored_const(src: &str, name: &str) -> String {
        let key = format!("const {name}:");
        let at = src
            .find(&key)
            .unwrap_or_else(|| panic!("broker mirror constant {name} is missing"));
        let rest = &src[at + key.len()..];
        let eq = rest.find('=').unwrap();
        let semi = eq + rest[eq..].find(';').unwrap();
        rest[eq + 1..semi].split_whitespace().collect::<String>()
    }

    fn mirrored_u32(src: &str, name: &str) -> u32 {
        let v = mirrored_const(src, name).replace('_', "");
        let hex = v
            .strip_prefix("0x")
            .unwrap_or_else(|| panic!("{name} = {v} is not hex"));
        u32::from_str_radix(hex, 16).unwrap()
    }

    fn mirrored_str(src: &str, name: &str) -> String {
        let v = mirrored_const(src, name);
        v.strip_prefix('"')
            .and_then(|v| v.strip_suffix('"'))
            .unwrap_or_else(|| panic!("{name} = {v} is not a string literal"))
            .to_string()
    }

    /// Value of the string literal `const NAME: &str = "...";` in `src`,
    /// exactly as Rust reads it: a `\` line continuation drops the newline
    /// and the next line's leading whitespace; `\"` and `\\` are unescaped;
    /// any other escape panics (no mirrored text uses one).
    fn mirrored_text(src: &str, name: &str) -> String {
        let key = format!("const {name}: &str =");
        let at = src
            .find(&key)
            .unwrap_or_else(|| panic!("broker mirror constant {name} is missing"));
        let literal = src[at + key.len()..]
            .trim_start()
            .strip_prefix('"')
            .unwrap_or_else(|| panic!("{name} is not a string literal"));
        let mut chars = literal.chars().peekable();
        let mut out = String::new();
        while let Some(c) = chars.next() {
            match c {
                '"' => return out,
                '\\' => match chars.next() {
                    Some('\n') => {
                        while chars.peek().is_some_and(|c| c.is_whitespace()) {
                            chars.next();
                        }
                    }
                    Some('"') => out.push('"'),
                    Some('\\') => out.push('\\'),
                    other => panic!("{name}: unsupported escape {other:?}"),
                },
                c => out.push(c),
            }
        }
        panic!("{name}: unterminated string literal")
    }

    /// Plan 46 (R4-B-CR-01): the broker (the third chain-file producer)
    /// hand-mirrors this file's rule; any difference in the Users rights, the
    /// OWNER RIGHTS cap, the chain-file masks, the append access, the SIDs or
    /// the trusted-SID list fails here. Plan 126.1-60 adds the rule
    /// constants, the alias SIDs, the broad-principal list and the texts (the
    /// Legacy reasons, the warning, the broad-grant refusal, the hint pointer,
    /// the header and the terminator); the broker's rendered output is
    /// compared with the CLI's by `broker_hint_matches_cli_texts`.
    #[test]
    fn broker_sink_rule_matches_cli() {
        let broker = include_str!("../../nono-shell-broker/src/main.rs");
        for (name, want) in [
            ("MIRROR_USERS_RIGHTS", HARDENED_SINK_USERS_RIGHTS),
            ("MIRROR_OWNER_RIGHTS_MAX", HARDENED_SINK_OWNER_RIGHTS_MAX),
            ("MIRROR_CHAIN_FILE_USER_RIGHTS", CHAIN_FILE_USER_RIGHTS),
            ("MIRROR_CHAIN_FILE_OWNER_RIGHTS", CHAIN_FILE_OWNER_RIGHTS),
            ("MIRROR_CHAIN_FILE_APPEND_ACCESS", CHAIN_FILE_APPEND_ACCESS),
            ("MIRROR_CHAIN_FILE_SHARE", CHAIN_FILE_SHARE),
            ("MIRROR_MEDIUM_INTEGRITY_RID", MEDIUM_INTEGRITY_RID),
        ] {
            assert_eq!(
                mirrored_u32(broker, name),
                want,
                "{name} differs from receipt_sink.rs"
            );
        }
        for (name, want) in [
            ("MIRROR_SYSTEM_SID", SYSTEM_SID),
            ("MIRROR_ADMINISTRATORS_SID", ADMINISTRATORS_SID),
            ("MIRROR_USERS_SID", USERS_SID),
            ("MIRROR_OWNER_RIGHTS_SID", OWNER_RIGHTS_SID),
            ("MIRROR_TRUSTED_INSTALLER_SID", TRUSTED_INSTALLER_SID),
        ] {
            assert_eq!(
                mirrored_str(broker, name),
                want,
                "{name} differs from receipt_sink.rs"
            );
        }
        // The trusted list: each named constant resolved to its value.
        let list = mirrored_const(broker, "MIRROR_TRUSTED_SIDS");
        let inner = list.strip_prefix('[').unwrap().strip_suffix(']').unwrap();
        let mut got: Vec<String> = inner
            .split(',')
            .filter(|n| !n.is_empty())
            .map(|n| mirrored_str(broker, n))
            .collect();
        let mut want: Vec<String> = TRUSTED_SINK_SIDS.iter().map(|s| s.to_string()).collect();
        got.sort();
        want.sort();
        assert_eq!(
            got, want,
            "MIRROR_TRUSTED_SIDS differs from TRUSTED_SINK_SIDS"
        );

        // Plan 126.1-60 (R5-B-WR-01): the plan-59 rule constants, the four
        // alias SIDs and the broad-principal list.
        for (name, want) in [
            ("MIRROR_NO_WRITE_UP", SYSTEM_MANDATORY_LABEL_NO_WRITE_UP),
            ("MIRROR_REACL_OR_DELETE_CLASS", REACL_OR_DELETE_CLASS),
            // Plan 126.1-74: the Legacy guard's Medium label mask.
            ("MIRROR_LEGACY_SINK_LABEL_MASK", LEGACY_SINK_LABEL_MASK),
        ] {
            assert_eq!(
                mirrored_u32(broker, name),
                want,
                "{name} differs from receipt_sink.rs"
            );
        }
        for (name, want) in [
            ("MIRROR_EVERYONE_SID", EVERYONE_SID),
            ("MIRROR_AUTHENTICATED_USERS_SID", AUTHENTICATED_USERS_SID),
            ("MIRROR_INTERACTIVE_SID", INTERACTIVE_SID),
            ("MIRROR_CREATOR_OWNER_SID", CREATOR_OWNER_SID),
        ] {
            assert_eq!(
                mirrored_str(broker, name),
                want,
                "{name} differs from receipt_sink.rs"
            );
        }
        let list = mirrored_const(broker, "MIRROR_BROAD_PRINCIPAL_SIDS");
        let inner = list.strip_prefix('[').unwrap().strip_suffix(']').unwrap();
        let got: Vec<String> = inner
            .split(',')
            .filter(|n| !n.is_empty())
            .map(|n| mirrored_str(broker, n))
            .collect();
        let want: Vec<String> = BROAD_PRINCIPAL_SIDS.iter().map(|s| s.to_string()).collect();
        assert_eq!(
            got, want,
            "MIRROR_BROAD_PRINCIPAL_SIDS differs from BROAD_PRINCIPAL_SIDS"
        );

        // Text drift: the reason, warning, refusal, hint and terminator texts,
        // each compared exactly (string continuations resolved).
        for (name, reason) in [
            ("MIRROR_REASON_NONE", LegacyReason::None),
            ("MIRROR_REASON_DESCRIPTOR", LegacyReason::Descriptor),
            ("MIRROR_REASON_FOREIGN_OWNER", LegacyReason::ForeignOwner),
            ("MIRROR_REASON_LABEL", LegacyReason::Label),
        ] {
            assert_eq!(
                mirrored_text(broker, name),
                reason.to_string(),
                "{name} differs from LegacyReason::{reason:?}"
            );
        }
        let ancestor = PathBuf::from(r"C:\ProgramData\nono");
        assert_eq!(
            format!(
                "{}{}{}",
                mirrored_text(broker, "MIRROR_REASON_UNTRUSTED_ANCESTOR_PREFIX"),
                ancestor.display(),
                mirrored_text(broker, "MIRROR_REASON_UNTRUSTED_ANCESTOR_SUFFIX")
            ),
            LegacyReason::UntrustedAncestor(ancestor).to_string(),
            "the broker's UntrustedAncestor text differs from the CLI's"
        );
        for (name, want) in [
            ("MIRROR_LEGACY_SINK_WARNING", LEGACY_SINK_WARNING),
            ("MIRROR_BROAD_GRANT_REFUSAL", BROAD_GRANT_REFUSAL),
            (
                "MIRROR_BROAD_GRANT_ANCESTOR_REFUSAL",
                BROAD_GRANT_ANCESTOR_REFUSAL,
            ),
            (
                "MIRROR_BROAD_GRANT_ABOVE_PARENT_NOTE",
                BROAD_GRANT_ABOVE_PARENT_NOTE,
            ),
            ("MIRROR_REMEDY_HEADER", REMEDY_HEADER),
            ("MIRROR_REMEDY_TERMINATOR", REMEDY_TERMINATOR),
            // Plan 126.1-75: the LegacyUnguarded first-sentence half and the
            // warning message.
            (
                "MIRROR_LEGACY_UNGUARDED_CONSEQUENCE",
                LEGACY_UNGUARDED_CONSEQUENCE,
            ),
            ("MIRROR_LEGACY_UNGUARDED_WARNING", LEGACY_UNGUARDED_WARNING),
            ("MIRROR_SINK_HINT_POINTER", SINK_HINT_POINTER),
            ("MIRROR_SINK_HINT_NO_COMMANDS", SINK_HINT_NO_COMMANDS),
            (
                "MIRROR_ANCESTOR_USERS_CREATE_ICACLS",
                ANCESTOR_USERS_CREATE_ICACLS,
            ),
            // Plan 126.1-77: the chain-file read and create texts.
            (
                "MIRROR_CHAIN_FILE_DESCRIPTOR_READ_PREFIX",
                CHAIN_FILE_DESCRIPTOR_READ_PREFIX,
            ),
            (
                "MIRROR_CHAIN_FILE_CONTENTS_READ_PREFIX",
                CHAIN_FILE_CONTENTS_READ_PREFIX,
            ),
            ("MIRROR_CHAIN_FILE_CREATE_PREFIX", CHAIN_FILE_CREATE_PREFIX),
        ] {
            assert_eq!(
                mirrored_text(broker, name),
                want,
                "{name} differs from receipt_sink.rs"
            );
        }
        // The broker test that renders the hint compares it with the CLI's
        // committed output; it must exist and read both files.
        for needle in [
            "fn broker_hint_matches_cli_texts",
            "include_str!(\"../../nono-cli/src/sink_hint_texts.txt\")",
            "fn broker_setup_block_matches_cli",
            "include_str!(\"../../nono-cli/src/sink_setup_block.txt\")",
        ] {
            assert!(broker.contains(needle), "broker test missing: {needle}");
        }

        // The entry lists: the broker builds them from these constants, with
        // the CLI's inherit flags (sink: SY/BA inheritable, Users/OW not;
        // chain file: nothing inheritable).
        let sink_entries = &broker[broker.find("fn broker_hardened_sink_entries").unwrap()..];
        let sink_entries =
            &sink_entries[..sink_entries.find("fn broker_chain_file_entries").unwrap()];
        let compact: String = sink_entries.split_whitespace().collect();
        let cli: Vec<(String, u32, bool)> = hardened_sink_entries()
            .into_iter()
            .map(|e| (e.sid, e.mask, e.inherit))
            .collect();
        assert_eq!(cli.len(), 4);
        for (sid_const, mask_expr, inherit) in [
            (
                "MIRROR_SYSTEM_SID",
                "nono::PROTECTED_ACE_FULL_CONTROL",
                true,
            ),
            (
                "MIRROR_ADMINISTRATORS_SID",
                "nono::PROTECTED_ACE_FULL_CONTROL",
                true,
            ),
            ("MIRROR_USERS_SID", "MIRROR_USERS_RIGHTS", false),
            ("MIRROR_OWNER_RIGHTS_SID", "MIRROR_OWNER_RIGHTS_MAX", false),
        ] {
            let needle = format!("sid:{sid_const}.to_string(),mask:{mask_expr},inherit:{inherit},");
            assert!(
                compact.contains(&needle),
                "broker sink entry {needle} missing"
            );
            let sid = mirrored_str(broker, sid_const);
            assert!(
                cli.iter().any(|(s, _, i)| *s == sid && *i == inherit),
                "CLI sink entry for {sid} inherit={inherit} missing"
            );
        }
        let chain = &broker[broker.find("fn broker_chain_file_entries").unwrap()..];
        let chain = &chain[..chain.find("fn broker_check_chain_file_shape").unwrap()];
        let compact: String = chain.split_whitespace().collect();
        assert_eq!(compact.matches("inherit:false,").count(), 4, "{compact}");
        for needle in [
            "sid:MIRROR_SYSTEM_SID.to_string(),mask:nono::PROTECTED_ACE_FULL_CONTROL,",
            "sid:MIRROR_ADMINISTRATORS_SID.to_string(),mask:nono::PROTECTED_ACE_FULL_CONTROL,",
            "sid:user_sid.to_string(),mask:MIRROR_CHAIN_FILE_USER_RIGHTS,",
            "sid:MIRROR_OWNER_RIGHTS_SID.to_string(),mask:MIRROR_CHAIN_FILE_OWNER_RIGHTS,",
        ] {
            assert!(
                compact.contains(needle),
                "broker chain entry {needle} missing"
            );
        }
        let user = "S-1-5-21-1-2-3-1001";
        let cli_chain: Vec<(String, u32, bool)> = chain_file_entries(user)
            .into_iter()
            .map(|e| (e.sid, e.mask, e.inherit))
            .collect();
        assert_eq!(
            cli_chain,
            vec![
                (SYSTEM_SID.to_string(), PROTECTED_ACE_FULL_CONTROL, false),
                (
                    ADMINISTRATORS_SID.to_string(),
                    PROTECTED_ACE_FULL_CONTROL,
                    false
                ),
                (user.to_string(), CHAIN_FILE_USER_RIGHTS, false),
                (OWNER_RIGHTS_SID.to_string(), CHAIN_FILE_OWNER_RIGHTS, false),
            ],
            "the CLI chain-file entries changed: update the broker mirror and this test"
        );
        assert_eq!(
            cli,
            vec![
                (SYSTEM_SID.to_string(), PROTECTED_ACE_FULL_CONTROL, true),
                (
                    ADMINISTRATORS_SID.to_string(),
                    PROTECTED_ACE_FULL_CONTROL,
                    true
                ),
                (USERS_SID.to_string(), HARDENED_SINK_USERS_RIGHTS, false),
                (
                    OWNER_RIGHTS_SID.to_string(),
                    HARDENED_SINK_OWNER_RIGHTS_MAX,
                    false
                ),
            ],
            "the CLI sink entries changed: update the broker mirror and this test"
        );
    }

    /// Plan 46: the cfg(test) scratch-sink override is scoped to its guard,
    /// cleared on drop and on unwind; without it the production resolution
    /// runs.
    #[test]
    fn live_sink_root_override_scoped() {
        let root = tempdir().unwrap();
        // The override keeps its root in long form (8.3 addendum, plan 57).
        let want = nono::long_path_name(root.path())
            .unwrap()
            .join("nono")
            .join(RECEIPT_SINK_DIRNAME);
        let production = {
            let _serial = test_sink_root::serial();
            resolve_sink_dir().ok()
        };
        assert_ne!(production.as_deref(), Some(want.as_path()));
        {
            let _guard = test_sink_root::Override::install(root.path().to_path_buf());
            assert_eq!(resolve_sink_dir().unwrap(), want);
        }
        assert!(test_sink_root::current().is_none(), "cleared on drop");
        let panicked = std::panic::catch_unwind(|| {
            let _guard = test_sink_root::Override::install(root.path().to_path_buf());
            assert_eq!(resolve_sink_dir().unwrap(), want);
            panic!("unwind with the override installed");
        });
        assert!(panicked.is_err());
        assert!(test_sink_root::current().is_none(), "cleared on unwind");
        let _serial = test_sink_root::serial();
        assert_eq!(
            resolve_sink_dir().ok(),
            production,
            "production resolution again"
        );
    }

    #[test]
    fn sink_shape_hardened_variants() {
        let rows: Vec<(&str, String)> = vec![
            ("BA owner, three ACEs", format!("O:BAD:P{HARDENED_BASE}")),
            ("BA owner, PAI flags", format!("O:BAD:PAI{HARDENED_BASE}")),
            ("SY owner", format!("O:SYD:P{HARDENED_BASE}")),
            (
                "TrustedInstaller owner and ACE",
                format!(
                    "O:{TRUSTED_INSTALLER_SID}D:P{HARDENED_BASE}(A;OICI;FA;;;{TRUSTED_INSTALLER_SID})"
                ),
            ),
            (
                "user owner capped by OW",
                format!("O:{FAKE_USER}D:P{HARDENED_BASE}(A;;0x1200a9;;;OW)"),
            ),
            (
                "user owner capped by a read-only OW",
                format!("O:{FAKE_USER}D:P{HARDENED_BASE}(A;;FR;;;OW)"),
            ),
            (
                "a deny ACE never disqualifies",
                format!("O:BAD:P{HARDENED_BASE}(D;;FA;;;S-1-5-117-1-2-3-4)(D;OICI;FA;;;WD)"),
            ),
            (
                "the SDDL the setup commands produce (measured, owner BA)",
                "O:BAD:PAI(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;;0x1200af;;;BU)".to_string(),
            ),
        ];
        for (label, sddl) in &rows {
            assert_eq!(
                classify_sink_sddl(sddl, &[], FAKE_USER).shape,
                SinkShape::Hardened,
                "{label}: {sddl}"
            );
        }

        // On disk: the auto-created sink reads back Hardened.
        let parent = tempdir().unwrap();
        let (sink, _seam) = auto_created_sink(parent.path());
        assert_eq!(sink_verdict(&sink).unwrap().shape, SinkShape::Hardened);
    }

    #[test]
    fn sink_shape_legacy_variants() {
        let p = "O:BAD:P";
        let u = format!("O:{FAKE_USER}D:P");
        let ow = "(A;;0x1200a9;;;OW)";
        let rows: Vec<(&str, String)> = vec![
            (
                "the operator's observed real-host shape",
                format!(
                    "O:{FAKE_USER}D:AI(A;CIID;0x116;;;BU)(A;OICIIOID;FA;;;CO)\
                     (A;OICIID;0x1200a9;;;BU)(A;OICIID;FA;;;SY)(A;OICIID;FA;;;BA)"
                ),
            ),
            (
                "the CR-01 grant Users (OI)(CI)(M,WDAC,WO)",
                format!("{p}(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;0x13c01bf;;;BU)"),
            ),
            (
                "Users rights with (CI)",
                format!("{p}(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;CI;0x1200af;;;BU)"),
            ),
            (
                "Users rights with (OI)",
                format!("{p}(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OI;0x1200af;;;BU)"),
            ),
            (
                "Users rights with (OI)(CI)",
                format!("{p}(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;0x1200af;;;BU)"),
            ),
            (
                "Users plus WRITE_DAC",
                format!("{p}(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;;0x1600af;;;BU)"),
            ),
            (
                "Users plus WRITE_OWNER",
                format!("{p}(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;;0x1a00af;;;BU)"),
            ),
            (
                "Users plus DELETE",
                format!("{p}(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;;0x1300af;;;BU)"),
            ),
            (
                "Users plus FILE_DELETE_CHILD",
                format!("{p}(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;;0x1200ef;;;BU)"),
            ),
            (
                "Users with less than the exact mask",
                format!("{p}(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;;FR;;;BU)"),
            ),
            (
                "ALL APPLICATION PACKAGES (alias)",
                format!("{p}{HARDENED_BASE}(A;;0x1200a9;;;AC)"),
            ),
            (
                "ALL APPLICATION PACKAGES (S-1-15-2-1)",
                format!("{p}{HARDENED_BASE}(A;;0x1200a9;;;S-1-15-2-1)"),
            ),
            (
                "a package SID",
                format!("{p}{HARDENED_BASE}(A;;FR;;;{TEST_PACKAGE_SID})"),
            ),
            (
                "a session SID",
                format!("{p}{HARDENED_BASE}(A;;FR;;;S-1-5-117-1-2-3-4)"),
            ),
            ("Everyone", format!("{p}{HARDENED_BASE}(A;;FR;;;WD)")),
            (
                "CREATOR OWNER",
                format!("{p}{HARDENED_BASE}(A;OICIIO;FA;;;CO)"),
            ),
            (
                "the current user granted directly",
                format!("{u}{HARDENED_BASE}{ow}(A;;FA;;;{FAKE_USER})"),
            ),
            ("a non-protected DACL", format!("O:BAD:AI{HARDENED_BASE}")),
            (
                "a user owner without OWNER RIGHTS",
                format!("{u}{HARDENED_BASE}"),
            ),
            (
                "an OWNER RIGHTS ACE carrying WRITE_DAC",
                format!("{u}{HARDENED_BASE}(A;;0x1600a9;;;OW)"),
            ),
            (
                "an inheritable OWNER RIGHTS ACE",
                format!("{u}{HARDENED_BASE}(A;OICI;0x1200a9;;;OW)"),
            ),
            ("a NULL DACL", "O:BAD:NO_ACCESS_CONTROL".to_string()),
            (
                "a protected NULL DACL",
                "O:BAD:PNO_ACCESS_CONTROL".to_string(),
            ),
            (
                "a callback (conditional) ACE",
                [p, HARDENED_BASE, "(XA;;FR;;;WD;(Member_of SID(BA)))"].concat(),
            ),
            ("not an owner+DACL SDDL", "garbage".to_string()),
        ];
        for (label, sddl) in &rows {
            assert_eq!(
                classify_sink_sddl(sddl, &[], FAKE_USER).shape,
                SinkShape::Legacy,
                "{label}: {sddl}"
            );
        }
        // A Low label on otherwise hardened bits.
        assert_eq!(
            classify_sink_sddl(
                &format!("O:BAD:P{HARDENED_BASE}"),
                &[nono::MandatoryLabelAce {
                    rid: 0x1000,
                    mask: 0x3,
                    flags: 0,
                }],
                FAKE_USER
            ),
            SinkVerdict::legacy(LegacyReason::Label)
        );

        // On disk, the real-host shape (rebuilt with icacls on a tempdir the
        // test owns) reads back Legacy; so does a plain tempdir.
        let parent = tempdir().unwrap();
        let real = parent.path().join("real-host-shape");
        std::fs::create_dir(&real).unwrap();
        let status = std::process::Command::new("icacls")
            .arg(&real)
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
        assert!(status.success(), "icacls must build the real-host shape");
        assert!(
            descriptor_snapshot(&real).0.contains(";;;CO)"),
            "precondition: the CREATOR OWNER ACE is on disk"
        );
        assert_eq!(sink_verdict(&real).unwrap().shape, SinkShape::Legacy);
        assert_eq!(
            sink_verdict(parent.path()).unwrap().shape,
            SinkShape::Legacy
        );
    }

    #[test]
    fn ensure_sink_guarded_hardened_writes_nothing() {
        let parent = tempdir().unwrap();
        let (sink, _seam) = auto_created_sink(parent.path());
        let before = descriptor_snapshot(&sink);
        ensure_sink_guarded(&sink, Some(TEST_SESSION_SID), Some(TEST_PACKAGE_SID))
            .expect("a hardened sink must be accepted without any descriptor write");
        assert_eq!(descriptor_snapshot(&sink), before, "byte-identical");
        assert!(!dacl_contains_deny_ace_for_sid(&sink, TEST_SESSION_SID));
        assert!(!dacl_contains_deny_ace_for_sid(&sink, TEST_PACKAGE_SID));
        assert!(nono::low_integrity_label_ace(&sink).is_none(), "no label");
    }

    #[test]
    fn ensure_sink_guarded_creates_missing_sink_hardened() {
        let parent = tempdir().unwrap();
        let sink = parent.path().join("programdata").join("receipts");
        assert!(!sink.exists() && !sink.parent().unwrap().exists());
        // Scratch sink under %TEMP% has user-owned ancestors; the chain rule
        // is covered by sink_verdict_untrusted_ancestor_is_legacy.
        let _seam = trusted_chain(parent.path());
        ensure_sink_guarded(&sink, None, None).unwrap();
        assert!(sink.is_dir());
        assert_eq!(sink_verdict(&sink).unwrap().shape, SinkShape::Hardened);

        let (sddl, label) = descriptor_snapshot(&sink);
        assert!(label.is_none(), "the auto-create writes no label");
        let dacl = &sddl[sddl.find("D:").unwrap()..];
        assert!(dacl.starts_with("D:P") && !dacl.contains("ID;"), "{sddl}");
        let user = nono::current_user_sid_string().unwrap();
        let rights = user_rights_upper_bound(&sddl, &user);
        assert_eq!(
            rights & SINK_FORBIDDEN_RIGHTS,
            0,
            "the creating user holds 0x{rights:08X} on {sddl}"
        );
        assert_eq!(
            rights & HARDENED_SINK_WRITER_REQUIRED_RIGHTS,
            HARDENED_SINK_WRITER_REQUIRED_RIGHTS,
            "the writer keeps what it needs: {sddl}"
        );
        // Measured, not only computed: the owner cannot re-ACL it.
        assert!(nono::revoke_sid_on_path(&sink, TEST_SESSION_SID).is_err());
    }

    #[test]
    fn ensure_sink_guarded_refuses_a_non_directory_sink() {
        let parent = tempdir().unwrap();
        let occupied = parent.path().join("receipts");
        std::fs::write(&occupied, b"x").unwrap();
        let err = ensure_sink_guarded(&occupied, None, None).unwrap_err();
        assert!(matches!(err, NonoError::Snapshot(_)), "{err:?}");
        assert!(nono::low_integrity_label_ace(&occupied).is_none());
    }

    #[test]
    fn chain_file_created_protected() {
        let sink = tempdir().unwrap();
        let sid = "test-session-protected";
        let writer = ReceiptWriter::new(sid.to_string(), sink.path()).unwrap();
        for outcome in [
            SessionOutcome::Ran,
            SessionOutcome::Refused,
            SessionOutcome::Ran,
        ] {
            writer.write_receipt(&sample_receipt(sid, outcome)).unwrap();
        }
        let path = sink.path().join(format!("{sid}.jsonl"));
        let contents = std::fs::read_to_string(&path).unwrap();
        assert_eq!(contents.lines().count(), 3, "three appended records");

        let user = nono::current_user_sid_string().unwrap();
        let sddl = nono::owner_dacl_sddl(&path).unwrap();
        let dacl = &sddl[sddl.find("D:").unwrap()..];
        assert!(dacl.starts_with("D:P"), "protected: {sddl}");
        assert!(!dacl.contains("ID;"), "no inherited ACE: {sddl}");
        assert_eq!(dacl.matches("(A;").count(), 4, "{sddl}");
        for ace in [
            "(A;;FA;;;SY)".to_string(),
            "(A;;FA;;;BA)".to_string(),
            format!("(A;;0x12008d;;;{user})"),
            "(A;;FR;;;OW)".to_string(),
        ] {
            assert!(dacl.contains(&ace), "{ace} missing: {sddl}");
        }
        // Append only on disk: a FILE_WRITE_DATA open is denied.
        let write = std::fs::OpenOptions::new().write(true).open(&path);
        assert_eq!(write.map(|_| ()).unwrap_err().raw_os_error(), Some(5));
    }

    #[test]
    fn chain_file_resume_refuses_foreign_shape() {
        let sink = tempdir().unwrap();

        // Inherited DACL (plain write).
        let inherited = "test-session-inherited";
        std::fs::write(sink.path().join(format!("{inherited}.jsonl")), b"").unwrap();
        let err = ReceiptWriter::new(inherited.to_string(), sink.path()).unwrap_err();
        assert!(
            err.to_string()
                .contains("not the protected chain-file shape"),
            "{err}"
        );

        // Protected, but with an extra allow ACE.
        let extra = "test-session-extra-ace";
        let user = nono::current_user_sid_string().unwrap();
        let mut entries = chain_file_entries(&user);
        entries.push(ProtectedAce {
            sid: "S-1-1-0".to_string(),
            mask: FILE_GENERIC_READ,
            inherit: false,
        });
        drop(
            nono::create_file_with_protected_dacl(
                &sink.path().join(format!("{extra}.jsonl")),
                &entries,
                CHAIN_FILE_APPEND_ACCESS,
            )
            .unwrap(),
        );
        let err = ReceiptWriter::new(extra.to_string(), sink.path()).unwrap_err();
        assert!(
            err.to_string()
                .contains("not the protected chain-file shape"),
            "{err}"
        );

        // Positive control: the exact shape resumes.
        let good = "test-session-good-shape";
        drop(
            nono::create_file_with_protected_dacl(
                &sink.path().join(format!("{good}.jsonl")),
                &chain_file_entries(&user),
                CHAIN_FILE_APPEND_ACCESS,
            )
            .unwrap(),
        );
        ReceiptWriter::new(good.to_string(), sink.path()).expect("the exact shape resumes");
    }

    #[test]
    fn sink_sid_guard_no_write_without_ace() {
        // Hardened: no revoke attempt (a write would be denied there and warn).
        let parent = tempdir().unwrap();
        let (sink, _seam) = auto_created_sink(parent.path());
        assert!(
            nono::revoke_sid_on_path(&sink, TEST_SESSION_SID).is_err(),
            "precondition: a revoke write on the hardened sink is denied, so any attempt logs"
        );
        let before = descriptor_snapshot(&sink);
        let logs = capture_logs(|| {
            drop(SinkSidGuard::new(
                sink.clone(),
                TEST_SESSION_SID.to_string(),
            ));
        });
        assert!(logs.is_empty(), "nothing logged: {logs}");
        assert_eq!(descriptor_snapshot(&sink), before);

        // Legacy with the ACE applied: drop removes it.
        let legacy = tempdir().unwrap();
        ensure_sink_guarded(legacy.path(), Some(TEST_SESSION_SID), None).unwrap();
        assert!(dacl_contains_deny_ace_for_sid(
            legacy.path(),
            TEST_SESSION_SID
        ));
        drop(SinkSidGuard::new(
            legacy.path().to_path_buf(),
            TEST_SESSION_SID.to_string(),
        ));
        assert!(!dacl_contains_deny_ace_for_sid(
            legacy.path(),
            TEST_SESSION_SID
        ));
    }

    /// The 8.3 short spelling of the existing path `p` (GetShortPathNameW),
    /// or `None` when the volume has no short name for any component.
    fn short_spelling(p: &Path) -> Option<PathBuf> {
        use std::os::windows::ffi::OsStringExt;
        use windows_sys::Win32::Storage::FileSystem::GetShortPathNameW;
        let wide: Vec<u16> = p.as_os_str().encode_wide().chain(Some(0)).collect();
        let mut buf = vec![0u16; 1024];
        // SAFETY: `wide` is a nul-terminated UTF-16 buffer and `buf` is a
        // writable buffer of exactly 1024 u16s.
        let written = unsafe { GetShortPathNameW(wide.as_ptr(), buf.as_mut_ptr(), 1024) };
        let written = usize::try_from(written).unwrap();
        if written == 0 || written >= buf.len() {
            return None;
        }
        buf.truncate(written);
        let short = PathBuf::from(std::ffi::OsString::from_wide(&buf));
        (short.as_os_str() != p.as_os_str()).then_some(short)
    }

    /// R5-B-WR-05: whatever spelling of the real ProgramData passes
    /// validation (a different case, the verbatim `\\?\` form, the 8.3 form
    /// when the volume has one), what is returned is exactly the known
    /// folder, never the environment text. A %TEMP% junction to ProgramData
    /// never reaches the return: validation refuses it (the junction itself is
    /// user-owned). Uses the `resolve_sink_base_from` seam, so the process
    /// environment is not mutated; nothing is written outside the scratch
    /// tree.
    #[test]
    fn resolve_sink_base_returns_known_folder() {
        let known = nono::known_folder_program_data().unwrap();
        let known_text = known.to_str().unwrap().to_string();
        let mut spellings = vec![known_text.to_lowercase(), format!(r"\\?\{known_text}")];
        match short_spelling(&known) {
            Some(short) => spellings.push(short.to_str().unwrap().to_string()),
            None => println!("resolve_sink_base_returns_known_folder: no 8.3 spelling"),
        }
        for spelling in &spellings {
            assert_ne!(spelling, &known_text, "precondition: a different spelling");
            let got = resolve_sink_base_from(Some(spelling.clone()))
                .unwrap_or_else(|e| panic!("{spelling} names the real root: {e}"));
            assert_eq!(
                got.as_os_str(),
                known.as_os_str(),
                "the known folder is returned for {spelling}, not the environment text"
            );
        }

        let scratch = tempdir().unwrap();
        let root = long_form(scratch.path());
        let link = root.join("programdata-link");
        mklink_junction(&link, &known);
        let via_junction = resolve_sink_base_from(Some(link.to_str().unwrap().to_string()));
        // Remove the junction (the link only) before any assertion.
        std::fs::remove_dir(&link).unwrap();
        assert!(via_junction.is_err(), "{via_junction:?}");

        // The real environment resolves to the known folder too.
        let _serial = test_sink_root::serial();
        let real = resolve_sink_base().unwrap();
        assert_eq!(real.as_os_str(), known.as_os_str());
    }

    /// Orchestrator addendum to plan 57 (class: path spelling): an 8.3
    /// spelling of a scratch tree fails the no-follow walk by itself, but the
    /// verdict, the guard and the writer convert it to long form first, so a
    /// short %TEMP% (a CI runner's `C:\Users\RUNNER~1`) still classifies. The
    /// trusted-chain seam keeps its root in long form too.
    #[test]
    fn sink_verdict_accepts_8dot3_spelling() {
        let scratch = tempdir().unwrap();
        let root = long_form(scratch.path());
        let long_parent = root.join("longdirectoryname-sink-probe");
        let sink = long_parent.join(RECEIPT_SINK_DIRNAME);
        let seam_root = root.join("longdirectoryname-seam-root");
        std::fs::create_dir(&seam_root).unwrap();
        // Scratch sink under %TEMP% has user-owned ancestors; the chain rule
        // is covered by sink_verdict_untrusted_ancestor_is_legacy.
        let seam = trusted_chain(&root);
        ensure_sink_guarded(&sink, None, None).unwrap();
        let Some(short_parent) = short_spelling(&long_parent) else {
            println!("sink_verdict_accepts_8dot3_spelling: SKIPPED (no 8.3 names on this volume)");
            return;
        };
        println!(
            "sink_verdict_accepts_8dot3_spelling: RAN (short spelling {})",
            short_parent.display()
        );
        let through_short = short_parent.join(RECEIPT_SINK_DIRNAME);
        assert!(
            walk_ancestors_no_follow(&through_short).is_err(),
            "precondition: the walk alone fails closed on the 8.3 spelling"
        );
        let restored = nono::long_path_name(&through_short).unwrap();
        assert!(
            same_path_by_component(&restored, &sink),
            "{restored:?} vs {sink:?}"
        );
        assert_eq!(sink_verdict(&through_short).unwrap(), SinkVerdict::HARDENED);
        ensure_sink_guarded(&through_short, None, None).unwrap();
        drop(ReceiptWriter::new("short-spelling".to_string(), &through_short).unwrap());
        drop(seam);

        // The seam root given in its 8.3 spelling is kept in long form.
        let short_seam = short_spelling(&seam_root).expect("same volume, same 8.3 setting");
        let _seam = trusted_chain(&short_seam);
        let current = test_sink_root::current().unwrap();
        assert!(
            same_path_by_component(&current, &seam_root),
            "{current:?} vs {seam_root:?}"
        );
    }

    // ── Phase 126.1 plan 57: holds across writes, race, legacy signal,
    //    broad-grant refusal ──

    /// While a `ReceiptWriter` lives, the sink and its parent cannot be
    /// renamed; after it drops, both can.
    #[test]
    fn writer_holds_sink_and_parent() {
        let scratch = tempdir().unwrap();
        let root = long_form(scratch.path());
        let parent = root.join("parent");
        let sink = parent.join(RECEIPT_SINK_DIRNAME);
        std::fs::create_dir_all(&sink).unwrap();
        let sink_moved = parent.join("receipts-moved");
        let parent_moved = root.join("parent-moved");

        let writer = ReceiptWriter::new("writer-holds".to_string(), &sink).unwrap();
        assert!(
            std::fs::rename(&sink, &sink_moved).is_err(),
            "the sink cannot be renamed while the writer holds it"
        );
        assert!(
            std::fs::rename(&parent, &parent_moved).is_err(),
            "the sink's parent cannot be renamed while the writer holds it"
        );
        writer
            .write_receipt(&sample_receipt("writer-holds", SessionOutcome::Ran))
            .unwrap();
        drop(writer);

        // Plan 126.1-69 (orchestrator addendum B): AFTER the drop, a rename
        // may still be denied for a moment by another process that briefly
        // opened the fresh directory (an endpoint scanner, seen once under
        // full-suite load). Only these post-drop renames are retried, a
        // bounded 5 attempts over at most ~400 ms of sleeps, and only on
        // ERROR_ACCESS_DENIED; the while-held denials above stay strict.
        fn rename_after_release(from: &Path, to: &Path) -> std::io::Result<()> {
            const ATTEMPTS: u32 = 5;
            const PAUSE: std::time::Duration = std::time::Duration::from_millis(100);
            let mut attempt = 1;
            loop {
                match std::fs::rename(from, to) {
                    Err(e)
                        if e.kind() == std::io::ErrorKind::PermissionDenied
                            && attempt < ATTEMPTS =>
                    {
                        attempt += 1;
                        std::thread::sleep(PAUSE);
                    }
                    other => return other,
                }
            }
        }
        rename_after_release(&sink, &sink_moved).expect("the sink is released on drop");
        rename_after_release(&sink_moved, &sink).unwrap();
        rename_after_release(&parent, &parent_moved).expect("the parent is released on drop");
    }

    /// A junction at the sink path is refused by the guard before any write:
    /// the junction target's SDDL and labels are unchanged.
    #[test]
    fn guard_refuses_junction_without_writing() {
        let scratch = tempdir().unwrap();
        let root = long_form(scratch.path());
        // A plain (Legacy) directory: a guard that followed the junction would
        // write a DENY ACE and a label on it.
        let target = root.join("target");
        std::fs::create_dir(&target).unwrap();
        let before = sink_descriptor_and_labels(&target);
        let link = root.join("sink-link");
        mklink_junction(&link, &target);

        let err = ensure_sink_guarded(&link, Some(TEST_SESSION_SID), None).unwrap_err();
        assert!(err.to_string().contains("reparse point"), "{err}");
        let err = ReceiptWriter::new("through-junction".to_string(), &link).unwrap_err();
        assert!(err.to_string().contains("reparse point"), "{err}");
        assert_eq!(
            sink_descriptor_and_labels(&target),
            before,
            "the target's SDDL and labels are unchanged"
        );
        assert!(!dacl_contains_deny_ace_for_sid(&target, TEST_SESSION_SID));
        assert!(
            std::fs::read_dir(&target).unwrap().next().is_none(),
            "nothing was created through the junction"
        );
        std::fs::remove_dir(&link).unwrap();
    }

    /// R5-B-WR-04 / plan checker warning 5: a Legacy sink warns ONCE per sink
    /// path per process, names the sink and the reason, and never any
    /// contents. Reset under the serial lock, so test order does not matter.
    #[test]
    fn legacy_sink_warns_once_per_path() {
        let _serial = LEGACY_WARNING_SERIAL
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        reset_legacy_sink_warnings();
        let a = tempdir().unwrap();
        let b = tempdir().unwrap();
        let (a_path, b_path) = (long_form(a.path()), long_form(b.path()));
        std::fs::write(a_path.join("planted.jsonl"), b"PLANTED-CONTENT-7f3a").unwrap();

        let logs = capture_logs(|| {
            ensure_sink_guarded(&a_path, None, None).unwrap();
            ensure_sink_guarded(&a_path, None, None).unwrap();
            ensure_sink_guarded(&b_path, None, None).unwrap();
        });
        let lines: Vec<&str> = logs
            .lines()
            .filter(|l| l.contains("legacy (pre-hardening) shape"))
            .collect();
        assert_eq!(lines.len(), 2, "one line per sink path: {logs}");
        assert!(lines[0].contains(&a_path.display().to_string()), "{logs}");
        assert!(lines[1].contains(&b_path.display().to_string()), "{logs}");
        let reason = LegacyReason::Descriptor.to_string();
        assert!(lines.iter().all(|l| l.contains(&reason)), "{logs}");
        assert!(lines.iter().all(|l| l.contains("nono_security")), "{logs}");
        assert!(!logs.contains("PLANTED-CONTENT"), "no contents: {logs}");
    }

    /// Plan checker blocker 3: the broad-grant rule is data. Every `broad`
    /// row gives its expected answer; each broad principal has a `true` row.
    #[test]
    fn broad_grant_rows() {
        let rows = rule_table::broad_rows();
        assert!(
            rows.len() >= 10,
            "at least 10 broad rows, got {}",
            rows.len()
        );
        let failures: Vec<String> = rows
            .iter()
            .filter(|(_, want, sddl, _)| broad_principal_can_reacl_or_delete(sddl) != *want)
            .map(|(line, want, _, note)| format!("line {line} ({note}): want {want}"))
            .collect();
        assert!(failures.is_empty(), "{}", failures.join("\n"));
        for alias in ["WD", "AU", "BU", "IU"] {
            for rights in ["WD", "GA"] {
                let ace = format!("(A;;{rights};;;{alias})");
                assert!(
                    rows.iter()
                        .any(|(_, want, sddl, _)| *want && sddl.contains(&ace)),
                    "no true row for {ace}"
                );
            }
        }
        assert!(rows.iter().any(|(_, want, _, _)| !*want));
    }

    /// A user-owned scratch sink given `Users:(OI)(CI)(M,WDAC,WO)` (icacls,
    /// non-elevated) is refused by the guard and the writer, naming the broad
    /// grant, with SDDL and labels unchanged and no chain file created.
    #[test]
    fn broad_grant_sink_refused() {
        let scratch = tempdir().unwrap();
        let root = long_form(scratch.path());
        let sink = root.join(RECEIPT_SINK_DIRNAME);
        std::fs::create_dir(&sink).unwrap();
        let status = std::process::Command::new("icacls")
            .arg(&sink)
            .args(["/grant", "*S-1-5-32-545:(OI)(CI)(M,WDAC,WO)", "/Q"])
            .stdout(std::process::Stdio::null())
            .status()
            .unwrap();
        assert!(status.success(), "icacls must add the broad grant");
        let before = sink_descriptor_and_labels(&sink);
        assert!(
            broad_principal_can_reacl_or_delete(&before.0),
            "precondition: the broad grant is on disk: {}",
            before.0
        );

        let err = ensure_sink_guarded(&sink, Some(TEST_SESSION_SID), None).unwrap_err();
        assert!(err.to_string().contains("broad grant"), "{err}");
        let err = ReceiptWriter::new("broad-grant".to_string(), &sink).unwrap_err();
        assert!(err.to_string().contains("broad grant"), "{err}");
        assert_eq!(
            sink_descriptor_and_labels(&sink),
            before,
            "SDDL before = after"
        );
        assert!(
            std::fs::read_dir(&sink).unwrap().next().is_none(),
            "no chain file was created"
        );
    }

    /// Plan 126.1-73 fixture: `<scratch>\anc` (user-created), optionally given
    /// an explicit `Everyone:(DE)` ACE (icacls, non-elevated: the owner's
    /// WRITE_DAC), and the sink `<scratch>\anc\receipts` created in the
    /// hardened shape under it (`hardened` false: a plain directory). The
    /// sink's own descriptor never carries a broad grant.
    fn broad_ancestor_tree(grant: bool, hardened: bool) -> (TempDir, PathBuf, PathBuf) {
        let scratch = tempdir().unwrap();
        let root = long_form(scratch.path());
        let anc = root.join("anc");
        std::fs::create_dir(&anc).unwrap();
        if grant {
            let status = std::process::Command::new("icacls")
                .arg(&anc)
                .args(["/grant", "*S-1-1-0:(DE)", "/Q"])
                .stdout(std::process::Stdio::null())
                .status()
                .unwrap();
            assert!(status.success(), "icacls must add Everyone:(DE)");
        }
        let sink = anc.join(RECEIPT_SINK_DIRNAME);
        if hardened {
            create_dir_with_protected_dacl(&sink, &hardened_sink_entries()).unwrap();
        } else {
            std::fs::create_dir(&sink).unwrap();
        }
        assert_eq!(
            broad_principal_can_reacl_or_delete(&sink_descriptor_and_labels(&anc).0),
            grant,
            "precondition: the ancestor's broad grant is on disk exactly when asked"
        );
        assert!(
            !broad_principal_can_reacl_or_delete(&sink_descriptor_and_labels(&sink).0),
            "precondition: the sink itself carries no broad grant"
        );
        (scratch, anc, sink)
    }

    /// Plan 126.1-73 (R6-B-IN-02): a hardened sink under a user-created
    /// ancestor that grants Everyone DELETE is Legacy(UntrustedAncestor) and
    /// is refused by the guard and the writer, naming that ancestor, with the
    /// BroadGrant first sentence, and with nothing written: the sink's owner,
    /// DACL and label ACEs are unchanged and no chain file is created.
    #[test]
    fn broad_grant_ancestor_refused() {
        let (_scratch, anc, sink) = broad_ancestor_tree(true, true);
        let before = sink_descriptor_and_labels(&sink);

        let err = ensure_sink_guarded(&sink, None, None).unwrap_err();
        let text = err.to_string();
        let shown = anc.display().to_string();
        assert!(
            text.contains(&format!(", {shown}, {BROAD_GRANT_ANCESTOR_REFUSAL}.")),
            "the refusal names the ancestor: {text}"
        );
        assert!(
            text.lines()
                .next()
                .unwrap()
                .contains(phrase_of(SinkHintCause::BroadGrant)),
            "the BroadGrant first sentence: {text}"
        );
        assert!(
            !text.contains(BROAD_GRANT_ABOVE_PARENT_NOTE),
            "the ancestor is the sink's parent: no above-the-parent note: {text}"
        );
        let err = ReceiptWriter::new("broad-grant-ancestor".to_string(), &sink).unwrap_err();
        assert!(
            err.to_string()
                .contains(&format!(", {shown}, {BROAD_GRANT_ANCESTOR_REFUSAL}.")),
            "the writer refuses too: {err}"
        );
        let after = sink_descriptor_and_labels(&sink);
        assert_eq!(after, before, "owner+DACL SDDL and label ACEs unchanged");
        assert!(after.1.is_empty(), "no label was written: {:?}", after.1);
        assert!(
            !after.0.contains("(D;"),
            "no DENY ACE was written: {}",
            after.0
        );
        assert!(
            std::fs::read_dir(&sink).unwrap().next().is_none(),
            "no chain file was created"
        );
    }

    /// Plan 126.1-73 positive control: the same tree WITHOUT the Everyone
    /// ACE is still Legacy(UntrustedAncestor) (the user owns `anc`), but the
    /// broad rule does not fire: no broad ancestor, and any error is not the
    /// BroadGrant one.
    #[test]
    fn broad_grant_ancestor_control() {
        let (_scratch, anc, sink) = broad_ancestor_tree(false, true);
        let held = held_sink_verdict(&sink).unwrap();
        // The first user-owned ancestor, top-down, is the profile directory
        // above %TEMP%, not `anc`.
        assert!(
            matches!(
                held.verdict.reason,
                LegacyReason::UntrustedAncestor(ref first) if anc.starts_with(first)
            ),
            "a user-owned ancestor makes the sink Legacy: {:?}",
            held.verdict
        );
        assert_eq!(held.broad_ancestor, None, "no broad ancestor");
        assert!(refuse_broad_grant(&held).is_ok());
        drop(held);
        if let Err(err) = ensure_sink_guarded(&sink, None, None) {
            let text = err.to_string();
            assert!(
                !text.contains(phrase_of(SinkHintCause::BroadGrant))
                    && !text.contains("broad grant"),
                "not the BroadGrant refusal: {text}"
            );
        }
    }

    /// Plan 126.1-73: the broad-grant rule over the ancestors is a separate
    /// rule, so the test-only trusted-chain seam (which skips the Ancestor
    /// rule) does not skip it: a Legacy(Descriptor) plain-directory sink under
    /// the broad ancestor is refused, naming the ancestor.
    #[test]
    fn broad_grant_ancestor_refused_under_seam() {
        let (scratch, anc, sink) = broad_ancestor_tree(true, false);
        let _seam = trusted_chain(&long_form(scratch.path()));
        let held = held_sink_verdict(&sink).unwrap();
        assert_eq!(
            held.verdict,
            SinkVerdict::legacy(LegacyReason::Descriptor),
            "the seam skipped the Ancestor rule; the leaf reason stands"
        );
        assert_eq!(held.broad_ancestor.as_deref(), Some(anc.as_path()));
        drop(held);
        let before = sink_descriptor_and_labels(&sink);
        let err = ensure_sink_guarded(&sink, None, None).unwrap_err();
        assert!(
            err.to_string().contains(&format!(", {}, ", anc.display())),
            "{err}"
        );
        assert_eq!(sink_descriptor_and_labels(&sink), before, "nothing written");
    }

    /// Plan 126.1-73: the BroadGrant cause's two first-sentence forms. The
    /// sink's own grant names no ancestor; an ancestor that is the sink's
    /// parent is named with no note; one above the parent is named and
    /// followed by the above-the-parent note on the next line. All three
    /// carry the same lead phrase and the whole setup block.
    #[test]
    fn broad_grant_ancestor_hint_forms() {
        let sink = PathBuf::from(r"C:\ProgramData\nono\receipts");
        let commands = sink_setup_commands(&sink).unwrap();
        let own = broad_grant_error(&sink, None).to_string();
        let parent = broad_grant_error(&sink, Some(Path::new(r"C:\ProgramData\nono"))).to_string();
        let above = broad_grant_error(&sink, Some(Path::new(r"C:\ProgramData"))).to_string();
        for text in [&own, &parent, &above] {
            assert!(
                text.lines()
                    .next()
                    .unwrap()
                    .contains(phrase_of(SinkHintCause::BroadGrant)),
                "{text}"
            );
            let lines: Vec<&str> = text.lines().collect();
            for command in &commands {
                assert!(lines.contains(&command.as_str()), "{command}: {text}");
            }
        }
        assert!(!own.contains("An ancestor of"), "{own}");
        assert!(
            parent.lines().next().unwrap().contains(
                r"An ancestor of the receipt sink C:\ProgramData\nono\receipts, C:\ProgramData\nono, "
            ),
            "{parent}"
        );
        assert!(!parent.contains(BROAD_GRANT_ABOVE_PARENT_NOTE), "{parent}");
        assert_eq!(
            above.lines().nth(1),
            Some(format!(r"C:\ProgramData{BROAD_GRANT_ABOVE_PARENT_NOTE}").as_str()),
            "{above}"
        );
        // The verbatim spelling of the parent is still the parent.
        let verbatim =
            broad_grant_error(&sink, Some(Path::new(r"\\?\C:\ProgramData\nono"))).to_string();
        assert!(
            !verbatim.contains(BROAD_GRANT_ABOVE_PARENT_NOTE),
            "{verbatim}"
        );
    }

    /// R5-B-IN-04: a Legacy directory planted between the sink's NotFound
    /// and its create is classified with the full verdict (and its reason),
    /// not adopted as the hardened create.
    #[test]
    fn race_classified_not_adopted() {
        let scratch = tempdir().unwrap();
        let root = long_form(scratch.path());
        let sink = root.join("nono").join(RECEIPT_SINK_DIRNAME);
        sink_race_hook::set(|dir: &Path| std::fs::create_dir(dir).unwrap());
        let logs = capture_logs(|| ensure_sink_guarded(&sink, None, None).unwrap());
        assert!(
            logs.contains(&sink.display().to_string())
                && logs.contains(&LegacyReason::Descriptor.to_string()),
            "classified Legacy with its reason: {logs}"
        );
        let (sddl, label) = descriptor_snapshot(&sink);
        assert!(
            !sddl[sddl.find("D:").unwrap()..].starts_with("D:P"),
            "not the hardened create: {sddl}"
        );
        assert!(label.is_some(), "the Legacy guard ran on the planted dir");
    }

    /// Plan 126.1-74 (R6-B-IN-04): a junction at the sink's parent
    /// (`<scratch>\nono` -> `<scratch>\elsewhere`) is refused before the
    /// sink is created, naming a reparse point, and nothing is created at
    /// the junction's target.
    #[test]
    fn create_missing_sink_refuses_parent_junction() {
        let scratch = tempdir().unwrap();
        let root = long_form(scratch.path());
        let elsewhere = root.join("elsewhere");
        std::fs::create_dir(&elsewhere).unwrap();
        let link = root.join("nono");
        mklink_junction(&link, &elsewhere);
        let sink = link.join(RECEIPT_SINK_DIRNAME);

        let err = create_missing_sink(&sink).unwrap_err();
        let text = err.to_string();
        assert!(matches!(err, NonoError::Snapshot(_)), "{err:?}");
        assert!(
            text.contains("the sink's parent is a link or resolves elsewhere")
                && text.contains("reparse point"),
            "{text}"
        );
        assert!(
            text.lines()
                .next()
                .unwrap()
                .contains(&SinkHintCause::CreateFailed.first_sentence(&sink.display().to_string())),
            "the CreateFailed hint: {text}"
        );
        assert!(
            !elsewhere.join(RECEIPT_SINK_DIRNAME).exists(),
            "no sink was created through the junction"
        );
        // The guard refuses the same way and creates nothing.
        assert!(ensure_sink_guarded(&sink, None, None).is_err());
        assert!(!elsewhere.join(RECEIPT_SINK_DIRNAME).exists());
    }

    /// Plan 126.1-74: a junction ABOVE the parent makes the parent's final
    /// path differ from its long form, so the sink is not created through
    /// it either (`create_dir_all` may already have created the parent
    /// through the link; the check refuses before the sink).
    #[test]
    fn create_missing_sink_refuses_junction_above_parent() {
        let scratch = tempdir().unwrap();
        let root = long_form(scratch.path());
        let real = root.join("real");
        std::fs::create_dir(&real).unwrap();
        let link = root.join("link");
        mklink_junction(&link, &real);
        let sink = link.join("nono").join(RECEIPT_SINK_DIRNAME);

        let text = create_missing_sink(&sink).unwrap_err().to_string();
        assert!(
            text.contains("the sink's parent is a link or resolves elsewhere")
                && text.contains("opens as"),
            "{text}"
        );
        assert!(
            !real.join("nono").join(RECEIPT_SINK_DIRNAME).exists(),
            "no sink was created through the junction"
        );
    }

    /// Plan 126.1-74 positive control: with `<scratch>\nono` a real
    /// directory (here created by `create_dir_all`), the sink is created in
    /// the hardened shape.
    #[test]
    fn create_missing_sink_parent_control() {
        let scratch = tempdir().unwrap();
        let root = long_form(scratch.path());
        let sink = root.join("nono").join(RECEIPT_SINK_DIRNAME);
        create_missing_sink(&sink).unwrap();
        assert!(sink.is_dir());
        let sddl = descriptor_snapshot(&sink).0;
        assert!(
            sddl[sddl.find("D:").unwrap()..].starts_with("D:P"),
            "{sddl}"
        );
        // An existing real parent is also accepted.
        let sink2 = root.join("nono").join("receipts2");
        create_missing_sink(&sink2).unwrap();
        assert!(sink2.is_dir());
    }

    #[test]
    fn sink_hint_is_sink_specific() {
        let sink = PathBuf::from(r"C:\ProgramData\nono\receipts");
        let core_hint = "grant S-1-5-21-1:(OI)(CI)F on the path, or run nono from a working \
                         directory under your user profile (USERPROFILE)"
            .to_string();
        let forbidden = [
            "S-1-5-21-",
            "FullControl",
            "user profile",
            "USERPROFILE",
            "working directory",
        ];
        let commands = sink_setup_commands(&sink).unwrap();
        for original in [
            NonoError::LabelApplyFailed {
                path: sink.clone(),
                hresult: 5,
                hint: core_hint.clone(),
            },
            NonoError::DaclApplyFailed {
                path: sink.clone(),
                hresult: 1307,
                hint: core_hint.clone(),
            },
        ] {
            let label = |e: &NonoError| match e {
                NonoError::LabelApplyFailed { .. } => "label",
                NonoError::DaclApplyFailed { .. } => "dacl",
                _ => "other",
            };
            let want_variant = label(&original);
            let (want_path, want_code) = match &original {
                NonoError::LabelApplyFailed { path, hresult, .. }
                | NonoError::DaclApplyFailed { path, hresult, .. } => (path.clone(), *hresult),
                _ => unreachable!(),
            };
            let wrapped = sink_error_hint(original, &sink, SinkHintCause::LegacyGuardFailed);
            assert_eq!(label(&wrapped), want_variant, "same variant");
            let (path, hresult, hint) = match &wrapped {
                NonoError::LabelApplyFailed {
                    path,
                    hresult,
                    hint,
                }
                | NonoError::DaclApplyFailed {
                    path,
                    hresult,
                    hint,
                } => (path, *hresult, hint),
                _ => unreachable!(),
            };
            assert_eq!(path, &want_path);
            assert_eq!(hresult, want_code);
            assert!(hint.contains(&sink.display().to_string()), "{hint}");
            assert!(
                hint.contains("6.4") && hint.contains("Receipt sink"),
                "{hint}"
            );
            assert!(hint.contains("not in the hardened shape"), "{hint}");
            for command in &commands {
                assert!(hint.contains(command.as_str()), "{command} missing: {hint}");
            }
            for bad in forbidden {
                assert!(!hint.contains(bad), "{bad:?} in {hint}");
            }
            // Plan 126.1-58: the parent lines grant SYSTEM and Administrators
            // `(OI)(CI)F`; no other principal (never a per-user SID) gets it.
            for (at, _) in hint.match_indices(":(OI)(CI)F") {
                let before = &hint[..at];
                assert!(
                    before.ends_with("*S-1-5-18") || before.ends_with("*S-1-5-32-544"),
                    "a full-control grant to another principal: {hint}"
                );
            }
        }
        // Any other error passes through unchanged.
        let other = sink_error_hint(
            NonoError::Snapshot("x".to_string()),
            &sink,
            SinkHintCause::LegacyGuardFailed,
        );
        assert!(matches!(other, NonoError::Snapshot(ref m) if m == "x"));
    }

    /// The five causes and their distinguishing phrases (plan 126.1-58;
    /// LegacyUnguarded, plan 126.1-75).
    const CAUSE_PHRASES: [(SinkHintCause, &str); 5] = [
        (SinkHintCause::CreateFailed, "could not be created"),
        (SinkHintCause::DescriptorUnreadable, "could not be read"),
        (
            SinkHintCause::LegacyGuardFailed,
            "is not in the hardened shape, and this account cannot guard it",
        ),
        (
            SinkHintCause::BroadGrant,
            "any local user can re-ACL or delete records on this sink",
        ),
        (
            SinkHintCause::LegacyUnguarded,
            "receipts are still written to it",
        ),
    ];

    fn phrase_of(cause: SinkHintCause) -> &'static str {
        CAUSE_PHRASES
            .iter()
            .find(|(c, _)| *c == cause)
            .map(|(_, p)| *p)
            .unwrap()
    }

    /// The command lines of a rendered text: strictly between the header and
    /// the line that starts with the terminator.
    fn command_lines(text: &str) -> Vec<&str> {
        let lines: Vec<&str> = text.lines().collect();
        let header = lines
            .iter()
            .position(|l| *l == REMEDY_HEADER)
            .unwrap_or_else(|| panic!("no header line in {text}"));
        let end = lines
            .iter()
            .position(|l| l.starts_with(REMEDY_TERMINATOR))
            .unwrap_or_else(|| panic!("no terminator line in {text}"));
        assert!(
            end > header + 1,
            "no command between header and terminator: {text}"
        );
        lines[header + 1..end].to_vec()
    }

    /// The RequireReceipts wrapping of a sink error, in the exact form
    /// `exec_strategy_windows/launch.rs::record_receipt_write_outcome`
    /// builds it.
    fn require_receipts_wrapped(cause: &NonoError) -> NonoError {
        NonoError::LayerAttestationFailed {
            layer: "EnforcementReceiptEmitter".to_string(),
            reason: format!("receipt sink write failed under require_receipts policy: {cause}"),
        }
    }

    /// Plan 126.1-58: four distinct first sentences; each rendered error
    /// carries its own cause and no other; none suggests a per-user grant or
    /// the user profile; every error carries the whole setup block.
    #[test]
    fn sink_hint_cause_specific() {
        let sink = PathBuf::from(r"C:\ProgramData\nono\receipts");
        let forbidden = [
            "S-1-5-21-",
            "FullControl",
            "user profile",
            "USERPROFILE",
            "working directory",
        ];
        let mut firsts = std::collections::BTreeSet::new();
        for (cause, phrase) in CAUSE_PHRASES {
            let hint = sink_hint_text(&sink, cause);
            let first = hint.lines().next().unwrap();
            assert!(first.contains(phrase), "{cause:?}: {first}");
            for (other, other_phrase) in CAUSE_PHRASES {
                if other != cause {
                    assert!(
                        !first.contains(other_phrase),
                        "{cause:?} says {other:?}: {first}"
                    );
                }
            }
            assert!(
                firsts.insert(first.to_string()),
                "{cause:?}: first sentence repeated"
            );
        }
        let commands = sink_setup_commands(&sink).unwrap();
        let errors = sink_cause_errors(&sink);
        assert_eq!(
            errors.len(),
            9,
            "blind: one error per cause plus the Io read, the two BroadGrant ancestor forms and \
             the second LegacyUnguarded reason"
        );
        let mut seen = std::collections::BTreeSet::new();
        for (cause, err) in &errors {
            seen.insert(format!("{cause:?}"));
            let text = err.to_string();
            let first = text.lines().next().unwrap();
            assert!(
                first.contains(phrase_of(*cause)),
                "{cause:?}: the first line does not name the cause: {text}"
            );
            for (other, other_phrase) in CAUSE_PHRASES {
                if other != *cause {
                    assert!(
                        !text.contains(other_phrase),
                        "{cause:?} says {other:?}: {text}"
                    );
                }
            }
            assert!(text.contains(&sink.display().to_string()), "{text}");
            let lines: Vec<&str> = text.lines().collect();
            for command in &commands {
                assert!(
                    lines.contains(&command.as_str()),
                    "{cause:?}: {command} missing: {text}"
                );
            }
            for bad in forbidden {
                assert!(!text.contains(bad), "{cause:?}: {bad:?} in {text}");
            }
            if *cause == SinkHintCause::DescriptorUnreadable {
                assert!(
                    !text.contains("Failed to apply"),
                    "a read failure is reported as apply: {text}"
                );
            }
        }
        assert_eq!(seen.len(), 5, "every cause rendered: {seen:?}");
    }

    /// Plan 126.1-58 (R5-B-IN-03, R5-C-IN-12, deferred 53 #10): for every
    /// cause, bare and RequireReceipts-wrapped, the last line of the
    /// rendered error is the terminator (plus ` (HRESULT: 0x..)` for the
    /// label/DACL variants), and no command line contains `HRESULT`.
    #[test]
    fn sink_hint_ends_with_prose() {
        let sink = PathBuf::from(r"C:\ProgramData\nono\receipts");
        for (cause, err) in sink_cause_errors(&sink) {
            let suffix = match &err {
                NonoError::LabelApplyFailed { hresult, .. }
                | NonoError::DaclApplyFailed { hresult, .. } => {
                    format!(" (HRESULT: 0x{hresult:08X})")
                }
                NonoError::Snapshot(_) => String::new(),
                other => panic!("{cause:?}: unexpected variant {other:?}"),
            };
            let want_last = format!("{REMEDY_TERMINATOR}{suffix}");
            for (form, text) in [
                ("bare", err.to_string()),
                ("wrapped", require_receipts_wrapped(&err).to_string()),
            ] {
                assert_eq!(
                    text.lines().last(),
                    Some(want_last.as_str()),
                    "{cause:?} {form}: the last line is not the terminator: {text}"
                );
                for line in command_lines(&text) {
                    assert!(
                        !line.contains("HRESULT"),
                        "{cause:?} {form}: a command line carries HRESULT: {line}"
                    );
                }
            }
        }
    }

    /// The expected block for the default sink, shared with the broker mirror
    /// test (plan 126.1-60). One command per line.
    const SINK_SETUP_BLOCK_FILE: &str = include_str!("sink_setup_block.txt");

    /// The CLI's full sink hint for each cause, shared with the broker mirror
    /// test `broker_hint_matches_cli_texts` (plan 126.1-60). Sections start
    /// with `@@ <cause> <sink>`; the body is every line up to the next one.
    const SINK_HINT_TEXTS_FILE: &str = include_str!("sink_hint_texts.txt");

    /// `@@ <cause> <sink>`; for the BroadGrant ancestor form (plan
    /// 126.1-73) `@@ BroadGrant <sink> | <ancestor>`; for LegacyUnguarded
    /// (plan 126.1-75) `@@ LegacyUnguarded <sink> | ForeignOwner` or
    /// `... | UntrustedAncestor <ancestor>`.
    type HintSection = (String, PathBuf, Option<String>, String);

    fn hint_text_sections(file: &str) -> Vec<HintSection> {
        let mut out: Vec<(String, PathBuf, Option<String>, Vec<&str>)> = Vec::new();
        for line in file.lines() {
            if let Some(header) = line.strip_prefix("@@ ") {
                let (cause, rest) = header.split_once(' ').unwrap();
                let (sink, ancestor) = match rest.split_once(" | ") {
                    Some((sink, extra)) => (sink, Some(extra.to_string())),
                    None => (rest, None),
                };
                out.push((cause.to_string(), PathBuf::from(sink), ancestor, Vec::new()));
            } else {
                out.last_mut()
                    .unwrap_or_else(|| panic!("a body line before any @@ header: {line}"))
                    .3
                    .push(line);
            }
        }
        out.into_iter()
            .map(|(cause, sink, ancestor, body)| (cause, sink, ancestor, body.join("\n")))
            .collect()
    }

    fn cause_named(name: &str) -> SinkHintCause {
        match name {
            "CreateFailed" => SinkHintCause::CreateFailed,
            "DescriptorUnreadable" => SinkHintCause::DescriptorUnreadable,
            "LegacyGuardFailed" => SinkHintCause::LegacyGuardFailed,
            "BroadGrant" => SinkHintCause::BroadGrant,
            "LegacyUnguarded" => SinkHintCause::LegacyUnguarded,
            other => panic!("unknown cause {other:?}"),
        }
    }

    /// Plan 126.1-60 (R5-B-WR-01 hint half): the committed hint texts are
    /// exactly the CLI's `sink_hint_text`, for all four causes on the default
    /// sink and for a sink whose parent is a system directory.
    #[test]
    fn sink_hint_texts_match_file() {
        let sections = hint_text_sections(SINK_HINT_TEXTS_FILE);
        assert!(sections.len() >= 9, "blind: {} sections", sections.len());
        let mut causes = std::collections::BTreeSet::new();
        let mut ancestor_forms = 0usize;
        let mut unguarded_forms = 0usize;
        for (cause, sink, extra, body) in &sections {
            causes.insert(cause.clone());
            let got = match (cause_named(cause), extra) {
                (SinkHintCause::BroadGrant, Some(ancestor)) => {
                    ancestor_forms += 1;
                    broad_ancestor_hint_text(sink, Path::new(ancestor))
                }
                (SinkHintCause::LegacyUnguarded, Some(reason)) => {
                    unguarded_forms += 1;
                    let reason = match reason.split_once(' ') {
                        None if reason == "ForeignOwner" => LegacyReason::ForeignOwner,
                        Some(("UntrustedAncestor", ancestor)) => {
                            LegacyReason::UntrustedAncestor(PathBuf::from(ancestor))
                        }
                        _ => panic!("{cause}: unknown reason {reason:?}"),
                    };
                    legacy_unguarded_hint_text(sink, &reason)
                }
                (other, Some(extra)) => panic!("{other:?} takes no `| {extra}`"),
                (other, None) => sink_hint_text(sink, other),
            };
            assert_eq!(
                &got,
                body,
                "{cause} {}: sink_hint_texts.txt differs from sink_hint_text",
                sink.display()
            );
        }
        assert_eq!(causes.len(), 5, "every cause covered: {causes:?}");
        assert_eq!(ancestor_forms, 2, "both BroadGrant ancestor forms covered");
        assert_eq!(unguarded_forms, 2, "both LegacyUnguarded reasons covered");
    }

    /// Plan 126.1-58: the CLI's block for `C:\ProgramData\nono\receipts`
    /// (plain and verbatim spellings) is exactly the committed file.
    #[test]
    fn sink_setup_block_matches_file() {
        let want: Vec<&str> = SINK_SETUP_BLOCK_FILE.lines().collect();
        assert_eq!(want.len(), 13, "blind: the file holds the 13-line block");
        // Plan 126.1-79: the parent `/reset` sits between the parent
        // `takeown` and the parent `/inheritance:r /grant:r`.
        assert_eq!(want[5], r"takeown /F 'C:\ProgramData\nono' /A");
        assert_eq!(want[6], r"icacls 'C:\ProgramData\nono' /reset");
        assert!(
            want[7].starts_with(r"icacls 'C:\ProgramData\nono' /inheritance:r /grant:r "),
            "{}",
            want[7]
        );
        for sink in [
            r"C:\ProgramData\nono\receipts",
            r"\\?\C:\ProgramData\nono\receipts",
        ] {
            let got = sink_setup_commands(Path::new(sink)).unwrap();
            assert_eq!(
                got,
                want,
                "{sink}: the rendered block differs from sink_setup_block.txt:\n{}",
                got.join("\n")
            );
        }
    }

    /// Plan 126.1-58 (R5-B-IN-05, R5-C-IN-01, R5-B-CR-01 fix 4): link checks
    /// first, then create, FREEZE (link children skipped) and the listing of
    /// skipped links, THEN the parent, THEN the four sink commands. Each
    /// line appears exactly once.
    #[test]
    fn sink_setup_block_order() {
        let sink = Path::new(r"C:\ProgramData\nono\receipts");
        let commands = sink_setup_commands(sink).unwrap();
        let parent = r"'C:\ProgramData\nono'";
        let p = r"'C:\ProgramData\nono\receipts'";
        let link_filter = "Where-Object { -not ($_.Attributes -match 'ReparsePoint') \x7d";
        type Matcher<'a> = Box<dyn Fn(&str) -> bool + 'a>;
        let steps: Vec<(&str, Matcher<'_>)> = vec![
            (
                "link-check parent",
                Box::new(|c: &str| {
                    c.starts_with(&format!("Get-Item -LiteralPath {parent} "))
                        && c.contains("ReparsePoint")
                        && c.contains("throw ")
                }),
            ),
            (
                "link-check sink",
                Box::new(|c: &str| {
                    c.starts_with(&format!("Get-Item -LiteralPath {p} "))
                        && c.contains("ReparsePoint")
                        && c.contains("throw ")
                }),
            ),
            (
                "New-Item",
                Box::new(|c: &str| {
                    c.starts_with(&format!("New-Item -ItemType Directory -Force -Path {p}"))
                }),
            ),
            (
                "freeze",
                Box::new(|c: &str| {
                    c.starts_with(&format!("Get-ChildItem -LiteralPath {p} "))
                        && c.contains("/inheritance:d")
                        && c.contains(link_filter)
                }),
            ),
            (
                "skipped-link listing",
                Box::new(|c: &str| {
                    c.starts_with(&format!("Get-ChildItem -LiteralPath {p} "))
                        && c.contains("Where-Object { $_.Attributes -match 'ReparsePoint' \x7d")
                        && c.contains("skipped link")
                        && !c.contains("icacls")
                }),
            ),
            (
                "parent takeown",
                Box::new(|c: &str| c == format!("takeown /F {parent} /A")),
            ),
            (
                "parent reset",
                Box::new(|c: &str| c == format!("icacls {parent} /reset")),
            ),
            (
                "parent icacls",
                Box::new(|c: &str| {
                    c.starts_with(&format!("icacls {parent} /inheritance:r /grant:r "))
                }),
            ),
            (
                "parent create grant",
                Box::new(|c: &str| {
                    c == format!(
                        "icacls {parent} /grant \"*S-1-5-32-545:{ANCESTOR_USERS_CREATE_ICACLS}\""
                    )
                }),
            ),
            (
                "sink takeown",
                Box::new(|c: &str| c == format!("takeown /F {p} /A")),
            ),
            (
                "sink reset",
                Box::new(|c: &str| c == format!("icacls {p} /reset")),
            ),
            (
                "sink grant",
                Box::new(|c: &str| c.starts_with(&format!("icacls {p} /inheritance:r /grant:r "))),
            ),
            (
                "setintegritylevel",
                Box::new(|c: &str| c == format!("icacls {p} /setintegritylevel M")),
            ),
        ];
        assert_eq!(commands.len(), steps.len(), "{commands:#?}");
        let mut last = None;
        for (name, matches) in &steps {
            let at: Vec<usize> = commands
                .iter()
                .enumerate()
                .filter(|(_, c)| matches(c))
                .map(|(i, _)| i)
                .collect();
            assert_eq!(at.len(), 1, "{name}: want exactly one line: {commands:#?}");
            if let Some(prev) = last {
                assert!(at[0] > prev, "{name} is out of order: {commands:#?}");
            }
            last = Some(at[0]);
        }
        // The only icacls that follows children is the freeze, and it skips
        // links.
        for c in commands.iter().filter(|c| c.contains("$_.FullName /")) {
            assert!(c.contains(link_filter), "unfiltered child command: {c}");
        }
    }

    /// Plan 126.1-58: a sink whose parent is a system directory (a volume
    /// root) gets no parent lines, and a prose note says why.
    #[test]
    fn sink_setup_system_parent_omitted() {
        for sink in [r"C:\receipts", r"\\?\C:\receipts"] {
            let block = sink_setup_block(Path::new(sink)).unwrap();
            assert!(block.parent.is_empty(), "{sink}: {block:#?}");
            let commands = block.commands();
            assert_eq!(commands.len(), 8, "{sink}: {commands:#?}");
            assert!(
                !commands
                    .iter()
                    .any(|c| c.contains(r"'C:\'") || c.contains(r"'C:'")),
                "{sink}: a command names the volume root: {commands:#?}"
            );
            assert_eq!(
                commands.iter().filter(|c| c.starts_with("takeown")).count(),
                1,
                "{sink}: only the sink is re-owned"
            );
            assert!(
                block
                    .notes
                    .iter()
                    .any(|n| n.contains("system directory") && n.contains("no ownership")),
                "{sink}: {block:#?}"
            );
        }
        // A non-system parent has no such note.
        let normal = sink_setup_block(Path::new(r"C:\ProgramData\nono\receipts")).unwrap();
        assert!(!normal.notes.iter().any(|n| n.contains("system directory")));
        assert_eq!(normal.parent.len(), 4);
    }

    /// Plan 126.1-79 (R6-B-WR-04): the parent and ancestor lines run
    /// `/reset` second, after `takeown` and before `/inheritance:r
    /// /grant:r`, so an explicit ACE for any other principal is removed.
    #[test]
    fn ancestor_commands_reset_second() {
        let a = r"C:\ProgramData\nono";
        let commands = ancestor_commands(a);
        assert_eq!(commands.len(), 4, "{commands:#?}");
        assert_eq!(commands[0], format!("takeown /F '{a}' /A"));
        assert_eq!(commands[1], format!("icacls '{a}' /reset"));
        assert!(
            commands[2].starts_with(&format!("icacls '{a}' /inheritance:r /grant:r ")),
            "{commands:#?}"
        );
        assert_eq!(
            commands[3],
            format!("icacls '{a}' /grant \"*S-1-5-32-545:{ANCESTOR_USERS_CREATE_ICACLS}\"")
        );
        // The block's parent lines are exactly these.
        let block = sink_setup_block(Path::new(r"C:\ProgramData\nono\receipts")).unwrap();
        assert_eq!(block.parent, commands);
    }

    /// Plan 126.1-79 (R6-B-IN-05): the freeze and the listing filter on the
    /// ReparsePoint ATTRIBUTE (the link checks' test), never on `LinkType`,
    /// which PowerShell 5.1 also sets to `HardLink` for a hard-linked record.
    #[test]
    fn freeze_filter_by_attribute() {
        let block = sink_setup_block(Path::new(r"C:\ProgramData\nono\receipts")).unwrap();
        let freeze: Vec<&String> = block
            .preflight
            .iter()
            .filter(|c| c.contains("/inheritance:d"))
            .collect();
        let listing: Vec<&String> = block
            .preflight
            .iter()
            .filter(|c| c.contains("skipped link (not frozen)"))
            .collect();
        assert_eq!((freeze.len(), listing.len()), (1, 1), "{block:#?}");
        assert!(
            freeze[0].contains("Where-Object { -not ($_.Attributes -match 'ReparsePoint') \x7d"),
            "{}",
            freeze[0]
        );
        assert!(
            listing[0].contains("Where-Object { $_.Attributes -match 'ReparsePoint' \x7d"),
            "{}",
            listing[0]
        );
        for c in block.commands() {
            assert!(!c.contains("LinkType"), "LinkType filter: {c}");
        }
        assert!(
            block
                .notes
                .iter()
                .any(|n| n.contains("hard-linked records are frozen too")),
            "{block:#?}"
        );
    }

    /// The starting states of the parent-lines live tests (plan 126.1-79):
    /// a label, the icacls arguments that build the state on a fresh
    /// user-created directory under %TEMP%, and the SID of the explicit ACE
    /// the printed lines must remove.
    /// - a foreign explicit full-control ACE (R5-B-CR-01 attack 3, R6-B-WR-04);
    /// - broad explicit write ACEs for Everyone, Authenticated Users and
    ///   Interactive (plan 126.1-73's carry-forward);
    /// - the `legacy_real` parent with its CREATOR OWNER inherit-only ACE
    ///   (this host's real `C:\ProgramData\nono` before the migration).
    const PARENT_START_STATES: [(&str, &[&str], &str); 5] = [
        (
            "foreign Guests (OI)(CI)F",
            &["/grant", "*S-1-5-32-546:(OI)(CI)F"],
            "S-1-5-32-546",
        ),
        (
            "Everyone (OI)(CI)M",
            &["/grant", "*S-1-1-0:(OI)(CI)M"],
            EVERYONE_SID,
        ),
        (
            "Authenticated Users (OI)(CI)(W,DE)",
            &["/grant", "*S-1-5-11:(OI)(CI)(W,DE)"],
            AUTHENTICATED_USERS_SID,
        ),
        (
            "Interactive (OI)(CI)(WDAC)",
            &["/grant", "*S-1-5-4:(OI)(CI)(WDAC)"],
            INTERACTIVE_SID,
        ),
        (
            "legacy_real parent, CREATOR OWNER (OI)(CI)(IO)F",
            &[
                "/inheritance:r",
                "/grant:r",
                "*S-1-5-18:(OI)(CI)(F)",
                "*S-1-5-32-544:(OI)(CI)(F)",
                "*S-1-5-32-545:(CI)(WD,AD,WEA,WA)",
                "*S-1-3-0:(OI)(CI)(IO)(F)",
                "*S-1-5-32-545:(OI)(CI)(RX)",
            ],
            CREATOR_OWNER_SID,
        ),
    ];

    /// A fresh user-created directory `name` under `root` (long form), with
    /// `args` applied by icacls. The owner is the current user throughout
    /// (no owner change, so no OWNER RIGHTS ordering concern).
    fn parent_fixture(root: &Path, name: &str, args: &[&str]) -> PathBuf {
        let parent = root.join(name);
        std::fs::create_dir(&parent).unwrap();
        let status = std::process::Command::new("icacls")
            .arg(&parent)
            .args(args)
            .arg("/Q")
            .stdout(std::process::Stdio::null())
            .status()
            .unwrap();
        assert!(status.success(), "icacls must build {name}: {args:?}");
        parent
    }

    /// Whether any ACE of the owner+DACL SDDL `sddl` names `sid` (alias or
    /// full SID; `BG` is Guests).
    fn dacl_names_sid(sddl: &str, sid: &str) -> bool {
        let (_, dacl) = split_owner_dacl(sddl).unwrap();
        let (_, aces) = parse_dacl_sddl(dacl).unwrap();
        aces.iter().any(|ace| {
            alias_to_sid(ace.trustee) == sid || (ace.trustee == "BG" && sid == "S-1-5-32-546")
        })
    }

    /// The SDDL with its owner replaced by `BA`: what `takeown /A` (the
    /// elevated first line, proven by the plan-89 UAT) leaves. A test-only
    /// string operation; it does not prove the takeown half.
    fn with_admin_owner(sddl: &str) -> String {
        let (_, dacl) = split_owner_dacl(sddl).unwrap();
        format!("O:BA{dacl}")
    }

    /// Run `lines` through PowerShell exactly as printed, each one asserted
    /// to succeed.
    fn run_lines(lines: &[String]) {
        for line in lines {
            let out = run_printed_line(line).unwrap();
            assert!(
                out.status.success(),
                "{line}: {:?}\nstdout: {}\nstderr: {}",
                out.status,
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
        }
    }

    /// Remove the scratch root; a leftover is printed, never hidden.
    fn close_scratch(scratch: TempDir) {
        let path = scratch.path().to_path_buf();
        if let Err(e) = scratch.close() {
            println!("residue_path='{}' ({e})", path.display());
        }
    }

    /// Plan 126.1-79 (R6-B-WR-04), live and non-elevated in %TEMP%: from
    /// every starting state in [`PARENT_START_STATES`], the PRINTED parent
    /// lines after `takeown` (`/reset`, `/inheritance:r /grant:r`, the Users
    /// create grant), each run through PowerShell as rendered, leave a
    /// protected DACL with no inherited ACE and no ACE for the starting
    /// state's principal. Under an Administrators owner that DACL passes
    /// [`classify_ancestor_sddl`].
    ///
    /// Limit: `takeown /A` needs elevation, so the owner is substituted in
    /// the SDDL (a string operation); the elevated takeown and the real
    /// `C:\ProgramData\nono` are the plan-89 UAT's.
    #[test]
    fn parent_lines_clear_foreign_ace_live() {
        let scratch = tempdir().unwrap();
        let root = long_form(scratch.path());
        for (i, (label, args, sid)) in PARENT_START_STATES.iter().enumerate() {
            let parent = parent_fixture(&root, &format!("p{i}"), args);
            let before = nono::owner_dacl_sddl(&parent).unwrap();
            assert!(dacl_names_sid(&before, sid), "{label}: fixture: {before}");

            let shown = command_path_text(&parent).unwrap();
            let lines = ancestor_commands(&shown);
            assert!(lines[0].starts_with("takeown "), "{lines:#?}");
            assert_eq!(lines[1], format!("icacls '{shown}' /reset"));
            run_lines(&lines[1..]);

            let after = nono::owner_dacl_sddl(&parent).unwrap();
            let (_, dacl) = split_owner_dacl(&after).unwrap();
            let (flags, aces) = parse_dacl_sddl(dacl).unwrap();
            assert!(dacl_flags_protected(flags), "{label}: {after}");
            assert!(
                !aces.iter().any(|a| a.flags.contains("ID")),
                "{label}: an inherited ACE remains: {after}"
            );
            let removed = !dacl_names_sid(&after, sid);
            assert!(removed, "{label}: the {sid} ACE survived: {after}");
            let rule = classify_ancestor_sddl(&with_admin_owner(&after));
            assert_eq!(rule, Ok(()), "{label}: {after}");
            println!(
                "parent_lines_live state={label:?} foreign_ace_removed={removed} \
                 ancestor_rule_ok={} sddl={after}",
                rule.is_ok()
            );
        }
        println!("parent_lines_live foreign_ace_removed=true ancestor_rule_ok=true rows=5");
        close_scratch(scratch);
    }

    /// Plan 126.1-79, positive control: the same fixtures under the round-6
    /// lines (no `/reset`: `/inheritance:r /grant:r` and the Users grant
    /// only) keep the starting state's explicit ACE, and every write-class
    /// one fails [`classify_ancestor_sddl`]. The fixture exercises the gap.
    #[test]
    fn parent_lines_control_without_reset() {
        let scratch = tempdir().unwrap();
        let root = long_form(scratch.path());
        for (i, (label, args, sid)) in PARENT_START_STATES.iter().enumerate() {
            let parent = parent_fixture(&root, &format!("c{i}"), args);
            let shown = command_path_text(&parent).unwrap();
            let round6: Vec<String> = ancestor_commands(&shown)
                .into_iter()
                .filter(|l| !l.starts_with("takeown ") && !l.ends_with(" /reset"))
                .collect();
            assert_eq!(round6.len(), 2, "{round6:#?}");
            run_lines(&round6);

            let after = nono::owner_dacl_sddl(&parent).unwrap();
            assert!(
                dacl_names_sid(&after, sid),
                "{label}: the control lost the {sid} ACE: {after}"
            );
            let rule = classify_ancestor_sddl(&with_admin_owner(&after));
            if *sid != CREATOR_OWNER_SID {
                assert!(rule.is_err(), "{label}: {after}");
            }
            println!(
                "parent_lines_control state={label:?} foreign_ace_kept=true ancestor_rule={rule:?}"
            );
        }
        close_scratch(scratch);
    }

    /// Plan 126.1-79 (R6-B-IN-05), live and non-elevated in %TEMP%: on a
    /// `legacy_real` sink holding a record, a hard link to it, a plain record
    /// and a junction child, the PRINTED freeze line protects the
    /// hard-linked record and the plain one (no inherited ACE left), and the
    /// PRINTED listing line names only the junction.
    #[test]
    fn freeze_hard_link_live() {
        let scratch = tempdir().unwrap();
        let root = long_form(scratch.path());
        let sink = legacy_real_sink(&root);
        let record = sink.join("p79-rec.jsonl");
        std::fs::write(&record, b"{}\n").unwrap();
        std::fs::hard_link(&record, sink.join("p79-rec-hardlink.jsonl")).unwrap();
        let plain = sink.join("p79-plain.jsonl");
        std::fs::write(&plain, b"{}\n").unwrap();
        let target = root.join("p79-junction-target");
        std::fs::create_dir(&target).unwrap();
        mklink_junction(&sink.join("p79-junction"), &target);
        for f in [&record, &plain] {
            let sddl = nono::owner_dacl_sddl(f).unwrap();
            assert!(sddl.contains(";ID;"), "precondition: inherits: {sddl}");
        }

        let block = sink_setup_block(&sink).unwrap();
        let freeze: Vec<String> = block
            .preflight
            .iter()
            .filter(|c| c.contains("/inheritance:d"))
            .cloned()
            .collect();
        let listing = block
            .preflight
            .iter()
            .find(|c| c.contains("skipped link (not frozen)"))
            .unwrap();
        assert_eq!(freeze.len(), 1);
        run_lines(&freeze);
        let out = run_printed_line(listing).unwrap();
        assert!(out.status.success(), "{out:?}");
        let stdout = String::from_utf8_lossy(&out.stdout);
        let listed: Vec<&str> = stdout.lines().filter(|l| !l.trim().is_empty()).collect();

        let mut frozen = Vec::new();
        for f in [&record, &plain] {
            let sddl = nono::owner_dacl_sddl(f).unwrap();
            let (_, dacl) = split_owner_dacl(&sddl).unwrap();
            let (flags, aces) = parse_dacl_sddl(dacl).unwrap();
            let is_frozen =
                dacl_flags_protected(flags) && !aces.iter().any(|a| a.flags.contains("ID"));
            assert!(is_frozen, "{}: not frozen: {sddl}", f.display());
            frozen.push(is_frozen);
        }
        assert_eq!(listed.len(), 1, "only the junction is listed: {listed:?}");
        assert!(
            listed[0].starts_with("skipped link (not frozen): ")
                && listed[0].ends_with(r"\p79-junction"),
            "{listed:?}"
        );
        println!(
            "freeze_hard_link_live hard_link_frozen={} plain_frozen={} listed={listed:?}",
            frozen[0], frozen[1]
        );
        close_scratch(scratch);
    }

    #[test]
    fn sink_setup_commands_shape() {
        let sink = PathBuf::from(r"\\?\C:\ProgramData\nono\receipts");
        let commands = sink_setup_commands(&sink).unwrap();
        let p = r"C:\ProgramData\nono\receipts";
        // The last four lines are the sink commands, unchanged since plan 45.
        let expected_tail = [
            format!("takeown /F '{p}' /A"),
            format!("icacls '{p}' /reset"),
            format!(
                "icacls '{p}' /inheritance:r /grant:r \"*S-1-5-18:(OI)(CI)(F)\" \
                 \"*S-1-5-32-544:(OI)(CI)(F)\" \"*S-1-5-32-545:(RD,X,RA,REA,RC,S,WD,AD)\""
            ),
            format!("icacls '{p}' /setintegritylevel M"),
        ];
        assert_eq!(commands[commands.len() - 4..], expected_tail[..]);

        // No Users grant on the sink is inheritable, and no Users grant
        // anywhere (sink or parent) carries a modify/full/re-ACL/delete right.
        let users_sid = "*S-1-5-32-545:";
        let quoted_sink = format!("'{p}'");
        for command in &commands {
            let on_sink = command.contains(&quoted_sink);
            let mut rest = command.as_str();
            while let Some(at) = rest.find(users_sid) {
                let spec = &rest[at + users_sid.len()..];
                let spec = &spec[..spec.find('"').unwrap_or(spec.len())];
                assert!(
                    !on_sink || (!spec.contains("(OI)") && !spec.contains("(CI)")),
                    "inheritable Users grant on the sink: {command}"
                );
                for token in spec.split(['(', ')', ',']).filter(|t| !t.is_empty()) {
                    assert!(
                        !["M", "F", "WDAC", "WO", "DE", "DC"].contains(&token),
                        "Users right {token}: {command}"
                    );
                }
                rest = &rest[at + users_sid.len()..];
            }
        }

        // The descriptor the commands reach (measured on a scratch directory
        // in plan 126.1-45, owner set by `takeown /A`) is Hardened.
        assert_eq!(
            classify_sink_sddl(
                "O:BAD:PAI(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;;0x1200af;;;BU)",
                &[],
                FAKE_USER
            ),
            SinkVerdict::HARDENED
        );

        // Rendering: UNC prefix stripped; quotes, brackets and control
        // characters refused, never escaped.
        let unc = sink_setup_commands(Path::new(r"\\?\UNC\server\share\receipts")).unwrap();
        assert!(
            unc.contains(&r"takeown /F '\\server\share\receipts' /A".to_string()),
            "{unc:#?}"
        );
        for bad in [
            r"C:\Program'Data\receipts",
            "C:\\Program\u{2019}Data\\receipts",
            r"C:\Program[1]\receipts",
            "C:\\Program\nData",
        ] {
            assert!(sink_setup_commands(Path::new(bad)).is_err(), "{bad:?}");
        }
    }
}
