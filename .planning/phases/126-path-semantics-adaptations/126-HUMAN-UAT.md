# Phase 126: HUMAN-UAT

Run every row from PowerShell on a real console. Broker runs fail GLE=87 under git-bash/MSYS. Nothing here ran live on the dev host; no row is verified.

| # | Check | Command / steps | Expected | Source plan | Status |
|---|-------|-----------------|----------|-------------|--------|
| 1 | Overlap refuses on `nono run` direct | `nono run --allow <dir> --deny <dir>\sub -- cmd /c echo hi` (or a profile with the same overlap) | Launch refused before the child starts; conflict (grant and deny) named; no `hi` output | 03, 05 | open |
| 2 | Overlap refuses on supervised PTY (BrokerLaunch) | Same overlap, interactive supervised run from a real console | Refusal with conflict list; child never starts | 03, 05 | open |
| 3 | Overlap refuses on non-PTY broker (BrokerLaunchNoPty) | Same overlap with a profile that selects the Low-IL broker (claude-code or `windows_low_il_broker`) | Refusal with conflict list | 03, 05 | open |
| 4 | `nono agent launch` with overlapping profile refuses | Admin service + non-elevated daemon; launch an engine exe sitting directly in the user profile root under a profile whose group denies cover it | Launch refused, conflict named, workspace removed | 08 | open |
| 5 | Daemon child starts with workspace cwd and rewritten env | `nono agent launch` a native child printing cwd, `%PWD%` and `%=C:%` | cwd is the per-tenant workspace after the DACL grant; `PWD`/`=C:` point at it | 08 | open |
| 6 | Surrogate argument reaches a native child | Pass an argument containing an unpaired UTF-16 surrogate on the direct path (`nono run -- cmd /c echo <arg>` equivalent via a native child that dumps its command line) | Child receives the exact UTF-16 units | 06 | open |
| 7 | Optional live AppContainer read-deny probe (D-23) | Launch an AppContainer arm (daemon or BrokerLaunchNoPty) and a BrokerLaunch PTY arm; each tries to read a user file outside all grants | Record which arms deny; input to the security-boundary wording follow-up | D04 finding | open |
| 8 | `PWD` / `=X:` rewritten from a git-bash parent | From git-bash set a lying `PWD`, then `nono run` a native child that prints `PWD` and `=C:` | Child sees the real workdir spellings; grant goes to the real cwd | 07 | open |
| 9 | Non-UTF-8 argv refused by `nono agent launch` | Pass a surrogate argument to `nono agent launch` | Refused client-side, message names `cmd[index]` | 09 | open |
