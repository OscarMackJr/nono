// Phase 126.1 plan 21 (B-WR-06) live probe child, compiled at test time by
// `agent_user_key_keyring_live` (exec_strategy_windows/agent_e2e_tests.rs).
//
// NOT part of any crate: this file sits under tests/fixtures/, which cargo
// does not compile. It is a minimal native program that imports only
// kernel32 and advapi32, so it starts under the WRITE_RESTRICTED agent arm
// (the nono test binary itself fails there with STATUS_DLL_INIT_FAILED).
//
// It performs exactly the read that nono's `keyring://` user-key source
// performs through the `keyring` crate on Windows: `CredReadW` of a
// CRED_TYPE_GENERIC credential whose target is `<account>.<service>`.
// It never prints, stores or compares the secret; it reports only whether
// the read succeeded and the blob length.
//
// Exit codes: 40 read ok, 41 read failed (other error), 42 ERROR_NOT_FOUND,
// 43 bad invocation.

use std::ffi::c_void;
use std::ptr::null_mut;

#[repr(C)]
struct FileTime {
    low: u32,
    high: u32,
}

#[repr(C)]
struct CredentialW {
    flags: u32,
    cred_type: u32,
    target_name: *mut u16,
    comment: *mut u16,
    last_written: FileTime,
    credential_blob_size: u32,
    credential_blob: *mut u8,
    persist: u32,
    attribute_count: u32,
    attributes: *mut c_void,
    target_alias: *mut u16,
    user_name: *mut u16,
}

const CRED_TYPE_GENERIC: u32 = 1;
const ERROR_NOT_FOUND: u32 = 1168;

#[link(name = "advapi32")]
extern "system" {
    fn CredReadW(target: *const u16, cred_type: u32, flags: u32, out: *mut *mut CredentialW)
        -> i32;
    fn CredFree(buffer: *mut c_void);
}

#[link(name = "kernel32")]
extern "system" {
    fn GetLastError() -> u32;
}

fn finish(line: String, code: i32) -> ! {
    println!("{line}");
    if let Some(report) = std::env::var_os("NONO_TEST_CREDREAD_REPORT") {
        let _ = std::fs::write(report, line.as_bytes());
    }
    std::process::exit(code);
}

fn main() {
    let target = match std::env::var("NONO_TEST_CREDREAD_TARGET") {
        Ok(t) if !t.is_empty() => t,
        _ => finish("credread=denied:BadInvocation".to_string(), 43),
    };
    let wide: Vec<u16> = target.encode_utf16().chain(Some(0)).collect();
    let mut cred: *mut CredentialW = null_mut();
    // SAFETY: `wide` is NUL-terminated and outlives the call; `cred` is a
    // valid out-pointer that CredReadW fills on success.
    let ok = unsafe { CredReadW(wide.as_ptr(), CRED_TYPE_GENERIC, 0, &mut cred) };
    if ok != 0 && !cred.is_null() {
        // SAFETY: on success `cred` points to a CREDENTIALW allocated by the
        // system; only the size field is read, then the buffer is freed.
        let size = unsafe { (*cred).credential_blob_size };
        unsafe { CredFree(cred.cast()) };
        finish(format!("credread=ok blob_bytes={size}"), 40);
    }
    // SAFETY: plain FFI call with no arguments.
    let gle = unsafe { GetLastError() };
    if gle == ERROR_NOT_FOUND {
        finish(format!("credread=denied:NotFound gle={gle}"), 42);
    }
    finish(format!("credread=denied:ReadFailed gle={gle}"), 41);
}
