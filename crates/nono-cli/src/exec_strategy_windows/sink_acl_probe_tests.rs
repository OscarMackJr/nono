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
//!   Administrators-owned tree under `NONO_R5_SINK_ROOT`.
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
    const PROGRAMDATA_LIKE_PARENT_SDDL: &str =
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
    fn set_protected_dacl_sddl(path: &Path, dacl_sddl: &str) {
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
        let parent = root.join(name);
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
        let root = PathBuf::from(
            std::env::var_os("NONO_R5_SINK_ROOT").expect("NONO_R5_SINK_ROOT must be set"),
        );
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

    /// Operator-only (plan 126.1-53 UAT, `scripts/uat-126.1-r5-sink.ps1 -Phase
    /// prepare`): seed a PRE-UPGRADE record set in the legacy scratch sink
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
                NON-elevated, through scripts/uat-126.1-r5-sink.ps1 -Phase prepare"]
    fn sink_acl_seed_legacy() {
        use sha2::{Digest, Sha256};

        assert!(
            !super::super::is_admin_process(),
            "seed NON-elevated: a pre-upgrade record was created by the non-elevated writer"
        );
        let root = PathBuf::from(
            std::env::var_os("NONO_R5_SINK_ROOT").expect("NONO_R5_SINK_ROOT must be set"),
        );
        assert!(
            root.is_absolute(),
            "NONO_R5_SINK_ROOT must be absolute: {}",
            root.display()
        );
        let canonical_root = std::fs::canonicalize(&root).unwrap();
        let real_nono = nono::known_folder_program_data().unwrap().join("nono");
        if let Ok(canonical_nono) = std::fs::canonicalize(&real_nono) {
            assert!(
                !canonical_root.starts_with(&canonical_nono),
                "refusing to seed under the real {} (the UAT never writes there)",
                real_nono.display()
            );
        }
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
}
