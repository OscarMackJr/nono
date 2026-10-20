# Phase 125: HUMAN-UAT

None of these checks ran on this host (no live console, no Unix tty, no macOS). No row is verified. The push hold (GHSA disclosure) means macOS CI must not be obtained by pushing; item 7 waits until the hold lifts or a macOS host is available.

| # | Check | Steps (live machine) | Source plan | Status |
|---|-------|----------------------|-------------|--------|
| 1 | Windows live type-ahead on conhost | Trigger an approval prompt; type `y` + Enter before it appears. Expect the queued keys discarded (never grant), the prompt waiting for a fresh answer. Also confirm `WindowsConsole` drop restores the console mode and assumption A2 (read+write open of CONIN$ and `FlushConsoleInputBuffer` succeed) | 01, 07, 10 | OUTSTANDING |
| 2 | Same on Windows Terminal | As item 1; additionally check erase-line rendering (CR+spaces+CR, Pitfall 6) and that held child output appears after the prompt, intact. With a child emitting over 64 KiB during a long prompt, confirm the "bytes of child output were not shown" line | 01, 07 | OUTSTANDING |
| 3 | Unix live type-ahead on Linux and macOS | As item 1 on a real tty: queued `y` + Enter is flushed (tcflush) and never grants | 01 | OUTSTANDING |
| 4 | Shared-console residual on BrokerLaunch and direct arms | Type during the prompt on an interactive child run; record where keystrokes go (D-14c; expected: may reach the child, documented and accepted) | 07 | OUTSTANDING |
| 5 | NoPty `nono shell` prompt with the polling pump parked | Run `nono shell` (BrokerLaunchNoPty), trigger a prompt: the answer reaches the prompt on the first try, not the child; the shell accepts input afterwards. Confirm A3 (two pending console reads) and A1/A2 (access-denied errno, sharing flags on the CONIN$ open). Also check a single-keystroke child does not stall (pump forwards only with a key-down CR within the first 512 queued records) | 07 | OUTSTANDING |
| 6 | Unix prompt visual | Interactive PTY session with `--capability-elevation`, prompt mid-output: prior output appears before the prompt, raw mode restored, typing works afterwards, no stale partial line (D-28; the `prepare_parent_output_area` slice is DEFER). Also the startup-timeout notice returns the terminal to raw relay mode | 08 | OUTSTANDING |
| 7 | macOS runtime of Unix-shared changes | Consent guard, PTY pause/resume, formatter, #1638 read+write union (Seatbelt), network denial throttle, once the push hold lifts | 03, 04, 08, 09 | OUTSTANDING |
| 8 | `socket_access_run.rs` integration test | Run on a host with python on PATH (it silently skips in the cross container) | 08 | OUTSTANDING |
