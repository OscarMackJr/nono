//! Guarded terminal input for security-sensitive consent prompts (APPR-01).
//!
//! Ported from upstream `99d08cb2` (#1863, "guard consent prompts against type-ahead").
//! Upstream's module is Unix-only; this fork-owned copy adds a Windows console
//! implementation and a [`PromptConsole`] trait seam so the arming order is ONE generic
//! algorithm ([`run_consent_prompt`]) asserted with a fake console, instead of one copy per
//! platform. Keystrokes queued before the prompt is armed are discarded after a
//! [`CONSENT_INPUT_DELAY`] (1 second, the upstream value) and can never confirm a request.
//!
//! **MANDATORY reconciliation note:** a future upstream absorb of `terminal_prompt.rs` MUST
//! adopt this module's implementation as the shared one, or replace it and delete this file.
//! It must never introduce a second, divergent copy of the consent-reader logic.

use std::time::Duration;

/// Delay between arming the console and discarding queued input (upstream value).
pub(crate) const CONSENT_INPUT_DELAY: Duration = Duration::from_secs(1);

/// Text shown while the guard waits for the type-ahead window to close.
const WAITING_NOTICE: &str = "Input enables in 1 second - early keys ignored";

/// One interactive console as seen by the consent algorithm.
///
/// Restoring the original console mode is the implementation's `Drop`.
pub(crate) trait PromptConsole {
    /// Erase sequence for the current line (platform specific).
    const LINE_ERASE: &'static str;

    /// Put the console in line-input mode. Failure means the request is denied.
    fn arm(&mut self) -> nono::Result<()>;
    /// Write text to the console output.
    fn write_str(&mut self, s: &str) -> nono::Result<()>;
    /// Discard all input queued so far.
    fn discard_pending_input(&mut self) -> nono::Result<()>;
    /// Read one line of input.
    fn read_line(&mut self) -> nono::Result<String>;
}

/// The single arming order: arm, notice, delay, flush, full prompt, read.
///
/// Every step propagates its error and nothing after a failed step runs, so a console that
/// cannot be armed or flushed denies the request instead of reading unguarded input. The
/// whole prompt (multi-line header included) is written in ONE write after the flush, so
/// nothing of the prompt is visible before the guard is armed.
pub(crate) fn run_consent_prompt<C: PromptConsole>(
    c: &mut C,
    full_prompt: &str,
    delay: Duration,
    sleep: &dyn Fn(Duration),
) -> nono::Result<String> {
    c.arm()?;
    c.write_str(WAITING_NOTICE)?;
    sleep(delay);
    c.discard_pending_input()?;
    c.write_str(&format!("{}{full_prompt} ", C::LINE_ERASE))?;
    c.read_line()
}

/// Arm, discard type-ahead, show `prompt` verbatim, read one line (no delay: this is for
/// non-consent text entry such as a profile name, which grants nothing by itself).
#[cfg(not(windows))]
pub(crate) fn run_text_prompt<C: PromptConsole>(c: &mut C, prompt: &str) -> nono::Result<String> {
    c.arm()?;
    c.discard_pending_input()?;
    c.write_str(prompt)?;
    c.read_line()
}

/// Read a line of non-consent text through the same console type as consent prompts.
#[cfg(not(windows))]
pub(crate) fn read_text_line(prompt: &str) -> nono::Result<String> {
    let mut console = platform::console()?;
    run_text_prompt(&mut console, prompt)
}

/// Best-effort informational line to the controlling tty, falling back to stderr. Never
/// reads input and never gates a decision.
#[cfg(unix)]
pub(crate) fn write_best_effort_line(message: &str) {
    unix_console::write_best_effort_line(message);
}

/// Whether a response is an explicit affirmative (`y` or `yes`, case-insensitive).
pub(crate) fn is_affirmative_response(s: &str) -> bool {
    matches!(s.trim().to_ascii_lowercase().as_str(), "y" | "yes")
}

/// Whether a console is available for a consent prompt.
pub(crate) fn consent_prompt_available() -> bool {
    platform::available()
}

/// Read a consent line after arming the console and discarding type-ahead.
///
/// `full_prompt` is the entire prompt text (a single trailing space is appended). Any error
/// means the caller must treat the request as denied.
#[cfg(windows)]
pub(crate) fn read_consent_line(full_prompt: &str) -> nono::Result<String> {
    // The session is created before the console so it drops last: console mode restored
    // first, then held child output released (D-14a).
    run_consent_prompt_in_session(
        || {
            PromptSession::begin(
                global_gate(),
                Box::new(std::io::stdout()),
                PUMP_PARK_TIMEOUT,
            )
        },
        platform::console,
        full_prompt,
        CONSENT_INPUT_DELAY,
        &std::thread::sleep,
    )
}

/// Read a consent line after arming the console and discarding type-ahead.
///
/// Unix takes no session here: the relay pause owns Unix output arbitration.
#[cfg(not(windows))]
pub(crate) fn read_consent_line(full_prompt: &str) -> nono::Result<String> {
    let mut console = platform::console()?;
    run_consent_prompt(
        &mut console,
        full_prompt,
        CONSENT_INPUT_DELAY,
        &std::thread::sleep,
    )
}

/// Upper bound on child output held while a prompt is live (D-14a).
#[cfg(windows)]
pub(crate) const MAX_HELD: usize = 64 * 1024;

/// How long a prompt waits for every stdin pump to confirm it is parked (D-31).
#[cfg(windows)]
pub(crate) const PUMP_PARK_TIMEOUT: Duration = Duration::from_millis(500);

#[cfg(windows)]
struct GateState {
    prompt_active: bool,
    held: Vec<u8>,
    dropped: u64,
    last_byte_nl: bool,
}

#[cfg(windows)]
impl Default for GateState {
    fn default() -> Self {
        Self {
            prompt_active: false,
            held: Vec::new(),
            dropped: 0,
            // Nothing written yet counts as a fresh line.
            last_byte_nl: true,
        }
    }
}

#[cfg(windows)]
struct PumpRegistry {
    active: std::sync::atomic::AtomicBool,
    pumps: std::sync::Mutex<Vec<std::sync::Arc<std::sync::atomic::AtomicBool>>>,
    cv: std::sync::Condvar,
}

/// Console output arbiter shared by the child-output echo and the consent prompt (D-14a).
#[cfg(windows)]
pub(crate) struct OutputGate {
    state: std::sync::Mutex<GateState>,
    registry: std::sync::Arc<PumpRegistry>,
}

#[cfg(windows)]
impl OutputGate {
    pub(crate) fn new() -> Self {
        Self {
            state: std::sync::Mutex::new(GateState::default()),
            registry: std::sync::Arc::new(PumpRegistry {
                active: std::sync::atomic::AtomicBool::new(false),
                pumps: std::sync::Mutex::new(Vec::new()),
                cv: std::sync::Condvar::new(),
            }),
        }
    }

    /// Write child output to `sink`, or hold it (bounded) while a prompt is live.
    pub(crate) fn write_child_output(
        &self,
        sink: &mut dyn std::io::Write,
        buf: &[u8],
    ) -> std::io::Result<()> {
        let mut st = self.lock_state();
        if !st.prompt_active {
            // Written while holding the lock so a session cannot begin mid-write.
            sink.write_all(buf)?;
            sink.flush()?;
            if let Some(&last) = buf.last() {
                st.last_byte_nl = last == b'\n';
            }
            return Ok(());
        }
        // Prompt live: copy into the bounded buffer and return. The echo thread never waits
        // on the prompt; the session log already has every byte.
        let room = MAX_HELD.saturating_sub(st.held.len());
        let take = room.min(buf.len());
        st.held.extend_from_slice(&buf[..take]);
        st.dropped = st
            .dropped
            .saturating_add(u64::try_from(buf.len() - take).unwrap_or(u64::MAX));
        Ok(())
    }

    fn lock_state(&self) -> std::sync::MutexGuard<'_, GateState> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Register a stdin pump that must park before a prompt reads.
    pub(crate) fn register_input_pump(&self) -> PumpToken {
        let parked = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        self.registry
            .pumps
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push(parked.clone());
        PumpToken {
            registry: self.registry.clone(),
            parked,
        }
    }
}

/// Handle held by one stdin pump: reads the prompt flag, acknowledges parking.
#[cfg(windows)]
pub(crate) struct PumpToken {
    registry: std::sync::Arc<PumpRegistry>,
    parked: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

#[cfg(windows)]
impl PumpToken {
    pub(crate) fn prompt_active(&self) -> bool {
        self.registry
            .active
            .load(std::sync::atomic::Ordering::SeqCst)
    }

    pub(crate) fn ack_parked(&self, parked: bool) {
        self.parked
            .store(parked, std::sync::atomic::Ordering::SeqCst);
        // Take the registry lock so a waiting begin cannot miss the wake-up.
        let _guard = self
            .registry
            .pumps
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        self.registry.cv.notify_all();
    }
}

#[cfg(windows)]
impl Drop for PumpToken {
    fn drop(&mut self) {
        let mut pumps = self
            .registry
            .pumps
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        pumps.retain(|p| !std::sync::Arc::ptr_eq(p, &self.parked));
        self.registry.cv.notify_all();
    }
}

/// Process-wide prompt lock (D-15/D-32): one prompt is live at a time. Poison-tolerant, as in
/// `test_env.rs`: a panicked prompt must not wedge every later approval.
#[cfg(windows)]
static PROMPT_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Process-wide gate used by production code.
#[cfg(windows)]
pub(crate) fn global_gate() -> &'static OutputGate {
    static GATE: std::sync::OnceLock<OutputGate> = std::sync::OnceLock::new();
    GATE.get_or_init(OutputGate::new)
}

/// Register a stdin pump with the process-wide gate.
#[cfg(windows)]
pub(crate) fn register_input_pump() -> PumpToken {
    global_gate().register_input_pump()
}

/// One live prompt: serialized process-wide, holds child output, parks the stdin pumps.
#[cfg(windows)]
pub(crate) struct PromptSession<'a> {
    gate: &'a OutputGate,
    sink: Box<dyn std::io::Write + 'a>,
    // Declared last: released after Drop::drop has flushed held output and after `sink`.
    _lock: std::sync::MutexGuard<'static, ()>,
}

#[cfg(windows)]
impl<'a> PromptSession<'a> {
    pub(crate) fn begin(
        gate: &'a OutputGate,
        sink: Box<dyn std::io::Write + 'a>,
        park_timeout: Duration,
    ) -> nono::Result<Self> {
        use std::sync::atomic::Ordering;
        let lock = PROMPT_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        {
            let mut st = gate.lock_state();
            st.prompt_active = true;
            gate.registry.active.store(true, Ordering::SeqCst);
        }
        // From here an early return drops the session, which clears the gate and flushes.
        let mut session = Self {
            gate,
            sink,
            _lock: lock,
        };
        let fresh_line = !session.gate.lock_state().last_byte_nl;
        if fresh_line {
            session
                .sink
                .write_all(b"\r\n")
                .and_then(|()| session.sink.flush())
                .map_err(nono::NonoError::Io)?;
            session.gate.lock_state().last_byte_nl = true;
        }
        // Handshake: every pump must confirm it is parked. Reset first so a stale
        // acknowledgement from an earlier prompt cannot satisfy this one.
        let pumps = gate
            .registry
            .pumps
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        for p in pumps.iter() {
            p.store(false, Ordering::SeqCst);
        }
        let (pumps, _) = gate
            .registry
            .cv
            .wait_timeout_while(pumps, park_timeout, |ps| {
                !ps.iter().all(|p| p.load(Ordering::SeqCst))
            })
            .unwrap_or_else(|p| p.into_inner());
        let all_parked = pumps.iter().all(|p| p.load(Ordering::SeqCst));
        drop(pumps);
        if !all_parked {
            return Err(nono::NonoError::SandboxInit(
                "console input pump did not park before the approval prompt; request denied"
                    .to_string(),
            ));
        }
        Ok(session)
    }
}

#[cfg(windows)]
impl Drop for PromptSession<'_> {
    fn drop(&mut self) {
        // Best effort from here on: the prompt is over and the answer is already decided.
        let mut st = self.gate.lock_state();
        st.prompt_active = false;
        self.gate
            .registry
            .active
            .store(false, std::sync::atomic::Ordering::SeqCst);
        let held = std::mem::take(&mut st.held);
        let dropped = std::mem::take(&mut st.dropped);
        // Written while still holding the gate lock so a new echo write cannot jump ahead.
        if !held.is_empty() {
            let _ = self.sink.write_all(&held);
            st.last_byte_nl = held.last() == Some(&b'\n');
        }
        if dropped > 0 {
            let line = format!(
                "[nono] {dropped} bytes of child output were not shown during the prompt; see the session log\r\n"
            );
            let _ = self.sink.write_all(line.as_bytes());
            st.last_byte_nl = true;
        }
        let _ = self.sink.flush();
    }
}

/// Run the consent algorithm inside a [`PromptSession`]. The session is created first so it
/// drops last, after the console has restored its mode.
#[cfg(windows)]
pub(crate) fn run_consent_prompt_in_session<'a, C: PromptConsole>(
    begin: impl FnOnce() -> nono::Result<PromptSession<'a>>,
    make_console: impl FnOnce() -> nono::Result<C>,
    full_prompt: &str,
    delay: Duration,
    sleep: &dyn Fn(Duration),
) -> nono::Result<String> {
    let _session = begin()?;
    let mut console = make_console()?;
    run_consent_prompt(&mut console, full_prompt, delay, sleep)
}

#[cfg(unix)]
use unix_console as platform;
#[cfg(all(unix, test))]
pub(crate) use unix_console::configure_line_input;
#[cfg(windows)]
use windows_console as platform;

#[cfg(windows)]
mod windows_console {
    use super::PromptConsole;
    use nono::NonoError;
    use std::io::BufRead;
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::{GetLastError, HANDLE};
    use windows_sys::Win32::System::Console::{
        FlushConsoleInputBuffer, GetConsoleMode, SetConsoleMode, WriteConsoleW, ENABLE_ECHO_INPUT,
        ENABLE_LINE_INPUT, ENABLE_MOUSE_INPUT, ENABLE_PROCESSED_INPUT,
        ENABLE_VIRTUAL_TERMINAL_INPUT, ENABLE_WINDOW_INPUT,
    };

    /// Longest run of UTF-16 units handed to one `WriteConsoleW` call.
    const WRITE_CHUNK_UNITS: usize = 8192;

    /// A UTF-16 console output. Production writes with `WriteConsoleW`; tests
    /// inject a recording sink (WR-05: consent text must reach conhost as
    /// UTF-16, not as UTF-8 bytes reinterpreted in the console code page).
    pub(super) trait Utf16Sink: Send {
        /// Write a prefix of `units`, returning how many units were accepted.
        fn write_units(&mut self, units: &[u16]) -> std::io::Result<usize>;
    }

    /// The real CONOUT$ handle.
    struct ConsoleOutput(std::fs::File);

    /// Length of the next `WriteConsoleW` chunk: at most `WRITE_CHUNK_UNITS`,
    /// and never ending on a high surrogate, so a surrogate pair is never split
    /// across two console writes. A lone unit is never shortened to zero, so
    /// every call makes progress.
    pub(super) fn console_chunk_len(units: &[u16]) -> usize {
        let mut len = units.len().min(WRITE_CHUNK_UNITS);
        if len > 1 && (0xD800..0xDC00).contains(&units[len - 1]) {
            len -= 1;
        }
        len
    }

    impl Utf16Sink for ConsoleOutput {
        fn write_units(&mut self, units: &[u16]) -> std::io::Result<usize> {
            let len = console_chunk_len(units);
            let h = self.0.as_raw_handle() as HANDLE;
            let mut written = 0u32;
            // SAFETY: `h` is a valid console output handle owned by `self.0`;
            // `units` is valid for `len` u16 reads (len <= units.len()); `written`
            // is a valid writable u32; the reserved argument must be null.
            let ok = unsafe {
                WriteConsoleW(
                    h,
                    units.as_ptr().cast(),
                    len as u32,
                    &mut written,
                    std::ptr::null(),
                )
            };
            if ok == 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(written as usize)
        }
    }

    /// Encode `s` as UTF-16 and write every unit, looping over partial writes.
    /// A sink that makes no progress is an error: the prompt must be shown in
    /// full or not at all (D-02).
    pub(super) fn write_all_utf16(sink: &mut dyn Utf16Sink, s: &str) -> std::io::Result<()> {
        let units: Vec<u16> = s.encode_utf16().collect();
        let mut rest = units.as_slice();
        while !rest.is_empty() {
            let n = sink.write_units(rest)?;
            if n == 0 || n > rest.len() {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::WriteZero,
                    "console accepted no output for the approval prompt",
                ));
            }
            rest = &rest[n..];
        }
        Ok(())
    }

    /// CONIN$ opened read+write (FlushConsoleInputBuffer needs GENERIC_WRITE) and the matching
    /// CONOUT$. The prompt is written to CONOUT$ so it appears on the same console it is read
    /// from, even when the process stderr is redirected (WR-06).
    pub(super) struct WindowsConsole {
        conin: std::fs::File,
        conout: Box<dyn Utf16Sink>,
        saved: Option<u32>,
    }

    fn open_conout() -> std::io::Result<std::fs::File> {
        std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(r"\\.\CONOUT$")
    }

    #[cfg(test)]
    impl WindowsConsole {
        pub(super) fn from_parts_for_test(
            conin: std::fs::File,
            conout: Box<dyn Utf16Sink>,
        ) -> Self {
            Self {
                conin,
                conout,
                saved: None,
            }
        }
    }

    fn open_conin() -> std::io::Result<std::fs::File> {
        std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(r"\\.\CONIN$")
    }

    fn last_error(what: &str) -> NonoError {
        // SAFETY: GetLastError has no preconditions; it reads thread-local state.
        let code = unsafe { GetLastError() };
        NonoError::SandboxInit(format!("{what} failed (GetLastError={code})"))
    }

    pub(super) fn available() -> bool {
        // A prompt that cannot be shown on the console must not be offered (D-02).
        if open_conout().is_err() {
            return false;
        }
        let Ok(f) = open_conin() else {
            return false;
        };
        let mut mode = 0u32;
        let h = f.as_raw_handle() as HANDLE;
        // SAFETY: `h` is a valid console handle owned by `f` for the duration of the call and
        // `mode` is a valid writable u32.
        unsafe { GetConsoleMode(h, &mut mode) != 0 }
    }

    pub(super) fn console() -> nono::Result<WindowsConsole> {
        let conin = open_conin().map_err(|e| {
            NonoError::SandboxInit(format!("Failed to open CONIN$ for approval prompt: {e}"))
        })?;
        // No CONOUT$ means the prompt cannot be shown: deny rather than prompt blind (D-02).
        let conout = open_conout().map_err(|e| {
            NonoError::SandboxInit(format!("Failed to open CONOUT$ for approval prompt: {e}"))
        })?;
        Ok(WindowsConsole {
            conin,
            conout: Box::new(ConsoleOutput(conout)),
            saved: None,
        })
    }

    /// Compute the guarded input mode: line input with echo and processing, and none of the
    /// modes that would deliver raw or synthetic events.
    pub(super) fn guarded_mode(mode: u32) -> u32 {
        (mode & !(ENABLE_VIRTUAL_TERMINAL_INPUT | ENABLE_WINDOW_INPUT | ENABLE_MOUSE_INPUT))
            | ENABLE_LINE_INPUT
            | ENABLE_ECHO_INPUT
            | ENABLE_PROCESSED_INPUT
    }

    impl PromptConsole for WindowsConsole {
        // Carriage return and spaces only: no ANSI erase on conhost.
        const LINE_ERASE: &'static str = "\r                                                  \r";

        fn arm(&mut self) -> nono::Result<()> {
            let h = self.conin.as_raw_handle() as HANDLE;
            let mut mode = 0u32;
            // SAFETY: `h` is a valid console handle owned by `self.conin`; `mode` is a valid
            // writable u32.
            if unsafe { GetConsoleMode(h, &mut mode) } == 0 {
                return Err(last_error("GetConsoleMode"));
            }
            // SAFETY: `h` is a valid console handle owned by `self.conin`.
            if unsafe { SetConsoleMode(h, guarded_mode(mode)) } == 0 {
                return Err(last_error("SetConsoleMode"));
            }
            // Record the saved mode only after both calls succeeded.
            self.saved = Some(mode);
            Ok(())
        }

        fn write_str(&mut self, s: &str) -> nono::Result<()> {
            // WR-06: CONOUT$, not stderr. A redirected stderr would hide the prompt
            // while the answer is still read from CONIN$. WR-05: written as UTF-16
            // with WriteConsoleW so non-ASCII paths in the consent text render
            // correctly whatever the console output code page is.
            write_all_utf16(self.conout.as_mut(), s).map_err(NonoError::Io)
        }

        fn discard_pending_input(&mut self) -> nono::Result<()> {
            let h = self.conin.as_raw_handle() as HANDLE;
            // SAFETY: `h` is a valid console input handle opened with GENERIC_WRITE.
            if unsafe { FlushConsoleInputBuffer(h) } == 0 {
                return Err(last_error("FlushConsoleInputBuffer"));
            }
            Ok(())
        }

        fn read_line(&mut self) -> nono::Result<String> {
            let clone = self.conin.try_clone().map_err(NonoError::Io)?;
            let mut input = String::new();
            std::io::BufReader::new(clone)
                .read_line(&mut input)
                .map_err(NonoError::Io)?;
            Ok(input)
        }
    }

    impl Drop for WindowsConsole {
        fn drop(&mut self) {
            if let Some(mode) = self.saved {
                let h = self.conin.as_raw_handle() as HANDLE;
                // SAFETY: `h` is a valid console handle still owned by `self.conin`.
                let _ = unsafe { SetConsoleMode(h, mode) };
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::sync::{Arc, Mutex};

        /// Recording sink; accepts at most `max` units per call.
        struct Recorder {
            units: Arc<Mutex<Vec<u16>>>,
            max: usize,
        }

        impl Utf16Sink for Recorder {
            fn write_units(&mut self, units: &[u16]) -> std::io::Result<usize> {
                let n = units.len().min(self.max);
                self.units
                    .lock()
                    .expect("lock")
                    .extend_from_slice(&units[..n]);
                Ok(n)
            }
        }

        fn recorded(max: usize, text: &str) -> String {
            let units = Arc::new(Mutex::new(Vec::new()));
            let mut sink = Recorder {
                units: Arc::clone(&units),
                max,
            };
            write_all_utf16(&mut sink, text).expect("write");
            let units = units.lock().expect("lock").clone();
            String::from_utf16(&units).expect("valid UTF-16 reached the console")
        }

        /// WR-06: the prompt goes to the console output handle, never to the
        /// process stderr (which may be redirected away from the operator).
        #[test]
        fn write_str_goes_to_the_console_output_handle() {
            let dir = tempfile::tempdir().expect("tempdir");
            let conin = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(true)
                .open(dir.path().join("in"))
                .expect("open");
            let units = Arc::new(Mutex::new(Vec::new()));
            let sink = Recorder {
                units: Arc::clone(&units),
                max: usize::MAX,
            };
            let mut console = WindowsConsole::from_parts_for_test(conin, Box::new(sink));
            console
                .write_str("share the directory? [y/N] ")
                .expect("write");
            let text = String::from_utf16(&units.lock().expect("lock")).expect("utf16");
            assert_eq!(text, "share the directory? [y/N] ");
        }

        /// WR-05: a non-ASCII prompt (BMP and supplementary-plane characters)
        /// reaches the console as the same UTF-16 text, including across partial
        /// writes that would split a surrogate pair.
        #[test]
        fn non_ascii_prompt_reaches_the_console_as_utf16() {
            let prompt = "Grant C:\\Users\\\u{d1}ame\\\u{4e2d}\u{6587}\\\u{1f4c1}x? [y/N] ";
            assert_eq!(recorded(usize::MAX, prompt), prompt);
            for max in [1usize, 2, 3, 5] {
                assert_eq!(recorded(max, prompt), prompt, "max {max}");
            }
        }

        /// REVIEW-3 IN-02: one `WriteConsoleW` call never ends on a high
        /// surrogate, so a supplementary-plane character straddling the chunk
        /// boundary is never split across two console writes.
        #[test]
        fn console_chunk_never_ends_on_a_high_surrogate() {
            // 8191 ASCII units, then U+1F4C1 (a surrogate pair at 8191..8193).
            let mut text = "a".repeat(WRITE_CHUNK_UNITS - 1);
            text.push('\u{1f4c1}');
            text.push_str("tail");
            let units: Vec<u16> = text.encode_utf16().collect();
            assert!((0xD800..0xDC00).contains(&units[WRITE_CHUNK_UNITS - 1]));
            // Contrast: a plain `min(len, WRITE_CHUNK_UNITS)` cut would end the
            // first write on the high surrogate.
            let naive = units.len().min(WRITE_CHUNK_UNITS);
            assert!((0xD800..0xDC00).contains(&units[naive - 1]));

            let first = console_chunk_len(&units);
            assert_eq!(first, WRITE_CHUNK_UNITS - 1);
            assert!(!(0xD800..0xDC00).contains(&units[first - 1]));
            // The next chunk starts with the complete pair.
            let second = console_chunk_len(&units[first..]);
            assert_eq!(second, units.len() - first);
            assert!(String::from_utf16(&units[first..first + 2]).is_ok());

            // Short and empty inputs, and a lone high surrogate as the only
            // unit (cannot be shortened to zero: progress is still made).
            assert_eq!(console_chunk_len(&units[..10]), 10);
            assert_eq!(console_chunk_len(&[]), 0);
            assert_eq!(console_chunk_len(&[0xD83D]), 1);
            // A pair that fits entirely inside the chunk is not trimmed.
            assert_eq!(console_chunk_len(&units[first..first + 2]), 2);
        }

        /// WR-05: a sink that accepts nothing fails the prompt (deny) instead of
        /// looping forever or showing a truncated consent text.
        #[test]
        fn zero_progress_console_write_is_an_error() {
            let mut sink = Recorder {
                units: Arc::new(Mutex::new(Vec::new())),
                max: 0,
            };
            let err = write_all_utf16(&mut sink, "abc").expect_err("must fail");
            assert_eq!(err.kind(), std::io::ErrorKind::WriteZero);
        }

        #[test]
        fn guarded_mode_forces_line_echo_processed_and_clears_raw_modes() {
            let raw = ENABLE_VIRTUAL_TERMINAL_INPUT | ENABLE_WINDOW_INPUT | ENABLE_MOUSE_INPUT;
            let m = guarded_mode(raw);
            assert_eq!(m & raw, 0);
            assert_eq!(
                m & (ENABLE_LINE_INPUT | ENABLE_ECHO_INPUT | ENABLE_PROCESSED_INPUT),
                ENABLE_LINE_INPUT | ENABLE_ECHO_INPUT | ENABLE_PROCESSED_INPUT
            );
        }
    }
}

#[cfg(unix)]
mod unix_console {
    use super::PromptConsole;
    use nono::NonoError;
    use std::io::{BufRead, IsTerminal, Write};

    pub(super) struct UnixConsole {
        tty: std::fs::File,
        guard: Option<TermiosRestoreGuard>,
    }

    impl UnixConsole {
        #[cfg(test)]
        pub(super) fn from_file_for_test(tty: std::fs::File) -> Self {
            Self { tty, guard: None }
        }
    }

    struct TermiosRestoreGuard {
        tty: std::fs::File,
        saved: nix::sys::termios::Termios,
    }

    impl Drop for TermiosRestoreGuard {
        fn drop(&mut self) {
            let _ = nix::sys::termios::tcsetattr(
                &self.tty,
                nix::sys::termios::SetArg::TCSANOW,
                &self.saved,
            );
        }
    }

    fn open_tty() -> nono::Result<std::fs::File> {
        std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open("/dev/tty")
            .map_err(NonoError::Io)
    }

    pub(super) fn write_best_effort_line(message: &str) {
        let tty = std::fs::OpenOptions::new()
            .write(true)
            .open("/dev/tty")
            .ok();
        if let Some(mut tty) = tty {
            if writeln!(tty, "{message}")
                .and_then(|()| tty.flush())
                .is_ok()
            {
                return;
            }
        }
        let mut err = std::io::stderr();
        let _ = writeln!(err, "{message}");
        let _ = err.flush();
    }

    pub(super) fn available() -> bool {
        open_tty().is_ok_and(|t| t.is_terminal())
    }

    pub(super) fn console() -> nono::Result<UnixConsole> {
        Ok(UnixConsole {
            tty: open_tty()?,
            guard: None,
        })
    }

    fn termios_error(error: nix::errno::Errno) -> NonoError {
        NonoError::Io(std::io::Error::from_raw_os_error(error as i32))
    }

    pub(crate) fn configure_line_input(termios: &mut nix::sys::termios::Termios) {
        use nix::sys::termios::{
            ControlFlags, InputFlags, LocalFlags, OutputFlags, SpecialCharacterIndices,
        };

        termios.input_flags.remove(
            InputFlags::IGNBRK
                | InputFlags::BRKINT
                | InputFlags::PARMRK
                | InputFlags::ISTRIP
                | InputFlags::INLCR
                | InputFlags::IGNCR,
        );
        termios
            .input_flags
            .insert(InputFlags::ICRNL | InputFlags::IXON);
        termios.output_flags.insert(OutputFlags::OPOST);
        termios.local_flags.insert(
            LocalFlags::ECHO
                | LocalFlags::ECHONL
                | LocalFlags::ICANON
                | LocalFlags::ISIG
                | LocalFlags::IEXTEN,
        );
        termios
            .control_flags
            .remove(ControlFlags::CSIZE | ControlFlags::PARENB);
        termios.control_flags.insert(ControlFlags::CS8);
        termios.control_chars[SpecialCharacterIndices::VMIN as usize] = 1;
        termios.control_chars[SpecialCharacterIndices::VTIME as usize] = 0;
    }

    impl PromptConsole for UnixConsole {
        const LINE_ERASE: &'static str = "\r\x1b[2K";

        fn arm(&mut self) -> nono::Result<()> {
            let saved = nix::sys::termios::tcgetattr(&self.tty).map_err(termios_error)?;
            let restore_tty = self.tty.try_clone().map_err(NonoError::Io)?;
            // Install the guard first so a failed tcsetattr still restores.
            self.guard = Some(TermiosRestoreGuard {
                tty: restore_tty,
                saved: saved.clone(),
            });
            let mut line = saved;
            configure_line_input(&mut line);
            nix::sys::termios::tcsetattr(&self.tty, nix::sys::termios::SetArg::TCSANOW, &line)
                .map_err(termios_error)
        }

        fn write_str(&mut self, s: &str) -> nono::Result<()> {
            self.tty
                .write_all(s.as_bytes())
                .and_then(|()| self.tty.flush())
                .map_err(NonoError::Io)
        }

        fn discard_pending_input(&mut self) -> nono::Result<()> {
            nix::sys::termios::tcflush(&self.tty, nix::sys::termios::FlushArg::TCIFLUSH)
                .map_err(termios_error)
        }

        fn read_line(&mut self) -> nono::Result<String> {
            let clone = self.tty.try_clone().map_err(NonoError::Io)?;
            let mut input = String::new();
            std::io::BufReader::new(clone)
                .read_line(&mut input)
                .map_err(NonoError::Io)?;
            Ok(input)
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;

    type Events = Rc<RefCell<Vec<&'static str>>>;

    #[derive(Default)]
    struct FakeConsole {
        events: Events,
        writes: Rc<RefCell<Vec<String>>>,
        /// Input already in the console buffer before arming.
        buffer: Vec<String>,
        /// Line the user types after the flush (delivered when read starts).
        fresh: String,
        fail_arm: bool,
        fail_flush: bool,
        fail_write: bool,
        panic_in_read: bool,
    }

    impl FakeConsole {
        fn new(queued: &str, fresh: &str) -> Self {
            let mut c = Self::default();
            if !queued.is_empty() {
                c.buffer.push(queued.to_string());
            }
            c.fresh = fresh.to_string();
            c
        }
        fn err(what: &str) -> nono::NonoError {
            nono::NonoError::SandboxInit(format!("fake {what} failure"))
        }
    }

    impl Drop for FakeConsole {
        fn drop(&mut self) {
            self.events.borrow_mut().push("restore");
        }
    }

    impl PromptConsole for FakeConsole {
        const LINE_ERASE: &'static str = "\r";

        fn arm(&mut self) -> nono::Result<()> {
            if self.fail_arm {
                return Err(Self::err("arm"));
            }
            self.events.borrow_mut().push("arm");
            Ok(())
        }
        fn write_str(&mut self, s: &str) -> nono::Result<()> {
            if self.fail_write {
                return Err(Self::err("write"));
            }
            let label = if s.contains(WAITING_NOTICE) {
                "notice"
            } else {
                "prompt"
            };
            self.events.borrow_mut().push(label);
            self.writes.borrow_mut().push(s.to_string());
            Ok(())
        }
        fn discard_pending_input(&mut self) -> nono::Result<()> {
            if self.fail_flush {
                return Err(Self::err("flush"));
            }
            self.events.borrow_mut().push("flush");
            self.buffer.clear();
            Ok(())
        }
        fn read_line(&mut self) -> nono::Result<String> {
            self.events.borrow_mut().push("read");
            if self.panic_in_read {
                panic!("fake read panic");
            }
            // The user types the fresh line while the read is pending.
            self.buffer.push(self.fresh.clone());
            Ok(self.buffer.remove(0))
        }
    }

    fn no_sleep(events: &Events) -> impl Fn(Duration) + '_ {
        move |_| events.borrow_mut().push("sleep")
    }

    #[test]
    fn queued_yes_before_arm_is_discarded() {
        let mut c = FakeConsole::new("y\r\n", "n\n");
        let events = c.events.clone();
        let sleep = no_sleep(&events);
        let line = run_consent_prompt(&mut c, "Grant? [y/N]", Duration::ZERO, &sleep).unwrap();
        assert_eq!(line.trim(), "n");
    }

    #[test]
    fn event_order_is_pinned() {
        let mut c = FakeConsole::new("", "n\n");
        let events = c.events.clone();
        {
            let sleep = no_sleep(&events);
            run_consent_prompt(&mut c, "Grant? [y/N]", Duration::ZERO, &sleep).unwrap();
        }
        drop(c);
        assert_eq!(
            *events.borrow(),
            vec!["arm", "notice", "sleep", "flush", "prompt", "read", "restore"]
        );
    }

    #[test]
    fn full_multiline_prompt_is_one_write_after_flush() {
        let mut c = FakeConsole::new("", "n\n");
        let events = c.events.clone();
        let writes = c.writes.clone();
        let sleep = no_sleep(&events);
        let full = "[nono] The sandboxed process is requesting additional access:\n[nono]   Path:   /x\n[nono] Grant access? [y/N]";
        run_consent_prompt(&mut c, full, Duration::ZERO, &sleep).unwrap();

        let ev = events.borrow();
        assert_eq!(ev[0], "arm", "no write may precede arm: {ev:?}");
        let flush_at = ev.iter().position(|e| *e == "flush").unwrap();
        let prompt_positions: Vec<usize> = ev
            .iter()
            .enumerate()
            .filter(|(_, e)| **e == "prompt")
            .map(|(i, _)| i)
            .collect();
        assert_eq!(
            prompt_positions.len(),
            1,
            "exactly one prompt write: {ev:?}"
        );
        assert!(prompt_positions[0] > flush_at, "prompt after flush: {ev:?}");

        let w = writes.borrow();
        let prompt_write = w.last().unwrap();
        assert!(prompt_write.contains("requesting additional access"));
        assert!(prompt_write.contains("Path:   /x"));
        assert!(
            prompt_write.ends_with("Grant access? [y/N] "),
            "{prompt_write:?}"
        );
    }

    #[test]
    fn arm_failure_denies_without_reading() {
        let mut c = FakeConsole::new("y\n", "y\n");
        c.fail_arm = true;
        let events = c.events.clone();
        let sleep = no_sleep(&events);
        let r = run_consent_prompt(&mut c, "p", Duration::ZERO, &sleep);
        assert!(r.is_err());
        let ev = events.borrow();
        for bad in ["notice", "prompt", "flush", "read"] {
            assert!(!ev.contains(&bad), "{bad} ran after arm failure: {ev:?}");
        }
    }

    #[test]
    fn flush_failure_denies() {
        let mut c = FakeConsole::new("y\n", "y\n");
        c.fail_flush = true;
        let events = c.events.clone();
        let sleep = no_sleep(&events);
        let r = run_consent_prompt(&mut c, "p", Duration::ZERO, &sleep);
        assert!(r.is_err(), "flush failure must deny");
        assert!(!events.borrow().contains(&"read"), "{:?}", events.borrow());
    }

    #[test]
    fn mode_restored_on_error_and_panic() {
        let mut c = FakeConsole::new("", "n\n");
        c.fail_flush = true;
        let events = c.events.clone();
        {
            let sleep = no_sleep(&events);
            let _ = run_consent_prompt(&mut c, "p", Duration::ZERO, &sleep);
        }
        drop(c);
        assert_eq!(events.borrow().last(), Some(&"restore"));

        let events2: Events = Rc::new(RefCell::new(Vec::new()));
        let e2 = events2.clone();
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
            let mut c = FakeConsole::new("", "n\n");
            c.events = e2;
            c.panic_in_read = true;
            let sleep = move |_d: Duration| {};
            let _ = run_consent_prompt(&mut c, "p", Duration::ZERO, &sleep);
        }));
        assert!(result.is_err(), "read must have panicked");
        assert_eq!(events2.borrow().last(), Some(&"restore"));
    }

    #[cfg(unix)]
    #[test]
    fn consent_reader_discards_early_input_and_accepts_fresh_response() {
        use nix::pty::{openpty, OpenptyResult};
        let OpenptyResult { master, slave } = openpty(None, None).unwrap();
        nix::unistd::write(&master, b"y\n").unwrap();

        // Answer only once the prompt text reaches the master side. The prompt
        // is written after the input flush, so a fixed sleep here races the
        // flush and can discard the fresh answer, hanging read_line forever.
        let writer_master = nix::unistd::dup(&master).unwrap();
        let writer = std::thread::spawn(move || {
            let mut seen = Vec::new();
            let mut buf = [0u8; 256];
            while !String::from_utf8_lossy(&seen).contains("Continue?") {
                let n = nix::unistd::read(&writer_master, &mut buf).unwrap();
                assert!(n > 0, "pty master closed before the prompt was written");
                seen.extend_from_slice(&buf[..n]);
            }
            nix::unistd::write(&writer_master, b"n\n").unwrap();
        });

        let mut console = unix_console::UnixConsole::from_file_for_test(std::fs::File::from(slave));
        let response =
            run_consent_prompt(&mut console, "Continue? [y/N]", Duration::ZERO, &|_| {}).unwrap();
        writer.join().unwrap();
        assert_eq!(response.trim(), "n");
    }

    #[cfg(not(windows))]
    #[test]
    fn text_prompt_discards_type_ahead_without_delay() {
        let mut c = FakeConsole::new(
            "queued
", "alice
",
        );
        let events = c.events.clone();
        let line = run_text_prompt(&mut c, "Name: ").unwrap();
        assert_eq!(line.trim(), "alice");
        assert_eq!(*events.borrow(), vec!["arm", "flush", "prompt", "read"]);
    }

    #[test]
    fn affirmative_requires_explicit_yes() {
        for yes in ["y", "YES", " yes \n", "Y\r\n"] {
            assert!(is_affirmative_response(yes), "{yes:?}");
        }
        for no in ["", "n", "yy", "yes please", "\n"] {
            assert!(!is_affirmative_response(no), "{no:?}");
        }
    }

    // ---- D-14a / D-15 / D-31 / D-38: output gate, prompt session, pump handshake ---------

    #[cfg(windows)]
    #[derive(Clone, Default)]
    struct SharedSink(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);

    #[cfg(windows)]
    impl SharedSink {
        fn text(&self) -> String {
            let guard = self.0.lock().unwrap_or_else(|p| p.into_inner());
            String::from_utf8_lossy(&guard).into_owned()
        }
    }

    #[cfg(windows)]
    impl std::io::Write for SharedSink {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    /// Flush sink that records into the shared FakeConsole event log.
    #[cfg(windows)]
    struct EventSink(Events);

    #[cfg(windows)]
    impl std::io::Write for EventSink {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.borrow_mut().push("held_out");
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[cfg(windows)]
    impl Drop for EventSink {
        fn drop(&mut self) {
            self.0.borrow_mut().push("session_end");
        }
    }

    #[cfg(windows)]
    const LONG: Duration = Duration::from_secs(5);

    #[cfg(windows)]
    #[test]
    fn output_gate_passes_through_when_inactive() {
        let gate = OutputGate::new();
        let mut sink: Vec<u8> = Vec::new();
        gate.write_child_output(&mut sink, b"abc").unwrap();
        assert_eq!(sink, b"abc");
    }

    #[cfg(windows)]
    #[test]
    fn output_gate_holds_during_prompt_and_flushes_after() {
        let gate = OutputGate::new();
        let flush = SharedSink::default();
        let mut direct: Vec<u8> = Vec::new();
        let session = PromptSession::begin(&gate, Box::new(flush.clone()), LONG).unwrap();
        gate.write_child_output(&mut direct, b"hello ").unwrap();
        gate.write_child_output(&mut direct, b"world").unwrap();
        assert!(direct.is_empty(), "held output reached the console early");
        assert!(!flush.text().contains("hello"), "{:?}", flush.text());
        drop(session);
        assert!(direct.is_empty(), "flush goes to the session sink");
        assert_eq!(flush.text(), "hello world");
        // Gate is open again.
        gate.write_child_output(&mut direct, b"after").unwrap();
        assert_eq!(direct, b"after");
    }

    #[cfg(windows)]
    #[test]
    fn output_gate_is_bounded_and_announces_drop() {
        let gate = OutputGate::new();
        let flush = SharedSink::default();
        let session = PromptSession::begin(&gate, Box::new(flush.clone()), LONG).unwrap();
        let first = vec![b'a'; MAX_HELD - 5];
        let second = vec![b'b'; 20];
        let mut direct: Vec<u8> = Vec::new();
        gate.write_child_output(&mut direct, &first).unwrap();
        gate.write_child_output(&mut direct, &second).unwrap();
        // The echo thread is never blocked by a live prompt, however much it writes: this
        // join returns while the session is still held.
        std::thread::scope(|s| {
            let h = s.spawn(|| {
                let mut sink: Vec<u8> = Vec::new();
                let big = vec![b'c'; 1024 * 1024];
                gate.write_child_output(&mut sink, &big).unwrap();
                assert!(sink.is_empty());
            });
            h.join().unwrap();
        });
        drop(session);
        let head = format!("{}{}", "a".repeat(MAX_HELD - 5), "b".repeat(5));
        let dropped = 15 + 1024 * 1024;
        let announce = format!(
            "[nono] {dropped} bytes of child output were not shown during the prompt; see the session log\r\n"
        );
        assert_eq!(flush.text(), format!("{head}{announce}"));
    }

    #[cfg(windows)]
    #[test]
    fn output_gate_starts_prompt_on_fresh_line() {
        let gate = OutputGate::new();
        let mut direct: Vec<u8> = Vec::new();
        gate.write_child_output(&mut direct, b"partial").unwrap();
        let flush = SharedSink::default();
        let s = PromptSession::begin(&gate, Box::new(flush.clone()), LONG).unwrap();
        assert_eq!(flush.text(), "\r\n", "partial line must be terminated");
        drop(s);

        gate.write_child_output(&mut direct, b"whole\n").unwrap();
        let flush2 = SharedSink::default();
        let s2 = PromptSession::begin(&gate, Box::new(flush2.clone()), LONG).unwrap();
        assert_eq!(flush2.text(), "", "no extra newline after a full line");
        drop(s2);
    }

    #[cfg(windows)]
    struct SyncFake {
        id: &'static str,
        log: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
        on_arm: Option<std::sync::mpsc::Sender<()>>,
        in_read: Option<Box<dyn FnMut() + Send>>,
    }

    #[cfg(windows)]
    impl SyncFake {
        fn push(&self, what: &str) {
            self.log
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .push(format!("{}:{what}", self.id));
        }
    }

    #[cfg(windows)]
    impl Drop for SyncFake {
        fn drop(&mut self) {
            self.push("restore");
        }
    }

    #[cfg(windows)]
    impl PromptConsole for SyncFake {
        const LINE_ERASE: &'static str = "\r";
        fn arm(&mut self) -> nono::Result<()> {
            self.push("arm");
            if let Some(tx) = self.on_arm.take() {
                let _ = tx.send(());
            }
            Ok(())
        }
        fn write_str(&mut self, _s: &str) -> nono::Result<()> {
            self.push("write");
            Ok(())
        }
        fn discard_pending_input(&mut self) -> nono::Result<()> {
            self.push("flush");
            Ok(())
        }
        fn read_line(&mut self) -> nono::Result<String> {
            self.push("read");
            if let Some(hook) = self.in_read.as_mut() {
                hook();
            }
            Ok("n\n".to_string())
        }
    }

    #[cfg(windows)]
    struct LogSink {
        id: &'static str,
        log: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    }

    #[cfg(windows)]
    impl std::io::Write for LogSink {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[cfg(windows)]
    impl Drop for LogSink {
        fn drop(&mut self) {
            self.log
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .push(format!("{}:end", self.id));
        }
    }

    #[cfg(windows)]
    #[test]
    fn prompts_do_not_interleave() {
        use std::sync::mpsc::channel;
        use std::sync::{Arc, Mutex};
        let gate = OutputGate::new();
        let log: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let (a_in_read_tx, a_in_read_rx) = channel::<()>();
        let (b_arm_tx, b_arm_rx) = channel::<()>();

        let run = |id: &'static str, fake: SyncFake| {
            let log = log.clone();
            run_consent_prompt_in_session(
                || {
                    let s = PromptSession::begin(
                        &gate,
                        Box::new(LogSink {
                            id,
                            log: log.clone(),
                        }),
                        LONG,
                    )?;
                    log.lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .push(format!("{id}:begin"));
                    Ok(s)
                },
                || Ok(fake),
                "p",
                Duration::ZERO,
                &|_| {},
            )
            .unwrap();
        };

        std::thread::scope(|s| {
            let a_fake = SyncFake {
                id: "a",
                log: log.clone(),
                on_arm: None,
                in_read: Some(Box::new(move || {
                    let _ = a_in_read_tx.send(());
                    // Give B the chance to enter its prompt while A is mid-read. With
                    // serialization B cannot, so this times out; without it B signals.
                    let _ = b_arm_rx.recv_timeout(Duration::from_millis(300));
                })),
            };
            let b_fake = SyncFake {
                id: "b",
                log: log.clone(),
                on_arm: Some(b_arm_tx),
                in_read: None,
            };
            let run = &run;
            let ha = s.spawn(move || run("a", a_fake));
            a_in_read_rx.recv().unwrap();
            let hb = s.spawn(move || run("b", b_fake));
            ha.join().unwrap();
            hb.join().unwrap();
        });

        let entries = log.lock().unwrap().clone();
        let mut ids: Vec<&str> = entries
            .iter()
            .map(|e| e.split(':').next().unwrap())
            .collect();
        ids.dedup();
        assert_eq!(ids.len(), 2, "prompts interleaved: {entries:?}");
    }

    #[cfg(windows)]
    #[test]
    fn session_drop_restores_console_before_releasing_held_output() {
        let gate = OutputGate::new();
        let events: Events = Rc::new(RefCell::new(Vec::new()));
        let ev = events.clone();
        let c_events = events.clone();
        run_consent_prompt_in_session(
            || {
                let s = PromptSession::begin(&gate, Box::new(EventSink(ev)), LONG)?;
                let mut direct: Vec<u8> = Vec::new();
                gate.write_child_output(&mut direct, b"held")
                    .map_err(nono::NonoError::Io)?;
                Ok(s)
            },
            || {
                let mut c = FakeConsole::new("", "n\n");
                c.events = c_events;
                Ok(c)
            },
            "p",
            Duration::ZERO,
            &|_| {},
        )
        .unwrap();
        let ev = events.borrow();
        let pos = |name: &str| ev.iter().rposition(|e| *e == name).unwrap_or(usize::MAX);
        assert!(pos("restore") < pos("held_out"), "{ev:?}");
        assert!(pos("held_out") < pos("session_end"), "{ev:?}");
    }

    #[cfg(windows)]
    #[test]
    fn header_written_inside_session() {
        let gate = OutputGate::new();
        let events: Events = Rc::new(RefCell::new(Vec::new()));
        let writes = Rc::new(RefCell::new(Vec::<String>::new()));
        let (b_ev, c_ev, c_writes) = (events.clone(), events.clone(), writes.clone());
        let sleep_ev = events.clone();
        let full = "[nono] The sandboxed process is requesting additional access:\n[nono]   Path:   C:\\x\n[nono] Grant access? [y/N]";
        run_consent_prompt_in_session(
            || {
                let s = PromptSession::begin(&gate, Box::new(EventSink(b_ev.clone())), LONG)?;
                b_ev.borrow_mut().push("session_begin");
                Ok(s)
            },
            || {
                let mut c = FakeConsole::new("", "n\n");
                c.events = c_ev;
                c.writes = c_writes;
                Ok(c)
            },
            full,
            Duration::ZERO,
            &move |_| sleep_ev.borrow_mut().push("sleep"),
        )
        .unwrap();
        let ev = events.borrow();
        assert_eq!(
            *ev,
            vec![
                "session_begin",
                "arm",
                "notice",
                "sleep",
                "flush",
                "prompt",
                "read",
                "restore",
                "session_end"
            ]
        );
        let w = writes.borrow();
        assert!(w.last().unwrap().contains("requesting additional access"));
        assert!(w.last().unwrap().contains("Path:   C:\\x"));
        assert!(
            !w.iter().take(w.len() - 1).any(|s| s.contains("Path:")),
            "header text appeared before the final guarded write"
        );
    }

    #[cfg(windows)]
    #[test]
    fn pump_handshake_times_out_and_denies() {
        let gate = OutputGate::new();
        let token = gate.register_input_pump();
        let r = PromptSession::begin(&gate, Box::new(Vec::new()), Duration::from_millis(50));
        assert!(r.is_err(), "a pump that never parks must deny the request");
        assert!(!token.prompt_active(), "failed begin must clear the flag");
        // The process-wide lock was released and the registry is usable again.
        drop(token);
        let again = PromptSession::begin(&gate, Box::new(Vec::new()), LONG);
        assert!(again.is_ok());
    }

    // ---- D-04 / D-06 / D-24: whole-tree consent-reader scan -----------------------------

    /// One scan finding: which file, which production line, which rule.
    #[derive(Debug, PartialEq, Eq)]
    struct Violation {
        file: String,
        line: usize,
        rule: &'static str,
        text: String,
    }

    /// `(file, token, justification)`: files whose production code may name `stdin()`.
    const STDIN_ALLOW: &[(&str, &str, &str)] = &[
        ("output.rs", "stdin()", "is_terminal gate only, never read"),
        (
            "rollback_ui.rs",
            "stdin()",
            "is_terminal gate only, never read",
        ),
        (
            "claude_code_hook.rs",
            "stdin()",
            "hook protocol JSON on stdin, not a consent prompt",
        ),
        (
            "bin/nono-wfp-service.rs",
            "stdin()",
            "service control channel, not a consent prompt",
        ),
        (
            "session_commands_windows.rs",
            "stdin()",
            "forwards attach stdin to the session pipe",
        ),
        (
            "exec_strategy_windows/supervisor.rs",
            "stdin()",
            "forwards stdin to the child pipe",
        ),
        (
            "pty_proxy.rs",
            "stdin()",
            "pty proxy byte forwarding, not a consent prompt",
        ),
        (
            "exec_strategy.rs",
            "stdin()",
            "termios save/restore of the controlling terminal",
        ),
    ];

    /// `(file, token, justification)`: files whose production code may call `read_line(`.
    const READ_LINE_EXEMPT: &[(&str, &str, &str)] = &[
        (
            "session_commands.rs",
            "read_line(",
            "BufReader over a session file, not a terminal",
        ),
        (
            "session_commands_windows.rs",
            "read_line(",
            "BufReader over a session file, not a terminal",
        ),
    ];

    /// `(file, token, justification)`: files that may name the tty/console device paths.
    const TTY_WRITE_ALLOW: &[(&str, &str, &str)] = &[(
        "startup_prompt.rs",
        "/dev/tty",
        "opens the tty write-only to print, never reads",
    )];

    fn allowed(list: &[(&str, &str, &str)], file: &str, token: &str) -> bool {
        list.iter().any(|(f, t, _)| *f == file && *t == token)
    }

    /// Pure scan of one file's production lines (`(index, comment-free code)`).
    fn scan_lines(rel: &str, lines: &[(usize, String)]) -> Vec<Violation> {
        let mut out = Vec::new();
        for (idx, text) in lines {
            let mut hit = |rule: &'static str| {
                out.push(Violation {
                    file: rel.to_string(),
                    line: idx + 1,
                    rule,
                    text: text.trim().to_string(),
                });
            };
            if text.contains("read_line(") && !allowed(READ_LINE_EXEMPT, rel, "read_line(") {
                hit("R1 read_line( outside terminal_prompt");
            }
            if text.contains("stdin()") && !allowed(STDIN_ALLOW, rel, "stdin()") {
                hit("R2 stdin() outside STDIN_ALLOW");
            }
            for tok in ["/dev/tty", "CONIN$"] {
                if text.contains(tok) && !allowed(TTY_WRITE_ALLOW, rel, tok) {
                    hit("R3 tty/console device path outside TTY_WRITE_ALLOW");
                }
            }
            if text.contains("[Y/n]") {
                hit("R4 default-yes [Y/n] prompt");
            }
        }
        out
    }

    fn check_split(rel: &str, scan: &crate::cfg_test_regions::ProductionScan) {
        assert!(
            scan.unterminated_block_comment.is_none(),
            "{rel}: unterminated block comment"
        );
        assert!(
            scan.unclosed_regions.is_empty(),
            "{rel}: unclosed cfg(test) region"
        );
        assert!(
            scan.leaked_test_attributes().is_empty(),
            "{rel}: test attribute leaked into production"
        );
    }

    /// Production lines of one file. When the shared comment lexer is defeated by the
    /// file's own string literals (an unterminated-block-comment verdict), fall back to
    /// the raw lines before the first `#[cfg(test)]` with `//` comment lines dropped:
    /// strictly more conservative, it can only over-report.
    fn production_lines(rel: &str, src: &str) -> Vec<(usize, String)> {
        let scan = crate::cfg_test_regions::scan_production(src);
        if scan.unterminated_block_comment.is_none() {
            check_split(rel, &scan);
            return scan.lines;
        }
        src.lines()
            .enumerate()
            .take_while(|(_, l)| l.trim() != "#[cfg(test)]")
            .filter(|(_, l)| !l.trim_start().starts_with("//"))
            .map(|(i, l)| (i, l.to_string()))
            .collect()
    }

    /// Pure scan of one file's source text (production half only).
    fn scan_source(rel: &str, src: &str) -> Vec<Violation> {
        scan_lines(rel, &production_lines(rel, src))
    }

    fn format_violations(vs: &[Violation]) -> String {
        vs.iter()
            .map(|v| format!("{}:{}: {} -> `{}`", v.file, v.line, v.rule, v.text))
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn collect_rs(dir: &std::path::Path, root: &std::path::Path, out: &mut Vec<(String, String)>) {
        let mut entries: Vec<_> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .collect();
        entries.sort();
        for path in entries {
            if path.is_dir() {
                collect_rs(&path, root, out);
            } else if path.extension().is_some_and(|e| e == "rs") {
                let rel = path
                    .strip_prefix(root)
                    .unwrap()
                    .components()
                    .map(|c| c.as_os_str().to_string_lossy().into_owned())
                    .collect::<Vec<_>>()
                    .join("/");
                let src = std::fs::read_to_string(&path).unwrap();
                out.push((rel, src));
            }
        }
    }

    fn all_sources() -> Vec<(String, String)> {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut files = Vec::new();
        collect_rs(&root, &root, &mut files);
        files
    }

    #[test]
    fn consent_prompts_route_through_helper() {
        let files = all_sources();
        assert!(
            files.len() > 20,
            "tree walk found only {} files",
            files.len()
        );
        let mut violations = Vec::new();
        let mut production: std::collections::HashMap<String, Vec<(usize, String)>> =
            std::collections::HashMap::new();
        for (rel, src) in &files {
            if rel == "terminal_prompt.rs" {
                continue;
            }
            let lines = production_lines(rel, src);
            violations.extend(scan_lines(rel, &lines));
            production.insert(rel.clone(), lines);
        }
        assert!(
            violations.is_empty(),
            "consent prompts must read only through terminal_prompt:\n{}",
            format_violations(&violations)
        );

        // Reverse check: a stale allowlist entry silently widens the rule.
        for (list_name, list) in [
            ("STDIN_ALLOW", STDIN_ALLOW),
            ("READ_LINE_EXEMPT", READ_LINE_EXEMPT),
            ("TTY_WRITE_ALLOW", TTY_WRITE_ALLOW),
        ] {
            for (file, token, why) in list {
                assert!(!why.is_empty(), "{list_name} {file}: empty justification");
                let lines = production
                    .get(*file)
                    .unwrap_or_else(|| panic!("{list_name}: {file} does not exist"));
                assert!(
                    lines.iter().any(|(_, l)| l.contains(token)),
                    "{list_name}: {file} no longer contains `{token}`; remove the stale entry"
                );
            }
        }
    }

    /// Gap test (125-10): `exec_strategy::tests::approvals_route_through_relay_wrapper` only
    /// reads two files, so a direct approval call in any third file escaped it. This walks the
    /// whole tree: the backend is asked in exactly the two dispatchers and nowhere else.
    #[test]
    fn backend_approval_calls_are_confined_to_the_dispatchers() {
        let needle = concat!(".request_", "capability(");
        let mut found: Vec<(String, usize)> = Vec::new();
        for (rel, src) in all_sources() {
            let n = production_lines(&rel, &src)
                .iter()
                .filter(|(_, l)| l.contains(needle))
                .count();
            if n > 0 {
                found.push((rel, n));
            }
        }
        found.sort();
        let expected = vec![
            ("exec_strategy.rs".to_string(), 1),
            ("exec_strategy_windows/supervisor.rs".to_string(), 1),
        ];
        assert_eq!(
            found, expected,
            "direct approval-backend calls outside the two dispatchers"
        );
    }

    #[test]
    fn consent_scan_names_offending_file() {
        let src = "fn f() {\n    let _ = std::io::stdin().read_line(&mut s);\n    let p = \"Go? [Y/n] \";\n}\n#[cfg(test)]\nmod tests {\n    fn t() {}\n}\n";
        let vs = scan_source("sneaky_prompt.rs", src);
        let msg = format_violations(&vs);
        assert!(msg.contains("sneaky_prompt.rs:2: R1"), "{msg}");
        assert!(msg.contains("sneaky_prompt.rs:2: R2"), "{msg}");
        assert!(msg.contains("sneaky_prompt.rs:3: R4"), "{msg}");
        // The same text in a test module or a comment is not production.
        let benign = "// stdin() read_line( /dev/tty [Y/n]\n#[cfg(test)]\nmod tests {\n    fn t() { let _ = std::io::stdin().read_line(&mut s); }\n}\n";
        assert!(scan_source("benign.rs", benign).is_empty());
    }
}
