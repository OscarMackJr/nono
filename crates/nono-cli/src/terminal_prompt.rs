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
#![cfg_attr(not(test), allow(dead_code))]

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
pub(crate) fn run_consent_prompt<C: PromptConsole>(
    c: &mut C,
    full_prompt: &str,
    delay: Duration,
    sleep: &dyn Fn(Duration),
) -> nono::Result<String> {
    // Task 1 stub: ordering contract not implemented yet.
    let _ = (full_prompt, delay, sleep, WAITING_NOTICE);
    c.arm()?;
    c.read_line()
}

/// Whether a response is an explicit affirmative.
pub(crate) fn is_affirmative_response(s: &str) -> bool {
    // Task 1 stub.
    !s.trim().is_empty()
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

    #[test]
    fn affirmative_requires_explicit_yes() {
        for yes in ["y", "YES", " yes \n", "Y\r\n"] {
            assert!(is_affirmative_response(yes), "{yes:?}");
        }
        for no in ["", "n", "yy", "yes please", "\n"] {
            assert!(!is_affirmative_response(no), "{no:?}");
        }
    }
}
