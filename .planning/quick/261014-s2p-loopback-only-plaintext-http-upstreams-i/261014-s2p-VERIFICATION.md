---
status: passed
---
# 261014-s2p Verification

- Tests: lib 376 passed/0 failed; s2p_ 17 ran (all pass); wr01/wr02/wr0ab/ghsa pass within full run. Clippy (workspace, all-targets, -D warnings, unwrap_used) clean; fmt clean.
- Code: connect_upstream validates and dials the same `dial_set` (no re-resolution; hostnames without resolution refused). Refusal precedes request buffer/credential injection at all 3 sites (connect call precedes `Zeroizing::new(format!(...))`). Reason names host only. https diff vs 58bffff6: only scheme plumbing + Host-header formatting.
- Perturbations (restored, crates/ clean): allow unspecified -> s2p_http_rejects_unspecified fails; `len()<2` skip -> 7 s2p tests fail.
- Edge table: 127.0.0.2 allowed; [::1] allowed; [::ffff:127.0.0.1] refused at load; 0.0.0.0 refused at load; [::] refused at load; 192.0.2.1 refused at load; [fe80::1%25eth0] refused at load (url parse error); localhost loopback allowed; localhost mixed set refused at connect; HTTP:// uppercase normalised by url crate -> same as lowercase. No non-loopback allowed.
