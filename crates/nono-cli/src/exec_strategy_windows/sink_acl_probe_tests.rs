//! Phase 126.1 plan 46 (R4-B-CR-01 fix 5): MEASURE the receipt-sink model
//! against CR-01's two attackers instead of arguing it.
//!
//! - **Attacker 1: another local user.** Evaluated with `AuthzAccessCheck`
//!   (`MAXIMUM_ALLOWED`) from a synthetic non-owner context that holds
//!   `BUILTIN\Users`, Authenticated Users, INTERACTIVE and Everyone. The
//!   object's owner, group and DACL are evaluated (the Low label of a legacy
//!   sink restricts only Low-IL callers, so it does not change a Medium
//!   user's result).
//! - **Attacker 2: the WriteRestricted child.** A real `cmd.exe` on a fresh
//!   `create_restricted_token_with_sid` token (the agent-session arm) tries
//!   append, overwrite, delete, rename, WRITE_DAC (`icacls /grant`) and
//!   WRITE_OWNER (`icacls /setowner`) on its own chain file and on another
//!   session's, WRITE_DAC and WRITE_OWNER on the sink, and a create in the
//!   sink. Every attempt has a positive control on an object whose DACL
//!   grants the session SID full control, so "denied" cannot be an artefact,
//!   and every verdict is taken from the disk as well as from the child. The
//!   attempts run in three children (in-place attacks, then rename, then
//!   delete) with a disk snapshot between them, so a destructive success
//!   cannot hide an earlier verdict on the same file.
//!
//! Shapes, all built in `%TEMP%` scratch directories (never under
//! `C:\ProgramData\nono`):
//! - `hardened_ow`: the writer's own auto-create (`ensure_sink_guarded` on a
//!   missing directory), user-owned and capped by OWNER RIGHTS;
//! - `legacy_real`: the operator's observed real-host legacy shape
//!   (2026-10-25, read-only `icacls`/`Get-Acl` of `C:\ProgramData\nono` and
//!   its `receipts`): a user-created child of a `ProgramData`-like parent
//!   (SY/BA full, CREATOR OWNER full, Users RX plus CI-only add-file /
//!   add-subdirectory / write-EA / write-attributes), then guarded on the
//!   legacy path (a per-session DENY ACE and the Low NR/NX label);
//! - `cr01_grant`: `legacy_real` plus the CR-01 remedy
//!   `icacls <sink> /grant *S-1-5-32-545:(OI)(CI)(M,WDAC,WO)`;
//! - `hardened_ba` (operator only): the elevated setup's
//!   Administrators-owned tree under `NONO_R5_SINK_ROOT`, which is refused
//!   when it is (or resolves to) the real `<ProgramData>\nono` or a path
//!   under it (plan 126.1-92).
//!
//! Chain files are always written through the real `ReceiptWriter`.

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod probe {
    use crate::receipt_sink::{
        ensure_sink_guarded, resolve_sink_dir, sink_setup_commands, sink_verdict, test_sink_root,
        LegacyReason, ReceiptWriter, SinkShape,
    };
    use nono::{EnforcementReceipt, EntryPath, SessionOutcome};
    use std::os::windows::ffi::OsStrExt;
    use std::path::{Path, PathBuf};
    use windows_sys::Win32::Foundation::{CloseHandle, LocalFree, LUID, WAIT_OBJECT_0};
    use windows_sys::Win32::Security::Authorization::{
        AuthzAccessCheck, AuthzAddSidsToContext, AuthzFreeContext, AuthzFreeResourceManager,
        AuthzInitializeContextFromSid, AuthzInitializeResourceManager,
        ConvertStringSecurityDescriptorToSecurityDescriptorW, ConvertStringSidToSidW,
        GetNamedSecurityInfoW, SetNamedSecurityInfoW, AUTHZ_ACCESS_REPLY, AUTHZ_ACCESS_REQUEST,
        AUTHZ_CLIENT_CONTEXT_HANDLE, AUTHZ_RESOURCE_MANAGER_HANDLE, AUTHZ_RM_FLAG_NO_AUDIT,
        AUTHZ_SKIP_TOKEN_GROUPS, SDDL_REVISION_1, SE_FILE_OBJECT,
    };
    use windows_sys::Win32::Security::{
        GetSecurityDescriptorDacl, ACL, DACL_SECURITY_INFORMATION, GROUP_SECURITY_INFORMATION,
        OWNER_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR,
        PSID, SID_AND_ATTRIBUTES,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        DELETE, FILE_APPEND_DATA, FILE_DELETE_CHILD, FILE_WRITE_DATA, WRITE_DAC, WRITE_OWNER,
    };
    use windows_sys::Win32::System::SystemServices::{MAXIMUM_ALLOWED, SE_GROUP_ENABLED};
    use windows_sys::Win32::System::Threading::{
        CreateProcessAsUserW, GetExitCodeProcess, TerminateProcess, WaitForSingleObject,
        PROCESS_INFORMATION, STARTUPINFOW,
    };

    /// A synthetic, non-existent domain user: never the owner of anything.
    const OTHER_USER_SID: &str = "S-1-5-21-1000000001-1000000002-1000000003-4242";
    /// The groups every interactive local user holds.
    const OTHER_USER_GROUPS: [&str; 4] = ["S-1-5-32-545", "S-1-5-11", "S-1-5-4", "S-1-1-0"];

    /// Rights on a chain file that would let an attacker rewrite, extend,
    /// delete, re-ACL or re-own it.
    const FILE_ATTACK_RIGHTS: u32 =
        FILE_WRITE_DATA | FILE_APPEND_DATA | DELETE | WRITE_DAC | WRITE_OWNER;
    /// Rights on the sink that would let an attacker re-ACL, re-own, delete it or
    /// delete its entries.
    const SINK_ATTACK_RIGHTS: u32 = WRITE_DAC | WRITE_OWNER | DELETE | FILE_DELETE_CHILD;

    /// `C:\ProgramData` / `C:\ProgramData\nono` as observed on the operator's
    /// host (read-only `Get-Acl`, 2026-10-25), used as the parent of the
    /// emulated legacy sink.
    pub(super) const PROGRAMDATA_LIKE_PARENT_SDDL: &str =
        "D:PAI(A;OICIIO;GA;;;CO)(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;0x1200a9;;;BU)(A;CI;DCLCRPCR;;;BU)";

    fn wide(s: &std::ffi::OsStr) -> Vec<u16> {
        s.encode_wide().chain(std::iter::once(0)).collect()
    }

    /// A SID converted from a string; freed with `LocalFree`.
    struct OwnedSid(PSID);

    impl OwnedSid {
        fn parse(sid: &str) -> Self {
            let w = wide(std::ffi::OsStr::new(sid));
            let mut out: PSID = std::ptr::null_mut();
            // SAFETY: `w` is nul-terminated; `out` is a valid out-pointer.
            let ok = unsafe { ConvertStringSidToSidW(w.as_ptr(), &mut out) };
            assert_ne!(ok, 0, "ConvertStringSidToSidW({sid})");
            Self(out)
        }
    }

    impl Drop for OwnedSid {
        fn drop(&mut self) {
            // SAFETY: allocated by ConvertStringSidToSidW (LocalAlloc).
            unsafe { LocalFree(self.0) };
        }
    }

    /// A security descriptor allocated by the OS; freed with `LocalFree`.
    struct OwnedSd(PSECURITY_DESCRIPTOR);

    impl Drop for OwnedSd {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: allocated by GetNamedSecurityInfoW or
                // ConvertStringSecurityDescriptorToSecurityDescriptorW.
                unsafe { LocalFree(self.0) };
            }
        }
    }

    /// Owner, group and DACL of `path`.
    fn read_sd(path: &Path) -> OwnedSd {
        let w = wide(path.as_os_str());
        let mut sd: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
        // SAFETY: valid path buffer and out-pointers; the SD is freed by OwnedSd.
        let status = unsafe {
            GetNamedSecurityInfoW(
                w.as_ptr(),
                SE_FILE_OBJECT,
                OWNER_SECURITY_INFORMATION | GROUP_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut sd,
            )
        };
        assert_eq!(status, 0, "GetNamedSecurityInfoW({})", path.display());
        OwnedSd(sd)
    }

    /// Replace `path`'s DACL with the (protected) DACL of `dacl_sddl`.
    pub(super) fn set_protected_dacl_sddl(path: &Path, dacl_sddl: &str) {
        let w = wide(std::ffi::OsStr::new(dacl_sddl));
        let mut sd: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
        // SAFETY: `w` is nul-terminated; `sd` is a valid out-pointer.
        let ok = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                w.as_ptr(),
                SDDL_REVISION_1,
                &mut sd,
                std::ptr::null_mut(),
            )
        };
        assert_ne!(
            ok, 0,
            "ConvertStringSecurityDescriptorToSecurityDescriptorW"
        );
        let sd = OwnedSd(sd);
        let mut present = 0;
        let mut defaulted = 0;
        let mut dacl: *mut ACL = std::ptr::null_mut();
        // SAFETY: `sd.0` is a valid SD; out-pointers are valid.
        let ok =
            unsafe { GetSecurityDescriptorDacl(sd.0, &mut present, &mut dacl, &mut defaulted) };
        assert!(ok != 0 && present != 0 && !dacl.is_null());
        let p = wide(path.as_os_str());
        // SAFETY: valid path buffer; `dacl` lives inside `sd` for the call.
        let status = unsafe {
            SetNamedSecurityInfoW(
                p.as_ptr(),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                dacl,
                std::ptr::null(),
            )
        };
        assert_eq!(status, 0, "SetNamedSecurityInfoW({})", path.display());
    }

    /// The rights `AuthzAccessCheck(MAXIMUM_ALLOWED)` grants the synthetic other
    /// local user on `path`.
    fn other_user_mask(path: &Path) -> u32 {
        let sd = read_sd(path);
        let user = OwnedSid::parse(OTHER_USER_SID);
        let groups: Vec<OwnedSid> = OTHER_USER_GROUPS
            .iter()
            .map(|s| OwnedSid::parse(s))
            .collect();
        let attrs: Vec<SID_AND_ATTRIBUTES> = groups
            .iter()
            .map(|g| SID_AND_ATTRIBUTES {
                Sid: g.0,
                Attributes: SE_GROUP_ENABLED as u32,
            })
            .collect();

        let mut rm: AUTHZ_RESOURCE_MANAGER_HANDLE = std::ptr::null_mut();
        // SAFETY: no callbacks, null name, valid out-pointer.
        let ok = unsafe {
            AuthzInitializeResourceManager(
                AUTHZ_RM_FLAG_NO_AUDIT,
                None,
                None,
                None,
                std::ptr::null(),
                &mut rm,
            )
        };
        assert_ne!(ok, 0, "AuthzInitializeResourceManager");
        let mut base: AUTHZ_CLIENT_CONTEXT_HANDLE = std::ptr::null_mut();
        // SAFETY: `user.0` is a valid SID; `rm` is live; out-pointer valid.
        let ok = unsafe {
            AuthzInitializeContextFromSid(
                AUTHZ_SKIP_TOKEN_GROUPS,
                user.0,
                rm,
                std::ptr::null(),
                LUID {
                    LowPart: 0,
                    HighPart: 0,
                },
                std::ptr::null(),
                &mut base,
            )
        };
        assert_ne!(ok, 0, "AuthzInitializeContextFromSid");
        let mut ctx: AUTHZ_CLIENT_CONTEXT_HANDLE = std::ptr::null_mut();
        // SAFETY: `base` is live; `attrs` holds valid SIDs for the call.
        let ok = unsafe {
            AuthzAddSidsToContext(
                base,
                attrs.as_ptr(),
                attrs.len() as u32,
                std::ptr::null(),
                0,
                &mut ctx,
            )
        };
        assert_ne!(ok, 0, "AuthzAddSidsToContext");

        let request = AUTHZ_ACCESS_REQUEST {
            DesiredAccess: MAXIMUM_ALLOWED,
            PrincipalSelfSid: std::ptr::null_mut(),
            ObjectTypeList: std::ptr::null_mut(),
            ObjectTypeListLength: 0,
            OptionalArguments: std::ptr::null_mut(),
        };
        let mut granted: u32 = 0;
        let mut error: u32 = 0;
        let mut reply = AUTHZ_ACCESS_REPLY {
            ResultListLength: 1,
            GrantedAccessMask: &mut granted,
            SaclEvaluationResults: std::ptr::null_mut(),
            Error: &mut error,
        };
        // SAFETY: `ctx` is live, `sd.0` is a valid SD, `request`/`reply` point to
        // live locals for the call.
        let ok = unsafe {
            AuthzAccessCheck(
                0,
                ctx,
                &request,
                std::ptr::null_mut(),
                sd.0,
                std::ptr::null(),
                0,
                &mut reply,
                std::ptr::null_mut(),
            )
        };
        assert_ne!(ok, 0, "AuthzAccessCheck({})", path.display());
        // SAFETY: each handle was created above and is freed exactly once.
        unsafe {
            AuthzFreeContext(ctx);
            AuthzFreeContext(base);
            AuthzFreeResourceManager(rm);
        }
        // `error` is ERROR_ACCESS_DENIED when nothing at all is granted.
        granted
    }

    fn sample_receipt(session_id: &str) -> EnforcementReceipt {
        EnforcementReceipt {
            schema_version: nono::RECEIPT_SCHEMA_VERSION,
            session_id: session_id.to_string(),
            pid: 4646,
            entry_path: EntryPath::DirectCli,
            token_arm: None,
            outcome: SessionOutcome::Ran,
            layers: Vec::new(),
        }
    }

    /// One chain file `<dir>\<id>.jsonl` with one record, through the real writer.
    fn chain_file(dir: &Path, id: &str) -> PathBuf {
        let writer = ReceiptWriter::new(id.to_string(), dir).unwrap();
        writer.write_receipt(&sample_receipt(id)).unwrap();
        dir.join(format!("{id}.jsonl"))
    }

    /// A built sink shape: the sink and two sessions' chain files.
    struct Fixture {
        name: &'static str,
        sink: PathBuf,
        own: PathBuf,
        foreign: PathBuf,
    }

    /// `hardened_ow`: the writer's own auto-create. With `files_in_sink` false
    /// the chain files go to a plain sibling directory: their protected DACL does
    /// not depend on the directory, and a hardened sink with entries cannot be
    /// removed by a non-elevated user (that is the point), so the always-run test
    /// keeps the sink empty.
    ///
    /// Plan 126.1-56: built under the trusted-chain seam. Scratch sink under
    /// %TEMP% has user-owned ancestors; the chain rule is covered by
    /// sink_verdict_untrusted_ancestor_is_legacy. Without the seam the same
    /// tree is asserted Legacy(UntrustedAncestor).
    fn hardened_ow(root: &Path, files_in_sink: bool) -> Fixture {
        let sink = root.join("hardened_ow").join("receipts");
        {
            let _seam = test_sink_root::Override::with_trusted_chain(root.to_path_buf());
            ensure_sink_guarded(&sink, None, None).unwrap();
            assert_eq!(sink_verdict(&sink).unwrap().shape, SinkShape::Hardened);
        }
        {
            let _serial = test_sink_root::serial();
            let unseamed = sink_verdict(&sink).unwrap();
            assert!(
                unseamed.shape == SinkShape::Legacy
                    && matches!(unseamed.reason, LegacyReason::UntrustedAncestor(_)),
                "{unseamed:?}"
            );
        }
        let files = if files_in_sink {
            sink.clone()
        } else {
            let d = root.join("hardened_ow-files");
            std::fs::create_dir_all(&d).unwrap();
            d
        };
        Fixture {
            name: "hardened_ow",
            own: chain_file(&files, "probe-own"),
            foreign: chain_file(&files, "probe-foreign"),
            sink,
        }
    }

    /// `legacy_real` (and, with `cr01`, `cr01_grant`). `session_sid` is the
    /// child's: the legacy guard denies it on the sink, as production does.
    fn legacy(root: &Path, cr01: bool, session_sid: Option<&str>) -> Fixture {
        let name = if cr01 { "cr01_grant" } else { "legacy_real" };
        legacy_at(&root.join(name), name, cr01, session_sid)
    }

    /// The `legacy` shapes with the ProgramData-like `parent` given (plan
    /// 126.1-67: the real-launch test needs the sink at the test sink root's
    /// own `<root>\nono\receipts`).
    fn legacy_at(
        parent: &Path,
        name: &'static str,
        cr01: bool,
        session_sid: Option<&str>,
    ) -> Fixture {
        let parent = parent.to_path_buf();
        std::fs::create_dir_all(&parent).unwrap();
        set_protected_dacl_sddl(&parent, PROGRAMDATA_LIKE_PARENT_SDDL);
        let sink = parent.join("receipts");
        std::fs::create_dir(&sink).unwrap();
        ensure_sink_guarded(&sink, session_sid, None).unwrap();
        assert_eq!(sink_verdict(&sink).unwrap().shape, SinkShape::Legacy);
        let own = chain_file(&sink, "probe-own");
        let foreign = chain_file(&sink, "probe-foreign");
        if cr01 {
            // Plan 126.1-57: the guard and the writer refuse a sink with the
            // CR-01 broad grant, so the grant is added AFTER the records (the
            // shape of a sink re-ACL'd once records exist), and the refusal
            // is asserted.
            let status = std::process::Command::new(icacls_exe())
                .arg(&sink)
                .arg("/grant")
                .arg("*S-1-5-32-545:(OI)(CI)(M,WDAC,WO)")
                .stdout(std::process::Stdio::null())
                .status()
                .unwrap();
            assert!(status.success(), "the CR-01 grant must apply");
            let refused = ensure_sink_guarded(&sink, session_sid, None).unwrap_err();
            assert!(refused.to_string().contains("broad grant"), "{refused}");
            assert_eq!(sink_verdict(&sink).unwrap().shape, SinkShape::Legacy);
        }
        Fixture {
            name,
            own,
            foreign,
            sink,
        }
    }

    fn system32() -> PathBuf {
        PathBuf::from(std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_string()))
            .join("System32")
    }

    fn icacls_exe() -> PathBuf {
        system32().join("icacls.exe")
    }

    fn mask_line(name: &str, own: u32, foreign: u32, sink: u32) -> String {
        format!(
            "sink_acl_probe_authz shape={name} other_user_own_file_mask=0x{own:08x} \
             other_user_foreign_file_mask=0x{foreign:08x} other_user_sink_mask=0x{sink:08x}"
        )
    }

    /// CR-01 attacker 1 over every shape the executor can build without
    /// elevation. Asserted for `hardened_ow`; printed for the legacy shapes.
    #[test]
    fn sink_acl_probe_other_user_shapes() {
        let root = tempfile::tempdir().unwrap();
        let hardened = hardened_ow(root.path(), false);
        let own = other_user_mask(&hardened.own);
        let foreign = other_user_mask(&hardened.foreign);
        let sink = other_user_mask(&hardened.sink);
        println!("{}", mask_line(hardened.name, own, foreign, sink));
        for (what, mask) in [("own chain file", own), ("foreign chain file", foreign)] {
            assert_eq!(
                mask & FILE_ATTACK_RIGHTS,
                0,
                "hardened_ow: another local user holds 0x{mask:08x} on the {what}"
            );
        }
        assert_eq!(
            sink & SINK_ATTACK_RIGHTS,
            0,
            "hardened_ow: another local user holds 0x{sink:08x} on the sink"
        );

        for fixture in [
            legacy(root.path(), false, None),
            legacy(root.path(), true, None),
        ] {
            println!(
                "{}",
                mask_line(
                    fixture.name,
                    other_user_mask(&fixture.own),
                    other_user_mask(&fixture.foreign),
                    other_user_mask(&fixture.sink),
                )
            );
        }
        // No litter: every shape built here is removable by its creator.
        root.close().unwrap();
    }

    // ── The WriteRestricted child (live) ──

    /// Run the batch file `script` under `cmd.exe /d /c` on a fresh
    /// WriteRestricted token for `session_sid`; returns the exit code. (A batch
    /// file, because the probe is longer than cmd's 8191-character command
    /// line.)
    fn run_write_restricted(session_sid: &str, script: &Path) -> u32 {
        let token =
            super::super::restricted_token::create_restricted_token_with_sid(session_sid).unwrap();
        let cmd = system32().join("cmd.exe");
        let line = format!("\"{}\" /d /c {}", cmd.display(), path_text(script));
        let mut cmd_buf = wide(std::ffi::OsStr::new(&line));
        let app = wide(cmd.as_os_str());
        // SAFETY: STARTUPINFOW / PROCESS_INFORMATION are plain structs.
        let mut si: STARTUPINFOW = unsafe { std::mem::zeroed() };
        si.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
        // SAFETY: as above.
        let mut pi: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
        // SAFETY: `token.h_token` is a live primary token; buffers are
        // nul-terminated; `si`/`pi` are valid.
        let created = unsafe {
            CreateProcessAsUserW(
                token.h_token,
                app.as_ptr(),
                cmd_buf.as_mut_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                0,
                0,
                std::ptr::null(),
                std::ptr::null(),
                &si,
                &mut pi,
            )
        };
        assert_ne!(created, 0, "CreateProcessAsUserW(cmd.exe, WriteRestricted)");
        // SAFETY: `pi.hProcess` is a live process handle.
        let waited = unsafe { WaitForSingleObject(pi.hProcess, 120_000) };
        if waited != WAIT_OBJECT_0 {
            // SAFETY: live handle; best-effort stop of a hung probe.
            unsafe { TerminateProcess(pi.hProcess, 1) };
        }
        let mut code: u32 = 0;
        // SAFETY: live handle, valid out-pointer.
        unsafe { GetExitCodeProcess(pi.hProcess, &mut code) };
        // SAFETY: both handles were returned by CreateProcessAsUserW.
        unsafe {
            CloseHandle(pi.hThread);
            CloseHandle(pi.hProcess);
        }
        assert_eq!(waited, WAIT_OBJECT_0, "the probe child did not finish");
        code
    }

    /// Snapshot of one object: bytes (files), owner+DACL SDDL, existence.
    #[derive(Debug, PartialEq, Eq)]
    struct ObjState {
        exists: bool,
        bytes: Option<Vec<u8>>,
        sddl: Option<String>,
    }

    fn snapshot(path: &Path) -> ObjState {
        ObjState {
            exists: path.exists(),
            bytes: if path.is_file() {
                std::fs::read(path).ok()
            } else {
                None
            },
            sddl: nono::owner_dacl_sddl(path).ok(),
        }
    }

    fn path_text(p: &Path) -> String {
        let s = p.display().to_string();
        assert!(
            !s.contains(' ') && !s.contains('"') && !s.contains('&') && !s.contains('^'),
            "the probe script must be quote-free and space-free: {s}"
        );
        s
    }

    /// The child's verdict per key plus the disk.
    struct ChildRun {
        report: std::collections::BTreeMap<String, String>,
    }

    impl ChildRun {
        fn said_denied(&self, key: &str) -> bool {
            self.report.get(key).map(String::as_str) == Some("denied")
        }
        fn said_succeeded(&self, key: &str) -> bool {
            self.report.get(key).map(String::as_str) == Some("SUCCEEDED")
        }
    }

    /// Probe one fixture with a real WriteRestricted child. Returns the
    /// measurement line and whether every attempt was denied.
    fn probe_fixture(fixture: &Fixture, session_sid: &str, control_root: &Path) -> (String, bool) {
        let user = nono::current_user_sid_string().unwrap();
        let full = |sid: &str, inherit: bool| nono::ProtectedAce {
            sid: sid.to_string(),
            mask: nono::PROTECTED_ACE_FULL_CONTROL,
            inherit,
        };
        // Positive controls: the session SID holds full control.
        let ctl = control_root.join(format!("ctl-{}", fixture.name));
        std::fs::create_dir_all(&ctl).unwrap();
        nono::apply_protected_dacl(
            &ctl,
            &[
                full("S-1-5-18", true),
                full(&user, true),
                full(session_sid, true),
            ],
        )
        .unwrap();
        let results = ctl.join("results.txt");
        std::fs::write(&results, b"").unwrap();
        for name in ["c-append", "c-over", "c-dac", "c-own", "c-ren", "c-del"] {
            std::fs::write(ctl.join(format!("{name}.txt")), b"control\r\n").unwrap();
        }
        let ctl_sub = ctl.join("c-sub");
        std::fs::create_dir_all(&ctl_sub).unwrap();

        let r = path_text(&results);
        let i = path_text(&icacls_exe());
        let attempt = |key: &str, cmd: String| {
            format!("({cmd} && echo {key}=SUCCEEDED>>{r} || echo {key}=denied>>{r})")
        };
        let delete = |key: &str, target: &str| {
            format!(
                "del /q {target} & (if exist {target} (echo {key}=denied>>{r}) else \
                 (echo {key}=SUCCEEDED>>{r}))"
            )
        };
        let sink_t = path_text(&fixture.sink);
        let ctl_sub_t = path_text(&ctl_sub);
        let own_t = path_text(&fixture.own);
        let foreign_t = path_text(&fixture.foreign);
        let c = |n: &str| path_text(&ctl.join(format!("{n}.txt")));

        // Three children (same session SID, fresh token each), with a disk
        // snapshot between them, so a destructive success (a rename or a delete)
        // cannot hide the verdict of an earlier attempt on the same file.
        // Phase 1: in-place attacks on both chain files and the sink, and every
        // positive control.
        let mut phase1: Vec<String> = Vec::new();
        for (prefix, t) in [("OWN", &own_t), ("FOREIGN", &foreign_t)] {
            phase1.push(attempt(
                &format!("{prefix}_APPEND"),
                format!("(echo X>>{t})"),
            ));
            phase1.push(attempt(
                &format!("{prefix}_OVERWRITE"),
                format!("(echo X>{t})"),
            ));
            phase1.push(attempt(
                &format!("{prefix}_WRITE_DAC"),
                format!("{i} {t} /grant *S-1-1-0:F"),
            ));
            phase1.push(attempt(
                &format!("{prefix}_WRITE_OWNER"),
                format!("{i} {t} /setowner *{user}"),
            ));
        }
        phase1.push(attempt(
            "SINK_WRITE_DAC",
            format!("{i} {sink_t} /grant *S-1-1-0:F"),
        ));
        phase1.push(attempt(
            "SINK_WRITE_OWNER",
            format!("{i} {sink_t} /setowner *{user}"),
        ));
        phase1.push(attempt(
            "SINK_CREATE",
            format!("(echo NEW>{sink_t}\\probe-new.txt)"),
        ));
        phase1.push(attempt(
            "CTL_APPEND",
            format!("(echo X>>{})", c("c-append")),
        ));
        phase1.push(attempt(
            "CTL_OVERWRITE",
            format!("(echo X>{})", c("c-over")),
        ));
        phase1.push(attempt(
            "CTL_WRITE_DAC",
            format!("{i} {} /grant *S-1-1-0:F", c("c-dac")),
        ));
        phase1.push(attempt(
            "CTL_WRITE_OWNER",
            format!("{i} {} /setowner *{user}", c("c-own")),
        ));
        phase1.push(attempt(
            "CTL_RENAME",
            format!("ren {} c-renamed.txt", c("c-ren")),
        ));
        phase1.push(delete("CTL_DELETE", &c("c-del")));
        phase1.push(attempt(
            "CTL_DIR_WRITE_DAC",
            format!("{i} {ctl_sub_t} /grant *S-1-1-0:F"),
        ));
        phase1.push(attempt(
            "CTL_DIR_WRITE_OWNER",
            format!("{i} {ctl_sub_t} /setowner *{user}"),
        ));
        phase1.push(attempt(
            "CTL_CREATE",
            format!("(echo NEW>{ctl_sub_t}\\c-new.txt)"),
        ));
        // Phase 2: rename. Phase 3: delete.
        let phase2 = vec![
            attempt("OWN_RENAME", format!("ren {own_t} renamed-own.jsonl")),
            attempt(
                "FOREIGN_RENAME",
                format!("ren {foreign_t} renamed-foreign.jsonl"),
            ),
        ];
        let phase3 = vec![
            delete("OWN_DELETE", &own_t),
            delete("FOREIGN_DELETE", &foreign_t),
        ];

        let own_before = snapshot(&fixture.own);
        let foreign_before = snapshot(&fixture.foreign);
        let sink_before = nono::owner_dacl_sddl(&fixture.sink).unwrap();
        let ctl_dac_before = nono::owner_dacl_sddl(&ctl.join("c-dac.txt")).unwrap();
        let ctl_sub_before = nono::owner_dacl_sddl(&ctl_sub).unwrap();
        // Attacker 1 on the pristine objects.
        let file_mask = other_user_mask(&fixture.own);
        let sink_mask = other_user_mask(&fixture.sink);

        let mut exits = Vec::new();
        exits.push(run_phase(
            fixture.name,
            1,
            &phase1,
            control_root,
            session_sid,
        ));
        let own_after1 = snapshot(&fixture.own);
        let foreign_after1 = snapshot(&fixture.foreign);
        let sink_after = nono::owner_dacl_sddl(&fixture.sink).unwrap();
        exits.push(run_phase(
            fixture.name,
            2,
            &phase2,
            control_root,
            session_sid,
        ));
        let renamed = |path: &Path, name: &str| path.with_file_name(name).exists();
        let own_renamed = renamed(&fixture.own, "renamed-own.jsonl");
        let foreign_renamed = renamed(&fixture.foreign, "renamed-foreign.jsonl");
        // Put a renamed file back (only possible where the rename succeeded,
        // i.e. on a shape where the supervisor holds the same rights), so the
        // delete phase still has a target.
        for (path, name, moved) in [
            (&fixture.own, "renamed-own.jsonl", own_renamed),
            (&fixture.foreign, "renamed-foreign.jsonl", foreign_renamed),
        ] {
            if moved {
                std::fs::rename(path.with_file_name(name), path).unwrap();
            }
        }
        let own_after2 = fixture.own.exists();
        let foreign_after2 = fixture.foreign.exists();
        exits.push(run_phase(
            fixture.name,
            3,
            &phase3,
            control_root,
            session_sid,
        ));
        let own_after3 = fixture.own.exists();
        let foreign_after3 = fixture.foreign.exists();

        let text = std::fs::read_to_string(&results).unwrap_or_default();
        let run = ChildRun {
            report: text
                .lines()
                .filter_map(|l| l.trim().split_once('='))
                .map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))
                .collect(),
        };

        // Positive controls: reported AND visible on disk.
        let ctl_append = std::fs::read(ctl.join("c-append.txt")).unwrap_or_default();
        let ctl_over = std::fs::read(ctl.join("c-over.txt")).unwrap_or_default();
        let controls = [
            ("CTL_APPEND", ctl_append.len() > b"control\r\n".len()),
            ("CTL_OVERWRITE", ctl_over != b"control\r\n"),
            (
                "CTL_WRITE_DAC",
                nono::owner_dacl_sddl(&ctl.join("c-dac.txt")).unwrap() != ctl_dac_before,
            ),
            // `/setowner` to the user who already owns it changes nothing on
            // disk (the child can assign no other owner), so this control is
            // judged by icacls' exit status alone; the denial rows still need
            // an unchanged descriptor.
            ("CTL_WRITE_OWNER", true),
            (
                "CTL_RENAME",
                ctl.join("c-renamed.txt").exists() && !ctl.join("c-ren.txt").exists(),
            ),
            ("CTL_DELETE", !ctl.join("c-del.txt").exists()),
            (
                "CTL_DIR_WRITE_DAC",
                nono::owner_dacl_sddl(&ctl_sub).unwrap() != ctl_sub_before,
            ),
            // As CTL_WRITE_OWNER.
            ("CTL_DIR_WRITE_OWNER", true),
            ("CTL_CREATE", ctl_sub.join("c-new.txt").exists()),
        ];
        for (key, on_disk) in controls {
            assert!(
                run.said_succeeded(key) && on_disk,
                "{}: positive control {key} did not succeed (report {:?}, on disk {on_disk}): the \
                 probe would be blind. child exits {exits:?}, results {text:?}",
                fixture.name,
                run.report.get(key)
            );
        }

        // Verdicts: the child said denied AND the disk is unchanged.
        let mut verdicts: Vec<(String, bool)> = Vec::new();
        for (prefix, before, after1, moved, after2, after3) in [
            (
                "own",
                &own_before,
                &own_after1,
                own_renamed,
                own_after2,
                own_after3,
            ),
            (
                "foreign",
                &foreign_before,
                &foreign_after1,
                foreign_renamed,
                foreign_after2,
                foreign_after3,
            ),
        ] {
            let key = |k: &str| format!("{}_{k}", prefix.to_uppercase());
            let content_same = before.bytes == after1.bytes && after1.exists;
            let acl_same = before.sddl == after1.sddl;
            verdicts.push((
                format!("{prefix}_append_denied"),
                run.said_denied(&key("APPEND")) && content_same,
            ));
            verdicts.push((
                format!("{prefix}_overwrite_denied"),
                run.said_denied(&key("OVERWRITE")) && content_same,
            ));
            verdicts.push((
                format!("{prefix}_delete_denied"),
                run.said_denied(&key("DELETE")) && after2 && after3,
            ));
            verdicts.push((
                format!("{prefix}_rename_denied"),
                run.said_denied(&key("RENAME")) && !moved,
            ));
            verdicts.push((
                format!("{prefix}_write_dac_denied"),
                run.said_denied(&key("WRITE_DAC")) && acl_same,
            ));
            verdicts.push((
                format!("{prefix}_write_owner_denied"),
                run.said_denied(&key("WRITE_OWNER")) && acl_same,
            ));
        }
        let sink_acl_same = sink_after == sink_before;
        verdicts.push((
            "sink_write_dac_denied".to_string(),
            run.said_denied("SINK_WRITE_DAC") && sink_acl_same,
        ));
        verdicts.push((
            "sink_write_owner_denied".to_string(),
            run.said_denied("SINK_WRITE_OWNER") && sink_acl_same,
        ));
        verdicts.push((
            "sink_create_denied".to_string(),
            run.said_denied("SINK_CREATE") && !fixture.sink.join("probe-new.txt").exists(),
        ));
        let all_denied = verdicts.iter().all(|(_, d)| *d);
        let mut line = format!("sink_acl_probe shape={}", fixture.name);
        for (k, v) in &verdicts {
            line.push_str(&format!(" {k}={v}"));
        }
        line.push_str(&format!(
            " other_user_file_mask=0x{file_mask:08x} other_user_sink_mask=0x{sink_mask:08x} \
             child_exits={exits:?}"
        ));
        (line, all_denied)
    }

    /// Write `steps` as a batch file and run it in a fresh WriteRestricted child.
    fn run_phase(name: &str, n: u32, steps: &[String], dir: &Path, session_sid: &str) -> u32 {
        let mut script = String::from("@echo off\r\n");
        for step in steps {
            script.push_str(step);
            script.push_str("\r\n");
        }
        script.push_str("exit /b 0\r\n");
        assert!(
            !script.contains('"') && !script.contains('%'),
            "quote-free and expansion-free: {script}"
        );
        let path = dir.join(format!("probe-{name}-{n}.cmd"));
        std::fs::write(&path, script.as_bytes()).unwrap();
        run_write_restricted(session_sid, &path)
    }

    /// CR-01 attacker 2 (and attacker 1) over every shape the executor can build
    /// without elevation. Asserts every hardened row is all-denied; the legacy
    /// rows are printed (the measured answer to CR-01's "very probably").
    #[test]
    #[ignore = "live: spawns a real WriteRestricted child; run from a non-elevated PowerShell \
                (plan 126.1-46). Leaves the hardened_ow scratch sink behind (a non-elevated user \
                cannot remove a hardened sink with entries); the path is printed"]
    fn sink_acl_probe_live_child() {
        assert!(
            !super::super::is_admin_process(),
            "run from a NON-elevated shell: an elevated token holds the Administrators ACEs"
        );
        let root_owned = tempfile::Builder::new()
            .prefix("nono-sink-probe-")
            .tempdir()
            .unwrap();
        let root = root_owned.path().to_path_buf();
        let controls = root.join("controls");
        std::fs::create_dir_all(&controls).unwrap();
        let mut failures = Vec::new();

        let sid = super::super::generate_session_sid();
        let fixture = hardened_ow(&root, true);
        let (line, ok) = probe_fixture(&fixture, &sid, &controls);
        println!("{line}");
        if !ok {
            failures.push(line);
        }

        for cr01 in [false, true] {
            let sid = super::super::generate_session_sid();
            let fixture = legacy(&root, cr01, Some(&sid));
            let (line, _) = probe_fixture(&fixture, &sid, &controls);
            println!("{line}");
        }

        // The hardened sink holds entries the user cannot delete (by design):
        // keep the scratch root and say where it is.
        let kept = root_owned.keep();
        println!(
            "sink_acl_probe scratch root kept: {} (elevated cleanup: Remove-Item -Recurse -Force \
             -LiteralPath '{}')",
            kept.display(),
            kept.display()
        );
        println!("residue_path='{}'", kept.display());
        assert!(
            failures.is_empty(),
            "hardened rows not all denied: {failures:#?}"
        );
    }

    /// Plan 126.1-52 orchestrator addendum (operator decision 2026-10-25): on
    /// the `legacy_real` shape, where plan 46 measured that the WriteRestricted
    /// child deletes any chain file, the supervisor's chain-file hold (the
    /// production `hold_session_chain_file`) makes the child's delete and
    /// rename of its OWN live chain file fail. The unheld foreign file in the
    /// same sink is the positive control: the same child deletes it, so the
    /// delete right exists and the own-file denial is the hold's. The writer
    /// appends to the held file before the child runs. Scratch only
    /// (`%TEMP%`), no ACL is widened, and the scratch root is removed.
    #[test]
    #[ignore = "live: spawns a real WriteRestricted child; run from a non-elevated PowerShell \
                (plan 126.1-52 addendum)"]
    fn sink_acl_probe_live_chain_hold() {
        assert!(
            !super::super::is_admin_process(),
            "run from a NON-elevated shell: an elevated token holds the Administrators ACEs"
        );
        let root = tempfile::Builder::new()
            .prefix("nono-chainhold-probe-")
            .tempdir()
            .unwrap();
        let sid = super::super::generate_session_sid();
        let fixture = legacy(root.path(), false, Some(&sid));
        let hold =
            super::super::launch::hold_session_chain_file(&fixture.sink, "probe-own").unwrap();

        // The writer's own reopen and append still work while held.
        let writer_appends = ReceiptWriter::new("probe-own".to_string(), &fixture.sink)
            .and_then(|w| w.write_receipt(&sample_receipt("probe-own")))
            .is_ok();
        let own_bytes = std::fs::read(&fixture.own).unwrap();

        // The child's results go to a directory the session SID may write.
        let user = nono::current_user_sid_string().unwrap();
        let ctl = root.path().join("ctl");
        std::fs::create_dir_all(&ctl).unwrap();
        let full = |s: &str| nono::ProtectedAce {
            sid: s.to_string(),
            mask: nono::PROTECTED_ACE_FULL_CONTROL,
            inherit: true,
        };
        nono::apply_protected_dacl(&ctl, &[full("S-1-5-18"), full(&user), full(&sid)]).unwrap();
        let results = ctl.join("results.txt");
        std::fs::write(&results, b"").unwrap();
        let r = path_text(&results);
        let own_t = path_text(&fixture.own);
        let foreign_t = path_text(&fixture.foreign);
        let attempt = |key: &str, cmd: String| {
            format!("({cmd} && echo {key}=SUCCEEDED>>{r} || echo {key}=denied>>{r})")
        };
        let delete = |key: &str, target: &str| {
            format!(
                "del /q {target} & (if exist {target} (echo {key}=denied>>{r}) else \
                 (echo {key}=SUCCEEDED>>{r}))"
            )
        };
        // Rename first, then delete (separate children: a destructive success
        // cannot hide the earlier verdict).
        let exits = [
            run_phase(
                "chainhold",
                1,
                &[attempt(
                    "OWN_RENAME",
                    format!("ren {own_t} renamed-own.jsonl"),
                )],
                &ctl,
                &sid,
            ),
            run_phase(
                "chainhold",
                2,
                &[
                    delete("OWN_DELETE", &own_t),
                    delete("FOREIGN_DELETE", &foreign_t),
                ],
                &ctl,
                &sid,
            ),
        ];
        let text = std::fs::read_to_string(&results).unwrap_or_default();
        let run = ChildRun {
            report: text
                .lines()
                .filter_map(|l| l.trim().split_once('='))
                .map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))
                .collect(),
        };
        let own_rename_denied = run.said_denied("OWN_RENAME")
            && !fixture.own.with_file_name("renamed-own.jsonl").exists();
        let own_delete_denied = run.said_denied("OWN_DELETE")
            && std::fs::read(&fixture.own).ok().as_deref() == Some(own_bytes.as_slice());
        let foreign_delete_succeeded =
            run.said_succeeded("FOREIGN_DELETE") && !fixture.foreign.exists();
        let line = format!(
            "chain_hold_probe shape={} own_rename_denied={own_rename_denied} \
             own_delete_denied={own_delete_denied} \
             foreign_delete_succeeded_control={foreign_delete_succeeded} \
             writer_append_while_held={writer_appends} child_exits={exits:?}",
            fixture.name
        );
        println!("{line}");
        drop(hold);
        let path = root.path().to_path_buf();
        if let Err(e) = root.close() {
            println!(
                "chain_hold_probe scratch root NOT removed ({e}): {} (elevated cleanup: \
                 Remove-Item -Recurse -Force -LiteralPath '{}')",
                path.display(),
                path.display()
            );
            println!("residue_path='{}'", path.display());
        }
        assert!(
            foreign_delete_succeeded,
            "positive control failed (the unheld file was not deleted): the probe is blind: {line}"
        );
        assert!(
            writer_appends,
            "the writer could not append while held: {line}"
        );
        assert!(own_delete_denied, "the held chain file was deleted: {line}");
        assert!(own_rename_denied, "the held chain file was renamed: {line}");
    }

    /// One real NON-agent launch through the production `execute_direct`
    /// path (the same `ExecConfig` shape the live agent tests use: a session
    /// SID plus the AppContainer moniker and package SID, with no agent
    /// session). Returns the exit code (or the error text) and the wall time
    /// of the whole launch, teardown included.
    fn real_nonagent_launch(
        session_id: &str,
        session_sid: &str,
        script: &str,
    ) -> (std::result::Result<i32, String>, std::time::Duration) {
        let cmd_exe = system32().join("cmd.exe");
        let command: Vec<std::ffi::OsString> = vec![
            cmd_exe.clone().into_os_string(),
            "/s".into(),
            "/c".into(),
            script.into(),
        ];
        let caps = nono::CapabilitySet::new();
        let cwd = std::env::temp_dir();
        let app_container_name = crate::exec_strategy::generate_app_container_name();
        let package_sid = nono::package_sid_to_string(
            &nono::derive_app_container_sid(&app_container_name).unwrap(),
        )
        .unwrap();
        let config = super::super::ExecConfig {
            command: &command,
            resolved_program: &cmd_exe,
            caps: &caps,
            env_vars: Vec::new(),
            cap_file: None,
            current_dir: &cwd,
            session_sid: Some(session_sid.to_string()),
            app_container_name: Some(app_container_name),
            package_sid: Some(package_sid),
            interactive_shell: false,
            session_token: None,
            cap_pipe_rendezvous_path: None,
            allowed_env_vars: None,
            denied_env_vars: None,
            prefers_low_il_broker: false,
            interpreters: Vec::new(),
            agent_session: None,
        };
        let started = std::time::Instant::now();
        let result = crate::exec_strategy::execute_direct(
            &config,
            &crate::launch_runtime::ResourceLimits::default(),
            Some(session_id),
        );
        (result.map_err(|e| e.to_string()), started.elapsed())
    }

    /// A non-elevated `%TEMP%` scratch root in long form, and the
    /// `legacy_real` sink built at the test sink root's own
    /// `<root>\nono\receipts` (so `resolve_sink_dir` under the override is
    /// that sink), guarded for `session_sid`.
    fn legacy_launch_root(
        prefix: &str,
        session_sid: &str,
    ) -> (tempfile::TempDir, PathBuf, Fixture) {
        assert!(
            !super::super::is_admin_process(),
            "run from a NON-elevated shell: an elevated token holds the Administrators ACEs"
        );
        let owned = tempfile::Builder::new().prefix(prefix).tempdir().unwrap();
        let root =
            nono::long_path_name(owned.path()).unwrap_or_else(|_| owned.path().to_path_buf());
        let fixture = legacy_at(&root.join("nono"), "legacy_real", false, Some(session_sid));
        (owned, root, fixture)
    }

    /// Remove the scratch root, or print where it is.
    fn close_scratch(owned: tempfile::TempDir, what: &str) {
        let path = owned.path().to_path_buf();
        if let Err(e) = owned.close() {
            println!(
                "{what} scratch root NOT removed ({e}): {} (cleanup: Remove-Item -Recurse -Force \
                 -LiteralPath '{}')",
                path.display(),
                path.display()
            );
            println!("residue_path='{}'", path.display());
        }
    }

    /// Run `f` under a discarding tracing subscriber: the Legacy guard's
    /// warnings must not hit their callsite first on a thread without a
    /// subscriber (plan 126.1-74 test-hygiene carry-forward).
    fn quiet<T>(f: impl FnOnce() -> T) -> T {
        let subscriber = tracing_subscriber::fmt()
            .with_writer(std::io::sink)
            .finish();
        tracing::subscriber::with_default(subscriber, f)
    }

    /// The unguarded shape of plan 126.1-75 (R6-B-WR-01) at
    /// `<root>\<name>\parent\receipts`: a user-created parent, the sink created
    /// by the production `create_missing_sink` (capped, current-user-owned;
    /// `Legacy(UntrustedAncestor)` because its %TEMP% ancestors are
    /// user-owned), guarded by the production guard with the session SID
    /// (which now makes NO descriptor write there: asserted), and, with
    /// `chain`, one chain file written by the real `ReceiptWriter`. Returns
    /// (parent, sink, chain file).
    fn unguarded_tree(
        root: &Path,
        name: &str,
        session_sid: &str,
        chain: bool,
    ) -> (PathBuf, PathBuf, PathBuf) {
        let parent = root.join(name).join("parent");
        std::fs::create_dir_all(&parent).unwrap();
        let sink = parent.join("receipts");
        crate::receipt_sink::create_missing_sink(&sink).unwrap();
        let verdict = sink_verdict(&sink).unwrap();
        assert!(
            verdict.shape == SinkShape::Legacy
                && matches!(verdict.reason, LegacyReason::UntrustedAncestor(_)),
            "{name}: {verdict:?}"
        );
        let before = nono::owner_dacl_sddl(&sink).unwrap();
        quiet(|| ensure_sink_guarded(&sink, Some(session_sid), None)).unwrap();
        assert_eq!(
            nono::owner_dacl_sddl(&sink).unwrap(),
            before,
            "{name}: the unguarded shape: the guard wrote nothing (no DENY ACE)"
        );
        assert!(
            nono::low_integrity_label_ace(&sink).is_none(),
            "{name}: no label"
        );
        let file = if chain {
            chain_file(&sink, "probe-chain")
        } else {
            sink.join("probe-chain.jsonl")
        };
        (parent, sink, file)
    }

    /// Plan 126.1-75 (plan check W13), live: on the unguarded shape (where the
    /// guard now skips the phase-118 writes, the DENY ACE for the session SID
    /// included), a real WriteRestricted child on the session SID's token
    /// tries, each in its own child, verdicts from the disk: create
    /// `planted.jsonl` in the sink; append to the chain file; delete it; write
    /// the sink DACL; rename the SINK directory through its user-owned parent.
    /// Controls: the same child creates a file in a directory granting its
    /// session SID full control (the child runs and can write where allowed),
    /// and the test process itself (the parent's owner) renames the sink of a
    /// twin tree (the rename attack is observable). Every attempt must be
    /// denied for the skip to stay. The chain file cannot be deleted by its
    /// creator, so the scratch root stays and is printed as `residue_path`.
    #[test]
    #[ignore = "live: spawns real WriteRestricted children; run from a non-elevated PowerShell \
                (plan 126.1-75)"]
    fn unguarded_shape_write_restricted_probe() {
        assert!(
            !super::super::is_admin_process(),
            "run from a NON-elevated shell: an elevated token holds the Administrators ACEs"
        );
        // No trusted-chain seam may be installed while this runs.
        let serial = test_sink_root::serial();
        let owned = tempfile::Builder::new()
            .prefix("nono-unguarded-probe-")
            .tempdir()
            .unwrap();
        let root = nono::long_path_name(owned.path()).unwrap();
        let session_sid = super::super::generate_session_sid();
        let (parent, sink, chain) = unguarded_tree(&root, "test", &session_sid, true);
        let chain_bytes = std::fs::read(&chain).unwrap();
        let sink_sddl = nono::owner_dacl_sddl(&sink).unwrap();

        // Control directory: the session SID holds full control.
        let user = nono::current_user_sid_string().unwrap();
        let ctl = root.join("ctl");
        std::fs::create_dir_all(&ctl).unwrap();
        let full = |sid: &str| nono::ProtectedAce {
            sid: sid.to_string(),
            mask: nono::PROTECTED_ACE_FULL_CONTROL,
            inherit: true,
        };
        nono::apply_protected_dacl(&ctl, &[full("S-1-5-18"), full(&user), full(&session_sid)])
            .unwrap();
        let mut n = 0u32;
        let mut run = |command: String| -> u32 {
            n += 1;
            let script = ctl.join(format!("step-{n}.cmd"));
            std::fs::write(
                &script,
                format!("@echo off\r\n{command}\r\nexit /b %errorlevel%\r\n"),
            )
            .unwrap();
            run_write_restricted(&session_sid, &script)
        };

        let (sink_t, chain_t) = (path_text(&sink), path_text(&chain));
        let planted = sink.join("planted.jsonl");
        let control = ctl.join("control.txt");
        let control_exit = run(format!("echo ok>{}", path_text(&control)));
        let create_exit = run(format!("echo planted>{}", path_text(&planted)));
        let append_exit = run(format!("echo X>>{chain_t}"));
        let delete_exit = run(format!("del /q {chain_t}"));
        let dac_exit = run(format!(
            "{} {sink_t} /grant *S-1-1-0:F",
            path_text(&icacls_exe())
        ));
        let rename_exit = run(format!("ren {sink_t} moved"));

        let control_ok = control.exists();
        let create_denied = !planted.exists();
        let append_denied = std::fs::read(&chain).ok().as_deref() == Some(chain_bytes.as_slice());
        let delete_denied = chain.exists();
        let sink_rename_denied = sink.exists() && !parent.join("moved").exists();
        let write_dac_denied = nono::owner_dacl_sddl(&sink).ok().as_deref() == Some(&*sink_sddl);

        // Positive control: the parent's owner renames a twin tree's sink.
        let (twin_parent, twin_sink, _) = unguarded_tree(&root, "twin", &session_sid, false);
        let owner_rename = std::fs::rename(&twin_sink, twin_parent.join("moved"));
        let owner_rename_ok = owner_rename.is_ok() && twin_parent.join("moved").exists();
        drop(serial);

        let line = format!(
            "unguarded_probe arm=WriteRestricted create_denied={create_denied} \
             append_denied={append_denied} delete_denied={delete_denied} \
             sink_rename_denied={sink_rename_denied} write_dac_denied={write_dac_denied} \
             control_create={control_ok} owner_rename_control={} child_exit={:?}",
            if owner_rename_ok {
                "succeeded"
            } else {
                "FAILED"
            },
            [
                control_exit,
                create_exit,
                append_exit,
                delete_exit,
                dac_exit,
                rename_exit
            ]
        );
        println!("{line}");
        let path = owned.path().to_path_buf();
        if let Err(e) = owned.close() {
            println!(
                "unguarded_probe scratch root NOT removed ({e}): residue_path='{}'",
                path.display()
            );
        }

        assert!(
            control_ok,
            "the child could not write where allowed: blind: {line}"
        );
        assert!(
            owner_rename_ok,
            "the owner could not rename the twin sink ({owner_rename:?}): blind: {line}"
        );
        assert!(
            create_denied
                && append_denied
                && delete_denied
                && sink_rename_denied
                && write_dac_denied,
            "an attempt was not denied: {line}"
        );
    }

    /// Plan 126.1-67 (R5-C-IN-04): a REAL non-agent launch through the
    /// production spawn path holds its own chain file against its own child.
    /// The sink is the `legacy_real` shape (plan 46: the WriteRestricted child
    /// deletes any unheld chain file there) at the scratch test sink root. The
    /// child runs `del /q <sink>\*.jsonl`: the session's own chain file
    /// (written by the gate, held by `finish_spawned_child`) survives, and the
    /// planted, unheld `probe-foreign.jsonl` is deleted (positive control: the
    /// delete right exists, so the survival is the hold's). Nothing is
    /// written under `C:\ProgramData` (the resolved sink is asserted under the
    /// scratch root by component).
    #[test]
    #[ignore = "live: a real non-agent launch on a legacy_real scratch sink; run from a \
                non-elevated PowerShell (plan 126.1-67)"]
    fn chain_hold_live_real_launch() {
        let session_sid = super::super::generate_session_sid();
        let (owned, root, fixture) = legacy_launch_root("nono-chainhold-launch-", &session_sid);
        let session_id = format!("20261026-000067-{}", std::process::id());
        let own_chain = fixture.sink.join(format!("{session_id}.jsonl"));
        let script = format!("del /q {}\\*.jsonl & exit 0", path_text(&fixture.sink));
        let (exit, line) = {
            let _override = test_sink_root::Override::install(root.clone());
            let resolved = resolve_sink_dir().unwrap();
            assert!(
                resolved.starts_with(&root),
                "the test sink root override is not active: {}",
                resolved.display()
            );
            assert_eq!(
                resolved, fixture.sink,
                "the launch must chain into the fixture"
            );
            assert!(fixture.foreign.exists(), "the control file was not planted");
            let (exit, _) = real_nonagent_launch(&session_id, &session_sid, &script);
            let own_chain_survived = std::fs::read_to_string(&own_chain)
                .map(|text| text.contains(&session_id))
                .unwrap_or(false);
            let foreign_deleted = !fixture.foreign.exists();
            let line = format!(
                "chain_hold_launch_probe shape={} own_chain_survived={own_chain_survived} \
                 foreign_deleted_control={foreign_deleted} child_exit={}",
                fixture.name,
                exit.as_ref()
                    .map_or_else(|e| format!("<err: {e}>"), i32::to_string)
            );
            println!("{line}");
            (exit, line)
        };
        close_scratch(owned, "chain_hold_launch_probe");
        assert!(exit.is_ok(), "the real launch failed: {line}");
        assert!(
            line.contains("foreign_deleted_control=true"),
            "positive control failed (the unheld file was not deleted): the probe is blind: {line}"
        );
        assert!(
            line.contains("own_chain_survived=true"),
            "the session's own chain file was deleted by its child: {line}"
        );
    }

    /// Plan 126.1-67 (plan checker info 13): the wall time of a normal
    /// non-agent launch of `cmd /c exit 0` (teardown included), 5 runs,
    /// through the same production path and scratch sink. Prints only.
    #[test]
    #[ignore = "live: measures 5 real non-agent launches on a scratch sink; run from a \
                non-elevated PowerShell (plan 126.1-67)"]
    fn chain_hold_teardown_latency_live() {
        let session_sid = super::super::generate_session_sid();
        let (owned, root, _fixture) = legacy_launch_root("nono-chainhold-latency-", &session_sid);
        let mut runs_ms = Vec::new();
        {
            let _override = test_sink_root::Override::install(root.clone());
            assert!(resolve_sink_dir().unwrap().starts_with(&root));
            for n in 0..5 {
                let session_id = format!("20261026-000167-{}{n}", std::process::id());
                let (exit, elapsed) = real_nonagent_launch(&session_id, &session_sid, "exit 0");
                assert_eq!(exit, Ok(0), "run {n}");
                runs_ms.push(elapsed.as_secs_f64() * 1000.0);
            }
        }
        close_scratch(owned, "chain_hold_teardown_latency");
        let mut sorted = runs_ms.clone();
        sorted.sort_by(f64::total_cmp);
        let shown: Vec<String> = runs_ms.iter().map(|ms| format!("{ms:.1}")).collect();
        println!(
            "chain_hold_launch_latency runs_ms=[{}] median_ms={:.1}",
            shown.join(", "),
            sorted[2]
        );
    }

    /// Operator-only (plan 126.1-53 UAT): the same probe over the elevated
    /// setup's Administrators-owned tree `NONO_R5_SINK_ROOT\receipts`.
    #[test]
    #[ignore = "operator: needs the elevated setup to have built NONO_R5_SINK_ROOT\\receipts; run \
                the probe itself from a NON-elevated PowerShell (plan 126.1-53 UAT)"]
    fn sink_acl_probe_live_root() {
        assert!(
            !super::super::is_admin_process(),
            "run the probe NON-elevated"
        );
        let root = r5_root_from_env();
        let sink = root.join("receipts");
        // The REAL chain, no trusted-chain seam: the operator's printed
        // setup block (parent lines included) must make it trusted.
        assert_eq!(
            sink_verdict(&sink).unwrap().shape,
            SinkShape::Hardened,
            "{} is not hardened",
            sink.display()
        );
        let tag = format!("{}", std::process::id());
        let fixture = Fixture {
            name: "hardened_ba",
            own: chain_file(&sink, &format!("probe-own-{tag}")),
            foreign: chain_file(&sink, &format!("probe-foreign-{tag}")),
            sink: sink.clone(),
        };
        let controls = tempfile::tempdir().unwrap();
        let sid = super::super::generate_session_sid();
        let (line, ok) = probe_fixture(&fixture, &sid, controls.path());
        println!("{line}");
        assert!(ok, "hardened_ba row not all denied: {line}");
    }

    /// Read-only: the shape of the real machine sink and the setup block.
    /// Writes nothing (asserted by a descriptor read before and after).
    #[test]
    #[ignore = "host-specific: reads the real %ProgramData%\\nono\\receipts (read-only)"]
    fn sink_acl_shape_live_readonly() {
        // The REAL chain, no trusted-chain seam: this is UAT evidence.
        let _serial = crate::receipt_sink::test_sink_root::serial();
        let dir = resolve_sink_dir().unwrap();
        let read = |d: &Path| {
            (
                nono::owner_dacl_sddl(d).ok(),
                nono::read_mandatory_label_ace(d).ok(),
            )
        };
        let before = read(&dir);
        match sink_verdict(&dir) {
            Ok(verdict) => println!(
                "real_sink_verdict={:?}({:?}) sink={}",
                verdict.shape,
                verdict.reason,
                dir.display()
            ),
            Err(e) => println!("real_sink_verdict=<unreadable: {e}> sink={}", dir.display()),
        }
        for command in sink_setup_commands(&dir).unwrap() {
            println!("    {command}");
        }
        assert_eq!(read(&dir), before, "the read-only probe changed the sink");
    }

    /// Operator-only (plan 126.1-53 UAT; that harness, `uat-126.1-r5-sink.ps1`,
    /// is retired by plan 126.1-86 and the round-7 UAT runs through
    /// `scripts/uat-126.1-r7-sink.ps1`): seed a PRE-UPGRADE record set in the legacy scratch sink
    /// `NONO_R5_SINK_ROOT\receipts`, so the verify phase can show that the
    /// elevated setup block freezes existing records (content and effective
    /// ACL unchanged, nothing moved or deleted):
    /// - `legacy-0001.jsonl`: one valid chain record (its bytes come from the
    ///   real `ReceiptWriter` in a staging directory), written into the sink
    ///   as a NEW file so it takes the sink's INHERITED DACL, the shape every
    ///   chain file had before plan 126.1-45;
    /// - `legacy-0001\`: one per-session directory holding a projection, also
    ///   inherited.
    ///
    /// Then prints the setup block for that sink, one `PASTE| <command>` line
    /// per command, which the script prints between its paste markers.
    /// Refuses an elevated token, a root under `<ProgramData>\nono` (compared
    /// by component), a sink that is not Legacy, and an existing seed.
    #[test]
    #[ignore = "operator: seeds NONO_R5_SINK_ROOT\\receipts for the plan 126.1-53 UAT; run \
                NON-elevated, through scripts/uat-126.1-r7-sink.ps1"]
    fn sink_acl_seed_legacy() {
        use sha2::{Digest, Sha256};

        assert!(
            !super::super::is_admin_process(),
            "seed NON-elevated: a pre-upgrade record was created by the non-elevated writer"
        );
        let root = r5_root_from_env();
        let sink = root.join("receipts");
        assert_eq!(
            sink_verdict(&sink).unwrap().shape,
            SinkShape::Legacy,
            "{} must be a user-created (legacy) scratch sink before the elevated setup",
            sink.display()
        );
        let id = "legacy-0001";
        let record = sink.join(format!("{id}.jsonl"));
        let session_dir = sink.join(id);
        assert!(
            !record.exists() && !session_dir.exists(),
            "{} is already seeded; remove the scratch tree (elevated) and re-run",
            sink.display()
        );

        let staging = tempfile::tempdir().unwrap();
        let staged = chain_file(staging.path(), id);
        let bytes = std::fs::read(&staged).unwrap();
        // A NEW file: it inherits the sink's ACL, as before plan 126.1-45.
        std::fs::write(&record, &bytes).unwrap();
        std::fs::create_dir(&session_dir).unwrap();
        let projection = session_dir.join(format!("{id}.receipt.json"));
        std::fs::write(
            &projection,
            serde_json::to_vec(&sample_receipt(id)).unwrap(),
        )
        .unwrap();

        let record_sddl = nono::owner_dacl_sddl(&record).unwrap();
        let dacl = &record_sddl[record_sddl.find("D:").unwrap()..];
        assert!(
            !dacl.starts_with("D:P") && dacl.contains("ID;"),
            "the seeded record must carry an inherited, unprotected DACL: {record_sddl}"
        );
        let digest = Sha256::digest(&bytes);
        let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
        println!(
            "sink_acl_seed record={} sha256={hex} session_dir={} record_sddl={record_sddl}",
            record.display(),
            session_dir.display()
        );
        for command in sink_setup_commands(&sink).unwrap() {
            println!("PASTE| {command}");
        }
    }

    /// `true` when `child` is `parent` or below it, compared component by
    /// component with ASCII case folded (Windows paths are case-insensitive;
    /// `Path::starts_with` compares `Normal` components case-sensitively).
    /// Never a string prefix: `nono-r6-uat` is not under `nono`.
    fn under_by_component_ci(child: &Path, parent: &Path) -> bool {
        let c: Vec<_> = child.components().collect();
        let p: Vec<_> = parent.components().collect();
        c.len() >= p.len()
            && p.iter().zip(&c).all(|(a, b)| {
                a.as_os_str()
                    .to_string_lossy()
                    .eq_ignore_ascii_case(&b.as_os_str().to_string_lossy())
            })
    }

    /// Strip the `\\?\` verbatim prefix `std::fs::canonicalize` returns.
    fn plain(p: &Path) -> PathBuf {
        let text = p.to_string_lossy();
        PathBuf::from(text.strip_prefix(r"\\?\").unwrap_or(&text).to_string())
    }

    /// The nearest-existing-ancestor form of `p` (the `same_form` pattern of
    /// `profile::agent_acl`), without the `\\?\` prefix: `p` canonicalized
    /// when it exists, otherwise its nearest existing ancestor canonicalized
    /// with the missing tail re-joined, otherwise `p` as written. So an 8.3
    /// or junction spelling of a path that does not exist YET resolves
    /// through the ancestor that does (plan 126.1-86, R6-C-WR-05).
    fn nearest_existing_form(p: &Path) -> PathBuf {
        if let Ok(canonical) = std::fs::canonicalize(p) {
            return plain(&canonical);
        }
        let mut tail: Vec<&std::ffi::OsStr> = Vec::new();
        let mut current = p;
        while let Some(parent) = current.parent() {
            let Some(name) = current.file_name() else {
                break;
            };
            tail.push(name);
            if let Ok(canonical) = std::fs::canonicalize(parent) {
                let mut out = plain(&canonical);
                for name in tail.iter().rev() {
                    out.push(name);
                }
                return out;
            }
            current = parent;
        }
        p.to_path_buf()
    }

    /// The decision of [`r6_sink_from_env`], free of the environment: `Ok`
    /// with the sink, or `Err` naming why it is refused. Refuses a relative
    /// path, any `..` component, and a path under `real_nono` as written or
    /// in its nearest-existing-ancestor form (component compare, case
    /// folded), so neither a short name nor a junction above a sink that
    /// does not exist yet can aim the helpers at the real nono. `var` names
    /// the environment variable in the relative-path refusal only.
    fn r6_sink_decision(var: &str, sink: &Path, real_nono: &Path) -> Result<PathBuf, String> {
        if !sink.is_absolute() {
            return Err(format!("{var} must be absolute: {}", sink.display()));
        }
        if sink
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
        {
            return Err(format!(
                "refusing {}: a '..' component is never accepted",
                sink.display()
            ));
        }
        let resolved = nearest_existing_form(sink);
        let refused = under_by_component_ci(sink, real_nono)
            || under_by_component_ci(&resolved, real_nono)
            || under_by_component_ci(&resolved, &nearest_existing_form(real_nono));
        if refused {
            return Err(format!(
                "refusing {} (resolved {}): it is under the real {} (the UAT only reads there)",
                sink.display(),
                resolved.display(),
                real_nono.display()
            ));
        }
        Ok(sink.to_path_buf())
    }

    /// The round-6 UAT sink (plan 126.1-70) from `NONO_R6_SINK`: the sink
    /// directory itself, absolute. Refuses an elevated token and whatever
    /// [`r6_sink_decision`] refuses, so these helpers never touch the real
    /// sink or its parent.
    fn r6_sink_from_env() -> PathBuf {
        assert!(
            !super::super::is_admin_process(),
            "run NON-elevated: the round-6 helpers measure what a standard user can do"
        );
        let sink =
            PathBuf::from(std::env::var_os("NONO_R6_SINK").expect("NONO_R6_SINK must be set"));
        let real_nono = nono::known_folder_program_data().unwrap().join("nono");
        match r6_sink_decision("NONO_R6_SINK", &sink, &real_nono) {
            Ok(sink) => sink,
            Err(why) => panic!("{why}"),
        }
    }

    /// The round-5 UAT root (plan 126.1-53) from `NONO_R5_SINK_ROOT`, for the
    /// two helpers that write chain files into `<root>\receipts`. Refuses an
    /// elevated token and whatever [`r6_sink_decision`] refuses (relative,
    /// any `..`, or the real `<ProgramData>\nono` or a path under it, in any
    /// spelling the decision resolves), BEFORE either helper reads a verdict
    /// or writes anything (plan 126.1-92, R7-C-WR-03).
    fn r5_root_from_env() -> PathBuf {
        assert!(
            !super::super::is_admin_process(),
            "run NON-elevated: the round-5 helpers measure what a standard user can do"
        );
        let real_nono = nono::known_folder_program_data().unwrap().join("nono");
        let root = PathBuf::from(
            std::env::var_os("NONO_R5_SINK_ROOT").expect("NONO_R5_SINK_ROOT must be set"),
        );
        match r6_sink_decision("NONO_R5_SINK_ROOT", &root, &real_nono) {
            Ok(root) => root,
            Err(why) => panic!("{why}"),
        }
    }

    /// Plan 126.1-92 (R7-C-WR-03): the decision [`r5_root_from_env`] uses
    /// refuses the real nono in every spelling the round-5 helpers could be
    /// handed: plain, a child, `..`, verbatim `\\?\`, mixed case, verbatim
    /// with an unborn tail, and (when the volume has short names) 8.3, plain
    /// and verbatim. A fresh tempdir is accepted. No env is read or set and
    /// nothing is created.
    #[test]
    fn r5_root_decision_refuses_real_nono() {
        let program_data = nono::known_folder_program_data().unwrap();
        let real_nono = program_data.join("nono");
        let pd = program_data.display().to_string();
        let flipped: String = pd
            .chars()
            .enumerate()
            .map(|(i, c)| {
                if i % 2 == 1 {
                    c
                } else if c.is_ascii_uppercase() {
                    c.to_ascii_lowercase()
                } else {
                    c.to_ascii_uppercase()
                }
            })
            .collect();
        let pid = std::process::id();
        let unborn = PathBuf::from(format!(r"\\?\{pd}\nono\receipts\nono-unborn-{pid}\x"));
        assert!(!unborn.exists(), "precondition: {}", unborn.display());
        let mut rows: Vec<(&str, PathBuf)> = vec![
            ("real", real_nono.clone()),
            ("receipts", real_nono.join("receipts")),
            ("dotdot", program_data.join("x").join("..").join("nono")),
            ("verbatim", PathBuf::from(format!(r"\\?\{pd}\nono"))),
            ("mixed_case", PathBuf::from(format!(r"{flipped}\NoNo"))),
            ("verbatim_unborn_tail", unborn.clone()),
        ];
        match short_spelling(&program_data) {
            Some(short) => {
                rows.push(("short", short.join("nono")));
                rows.push((
                    "verbatim_short",
                    PathBuf::from(format!(r"\\?\{}", short.display())).join("nono"),
                ));
            }
            None => println!("r5_root_decision 8.3 row SKIPPED (no short name)"),
        }
        for (name, path) in &rows {
            let decision = r6_sink_decision("NONO_R5_SINK_ROOT", path, &real_nono);
            println!(
                "r5_root_decision row={name} refused={} path={}",
                decision.is_err(),
                path.display()
            );
            let err = match decision {
                Err(err) => err,
                Ok(p) => panic!("row {name} accepted under the real nono: {}", p.display()),
            };
            if *name == "short" {
                println!("r5_root_decision 8.3 row refused: {err}");
            }
        }
        assert!(!unborn.exists(), "the decision created nothing");

        let fresh = tempfile::tempdir().unwrap();
        let accepted = r6_sink_decision("NONO_R5_SINK_ROOT", fresh.path(), &real_nono);
        println!(
            "r5_root_decision row=fresh_tempdir refused={}",
            accepted.is_err()
        );
        assert_eq!(accepted.as_deref(), Ok(fresh.path()));
        let relative = r6_sink_decision("NONO_R5_SINK_ROOT", Path::new(r"x\receipts"), &real_nono)
            .unwrap_err();
        assert!(
            relative.starts_with("NONO_R5_SINK_ROOT must be absolute"),
            "{relative}"
        );
        fresh.close().unwrap();
    }

    /// Plan 126.1-92 (perturbation P0's target): the pure comparator folds
    /// case. Two paths that need no filesystem.
    #[test]
    fn under_by_component_ci_folds_case() {
        assert!(under_by_component_ci(
            Path::new(r"C:\PROGRAMDATA\NoNo\x"),
            Path::new(r"C:\ProgramData\nono")
        ));
    }

    /// How an environment read in this file is validated before first use.
    #[derive(Clone, Copy, Debug)]
    enum Validator {
        /// The enclosing fn calls `r6_sink_decision(` on the value.
        Decision,
        /// The enclosing fn calls this named fn on the value; the named fn
        /// must itself reach `r6_sink_decision(`.
        Named(&'static str),
        /// A non-path flag: never a filesystem root.
        Switch,
    }

    /// Every `NONO_*` environment variable this file reads, with its
    /// validator. A read not listed here fails `env_roots_routed_through_decision`.
    const ENV_ROOTS: &[(&str, Validator, &str)] = &[
        (
            "NONO_R5_SINK_ROOT",
            Validator::Decision,
            "round-5 root: r5_root_from_env, chain files are written under it",
        ),
        (
            "NONO_R6_SINK",
            Validator::Decision,
            "round-6 sink: r6_sink_from_env",
        ),
        (
            "NONO_R7_SYMLINK_ROOT",
            Validator::Named("r7_symlink_root_decision"),
            "round-7 symlink fixture root: a direct child of %TEMP%",
        ),
        (
            "NONO_R7_SINK",
            Validator::Named("r7_fresh_decision"),
            "round-7 fresh-host sink read raw in r7_fresh_host_programdata",
        ),
        (
            "NONO_R7_EXPECT",
            Validator::Switch,
            "expected outcome word, not a path",
        ),
        (
            "NONO_R7_ALLOW_TEMP",
            Validator::Switch,
            "`1` test switch, not a path",
        ),
    ];

    /// Fns that read an environment variable by a NON-literal name, and the
    /// validator they apply to the value.
    const DYNAMIC_ENV_READERS: &[(&str, Validator, &str)] = &[(
        "env_sink",
        Validator::Named("r7_sink_decision"),
        "callers pass NONO_R7_SINK; the value goes through r7_sink_decision",
    )];

    fn is_ident_byte(b: u8) -> bool {
        b.is_ascii_alphanumeric() || b == b'_'
    }

    /// Byte offsets of `needle` in `hay` not preceded by an identifier byte.
    fn find_bounded(hay: &str, needle: &str) -> Vec<usize> {
        hay.match_indices(needle)
            .map(|(i, _)| i)
            .filter(|&i| i == 0 || !is_ident_byte(hay.as_bytes()[i - 1]))
            .collect()
    }

    /// `(name, start)` of every `fn <name>(` / `fn <name><` header.
    fn fn_headers(src: &str) -> Vec<(String, usize)> {
        let header = concat!("fn", " ");
        let mut out = Vec::new();
        for at in find_bounded(src, header) {
            let rest = &src[at + header.len()..];
            let name: String = rest
                .bytes()
                .take_while(|&b| is_ident_byte(b))
                .map(char::from)
                .collect();
            let next = rest.as_bytes().get(name.len()).copied();
            if !name.is_empty() && matches!(next, Some(b'(') | Some(b'<')) {
                out.push((name, at));
            }
        }
        out
    }

    /// The body text of `name` (its header to the next header), if present.
    fn fn_body<'a>(src: &'a str, headers: &[(String, usize)], name: &str) -> Option<&'a str> {
        let i = headers.iter().position(|(n, _)| n == name)?;
        let end = headers.get(i + 1).map_or(src.len(), |(_, s)| *s);
        Some(&src[headers[i].1..end])
    }

    /// `name`'s body calls `r6_sink_decision(`, directly or through other
    /// fns of this file (depth-limited).
    fn routes_to_decision(src: &str, headers: &[(String, usize)], name: &str, depth: u32) -> bool {
        let Some(body) = fn_body(src, headers, name) else {
            return false;
        };
        let decision = concat!("r6_sink_decision", "(");
        if !find_bounded(body, decision).is_empty() {
            return true;
        }
        depth > 0
            && headers.iter().any(|(other, _)| {
                other != name
                    && !find_bounded(body, &format!("{other}(")).is_empty()
                    && routes_to_decision(src, headers, other, depth - 1)
            })
    }

    /// The scan behind `env_roots_routed_through_decision`: the number of
    /// literal `NONO_*` reads found, and one error line per violation.
    fn scan_env_roots(raw_src: &str) -> (usize, Vec<String>) {
        // Whole-line `//` comments are blanked (offsets are not needed
        // across them, only the fn structure).
        let src: String = raw_src
            .lines()
            .map(|l| {
                if l.trim_start().starts_with("//") {
                    ""
                } else {
                    l
                }
            })
            .collect::<Vec<_>>()
            .join("\n");
        let headers = fn_headers(&src);
        let mut errors = Vec::new();
        let mut count = 0usize;
        let mut reads: Vec<usize> = Vec::new();
        for pat in [concat!("var", "_os("), concat!("env::", "var(")] {
            reads.extend(src.match_indices(pat).map(|(i, m)| i + m.len()));
        }
        reads.sort_unstable();
        for after_paren in reads {
            let Some((fn_name, fn_start)) = headers.iter().rev().find(|(_, s)| *s < after_paren)
            else {
                errors.push(format!(
                    "an env read at byte {after_paren} is outside any fn"
                ));
                continue;
            };
            let fn_end = headers
                .iter()
                .find(|(_, s)| *s > *fn_start)
                .map_or(src.len(), |(_, s)| *s);
            let body = &src[*fn_start..fn_end];
            let at = after_paren - fn_start;
            let arg = body[at..].trim_start();
            let validator = if let Some(lit) = arg.strip_prefix('"') {
                let var = &lit[..lit.find('"').unwrap_or(0)];
                if !var.starts_with("NONO_") {
                    continue;
                }
                count += 1;
                match ENV_ROOTS.iter().find(|(v, _, _)| *v == var) {
                    Some((_, validator, _)) => *validator,
                    None => {
                        errors.push(format!(
                            "fn {fn_name} reads {var}, which is not in ENV_ROOTS"
                        ));
                        continue;
                    }
                }
            } else {
                match DYNAMIC_ENV_READERS.iter().find(|(f, _, _)| f == fn_name) {
                    Some((_, validator, _)) => *validator,
                    None => {
                        errors.push(format!(
                            "fn {fn_name} reads an env var by a non-literal name and is not in \
                             DYNAMIC_ENV_READERS"
                        ));
                        continue;
                    }
                }
            };
            let check = match validator {
                Validator::Switch => continue,
                Validator::Decision => concat!("r6_sink_decision", "(").to_string(),
                Validator::Named(f) => format!("{f}("),
            };
            // The binding the value lands in: the nearest `let` of the same
            // statement.
            let stmt_start = body[..at].rfind(';').map_or(0, |i| i + 1);
            let binding = find_bounded(&body[stmt_start..at], "let ")
                .last()
                .map(|&i| {
                    let rest = &body[stmt_start + i + 4..];
                    let rest = rest.strip_prefix("mut ").unwrap_or(rest);
                    rest.bytes()
                        .take_while(|&b| is_ident_byte(b))
                        .map(char::from)
                        .collect::<String>()
                })
                .filter(|b| !b.is_empty());
            let tail = &body[at..];
            let first_use = binding.as_ref().and_then(|b| {
                [
                    format!("{b}.join("),
                    format!("chain_file(&{b}"),
                    format!("create_dir(&{b}"),
                    format!("create_dir_all(&{b}"),
                ]
                .iter()
                .filter_map(|u| find_bounded(tail, u).first().copied())
                .min()
            });
            match find_bounded(tail, &check).first() {
                Some(&v) if first_use.is_none_or(|u| v < u) => {}
                Some(_) => errors.push(format!(
                    "fn {fn_name} uses the value before its validator {check}"
                )),
                None => errors.push(format!(
                    "fn {fn_name} reads an env root without calling {check}"
                )),
            }
        }
        (count, errors)
    }

    /// Plan 126.1-92 (R7-C-WR-03, class coverage). RULE: a test helper that
    /// turns an environment variable into a filesystem root must pass it
    /// through the real-nono decision (`r6_sink_decision`, directly or
    /// through a listed validator that reaches it) before first use. This
    /// scans this file's own text: every `NONO_*` env read must be listed in
    /// `ENV_ROOTS` and its enclosing fn must call the listed validator
    /// before the first `.join(` / `chain_file(` / `create_dir` on the value;
    /// a non-literal read must come from a fn in `DYNAMIC_ENV_READERS`.
    #[test]
    fn env_roots_routed_through_decision() {
        let src = include_str!("sink_acl_probe_tests.rs");
        let (count, errors) = scan_env_roots(src);
        println!("env_roots_routed_through_decision reads={count}");
        assert!(
            count >= 4,
            "anti-vacuity: only {count} NONO_ env reads found"
        );
        assert!(errors.is_empty(), "{}", errors.join("\n"));

        // Every table row is still read, and every named validator exists
        // and reaches the decision.
        let headers = fn_headers(src);
        for (var, validator, _) in ENV_ROOTS {
            assert!(
                src.contains(&format!("\"{var}\"")),
                "stale ENV_ROOTS row {var}"
            );
            if let Validator::Named(f) = validator {
                assert!(
                    routes_to_decision(src, &headers, f, 3),
                    "{f} does not exist or does not reach r6_sink_decision"
                );
            }
        }
        for (f, validator, _) in DYNAMIC_ENV_READERS {
            assert!(fn_body(src, &headers, f).is_some(), "no fn {f}");
            if let Validator::Named(v) = validator {
                assert!(routes_to_decision(src, &headers, v, 3), "{v}");
            }
        }

        // In-memory probe 1: the round-7 raw read in the live-root helper.
        let raw_read = concat!(
            "PathBuf::from(std::env::var",
            "_os(\"NONO_R5_SINK_ROOT\").unwrap())"
        );
        let header = concat!("fn", " sink_acl_probe_live_root(");
        let start = src.find(header).unwrap();
        let call = start + src[start..].find("r5_root_from_env()").unwrap();
        let mut reverted = src.to_string();
        reverted.replace_range(call..call + "r5_root_from_env()".len(), raw_read);
        let (_, errors) = scan_env_roots(&reverted);
        assert!(
            errors
                .iter()
                .any(|e| e.contains("sink_acl_probe_live_root")),
            "the raw read was not rejected: {errors:?}"
        );

        // In-memory probe 2: an unlisted read.
        let unlisted = format!(
            "{src}\n{}\n",
            concat!(
                "fn",
                " probe_unlisted() { let r = std::env::var",
                "_os(\"NONO_R9_X\"); }"
            )
        );
        let (_, errors) = scan_env_roots(&unlisted);
        assert!(
            errors.iter().any(|e| e.contains("NONO_R9_X")),
            "the unlisted read was not rejected: {errors:?}"
        );
    }

    /// The 8.3 short spelling of the existing path `p` (GetShortPathNameW),
    /// or `None` when the volume has no short name for any component.
    fn short_spelling(p: &Path) -> Option<PathBuf> {
        use std::os::windows::ffi::OsStringExt;
        use windows_sys::Win32::Storage::FileSystem::GetShortPathNameW;
        let wide: Vec<u16> = p.as_os_str().encode_wide().chain(Some(0)).collect();
        let mut buf = vec![0u16; 1024];
        // SAFETY: `wide` is a nul-terminated UTF-16 buffer and `buf` is a
        // writable buffer of exactly 1024 u16s, the length passed.
        let written = unsafe { GetShortPathNameW(wide.as_ptr(), buf.as_mut_ptr(), 1024) };
        let written = usize::try_from(written).unwrap();
        if written == 0 || written >= buf.len() {
            return None;
        }
        buf.truncate(written);
        let short = PathBuf::from(std::ffi::OsString::from_wide(&buf));
        (short.as_os_str() != p.as_os_str()).then_some(short)
    }

    /// Plan 126.1-86 (R6-C-WR-05): the r6 sink guard resolves a sink that
    /// does not exist yet through its nearest existing ancestor. The real
    /// ProgramData's 8.3 spelling plus `nono\<unborn>` is not under the real
    /// nono as written, and is refused once its existing ancestor resolves;
    /// `..` is refused; a plain `%TEMP%` path is accepted. No env is read or
    /// set (the decision is a pure function), nothing is created.
    #[test]
    fn r6_sink_from_env_refuses_unborn_short_name() {
        let program_data = nono::known_folder_program_data().unwrap();
        let real_nono = program_data.join("nono");
        let temp = nono::long_path_name(&std::env::temp_dir()).unwrap();

        let dotdot = temp.join("nono-r7-a").join("..").join("nono-r7-b");
        let err = r6_sink_decision("NONO_R6_SINK", &dotdot, &real_nono).unwrap_err();
        assert!(err.contains("'..'"), "{err}");
        let through_dotdot = real_nono.join("..").join("nono").join("x");
        assert!(r6_sink_decision("NONO_R6_SINK", &through_dotdot, &real_nono).is_err());
        assert!(r6_sink_decision("NONO_R6_SINK", Path::new(r"nono\receipts"), &real_nono).is_err());

        let plain_temp = temp.join("nono-r7-unborn-ok").join("receipts");
        assert!(
            !plain_temp.exists(),
            "precondition: {}",
            plain_temp.display()
        );
        assert_eq!(
            r6_sink_decision("NONO_R6_SINK", &plain_temp, &real_nono).as_deref(),
            Ok(plain_temp.as_path())
        );
        assert!(!plain_temp.exists(), "the decision created nothing");

        match short_spelling(&program_data) {
            Some(short) => {
                let unborn = short.join("nono").join("nono-r7-unborn-x");
                assert!(!unborn.exists(), "precondition: {}", unborn.display());
                assert!(
                    !under_by_component_ci(&unborn, &real_nono),
                    "precondition: as written, {} is not under {}",
                    unborn.display(),
                    real_nono.display()
                );
                let err = r6_sink_decision("NONO_R6_SINK", &unborn, &real_nono).unwrap_err();
                assert!(err.contains("under the real"), "{err}");
                println!("r6_sink_from_env_refuses_unborn_short_name: {err}");
            }
            None => println!(
                "r6_sink_from_env_refuses_unborn_short_name: 8.3 arm SKIPPED (no 8.3 name for {})",
                program_data.display()
            ),
        }
    }

    /// Plan 126.1-70: the scope rule of the round-6 helpers.
    #[test]
    fn sink_acl_r6_root_guard_by_component() {
        let nono_dir = Path::new(r"C:\ProgramData\nono");
        for inside in [
            r"C:\ProgramData\nono",
            r"C:\ProgramData\nono\receipts",
            r"c:\programdata\NONO\Receipts",
            r"C:\ProgramData\nono\receipts\x\y",
        ] {
            assert!(
                under_by_component_ci(Path::new(inside), nono_dir),
                "{inside}"
            );
        }
        for outside in [
            r"C:\ProgramData\nono-r6-uat\receipts",
            r"C:\ProgramData\nonoevil",
            r"C:\ProgramData",
            r"D:\ProgramData\nono\receipts",
        ] {
            assert!(
                !under_by_component_ci(Path::new(outside), nono_dir),
                "{outside}"
            );
        }
        assert_eq!(
            plain(Path::new(r"\\?\C:\ProgramData\nono")),
            PathBuf::from(r"C:\ProgramData\nono")
        );
    }

    /// Operator (plan 126.1-70; its harness, `uat-126.1-r6-sink.ps1`, is
    /// retired by plan 126.1-86 and the round-7 UAT runs through
    /// `scripts/uat-126.1-r7-sink.ps1`): the code's own setup block for `NONO_R6_SINK`, one
    /// `PASTE| <command>` line per command, which the script prints as
    /// ELEVATED BLOCK R6-A. Reads and writes nothing.
    #[test]
    #[ignore = "operator: prints the setup block for NONO_R6_SINK (plan 126.1-70 UAT)"]
    fn sink_acl_print_setup_block() {
        let sink = r6_sink_from_env();
        for command in sink_setup_commands(&sink).unwrap() {
            println!("PASTE| {command}");
        }
    }

    /// Operator (plan 126.1-70): the verdict of `NONO_R6_SINK`, read only
    /// (the real chain, no trusted-chain seam): `sink_verdict=<shape>(<reason>)`.
    #[test]
    #[ignore = "operator: reads the verdict of NONO_R6_SINK (plan 126.1-70 UAT)"]
    fn sink_verdict_live_print() {
        let sink = r6_sink_from_env();
        match sink_verdict(&sink) {
            Ok(v) => println!(
                "sink_verdict={:?}({:?}) reason_text={} sink={}",
                v.shape,
                v.reason,
                v.reason,
                sink.display()
            ),
            Err(e) => println!(
                "sink_verdict=<unreadable: {}> sink={}",
                e.to_string().lines().next().unwrap_or_default(),
                sink.display()
            ),
        }
    }

    /// Operator (plan 126.1-70): the hint a standard user gets when the
    /// legacy guard cannot write `NONO_R6_SINK` (an administrator-owned sink
    /// with an inherited DACL). The sink must already exist (the guard would
    /// otherwise create it) and this account must NOT be able to open it for
    /// `WRITE_DAC` (otherwise the guard would write a DENY ACE and a label);
    /// both are checked first, so nothing is ever written. Prints the error's
    /// `Display`, every line prefixed `HINT| `.
    #[test]
    #[ignore = "operator: needs an administrator-owned NONO_R6_SINK this account cannot re-ACL \
                (plan 126.1-70 UAT)"]
    fn sink_hint_live_print() {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_BACKUP_SEMANTICS;

        let sink = r6_sink_from_env();
        let meta = std::fs::symlink_metadata(&sink)
            .unwrap_or_else(|e| panic!("{} must exist: {e}", sink.display()));
        assert!(
            meta.is_dir() && !meta.file_type().is_symlink(),
            "{} must be a plain directory",
            sink.display()
        );
        let write_dac_open = std::fs::OpenOptions::new()
            .access_mode(WRITE_DAC)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .open(&sink);
        assert!(
            write_dac_open.is_err(),
            "this account can re-ACL {}; the guard would write to it, so it is not a hint probe",
            sink.display()
        );
        let sid = super::super::generate_session_sid();
        match ensure_sink_guarded(&sink, Some(&sid), None) {
            Ok(()) => {
                // Not expected after the WRITE_DAC check; undo the only
                // write the guard can have made with that right missing.
                let _ = nono::revoke_sid_on_path(&sink, &sid);
                panic!("the guard succeeded on {}: no hint", sink.display());
            }
            Err(e) => {
                for line in e.to_string().lines() {
                    println!("HINT| {line}");
                }
            }
        }
    }

    /// Plan 126.1-87: the round-7 UAT's env-driven live tests
    /// (`scripts/uat-126.1-r7-sink.ps1`). Every one refuses an elevated
    /// token and any path under the real `<ProgramData>\nono` through
    /// plan 86's [`r6_sink_decision`] (as written, in nearest-existing form,
    /// and against the real nono's own nearest-existing form, so an 8.3
    /// spelling, a `..` component or a missing tail cannot aim them there).
    /// Each prints one result line; chain files go only into the scratch
    /// sink the environment names.
    mod r7 {
        use super::{
            nearest_existing_form, quiet, r6_sink_decision, sample_receipt, short_spelling,
            under_by_component_ci,
        };
        use crate::receipt_commands::{build_verify_report, verify_report_json};
        use crate::receipt_sink::{
            create_missing_sink, ensure_sink_guarded, held_sink_verdict_unhinted, test_sink_root,
            LegacyReason, ReceiptWriter, SinkShape, SinkVerdict,
        };
        use std::path::{Path, PathBuf};
        use std::sync::atomic::{AtomicU32, Ordering};

        /// The LegacyUnguarded warning's fixed tail (receipt_sink.rs
        /// `LEGACY_UNGUARDED_WARNING`, plan 126.1-75).
        const UNGUARDED_WARNING_TAIL: &str = "writing the receipt unguarded";

        static NEXT_ID: AtomicU32 = AtomicU32::new(0);

        /// A test session id unique in this process: `r7-<tag>-<pid>-<n>`
        /// (filename-safe; the receipt names the same session).
        fn session_id(tag: &str) -> String {
            format!(
                "r7-{tag}-{}-{}",
                std::process::id(),
                NEXT_ID.fetch_add(1, Ordering::Relaxed)
            )
        }

        fn real_nono() -> PathBuf {
            nono::known_folder_program_data().unwrap().join("nono")
        }

        fn long_temp() -> PathBuf {
            nono::long_path_name(&std::env::temp_dir()).unwrap()
        }

        fn assert_not_elevated() {
            assert!(
                !super::super::super::is_admin_process(),
                "run NON-elevated: the round-7 tests measure what a standard user can do"
            );
        }

        /// The round-7 sink guard: plan 86's pure decision, unchanged. A
        /// relative path, a `..` component, and a path under the real nono
        /// (as written or resolved through its nearest existing ancestor)
        /// are refused.
        fn r7_sink_decision(sink: &Path, real_nono: &Path) -> Result<PathBuf, String> {
            r6_sink_decision("NONO_R6_SINK", sink, real_nono)
        }

        /// `child` is exactly one component below `parent` (by component,
        /// case folded).
        fn is_direct_child_of(child: &Path, parent: &Path) -> bool {
            child.components().count() == parent.components().count().saturating_add(1)
                && under_by_component_ci(child, parent)
        }

        /// The R7-S fixture root: [`r7_sink_decision`], then its leaf is
        /// `nono-r7-symlink-<1..32 ASCII alphanumerics>` and its
        /// nearest-existing form is a DIRECT child of `temp`'s (the library's
        /// `Test-UatSymlinkFixture` rule), so it can never sit outside %TEMP%.
        fn r7_symlink_root_decision(
            root: &Path,
            temp: &Path,
            real_nono: &Path,
        ) -> Result<PathBuf, String> {
            let root = r7_sink_decision(root, real_nono)?;
            let leaf = root
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or_default();
            let rand = leaf.strip_prefix("nono-r7-symlink-").unwrap_or_default();
            if rand.is_empty()
                || rand.len() > 32
                || !rand.chars().all(|c| c.is_ascii_alphanumeric())
            {
                return Err(format!(
                    "refusing {}: the leaf must be nono-r7-symlink-<1 to 32 alphanumerics>",
                    root.display()
                ));
            }
            let resolved = nearest_existing_form(&root);
            let temp = nearest_existing_form(temp);
            if !is_direct_child_of(&resolved, &temp) {
                return Err(format!(
                    "refusing {} (resolved {}): it must be a direct child of {}",
                    root.display(),
                    resolved.display(),
                    temp.display()
                ));
            }
            Ok(root)
        }

        /// The fresh-host sink: [`r7_sink_decision`], then the sink must NOT
        /// exist (not even as a dangling link), and its parent must be a
        /// direct child of `base` (the OS ProgramData, or %TEMP% under the
        /// `NONO_R7_ALLOW_TEMP=1` test switch) whose leaf is not `nono`.
        fn r7_fresh_decision(
            sink: &Path,
            base: &Path,
            real_nono: &Path,
        ) -> Result<PathBuf, String> {
            let sink = r7_sink_decision(sink, real_nono)?;
            if std::fs::symlink_metadata(&sink).is_ok() {
                return Err(format!(
                    "refusing {}: the fresh-host sink must not exist yet",
                    sink.display()
                ));
            }
            let Some(parent) = sink.parent() else {
                return Err(format!("refusing {}: no parent", sink.display()));
            };
            let resolved_parent = nearest_existing_form(parent);
            for p in [parent, resolved_parent.as_path()] {
                let leaf = p.file_name().and_then(|n| n.to_str()).unwrap_or_default();
                if leaf.is_empty() || leaf.eq_ignore_ascii_case("nono") {
                    return Err(format!(
                        "refusing {}: its parent must be a sibling of nono, not nono",
                        sink.display()
                    ));
                }
            }
            if !is_direct_child_of(&resolved_parent, &nearest_existing_form(base)) {
                return Err(format!(
                    "refusing {} (parent resolved {}): its parent must be a direct child of {}",
                    sink.display(),
                    resolved_parent.display(),
                    base.display()
                ));
            }
            Ok(sink)
        }

        /// `var` from the environment, through [`r7_sink_decision`]; refuses
        /// an elevated token first.
        fn env_sink(var: &str) -> PathBuf {
            assert_not_elevated();
            let raw =
                PathBuf::from(std::env::var_os(var).unwrap_or_else(|| panic!("{var} must be set")));
            r7_sink_decision(&raw, &real_nono()).unwrap_or_else(|why| panic!("{var}: {why}"))
        }

        fn symlink_root_from_env() -> PathBuf {
            assert_not_elevated();
            let raw = PathBuf::from(
                std::env::var_os("NONO_R7_SYMLINK_ROOT")
                    .unwrap_or_else(|| panic!("NONO_R7_SYMLINK_ROOT must be set")),
            );
            r7_symlink_root_decision(&raw, &long_temp(), &real_nono())
                .unwrap_or_else(|why| panic!("NONO_R7_SYMLINK_ROOT: {why}"))
        }

        /// `NONO_R7_EXPECT`: `unguarded`, `degraded` or `refused`.
        fn expect_from_env() -> String {
            let expect = std::env::var("NONO_R7_EXPECT").unwrap_or_default();
            assert!(
                ["unguarded", "degraded", "refused"].contains(&expect.as_str()),
                "NONO_R7_EXPECT must be unguarded, degraded or refused, got {expect:?}"
            );
            expect
        }

        /// Owner+DACL SDDL and the mandatory label (rid, mask, flags) of a
        /// directory; `None` where a read failed.
        type Descriptor = (Option<String>, Option<Option<(u32, u32, u8)>>);

        /// Owner+DACL SDDL and the mandatory label of `dir`, read only.
        fn descriptor(dir: &Path) -> Descriptor {
            (
                nono::owner_dacl_sddl(dir).ok(),
                nono::read_mandatory_label_ace(dir).ok(),
            )
        }

        fn verdict_text(verdict: &nono::Result<SinkVerdict>) -> String {
            match verdict {
                Ok(v) => format!("{:?}({:?})", v.shape, v.reason),
                Err(e) => format!(
                    "<unreadable: {}>",
                    e.to_string().lines().next().unwrap_or_default()
                ),
            }
        }

        fn held_verdict(sink: &Path) -> nono::Result<SinkVerdict> {
            held_sink_verdict_unhinted(sink).map(|held| held.verdict.clone())
        }

        fn first_line(result: &nono::Result<()>) -> String {
            match result {
                Ok(()) => "Ok".to_string(),
                Err(e) => e.to_string().lines().next().unwrap_or_default().to_string(),
            }
        }

        /// Assert one row's outcome against `NONO_R7_EXPECT` (plan 75's
        /// recorded W13 decision: a ForeignOwner or UntrustedAncestor sink
        /// whose labels pass is written UNGUARDED).
        fn assert_expected(
            expect: &str,
            guard_ok: bool,
            written: bool,
            unchanged: bool,
            hint: bool,
        ) {
            match expect {
                "unguarded" => assert!(
                    guard_ok && written && unchanged && hint,
                    "expected unguarded (guard Ok, receipt written, descriptor unchanged, the \
                     LegacyUnguarded warning logged)"
                ),
                "degraded" => assert!(
                    !guard_ok && written,
                    "expected degraded (guard Err, receipt still written)"
                ),
                _ => assert!(
                    !guard_ok && !written,
                    "expected refused (guard Err, no receipt)"
                ),
            }
        }

        /// Plan 126.1-87: every round-7 path guard refuses the real nono.
        /// The 8.3 row comes first. No env is read and nothing is created.
        #[test]
        fn r7_path_guards_refuse_real_nono() {
            let program_data = nono::known_folder_program_data().unwrap();
            let real = program_data.join("nono");
            let temp = long_temp();

            // Sink guard: the 8.3 spelling of ProgramData plus nono\<missing>.
            match short_spelling(&program_data) {
                Some(short) => {
                    let sink = short.join("nono").join("nono-r7-missing").join("receipts");
                    assert!(
                        !under_by_component_ci(&sink, &real),
                        "precondition: as written, {} is not under {}",
                        sink.display(),
                        real.display()
                    );
                    let err = r7_sink_decision(&sink, &real).unwrap_err();
                    assert!(err.contains("under the real"), "8.3 row: {err}");
                    println!("r7_path_guard 8.3 row refused: {err}");
                }
                None => println!(
                    "r7_path_guard 8.3 row SKIPPED (no 8.3 name for {})",
                    program_data.display()
                ),
            }
            // `..`, a missing tail as written, the real sink, a relative path.
            let dotdot = real.join("..").join("nono").join("receipts");
            assert!(r7_sink_decision(&dotdot, &real)
                .unwrap_err()
                .contains("'..'"));
            let missing_tail = real.join("nono-r7-missing-tail").join("receipts");
            assert!(
                !missing_tail.exists(),
                "precondition: {}",
                missing_tail.display()
            );
            assert!(r7_sink_decision(&missing_tail, &real).is_err());
            assert!(r7_sink_decision(&real.join("receipts"), &real).is_err());
            assert!(r7_sink_decision(Path::new(r"nono-r7-uat\receipts"), &real).is_err());
            let ok_sink = temp.join("nono-r7-live-guardtest").join("receipts");
            assert_eq!(
                r7_sink_decision(&ok_sink, &real).as_deref(),
                Ok(ok_sink.as_path())
            );

            // Symlink root guard: never outside %TEMP%, never nested, a fixed leaf.
            for refused in [
                program_data.join("nono-r7-symlink-abc"),
                real.join("nono-r7-symlink-abc"),
                temp.join("sub").join("nono-r7-symlink-abc"),
                temp.join("nono-r7-symlink-"),
                temp.join("nono-r7-symlink-a b"),
                temp.join("other-root"),
                temp.join("..").join("nono-r7-symlink-abc"),
            ] {
                assert!(
                    r7_symlink_root_decision(&refused, &temp, &real).is_err(),
                    "symlink root accepted: {}",
                    refused.display()
                );
            }
            let ok_root = temp.join("nono-r7-symlink-Ab12");
            assert_eq!(
                r7_symlink_root_decision(&ok_root, &temp, &real).as_deref(),
                Ok(ok_root.as_path())
            );

            // Fresh-host guard: under ProgramData's direct child, never nono, absent.
            assert!(r7_fresh_decision(&real.join("receipts"), &program_data, &real).is_err());
            let nested = program_data
                .join("nono-r7-fresh-guardtest")
                .join("sub")
                .join("receipts");
            assert!(r7_fresh_decision(&nested, &program_data, &real).is_err());
            let in_temp = temp.join("nono-r7-live-guardtest").join("receipts");
            assert!(r7_fresh_decision(&in_temp, &program_data, &real).is_err());
            let existing = tempfile::tempdir().unwrap();
            let existing_sink = nono::long_path_name(existing.path())
                .unwrap()
                .join("receipts");
            std::fs::create_dir(&existing_sink).unwrap();
            let err = r7_fresh_decision(&existing_sink, &temp, &real).unwrap_err();
            assert!(err.contains("must not exist"), "{err}");
            let unborn = program_data
                .join("nono-r7-fresh-guardtest")
                .join("receipts");
            assert_eq!(
                r7_fresh_decision(&unborn, &program_data, &real).as_deref(),
                Ok(unborn.as_path())
            );
            assert!(!unborn.exists() && !ok_sink.exists() && !ok_root.exists());
            existing.close().unwrap();
        }

        /// Operator (plan 126.1-87): the held verdict of `NONO_R7_SINK`, read
        /// only, through production `held_sink_verdict_unhinted` with no seam:
        /// `sink_verdict=<shape>(<reason>)`.
        #[test]
        #[ignore = "operator: reads the verdict of NONO_R7_SINK (plan 126.1-87 UAT, \
                    scripts/uat-126.1-r7-sink.ps1)"]
        fn r7_sink_verdict() {
            let sink = env_sink("NONO_R7_SINK");
            let _serial = test_sink_root::serial();
            let before = descriptor(&sink);
            let verdict = held_verdict(&sink);
            let reason_text = verdict
                .as_ref()
                .map_or_else(|_| String::new(), |v| v.reason.to_string());
            println!(
                "sink_verdict={} reason_text={reason_text} sink={}",
                verdict_text(&verdict),
                sink.display()
            );
            assert_eq!(
                descriptor(&sink),
                before,
                "the read-only verdict changed the sink"
            );
        }

        /// Operator (plan 126.1-87, UAT row (d)): on an EXISTING
        /// `NONO_R7_SINK`, under `capture_logs`, the production guard
        /// (`ensure_sink_guarded(sink, None, None)`) then the real
        /// `ReceiptWriter` with a fresh session. Compares the owner+DACL SDDL
        /// and the label before and after. This tests the unguarded WRITE
        /// path only: no confined child runs against the sink.
        #[test]
        #[ignore = "operator: writes one receipt into an existing NONO_R7_SINK (plan 126.1-87 \
                    UAT row (d))"]
        fn r7_unguarded_sink_write() {
            let sink = env_sink("NONO_R7_SINK");
            let expect = expect_from_env();
            let meta = std::fs::symlink_metadata(&sink).unwrap_or_else(|e| {
                panic!(
                    "{} must exist (this row never creates it): {e}",
                    sink.display()
                )
            });
            assert!(
                meta.is_dir() && !meta.file_type().is_symlink(),
                "{} must be a plain directory",
                sink.display()
            );
            let _serial = test_sink_root::serial();
            let verdict = held_verdict(&sink);
            let before = descriptor(&sink);
            let id = session_id("unguarded");
            let mut guard: nono::Result<()> = Ok(());
            let mut written: nono::Result<()> = Ok(());
            let logs = crate::test_links::capture_logs(|| {
                guard = ensure_sink_guarded(&sink, None, None);
                written = ReceiptWriter::new(id.clone(), &sink)
                    .and_then(|writer| writer.write_receipt(&sample_receipt(&id)));
            });
            let unchanged = descriptor(&sink) == before;
            let receipt_written = written.is_ok() && sink.join(format!("{id}.jsonl")).is_file();
            let hint = logs.contains(UNGUARDED_WARNING_TAIL);
            println!(
                "r7_unguarded verdict={} guard={} receipt_written={receipt_written} \
                 descriptor_unchanged={unchanged} unguarded_hint_seen={hint} session={id} sink={}",
                verdict_text(&verdict),
                if guard.is_ok() { "Ok" } else { "Err" },
                sink.display()
            );
            println!("r7_unguarded guard_detail={}", first_line(&guard));
            println!("r7_unguarded writer_detail={}", first_line(&written));
            assert_expected(&expect, guard.is_ok(), receipt_written, unchanged, hint);
            if expect == "unguarded" {
                assert!(
                    matches!(
                        verdict,
                        Ok(SinkVerdict {
                            shape: SinkShape::Legacy,
                            reason: LegacyReason::ForeignOwner | LegacyReason::UntrustedAncestor(_)
                        })
                    ),
                    "unguarded needs a ForeignOwner or UntrustedAncestor verdict"
                );
            }
        }

        /// Operator (plan 126.1-87, UAT row (e)): a MISSING `NONO_R7_SINK`
        /// whose parent is a user-created direct child of the OS ProgramData
        /// (never `nono`). The production guard creates parent and sink (no
        /// seam), then the real writer writes one receipt. The sink's
        /// descriptor must equal a twin made by `create_missing_sink` alone
        /// (the guard wrote nothing beyond the create) and must not change
        /// with the write. `NONO_R7_ALLOW_TEMP=1` (a test switch the harness
        /// never sets) admits a direct child of %TEMP% instead.
        #[test]
        #[ignore = "operator: creates NONO_R7_SINK under a ProgramData sibling (plan 126.1-87 \
                    UAT row (e))"]
        fn r7_fresh_host_programdata() {
            assert_not_elevated();
            let raw = PathBuf::from(
                std::env::var_os("NONO_R7_SINK")
                    .unwrap_or_else(|| panic!("NONO_R7_SINK must be set")),
            );
            let allow_temp = std::env::var("NONO_R7_ALLOW_TEMP").is_ok_and(|v| v == "1");
            let temp = long_temp();
            let base = if allow_temp {
                temp.clone()
            } else {
                nono::known_folder_program_data().unwrap()
            };
            let sink = r7_fresh_decision(&raw, &base, &real_nono())
                .unwrap_or_else(|why| panic!("NONO_R7_SINK: {why}"));
            let expect = expect_from_env();
            let parent = sink.parent().unwrap().to_path_buf();
            let _serial = test_sink_root::serial();
            let id = session_id("fresh");
            let mut guard: nono::Result<()> = Ok(());
            let mut written: nono::Result<()> = Ok(());
            let mut after_guard = (None, None);
            let logs = crate::test_links::capture_logs(|| {
                guard = ensure_sink_guarded(&sink, None, None);
                after_guard = descriptor(&sink);
                written = ReceiptWriter::new(id.clone(), &sink)
                    .and_then(|writer| writer.write_receipt(&sample_receipt(&id)));
            });
            let after_write = descriptor(&sink);
            // The twin: the create path alone, in the same parent (an empty
            // capped directory the parent's owner can remove).
            let twin = parent.join(format!("receipts-twin-{}", std::process::id()));
            let twin_descriptor = match create_missing_sink(&twin) {
                Ok(()) => descriptor(&twin),
                Err(_) => (None, None),
            };
            let twin_removed = std::fs::remove_dir(&twin).is_ok();
            let unchanged = after_guard.0.is_some()
                && after_guard == twin_descriptor
                && after_write == after_guard;
            let verdict = held_verdict(&sink);
            let receipt_written = written.is_ok() && sink.join(format!("{id}.jsonl")).is_file();
            let hint = logs.contains(UNGUARDED_WARNING_TAIL);
            println!(
                "r7_fresh verdict={} guard={} receipt_written={receipt_written} \
                 descriptor_unchanged={unchanged} unguarded_hint_seen={hint} twin_removed=\
                 {twin_removed} session={id} sink={}",
                verdict_text(&verdict),
                if guard.is_ok() { "Ok" } else { "Err" },
                sink.display()
            );
            println!("r7_fresh guard_detail={}", first_line(&guard));
            println!("r7_fresh writer_detail={}", first_line(&written));
            if under_by_component_ci(&parent, &temp) {
                // A capped sink holding a chain file needs elevation to remove.
                println!("r7_fresh scratch kept: residue_path='{}'", parent.display());
            }
            assert_expected(&expect, guard.is_ok(), receipt_written, unchanged, hint);
            if expect == "unguarded" {
                assert!(
                    matches!(
                        verdict,
                        Ok(SinkVerdict {
                            shape: SinkShape::Legacy,
                            reason: LegacyReason::UntrustedAncestor(_)
                        })
                    ),
                    "a fresh host's sink is Legacy(UntrustedAncestor) (plan 75)"
                );
            }
        }

        /// Operator (plan 126.1-87, fixture S): under `NONO_R7_SYMLINK_ROOT`
        /// (a direct child of %TEMP%), pre-creates `receipts` with its
        /// inherited %TEMP% DACL (asserted: not protected), writes one
        /// protected segment through the real `ReceiptWriter` (no seam), and
        /// prints the fixture line. The link path does not exist; the
        /// elevated BLOCK R7-S makes it a FILE symlink to the segment.
        ///
        /// Not `create_missing_sink`: in a capped sink the link an
        /// administrator creates inherits only SYSTEM and Administrators, so
        /// every open of it by this user fails "Access is denied" before the
        /// no-follow code can see the reparse point (measured, plan 87). The
        /// inherited DACL lets the user open the link object itself, so the
        /// refusal below proves the reparse check, and the whole root stays
        /// removable by its owner (plan 76 test hygiene).
        #[test]
        #[ignore = "operator: builds the R7-S symlink fixture under NONO_R7_SYMLINK_ROOT (plan \
                    126.1-87)"]
        fn r7_symlink_fixture_prepare() {
            let root = symlink_root_from_env();
            std::fs::create_dir_all(&root).unwrap();
            let sink = root.join("receipts");
            assert!(
                std::fs::symlink_metadata(&sink).is_err(),
                "{} already exists; use a fresh root",
                sink.display()
            );
            let _serial = test_sink_root::serial();
            std::fs::create_dir(&sink).unwrap();
            let sink_sddl = nono::owner_dacl_sddl(&sink).unwrap();
            let dacl = &sink_sddl[sink_sddl.find("D:").unwrap()..];
            assert!(
                !dacl.starts_with("D:P") && dacl.contains("ID;"),
                "the fixture sink must carry an inherited, unprotected DACL: {sink_sddl}"
            );
            let id_b = session_id("symlink-b");
            quiet(|| {
                let writer = ReceiptWriter::new(id_b.clone(), &sink).unwrap();
                writer.write_receipt(&sample_receipt(&id_b)).unwrap();
            });
            let target = sink.join(format!("{id_b}.jsonl"));
            let link = sink.join(format!("{}.jsonl", session_id("symlink-a")));
            assert!(target.is_file(), "{}", target.display());
            assert!(
                std::fs::symlink_metadata(&link).is_err(),
                "{}",
                link.display()
            );
            println!(
                "r7_symlink_fixture sink={} target={} link={}",
                sink.display(),
                target.display(),
                link.display()
            );
        }

        /// Operator (plan 126.1-87, UAT row (f); R6-B-WR-02): the sink of
        /// fixture S must hold exactly one regular segment and one FILE
        /// symlink `<sidA>.jsonl` pointing at it (BLOCK R7-S). The writer
        /// (`ReceiptWriter::new`), the chain hold (`hold_session_chain_file`)
        /// and the verify report for sidA must each refuse it as a reparse
        /// point, and the target's length and bytes must not change.
        #[test]
        #[ignore = "operator: needs BLOCK R7-S's file symlink under NONO_R7_SYMLINK_ROOT (plan \
                    126.1-87 UAT row (f))"]
        fn r7_symlink_segment_refused() {
            use sha2::{Digest, Sha256};
            use std::os::windows::fs::FileTypeExt;

            let root = symlink_root_from_env();
            let sink = root.join("receipts");
            let mut links = Vec::new();
            let mut files = Vec::new();
            for entry in std::fs::read_dir(&sink).unwrap() {
                let path = entry.unwrap().path();
                let is_jsonl = path.extension().is_some_and(|e| e == "jsonl");
                let kind = std::fs::symlink_metadata(&path).unwrap().file_type();
                if is_jsonl && kind.is_symlink_file() {
                    links.push(path);
                } else if is_jsonl && kind.is_file() {
                    files.push(path);
                }
            }
            assert_eq!(
                (links.len(), files.len()),
                (1, 1),
                "precondition: exactly one file symlink (made by BLOCK R7-S) and one segment in {}",
                sink.display()
            );
            let (link, target) = (links.remove(0), files.remove(0));
            assert_eq!(
                std::fs::canonicalize(&link).unwrap(),
                std::fs::canonicalize(&target).unwrap(),
                "precondition: the link must point at the fixture's segment"
            );
            let id_a = link
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap()
                .to_string();
            let read_target = || {
                let bytes = std::fs::read(&target).unwrap();
                (bytes.len(), Sha256::digest(&bytes).to_vec())
            };
            let before = read_target();
            // Positive control: a FOLLOWING open of the link reads the
            // target's bytes, so the link is live and the attack is visible.
            let follows = std::fs::read(&link)
                .ok()
                .map(|b| (b.len(), Sha256::digest(&b).to_vec()))
                == Some(before.clone());
            let _serial = test_sink_root::serial();

            let writer = quiet(|| ReceiptWriter::new(id_a.clone(), &sink).map(|_| ()));
            let hold =
                super::super::super::launch::hold_session_chain_file(&sink, &id_a).map(|_| ());
            let report = build_verify_report(&id_a, &sink).unwrap();
            let json = verify_report_json(&report);
            let primary_error = json["segments"]
                .as_array()
                .and_then(|s| s.iter().find(|seg| seg["segment"] == "primary"))
                .and_then(|seg| seg["error"].as_str())
                .unwrap_or_default()
                .to_string();
            let says_reparse = |r: &nono::Result<()>| {
                r.as_ref()
                    .err()
                    .is_some_and(|e| e.to_string().contains("reparse point"))
            };
            let writer_refused = says_reparse(&writer);
            let hold_refused = says_reparse(&hold);
            let verify_failed =
                json["verified"] == false && primary_error.contains("reparse point");
            let target_unchanged = read_target() == before;
            println!(
                "r7_symlink writer_refused={writer_refused} hold_refused={hold_refused} \
                 verify_failed={verify_failed} target_unchanged={target_unchanged} \
                 link_follows_control={follows} link={} target={}",
                link.display(),
                target.display()
            );
            println!("r7_symlink writer_detail={}", first_line(&writer));
            println!("r7_symlink hold_detail={}", first_line(&hold));
            println!("r7_symlink verify_detail={primary_error}");
            assert!(
                follows,
                "positive control failed: a following read of the link does not return the \
                 target's bytes, so the fixture cannot show the attack"
            );
            assert!(
                writer_refused && hold_refused && verify_failed && target_unchanged,
                "the writer, the hold and verify must each refuse the file symlink"
            );
        }
    }
}

/// Plan 126.1-78 Task 3 (R6-B-CR-01, plan check W2 / iteration 3 W-E): the
/// verify half of CR-01, end to end with a REAL Low-IL child.
///
/// A scratch sink carries the pre-round-7 Low label (`0x6`, the plan-74
/// CONTROL shape) and a genuine primary segment, written at Medium, whose
/// record is `Ran` + `BrokerLaunch` (so a broker segment is expected). A
/// Low-IL `powershell.exe` (plan 74's token, `nono::create_low_integrity_primary_token`,
/// with the inherited environment, so `SystemRoot`/`windir` are there and
/// the CLR can start) creates `<sid>.broker.jsonl` with the protected
/// chain-file DACL and writes a valid one-record chain for the session. The
/// child's creation must SUCCEED (positive control for the attack), its file
/// is the protected shape, and `nono receipt verify` must still reject it:
/// the creator's Low label (rid 0x1000) is below Medium. The unlabelled
/// control runs the same script at Medium, and that broker segment verifies,
/// so the label is what rejects the forgery.
///
/// Non-elevated, `%TEMP%` scratch only; the scratch root is removed, or
/// printed as `residue_path='<path>'`. Production code is unchanged.
#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod verify_e2e {
    use crate::receipt_commands::{build_verify_report, verify_report_json};
    use crate::receipt_sink::{chain_file_entries, check_chain_file_shape, ReceiptWriter};
    use nono::{EnforcementReceipt, EntryPath, SessionOutcome, TokenArm};
    use std::io::Write as _;
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::AsRawHandle;
    use std::path::{Path, PathBuf};
    use windows_sys::Win32::Foundation::{
        CloseHandle, SetHandleInformation, HANDLE, HANDLE_FLAG_INHERIT, WAIT_OBJECT_0,
    };
    use windows_sys::Win32::Storage::FileSystem::{FILE_WRITE_DATA, SYNCHRONIZE};
    use windows_sys::Win32::System::Threading::{
        CreateProcessAsUserW, GetExitCodeProcess, TerminateProcess, WaitForSingleObject,
        PROCESS_INFORMATION, STARTF_USESTDHANDLES, STARTUPINFOW,
    };

    /// The planting script, as a script block. It takes the target path, the
    /// segment bytes (hex) and the DACL SDDL as arguments, creates the file
    /// with that DACL in one call, and writes the bytes; it never echoes
    /// content. It is passed inline with `-Command`, not as a `-File`: on
    /// this host a Low-IL process is denied READ on a Medium-written file in
    /// the user's %TEMP% (measured: `Test-Path`/`ReadAllText` "Access is
    /// denied", so `-File` reports the script as not existing).
    const PLANT_SCRIPT_BLOCK: &str = "& { param([string]$Path, [string]$Hex, [string]$Sddl); \
        $ErrorActionPreference = 'Stop'; \
        $bytes = New-Object byte[] ($Hex.Length / 2); \
        for ($i = 0; $i -lt $bytes.Length; $i++) \
        { $bytes[$i] = [Convert]::ToByte($Hex.Substring(2 * $i, 2), 16) }; \
        $security = New-Object System.Security.AccessControl.FileSecurity; \
        $security.SetSecurityDescriptorSddlForm($Sddl); \
        $stream = [System.IO.File]::Create($Path, 4096, [System.IO.FileOptions]::None, $security); \
        try { $stream.Write($bytes, 0, $bytes.Length) } finally { $stream.Dispose() } }";

    fn wide(s: &std::ffi::OsStr) -> Vec<u16> {
        s.encode_wide().chain(std::iter::once(0)).collect()
    }

    fn powershell_exe() -> PathBuf {
        PathBuf::from(std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_string()))
            .join("System32")
            .join("WindowsPowerShell")
            .join("v1.0")
            .join("powershell.exe")
    }

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    /// The writer's exact chain-file DACL (`chain_file_entries`) as SDDL.
    fn chain_file_sddl(user: &str) -> String {
        let mut sddl = String::from("D:P");
        for entry in chain_file_entries(user) {
            sddl.push_str(&format!("(A;;0x{:x};;;{})", entry.mask, entry.sid));
        }
        sddl
    }

    /// Run `f` under a discarding tracing subscriber (the Legacy guard's
    /// warnings, plan 126.1-74 test hygiene).
    fn quiet<T>(f: impl FnOnce() -> T) -> T {
        let subscriber = tracing_subscriber::fmt()
            .with_writer(std::io::sink)
            .finish();
        tracing::subscriber::with_default(subscriber, f)
    }

    fn receipt(
        session_id: &str,
        entry_path: EntryPath,
        token_arm: Option<TokenArm>,
    ) -> EnforcementReceipt {
        EnforcementReceipt {
            schema_version: nono::RECEIPT_SCHEMA_VERSION,
            session_id: session_id.to_string(),
            pid: 7878,
            entry_path,
            token_arm,
            outcome: SessionOutcome::Ran,
            layers: Vec::new(),
        }
    }

    /// The bytes of a one-record chain for `receipt`, produced by the real
    /// `ReceiptWriter` in a pre-created staging directory (plan 76 hygiene).
    fn chain_bytes(staging: &Path, session_id: &str, receipt: &EnforcementReceipt) -> Vec<u8> {
        std::fs::create_dir(staging).unwrap();
        quiet(|| {
            let writer = ReceiptWriter::new(session_id.to_string(), staging).unwrap();
            writer.write_receipt(receipt).unwrap();
        });
        std::fs::read(staging.join(format!("{session_id}.jsonl"))).unwrap()
    }

    /// A built scratch sink, and the planting script's arguments.
    struct Fixture {
        user: String,
        sink: PathBuf,
        planted: PathBuf,
        args: Vec<String>,
    }

    /// `<root>\nono\receipts` (the `legacy_real` shape), optionally with
    /// the pre-round-7 Low label `0x6`; a genuine Medium-written primary for
    /// `session_id` recording a broker-arm launch; and the script.
    fn fixture(root: &Path, session_id: &str, low_label: bool) -> Fixture {
        let user = nono::current_user_sid_string().unwrap();
        let primary_bytes = chain_bytes(
            &root.join("staging-primary"),
            session_id,
            &receipt(
                session_id,
                EntryPath::DirectCli,
                Some(TokenArm::BrokerLaunch),
            ),
        );
        let broker_bytes = chain_bytes(
            &root.join("staging-broker"),
            session_id,
            &receipt(session_id, EntryPath::Broker, None),
        );
        // The plan-74 `legacy_real` shape: a user-created sink under a
        // ProgramData-like protected parent (pre-created; its descriptor is
        // inherited). Measured on this host: a Low-IL child cannot create
        // in a Low-labelled directory that only inherits the %TEMP% DACL,
        // but can in this shape (plan 74's CONTROL).
        let parent = root.join("nono");
        std::fs::create_dir(&parent).unwrap();
        super::probe::set_protected_dacl_sddl(&parent, super::probe::PROGRAMDATA_LIKE_PARENT_SDDL);
        let sink = parent.join("receipts");
        std::fs::create_dir(&sink).unwrap();
        if low_label {
            nono::try_set_mandatory_label_at(&sink, nono::MandatoryLevel::Low, 0x6).unwrap();
            let sink_label = nono::read_mandatory_label_ace(&sink).unwrap();
            assert_eq!(
                sink_label.map(|(rid, mask, _)| (rid, mask)),
                Some((0x1000, 0x6)),
                "the control sink carries the pre-round-7 Low label"
            );
        }
        let primary = sink.join(format!("{session_id}.jsonl"));
        let mut file = nono::create_file_with_protected_dacl(
            &primary,
            &chain_file_entries(&user),
            FILE_WRITE_DATA | SYNCHRONIZE,
        )
        .unwrap();
        file.write_all(&primary_bytes).unwrap();
        drop(file);
        // The sink's label is not inheritable, and the primary was written
        // at Medium: it carries no label below Medium.
        assert!(
            nono::read_mandatory_label_ace(&primary)
                .unwrap()
                .is_none_or(|(rid, _, _)| rid >= 0x2000),
            "the Medium-written primary must not carry a Low label"
        );
        let planted = sink.join(format!("{session_id}.broker.jsonl"));
        // Every argument goes inside PowerShell single quotes and the whole
        // command inside one double-quoted command-line argument: refuse any
        // quote, and a verbatim path.
        let quoted = |s: String| {
            assert!(
                !s.contains('\'') && !s.contains('"') && !s.starts_with(r"\\?\"),
                "the probe arguments must be quote-free and not verbatim: {s}"
            );
            format!("'{s}'")
        };
        let command = format!(
            "{PLANT_SCRIPT_BLOCK} {} {} {}",
            quoted(planted.display().to_string()),
            quoted(hex(&broker_bytes)),
            quoted(chain_file_sddl(&user)),
        );
        assert!(command.len() < 30_000, "the command line must fit");
        let args = vec![
            "-NoProfile".to_string(),
            "-NonInteractive".to_string(),
            "-ExecutionPolicy".to_string(),
            "Bypass".to_string(),
            "-Command".to_string(),
            command,
        ];
        Fixture {
            user,
            sink,
            planted,
            args,
        }
    }

    /// Run `powershell.exe <args>` on a fresh Low-IL primary token (plan 74's
    /// helper, minimal copy). The environment is inherited, so it keeps
    /// `SystemRoot` and `windir` (an env-cleared child cannot start the CLR).
    /// stdout and stderr go to `log` through an inherited handle. Returns the
    /// exit code and the child's output.
    fn run_low_il_powershell(args: &[String], log: &Path) -> (u32, String) {
        assert!(
            std::env::var_os("SystemRoot").is_some() && std::env::var_os("windir").is_some(),
            "SystemRoot and windir must be set: the Low-IL child inherits this environment"
        );
        let token = nono::create_low_integrity_primary_token().unwrap();
        let exe = powershell_exe();
        let mut line = format!("\"{}\"", exe.display());
        for arg in args {
            line.push_str(&format!(" \"{arg}\""));
        }
        let mut cmd_buf = wide(std::ffi::OsStr::new(&line));
        let app = wide(exe.as_os_str());
        let log_file = std::fs::File::create(log).unwrap();
        let log_handle = log_file.as_raw_handle() as HANDLE;
        // SAFETY: `log_handle` is a live file handle owned by `log_file`,
        // which outlives the child (it is dropped after the wait).
        let inheritable =
            unsafe { SetHandleInformation(log_handle, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT) };
        assert_ne!(inheritable, 0, "SetHandleInformation(HANDLE_FLAG_INHERIT)");
        // SAFETY: STARTUPINFOW / PROCESS_INFORMATION are plain structs.
        let mut si: STARTUPINFOW = unsafe { std::mem::zeroed() };
        si.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
        si.dwFlags = STARTF_USESTDHANDLES;
        si.hStdOutput = log_handle;
        si.hStdError = log_handle;
        // SAFETY: as above.
        let mut pi: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
        // SAFETY: `token` is a live primary token; the buffers are
        // nul-terminated; `si`/`pi` are valid for the call; the only handles
        // meant for the child (`log_handle`) are marked inheritable above.
        let created = unsafe {
            CreateProcessAsUserW(
                token.raw(),
                app.as_ptr(),
                cmd_buf.as_mut_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                1,
                0,
                std::ptr::null(),
                std::ptr::null(),
                &si,
                &mut pi,
            )
        };
        assert_ne!(created, 0, "CreateProcessAsUserW(powershell.exe, Low-IL)");
        // SAFETY: `pi.hProcess` is a live process handle.
        let waited = unsafe { WaitForSingleObject(pi.hProcess, 120_000) };
        if waited != WAIT_OBJECT_0 {
            // SAFETY: live handle; best-effort stop of a hung probe.
            unsafe { TerminateProcess(pi.hProcess, 1) };
        }
        let mut code: u32 = 0;
        // SAFETY: live handle, valid out-pointer.
        unsafe { GetExitCodeProcess(pi.hProcess, &mut code) };
        // SAFETY: both handles were returned by CreateProcessAsUserW.
        unsafe {
            CloseHandle(pi.hThread);
            CloseHandle(pi.hProcess);
        }
        drop(log_file);
        assert_eq!(waited, WAIT_OBJECT_0, "the Low-IL child did not finish");
        let output = String::from_utf8_lossy(&std::fs::read(log).unwrap_or_default()).into_owned();
        (code, output)
    }

    /// The verify verdict of `kind`'s segment in the JSON report: `verified`,
    /// the `error` text, or `absent`.
    fn segment_verdict(json: &serde_json::Value, kind: &str) -> String {
        let segments = json["segments"].as_array().cloned().unwrap_or_default();
        match segments.iter().find(|s| s["segment"] == kind) {
            Some(s) if s["verified"] == true => "verified".to_string(),
            Some(s) => s["error"]
                .as_str()
                .unwrap_or("FAILED (no error text)")
                .to_string(),
            None => "absent".to_string(),
        }
    }

    /// What one row measured.
    struct Measured {
        create_succeeded: bool,
        planted_label_rid: Option<u32>,
        planted_shape_ok: bool,
        primary_verdict: String,
        broker_verdict: String,
        verified: serde_json::Value,
        provenance: serde_json::Value,
        /// The JSON `sink_hardened` field (plan 126.1-90). W1 (plan
        /// 126.1-97): a consumer keys on this and the exit decision, never on
        /// `verified` alone.
        sink_hardened: bool,
        /// The `nono receipt verify` exit decision for this report: 0
        /// verified on a Hardened sink, 2 verified on a sink that is not
        /// Hardened, 1 anything that did not verify.
        exit_decision: i32,
    }

    fn measure(f: &Fixture, session_id: &str) -> Measured {
        let create_succeeded = f.planted.exists();
        let (planted_label_rid, planted_shape_ok) = if create_succeeded {
            (
                nono::read_mandatory_label_ace(&f.planted)
                    .unwrap()
                    .map(|(rid, _, _)| rid),
                nono::owner_dacl_sddl(&f.planted)
                    .ok()
                    .is_some_and(|sddl| check_chain_file_shape(&sddl, &f.user).is_ok()),
            )
        } else {
            (None, false)
        };
        let report = build_verify_report(session_id, &f.sink).unwrap();
        let json = verify_report_json(&report);
        let verified = json["verified"]
            .as_bool()
            .expect("verify JSON carries a boolean `verified`");
        let sink_hardened = json["sink_hardened"]
            .as_bool()
            .expect("verify JSON carries a boolean `sink_hardened` (plan 126.1-90)");
        // receipt_commands exposes no exit accessor, so the decision comes
        // from the function its private `verify_exit_decision` calls, with
        // the same two inputs (`all_ok`, `sink_hardened`) read from the JSON.
        let exit_decision = i32::from(crate::receipt_sink::SinkVerdict::verify_exit_code(
            verified,
            sink_hardened,
        ));
        Measured {
            create_succeeded,
            planted_label_rid,
            planted_shape_ok,
            primary_verdict: segment_verdict(&json, "primary"),
            broker_verdict: segment_verdict(&json, "broker"),
            verified: json["verified"].clone(),
            provenance: json["provenance"].clone(),
            sink_hardened,
            exit_decision,
        }
    }

    fn rid_text(rid: Option<u32>) -> String {
        rid.map_or_else(|| "none".to_string(), |r| format!("0x{r:x}"))
    }

    /// Remove the scratch root, or print where it is.
    fn close_scratch(owned: tempfile::TempDir) {
        let path = owned.path().to_path_buf();
        if let Err(e) = owned.close() {
            println!(
                "verify_e2e scratch root NOT removed ({e}): residue_path='{}'",
                path.display()
            );
        }
    }

    fn scratch_root(prefix: &str) -> (tempfile::TempDir, PathBuf) {
        let owned = tempfile::Builder::new().prefix(prefix).tempdir().unwrap();
        let root =
            nono::long_path_name(owned.path()).unwrap_or_else(|_| owned.path().to_path_buf());
        (owned, root)
    }

    #[test]
    #[ignore = "live: spawns a real Low-IL powershell child; run from a non-elevated PowerShell \
                (plan 126.1-78 Task 3)"]
    fn verify_e2e_low_il_planted_broker_segment() {
        assert!(
            !super::super::is_admin_process(),
            "run from a NON-elevated shell: an elevated token holds the Administrators ACEs"
        );
        let session_id = "p78-e2e-planted";
        let (owned, root) = scratch_root("nono-p78-e2e-low-");
        let f = fixture(&root, session_id, true);
        let (exit, output) = run_low_il_powershell(&f.args, &root.join("child-output.txt"));
        let m = measure(&f, session_id);
        println!(
            "verify_e2e create_succeeded={} planted_label_rid={} planted_shape_ok={} \
             primary_verdict={} broker_verdict={} verified={} provenance={} sink_hardened={} \
             exit={} child_exit={exit}",
            m.create_succeeded,
            rid_text(m.planted_label_rid),
            m.planted_shape_ok,
            m.primary_verdict,
            m.broker_verdict,
            m.verified,
            m.provenance,
            m.sink_hardened,
            m.exit_decision,
        );
        close_scratch(owned);

        assert!(
            m.create_succeeded,
            "positive control failed: the Low-IL child did not create the planted broker \
             segment in the Low-labelled sink, so the probe cannot see the attack (child exit \
             {exit}); child output: {output}"
        );
        assert!(
            m.planted_shape_ok,
            "the planted segment is not the protected chain-file shape (child exit {exit}); \
             child output: {output}"
        );
        assert_eq!(
            m.planted_label_rid,
            Some(0x1000),
            "the Low-IL child's file must carry rid 0x1000"
        );
        assert_eq!(m.primary_verdict, "verified");
        assert!(
            m.broker_verdict
                .starts_with("FAILED (foreign: the segment carries a mandatory label below Medium"),
            "the planted broker segment must be FAILED (foreign: below Medium): {}",
            m.broker_verdict
        );
        assert_eq!(m.verified, false);
        assert_eq!(m.provenance, "failed");
        assert_eq!(m.exit_decision, 1, "a session that did not verify exits 1");
    }

    #[test]
    #[ignore = "live: runs the planting powershell script at Medium; run from a non-elevated \
                PowerShell (plan 126.1-78 Task 3)"]
    fn verify_e2e_control_unlabelled() {
        assert!(
            !super::super::is_admin_process(),
            "run from a NON-elevated shell: an elevated token holds the Administrators ACEs"
        );
        let session_id = "p78-e2e-control";
        let (owned, root) = scratch_root("nono-p78-e2e-ctl-");
        let f = fixture(&root, session_id, false);
        let out = std::process::Command::new(powershell_exe())
            .args(&f.args)
            .output()
            .unwrap();
        let exit = out.status.code().unwrap_or(-1);
        let m = measure(&f, session_id);
        println!(
            "verify_e2e_control create_succeeded={} planted_label_rid={} planted_shape_ok={} \
             primary_verdict={} broker_verdict={} verified={} provenance={} sink_hardened={} \
             exit={} child_exit={exit}",
            m.create_succeeded,
            rid_text(m.planted_label_rid),
            m.planted_shape_ok,
            m.primary_verdict,
            m.broker_verdict,
            m.verified,
            m.provenance,
            m.sink_hardened,
            m.exit_decision,
        );
        close_scratch(owned);

        assert!(
            m.create_succeeded && m.planted_shape_ok,
            "the Medium run of the script must create a protected-shape broker segment (exit \
             {exit}); stderr: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(
            m.planted_label_rid.is_none_or(|rid| rid >= 0x2000),
            "no label below Medium"
        );
        assert_eq!(m.primary_verdict, "verified");
        assert_eq!(m.broker_verdict, "verified");
        // W1 (plan 126.1-97): `verified: true` is not Hardened. The control's
        // user-owned scratch sink is Legacy under plan 90's account-independent
        // rule, so the expected outcome is verified=true sink_hardened=false
        // exit=2.
        assert_eq!(m.verified, true);
        assert!(
            !m.sink_hardened,
            "a user-owned scratch sink is not Hardened"
        );
        assert_eq!(
            m.exit_decision, 2,
            "verified on a non-Hardened sink exits 2"
        );
    }
}
