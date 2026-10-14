===== v0.70.0 =====
v0.70.0 (2026-07-29T15:01:22Z)
## What's Changed
* fix(sandbox): allow exec in writable grant-dirs under command policies by @kipz in https://github.com/nolabs-ai/nono/pull/1391
* docs(profiles): fix codeblock by @Stef16Robbe in https://github.com/nolabs-ai/nono/pull/1426
* fix(exec): ignore OS workqueue threads in pre-fork thread check by @kipz in https://github.com/nolabs-ai/nono/pull/1424
* feat(proxy): add SPIFFE/SPIRE workload identity auth for upstream routes by @SequeI in https://github.com/nolabs-ai/nono/pull/1272
* fix(tool-sandbox): attribute daemonized callers to their command (cgroup on linux, verified daemon-pid on macos) by @kipz in https://github.com/nolabs-ai/nono/pull/1417
* feat: add profile-declared no_proxy bypass support by @anugrahsinghal in https://github.com/nolabs-ai/nono/pull/1415
* fix: sigV4 URI generation errors for uri's that have encoded characters by @intentionally-left-nil in https://github.com/nolabs-ai/nono/pull/1430
* fix(proxy): don't cross-deny sibling routes sharing an upstream by @zbleness in https://github.com/nolabs-ai/nono/pull/1437
* chore: release v0.69.0 by @lukehinds in https://github.com/nolabs-ai/nono/pull/1449
* chore(deps): bump softprops/action-gh-release from 3.0.1 to 3.0.2 by @dependabot[bot] in https://github.com/nolabs-ai/nono/pull/1459
* chore(deps): bump actions/attest from 4.1.1 to 4.2.0 by @dependabot[bot] in https://github.com/nolabs-ai/nono/pull/1456
* chore(deps): bump actions/cache from 5.0.5 to 6.1.0 by @dependabot[bot] in https://github.com/nolabs-ai/nono/pull/1457
* chore(deps): bump ignore from 0.4.29 to 0.4.30 by @dependabot[bot] in https://github.com/nolabs-ai/nono/pull/1458
* test(nono-cli): hermetic git test commit.gpgsign by @kurtisc in https://github.com/nolabs-ai/nono/pull/1470
* fix(tool-sandbox): drop trailing newline from captured credential phantoms by @kipz in https://github.com/nolabs-ai/nono/pull/1475
* fix(session): route attach socket through symlink by @kurtisc in https://github.com/nolabs-ai/nono/pull/1477
* fix(cli): reject upstream proxy with block net by @dpersek in https://github.com/nolabs-ai/nono/pull/1392
* fix(tool-sandbox): skip missing fs_write_file grants instead of denying by @kipz in https://github.com/nolabs-ai/nono/pull/1452
* fix(policy): survive atomic replacement of resolv.conf; report stale … by @maufl in https://github.com/nolabs-ai/nono/pull/1448
* fix(tool-sandbox): let allow_launch_services reach the open shim on macOS by @kipz in https://github.com/nolabs-ai/nono/pull/1464
* feat(tool-sandbox): add jwt-shaped nonce option for capture intercepts by @kipz in https://github.com/nolabs-ai/nono/pull/1453
* ci(release): add macos code signing and notarization by @lukehinds in https://github.com/nolabs-ai/nono/pull/1483
* fix(pr-template): redundant release note check-box by @kurtisc in https://github.com/nolabs-ai/nono/pull/1499
* feat(proxy): add per-route request rate limiting (RouteRateLimiter) by @zbleness in https://github.com/nolabs-ai/nono/pull/1428
* fix(tool-sandbox): grant command interpreter read of its script by @kipz in https://github.com/nolabs-ai/nono/pull/1467
* fix(sandbox): grant metadata read on $PATH dirs for command resolution by @kipz in https://github.com/nolabs-ai/nono/pull/1455
* chore(deps): bump clap from 4.6.1 to 4.6.2 by @dependabot[bot] in https://github.com/nolabs-ai/nono/pull/1461
* fix(cli): support SOCKS proxies from environment by @YewFence in https://github.com/nolabs-ai/nono/pull/1474
* chore(deps): bump jsonschema from 0.46.10 to 0.48.0 by @dependabot[bot] in https://github.com/nolabs-ai/nono/pull/1460
* fix(proxy): prevent credential from enabling host filter by @lukehinds in https://github.com/nolabs-ai/nono/pull/1497
* fix(tool-sandbox): clean up runtime dir with sealed shims by @kipz in https://github.com/nolabs-ai/nono/pull/1492
* fix(pty): capability-elevation approval prompt PTY handoff by @lukehinds in https://github.com/nolabs-ai/nono/pull/1254
* fix(cli): add explicit intercept match predicates by @dpersek in https://github.com/nolabs-ai/nono/pull/1364
* feat(cli): offer to save denied open-url origins on exit by @caiocdcs in https://github.com/nolabs-ai/nono/pull/1222
* fix(registry): suppress X-Nono-UUID when update check is opted out by @scp7 in https://github.com/nolabs-ai/nono/pull/1508
* fix(undo): skip symlinks when walking snapshots by @kurtisc in https://github.com/nolabs-ai/nono/pull/1493
* feat: mediate vault login -method=oidc (custom inject header + per-command open_port) by @kipz in https://github.com/nolabs-ai/nono/pull/1476
* chore(deps): bump actions/checkout from 7.0.0 to 7.0.1 by @dependabot[bot] in https://github.com/nolabs-ai/nono/pull/1509
* chore(deps): bump docker/login-action from 4.4.0 to 4.5.1 by @dependabot[bot] in https://github.com/nolabs-ai/nono/pull/1511
* chore(deps): bump clap from 4.6.2 to 4.6.4 by @dependabot[bot] in https://github.com/nolabs-ai/nono/pull/1510
* chore(deps): bump base64 from 0.22.1 to 0.23.0 by @dependabot[bot] in https://github.com/nolabs-ai/nono/pull/1512
* chore(deps): bump hyper from 1.10.1 to 1.11.0 by @dependabot[bot] in https://github.com/nolabs-ai/nono/pull/1513
* chore: release v0.70.0 by @SequeI in https://github.com/nolabs-ai/nono/pull/1514

## New Contributors
* @Stef16Robbe made their first contribution in https://github.com/nolabs-ai/nono/pull/1426
* @zbleness made their first contribution in https://github.com/nolabs-ai/nono/pull/1437

**Full Changelog**: https://github.com/nolabs-ai/nono/compare/v0.68.0...v0.70.0
===== v0.71.0 =====
v0.71.0 (2026-07-31T15:00:59Z)
## What's Changed
* fix(profile): include all Unix socket grant fields in JSON output by @YewFence in https://github.com/nolabs-ai/nono/pull/1516
* fix: allow non-UTF-8 command line arguments by @kurtisc in https://github.com/nolabs-ai/nono/pull/1521
* docs(profile): add profile-drafts section to guide by @SequeI in https://github.com/nolabs-ai/nono/pull/1530
* docs: fix examples that used /tmp as a blocked path on Linux by @SequeI in https://github.com/nolabs-ai/nono/pull/1531
* fix(profile): child overrides base in env_credentials by destination env var by @dselivanov in https://github.com/nolabs-ai/nono/pull/1533
* fix(profile): resolve symlinked parent extends by @RomainMuller in https://github.com/nolabs-ai/nono/pull/1536
* fix(macos): group-sourced keychain caps must not bypass deny_keychains_macos by @SequeI in https://github.com/nolabs-ai/nono/pull/1539
* fix(audit): record and show seccomp capability decisions by @wswsmao in https://github.com/nolabs-ai/nono/pull/1525
* docs(supervisor): clarify that capability elevation is disabled by default by @SequeI in https://github.com/nolabs-ai/nono/pull/1540
* feat(cli): add platform enrollment and audit delivery by @lukehinds in https://github.com/nolabs-ai/nono/pull/1538
* fix(deps): bump aws-lc-rs to 1.17.3 for hardened RPM builds by @Mno-hime in https://github.com/nolabs-ai/nono/pull/1544
* docs: add git_config paths and document --format manifest for profile show by @SequeI in https://github.com/nolabs-ai/nono/pull/1545
* fix(tool-sandbox): collapse command-not-found warnings into one summary line by @christine-at-datadog in https://github.com/nolabs-ai/nono/pull/1550
* fix(query): dont widen grant suggestions to $HOME or XDG roots by @SequeI in https://github.com/nolabs-ai/nono/pull/1541
* chore(deps): bump x509-cert from 0.2.5 to 0.3.0 by @dependabot[bot] in https://github.com/nolabs-ai/nono/pull/1462
* chore: remove deprecated nono learn command by @SequeI in https://github.com/nolabs-ai/nono/pull/1543
* chore: release v0.71.0 by @SequeI in https://github.com/nolabs-ai/nono/pull/1553

## New Contributors
* @RomainMuller made their first contribution in https://github.com/nolabs-ai/nono/pull/1536
* @wswsmao made their first contribution in https://github.com/nolabs-ai/nono/pull/1525
* @Mno-hime made their first contribution in https://github.com/nolabs-ai/nono/pull/1544
* @christine-at-datadog made their first contribution in https://github.com/nolabs-ai/nono/pull/1550

**Full Changelog**: https://github.com/nolabs-ai/nono/compare/v0.70.0...v0.71.0
===== v0.72.0 =====
v0.72.0 (2026-08-07T13:35:40Z)
## What's Changed
* chore(deps): bump docker/login-action from 4.5.1 to 4.6.0 by @dependabot[bot] in https://github.com/nolabs-ai/nono/pull/1557
* chore(deps): bump actions/attest from 4.2.0 to 4.2.1 by @dependabot[bot] in https://github.com/nolabs-ai/nono/pull/1559
* chore(deps): bump aws-config from 1.9.0 to 1.10.1 by @dependabot[bot] in https://github.com/nolabs-ai/nono/pull/1558
* chore(deps): bump sigstore-verify from 0.9.0 to 0.11.0 by @dependabot[bot] in https://github.com/nolabs-ai/nono/pull/1560
* chore(deps): bump uuid from 1.23.5 to 1.24.0 by @dependabot[bot] in https://github.com/nolabs-ai/nono/pull/1561
* chore(deps): bump tokio from 1.52.3 to 1.53.1 by @dependabot[bot] in https://github.com/nolabs-ai/nono/pull/1562
* docs(cli): fix curl command for fetching latest version by @carver in https://github.com/nolabs-ai/nono/pull/1569
* chore(deps): bump prettyplease from 0.2.37 to 0.3.0 by @dependabot[bot] in https://github.com/nolabs-ai/nono/pull/1563
* fix(why): fail on unresolvable network policy instead of degrading by @fyockm in https://github.com/nolabs-ai/nono/pull/1554
* fix(profile): preserve user profile source context by @RomainMuller in https://github.com/nolabs-ai/nono/pull/1571
* fix(exec): update `PWD` with `--workdir` by @kurtisc in https://github.com/nolabs-ai/nono/pull/1564
* ci: add COPR build validation on release PRs by @SequeI in https://github.com/nolabs-ai/nono/pull/1572
* fix: allow config files for Claude by @kurtisc in https://github.com/nolabs-ai/nono/pull/1547
* ci(issue-triage): remove automatic triage label on new issues by @lukehinds in https://github.com/nolabs-ai/nono/pull/1575
* ci: add doc tests to CI and ship musl release artifact by @SequeI in https://github.com/nolabs-ai/nono/pull/1578
* fix(deps): update event-listener 5.4.1 → 5.4.2 (RUSTSEC-2026-0221) by @SequeI in https://github.com/nolabs-ai/nono/pull/1581
* feat(profiles): remove openclaw and swival as built-in profiles by @SequeI in https://github.com/nolabs-ai/nono/pull/1582
* docs(profiles): clarify profiles dir is read-only by default, unless explicitly allowed via `--allow` by @SequeI in https://github.com/nolabs-ai/nono/pull/1587
* fix(proxy): fail closed on non-granted endpoint approvals in TLS intercept by @lukehinds in https://github.com/nolabs-ai/nono/pull/1585
* feat(why): report explicit deny paths from sandbox policy by @lukehinds in https://github.com/nolabs-ai/nono/pull/1556
* feat(sandbox): add static seccomp network baseline on linux by @lukehinds in https://github.com/nolabs-ai/nono/pull/1590
* chore: release v0.72.0 by @SequeI in https://github.com/nolabs-ai/nono/pull/1593

## New Contributors
* @carver made their first contribution in https://github.com/nolabs-ai/nono/pull/1569
* @fyockm made their first contribution in https://github.com/nolabs-ai/nono/pull/1554

**Full Changelog**: https://github.com/nolabs-ai/nono/compare/v0.71.0...v0.72.0
===== v0.73.0 =====
v0.73.0 (2026-08-10T15:53:57Z)
## What's Changed
* docs(assets): add project screenshot by @lukehinds in https://github.com/nolabs-ai/nono/pull/1601
* fix(proxy): add authenticated WebSocket tunneling for CONNECT/TLS-intercept routes by @christine-at-datadog in https://github.com/nolabs-ai/nono/pull/1443
* test(audit): add per-variant golden vectors for AuditEventPayload by @StevenMih in https://github.com/nolabs-ai/nono/pull/1603
* fix(proxy): redeem phantom nonces on absolute-form forward-proxy requests by @kipz in https://github.com/nolabs-ai/nono/pull/1589
* fix(proxy): add missing upgrades field to test RouteConfig literals by @SequeI in https://github.com/nolabs-ai/nono/pull/1605
* fix(cli): grant read access to the sandbox own capability-state file by @SequeI in https://github.com/nolabs-ai/nono/pull/1606
* fix(cli): add profile schema fields missing from Rust model by @SequeI in https://github.com/nolabs-ai/nono/pull/1607
* feat(profile): glob pattern support in filesystem path fields by @SequeI in https://github.com/nolabs-ai/nono/pull/1580
* chore: release v0.73.0 by @SequeI in https://github.com/nolabs-ai/nono/pull/1610

## New Contributors
* @StevenMih made their first contribution in https://github.com/nolabs-ai/nono/pull/1603

**Full Changelog**: https://github.com/nolabs-ai/nono/compare/v0.72.0...v0.73.0
===== v0.74.0 =====
v0.74.0 (2026-08-19T13:28:06Z)
## What's Changed
* chore(deps): bump actions/attest from 4.2.1 to 4.2.2 by @dependabot[bot] in https://github.com/nolabs-ai/nono/pull/1613
* chore(deps): bump base64 from 0.22.1 to 0.23.0 by @dependabot[bot] in https://github.com/nolabs-ai/nono/pull/1609
* chore(deps): bump http from 1.4.2 to 1.5.0 by @dependabot[bot] in https://github.com/nolabs-ai/nono/pull/1611
* chore(deps): bump rustls from 0.23.42 to 0.23.43 by @dependabot[bot] in https://github.com/nolabs-ai/nono/pull/1612
* chore(deps): bump time from 0.3.53 to 0.3.55 by @dependabot[bot] in https://github.com/nolabs-ai/nono/pull/1614
* chore(deps): bump regex from 1.13.0 to 1.13.1 by @dependabot[bot] in https://github.com/nolabs-ai/nono/pull/1615
* refactor(test): share integration harness by @kurtisc in https://github.com/nolabs-ai/nono/pull/1597
* fix(audit): propogate errors after unparseable ledger by @kurtisc in https://github.com/nolabs-ai/nono/pull/1596
* feat(tool-sandbox): caller-declared env pass-through via export_env by @kipz in https://github.com/nolabs-ai/nono/pull/1440
* fix(sandbox): enforce proxy-only destination check on Landlock V4+ kernels by @SequeI in https://github.com/nolabs-ai/nono/pull/1631
* fix(sandbox): allow hex-suffixed atomic-write temp files on macOS by @SequeI in https://github.com/nolabs-ai/nono/pull/1637
* fix(cli): union separate read and write grants for `nono why --op readwrite` by @SequeI in https://github.com/nolabs-ai/nono/pull/1638
* fix(supervisor): enforce peer-UID check in SupervisorSocket::bind() by @SequeI in https://github.com/nolabs-ai/nono/pull/1639
* refactor(seccomp): ensure all filters include arch guard by @lukehinds in https://github.com/nolabs-ai/nono/pull/1636
* feat(policy): allow unlink for atomic write temp files by @lukehinds in https://github.com/nolabs-ai/nono/pull/1657
* feat(remote): add remote session connect and ps by @lukehinds in https://github.com/nolabs-ai/nono/pull/1656
* chore(deps): bump jsonc-parser from 0.32.4 to 0.33.1 by @dependabot[bot] in https://github.com/nolabs-ai/nono/pull/1658
* chore(deps): bump clap_complete from 4.6.7 to 4.6.9 by @dependabot[bot] in https://github.com/nolabs-ai/nono/pull/1659
* chore(deps): bump http-body-util from 0.1.4 to 0.1.5 by @dependabot[bot] in https://github.com/nolabs-ai/nono/pull/1661
* chore(deps): bump libc from 0.2.186 to 0.2.189 by @dependabot[bot] in https://github.com/nolabs-ai/nono/pull/1662
* chore(deps): bump webpki-roots from 1.0.8 to 1.0.9 by @dependabot[bot] in https://github.com/nolabs-ai/nono/pull/1660
* docs: correct outdated/inaccurate sections across 4 doc pages by @SequeI in https://github.com/nolabs-ai/nono/pull/1668
* feat(audit): surface subtool audit by @kurtisc in https://github.com/nolabs-ai/nono/pull/1641
* fix(cli): preserve terminal output during capability approval by @wswsmao in https://github.com/nolabs-ai/nono/pull/1527
* chore(deps): bump h2 to 0.4.16 by @SequeI in https://github.com/nolabs-ai/nono/pull/1670
* fix(proxy): honor profiles network.tls_intercept in `nono proxy` by @SequeI in https://github.com/nolabs-ai/nono/pull/1672
* fix(proxy): honour require_auth on the plain-HTTP forward path by @panga in https://github.com/nolabs-ai/nono/pull/1673
* fix(proxy): bound per-line reads of the WebSocket upgrade response by @kipz in https://github.com/nolabs-ai/nono/pull/1617
* fix(proxy): check hostname allowlist before DNS resolution by @SequeI in https://github.com/nolabs-ai/nono/pull/1675
* fix(cli): stop leaking orphaned proxy CA Keychain items by @kipz in https://github.com/nolabs-ai/nono/pull/1674
* fix(net_filter): normalize hostnames before deny/allow-list matching by @SequeI in https://github.com/nolabs-ai/nono/pull/1676
* fix(fs): validate unix socket nodes and normalize landlock by @lukehinds in https://github.com/nolabs-ai/nono/pull/1654
* feat(profile): configurable approval backend for supervised-mode prompts by @connrg in https://github.com/nolabs-ai/nono/pull/1677
* chore: release v0.74.0 by @SequeI in https://github.com/nolabs-ai/nono/pull/1680


**Full Changelog**: https://github.com/nolabs-ai/nono/compare/v0.73.0...v0.74.0
===== v0.75.0 =====
v0.75.0 (2026-09-01T15:33:40Z)
## What's Changed
* feat(cli): support --extends on nono proxy by @Frankie-Xu in https://github.com/nolabs-ai/nono/pull/1686
* feat(cli): show resolved command_policies in profile show by @Frankie-Xu in https://github.com/nolabs-ai/nono/pull/1685
* team-q's in README by @lukehinds in https://github.com/nolabs-ai/nono/pull/1697
* Fix name README by @lukehinds in https://github.com/nolabs-ai/nono/pull/1698
* fix: broken quote formatting in README by @SequeI in https://github.com/nolabs-ai/nono/pull/1707
* fix(proxy): honor host:port deny entries under wildcard allow by @kipz in https://github.com/nolabs-ai/nono/pull/1709
* fix(proxy): decode Basic auth for basic_auth phantom validation by @Frankie-Xu in https://github.com/nolabs-ai/nono/pull/1683
* feat(examples): add initial set of tool sandbox examples by @lukehinds in https://github.com/nolabs-ai/nono/pull/1696
* fix(proxy): skip network audit buffer when --no-audit is set by @Frankie-Xu in https://github.com/nolabs-ai/nono/pull/1682
* fix(sandbox): grant Refer on command_policies outer exec gate by @SebTardif in https://github.com/nolabs-ai/nono/pull/1722
* chore(deps): bump docker/setup-buildx-action from 4.2.0 to 4.3.0 by @dependabot[bot] in https://github.com/nolabs-ai/nono/pull/1730
* chore(deps): bump similar from 3.1.1 to 3.2.0 by @dependabot[bot] in https://github.com/nolabs-ai/nono/pull/1729
* chore(deps): bump thiserror from 2.0.18 to 2.0.20 by @dependabot[bot] in https://github.com/nolabs-ai/nono/pull/1725
* chore(deps): bump base64 from 0.23.0 to 0.23.1 by @dependabot[bot] in https://github.com/nolabs-ai/nono/pull/1727
* chore(deps): bump tokio-tungstenite from 0.28.0 to 0.30.0 by @dependabot[bot] in https://github.com/nolabs-ai/nono/pull/1728
* chore(deps): bump aws-lc-rs from 1.17.3 to 1.18.0 by @dependabot[bot] in https://github.com/nolabs-ai/nono/pull/1726
* docs(security): security model clarification  by @lukehinds in https://github.com/nolabs-ai/nono/pull/1734
* fix(cli): make profile promote work for existing profiles by @Frankie-Xu in https://github.com/nolabs-ai/nono/pull/1703
* fix(cli): warn when a draft profile cannot resolve its extends chain by @Frankie-Xu in https://github.com/nolabs-ai/nono/pull/1702
* feat(broker-path): sanitize PATH for host-side credential and URL brokers by @SequeI in https://github.com/nolabs-ai/nono/pull/1733
* fix(proxy): add redeem_phantoms for by-value nonce redemption by @kipz in https://github.com/nolabs-ai/nono/pull/1469
* fix(policy): make unmatched deny-glob warning platform-accurate by @SequeI in https://github.com/nolabs-ai/nono/pull/1738
* feat(profile,proxy): glob patterns for env var and hostname allow/deny lists by @SequeI in https://github.com/nolabs-ai/nono/pull/1692
* fix(credentials): configurable phantom format for prefix-sniffing clients by @kipz in https://github.com/nolabs-ai/nono/pull/1489
* Update SECURITY.md to clarify security model by @lukehinds in https://github.com/nolabs-ai/nono/pull/1747
* docs: add NEP process for design proposals by @SequeI in https://github.com/nolabs-ai/nono/pull/1743
* fix(cli): honor inline custom credential routes in --config manifests by @Frankie-Xu in https://github.com/nolabs-ai/nono/pull/1705
* fix(hooks): expand $WORKDIR/$HOME/etc. in session hook script paths by @SequeI in https://github.com/nolabs-ai/nono/pull/1749
* fix(cli): hint at CAP_SYS_PTRACE on pidfd_getfd EPERM, fix doubled error prefix by @SequeI in https://github.com/nolabs-ai/nono/pull/1750
* fix(why): evaluate network.deny_domain in nono why host queries by @SequeI in https://github.com/nolabs-ai/nono/pull/1751
* chore(deps): bump ureq from 3.3.0 to 3.4.0 by @dependabot[bot] in https://github.com/nolabs-ai/nono/pull/1754
* chore(deps): bump rcgen from 0.14.8 to 0.14.9 by @dependabot[bot] in https://github.com/nolabs-ai/nono/pull/1752
* chore(deps): bump which from 8.0.5 to 8.0.6 by @dependabot[bot] in https://github.com/nolabs-ai/nono/pull/1756
* chore(deps): bump hyper from 1.11.0 to 1.11.1 by @dependabot[bot] in https://github.com/nolabs-ai/nono/pull/1755
* chore(deps): bump globset from 0.4.19 to 0.4.20 by @dependabot[bot] in https://github.com/nolabs-ai/nono/pull/1753
* fix(sandbox): expand env vars anywhere in local-socket path, not just prefix by @YewFence in https://github.com/nolabs-ai/nono/pull/1762
* fix(sandbox): use capturing group in ** deny-glob Seatbelt regex by @SequeI in https://github.com/nolabs-ai/nono/pull/1764
* chore: release v0.75.0 by @SequeI in https://github.com/nolabs-ai/nono/pull/1765

## New Contributors
* @Frankie-Xu made their first contribution in https://github.com/nolabs-ai/nono/pull/1686
* @SebTardif made their first contribution in https://github.com/nolabs-ai/nono/pull/1722

**Full Changelog**: https://github.com/nolabs-ai/nono/compare/v0.74.0...v0.75.0
===== v0.76.0 =====
v0.76.0 (2026-09-09T10:20:37Z)
## What's Changed
* fix(proxy): disable audit buffer for standalone `nono proxy` by @panga in https://github.com/nolabs-ai/nono/pull/1766
* fix(policy): remove blanket /Volumes read grant from system_read_macos by @SequeI in https://github.com/nolabs-ai/nono/pull/1769
* fix: allow fire-and-forget child processes by @kurtisc in https://github.com/nolabs-ai/nono/pull/1737
* fix(sandbox): resolve multi-hop symlinks in fs grants by @kipz in https://github.com/nolabs-ai/nono/pull/1776
* feat(tool-sandbox): support Git fsmonitor socket via unix_socket_bind by @kipz in https://github.com/nolabs-ai/nono/pull/1780
* fix(proxy): load declarative credentials from profiles by @Haoxincode in https://github.com/nolabs-ai/nono/pull/1789
* feat: add Nix flake support by @levonk in https://github.com/nolabs-ai/nono/pull/1784
* chore(github): remove triage label from issue templates by @lukehinds in https://github.com/nolabs-ai/nono/pull/1798
* fix(proxy): read chunked HTTP request bodies on L7 forward path by @Frankie-Xu in https://github.com/nolabs-ai/nono/pull/1687
* fix(cli): route tracing warnings to stderr, not stdout by @SequeI in https://github.com/nolabs-ai/nono/pull/1801
* fix(cgroup): skip control files when sweeping stale lineage sessions by @SequeI in https://github.com/nolabs-ai/nono/pull/1802
* chore(deps): bump softprops/action-gh-release from 3.0.2 to 3.0.3 by @dependabot[bot] in https://github.com/nolabs-ai/nono/pull/1810
* chore(deps): bump docker/setup-qemu-action from 4.2.0 to 4.3.0 by @dependabot[bot] in https://github.com/nolabs-ai/nono/pull/1815
* chore(deps): bump tokio-rustls from 0.26.4 to 0.26.5 by @dependabot[bot] in https://github.com/nolabs-ai/nono/pull/1809
* chore(deps): bump regress from 0.11.1 to 0.12.0 by @dependabot[bot] in https://github.com/nolabs-ai/nono/pull/1811
* chore(deps): bump clap from 4.6.4 to 4.6.6 by @dependabot[bot] in https://github.com/nolabs-ai/nono/pull/1812
* chore(deps): bump serde from 1.0.228 to 1.0.229 by @dependabot[bot] in https://github.com/nolabs-ai/nono/pull/1813
* chore(deps): bump h2 from 0.4.16 to 0.4.19 by @dependabot[bot] in https://github.com/nolabs-ai/nono/pull/1814
* fix(policy): resolve nss module error by @YewFence in https://github.com/nolabs-ai/nono/pull/1806
* ci(spire): scope SPIRE workflow to code changes by @SequeI in https://github.com/nolabs-ai/nono/pull/1800
* fix(cli): use CLAUDE_CONFIG_DIR instead of ~/.claude.json symlink redirects by @SequeI in https://github.com/nolabs-ai/nono/pull/1820
* fix(cli): preserve file permissions on write_file wiring copy by @SequeI in https://github.com/nolabs-ai/nono/pull/1807
* fix(proxy): make `*` stop at `/` in endpoint path patterns by @MateSaary in https://github.com/nolabs-ai/nono/pull/1828
* feat(cli): add --max-total-size flag to audit cleanup by @christine-at-datadog in https://github.com/nolabs-ai/nono/pull/1819
* docs(neps): add NEP-0001, pre-1.0.0 tech debt and API-freeze cleanup by @SequeI in https://github.com/nolabs-ai/nono/pull/1758
* fix(cli): gate diagnostic remedies on observed evidence by @roli-lpci in https://github.com/nolabs-ai/nono/pull/1816
* chore: release v0.76.0 by @SequeI in https://github.com/nolabs-ai/nono/pull/1832

## New Contributors
* @Haoxincode made their first contribution in https://github.com/nolabs-ai/nono/pull/1789
* @levonk made their first contribution in https://github.com/nolabs-ai/nono/pull/1784
* @MateSaary made their first contribution in https://github.com/nolabs-ai/nono/pull/1828
* @roli-lpci made their first contribution in https://github.com/nolabs-ai/nono/pull/1816

**Full Changelog**: https://github.com/nolabs-ai/nono/compare/v0.75.0...v0.76.0
===== v0.77.0 =====
v0.77.0 (2026-09-11T19:17:33Z)
## What's Changed
* docs(cli): update built-in profiles and groups list by @lukehinds in https://github.com/nolabs-ai/nono/pull/1840
* feat(profile)!: remove all legacy aliases and deprecation shims for v1.0.0 prep by @SequeI in https://github.com/nolabs-ai/nono/pull/1826
* docs(cli): link built-in groups to their policy.json source by @SequeI in https://github.com/nolabs-ai/nono/pull/1850
* fix(cli): ignore unhandled keys in the denied-path review selector by @MateSaary in https://github.com/nolabs-ai/nono/pull/1852
* fix(cli): always re-invoke the credential source for ambient captures by @kipz in https://github.com/nolabs-ai/nono/pull/1849
* fix(lib): validate localhost port ranges for zero end and inverted ranges by @Ayush7614 in https://github.com/nolabs-ai/nono/pull/1860
* fix(cli): guard denied-path selector against type-ahead by @MateSaary in https://github.com/nolabs-ai/nono/pull/1863
* fix(cli): keep legacy ~/.claude.json in sync with CLAUDE_CONFIG_DIR redirects by @SequeI in https://github.com/nolabs-ai/nono/pull/1837
* ci: run full integration suite on PRs by @SequeI in https://github.com/nolabs-ai/nono/pull/1872
* feat(cli): use CLONE_FILES bootstrap for network-notification sessions by @lukehinds in https://github.com/nolabs-ai/nono/pull/1825

## New Contributors
* @Ayush7614 made their first contribution in https://github.com/nolabs-ai/nono/pull/1860

**Full Changelog**: https://github.com/nolabs-ai/nono/compare/v0.76.0...v0.77.0
===== v0.78.0 =====
v0.78.0 (2026-09-16T15:39:40Z)
## Security Advisories

- [GHSA-6542-g6qc-gj95](https://github.com/nolabs-ai/nono/security/advisories/GHSA-6542-g6qc-gj95)
- [GHSA-7cwr-ghvv-24jf](https://github.com/nolabs-ai/nono/security/advisories/GHSA-7cwr-ghvv-24jf)
- [GHSA-222m-44fg-jx8g](https://github.com/nolabs-ai/nono/security/advisories/GHSA-222m-44fg-jx8g)
- [GHSA-8r33-hr9m-69wh](https://github.com/nolabs-ai/nono/security/advisories/GHSA-8r33-hr9m-69wh)
- [GHSA-wjv5-93q3-xm73](https://github.com/nolabs-ai/nono/security/advisories/GHSA-wjv5-93q3-xm73)

## What's Changed
* docs(cli): update built-in profiles and groups list by @lukehinds in https://github.com/nolabs-ai/nono/pull/1840
* feat(profile)!: remove all legacy aliases and deprecation shims for v1.0.0 prep by @SequeI in https://github.com/nolabs-ai/nono/pull/1826
* docs(cli): link built-in groups to their policy.json source by @SequeI in https://github.com/nolabs-ai/nono/pull/1850
* fix(cli): ignore unhandled keys in the denied-path review selector by @MateSaary in https://github.com/nolabs-ai/nono/pull/1852
* fix(cli): always re-invoke the credential source for ambient captures by @kipz in https://github.com/nolabs-ai/nono/pull/1849
* fix(lib): validate localhost port ranges for zero end and inverted ranges by @Ayush7614 in https://github.com/nolabs-ai/nono/pull/1860
* fix(cli): guard denied-path selector against type-ahead by @MateSaary in https://github.com/nolabs-ai/nono/pull/1863
* fix(cli): keep legacy ~/.claude.json in sync with CLAUDE_CONFIG_DIR redirects by @SequeI in https://github.com/nolabs-ai/nono/pull/1837
* ci: run full integration suite on PRs by @SequeI in https://github.com/nolabs-ai/nono/pull/1872
* feat(cli): use CLONE_FILES bootstrap for network-notification sessions by @lukehinds in https://github.com/nolabs-ai/nono/pull/1825
* chore: release v0.77.0 by @lukehinds in https://github.com/nolabs-ai/nono/pull/1874
* fix(proxy): fail closed when upstream DNS returns no addresses by @SebTardif in https://github.com/nolabs-ai/nono/pull/1894
* feat(macos): allow opting out of implicit DNS grants by @domenkozar in https://github.com/nolabs-ai/nono/pull/1876
* fix(cli): reject . and .. in pack namespace and name by @SebTardif in https://github.com/nolabs-ai/nono/pull/1896
* fix(cli): harden calculate_dir_size against silent errors and symlink cycles by @Ayush7614 in https://github.com/nolabs-ai/nono/pull/1862
* feat(cli): backend-signed approval webhooks with submit-and-poll by @lukehinds in https://github.com/nolabs-ai/nono/pull/1879
* feat(cleanup)!: remove remaining deprecated surfaces by @SequeI in https://github.com/nolabs-ai/nono/pull/1871
* fix(cli): stop save-prompt failures from overriding the child exit code by @SequeI in https://github.com/nolabs-ai/nono/pull/1804
* fix(why): tolerate volatile process-relative aliases in --self reload by @tim-nordell-nimbelink in https://github.com/nolabs-ai/nono/pull/1873
* feat(nix): add #prebuilt output for release tarball installs by @levonk in https://github.com/nolabs-ai/nono/pull/1823
* fix(cli): pass through AF_UNIX traffic in proxy-only mode by @lukehinds in https://github.com/nolabs-ai/nono/pull/1902
* test: isolate integration suite XDG state by @SequeI in https://github.com/nolabs-ai/nono/pull/1911
* chore(deps): bump DeterminateSystems/nix-installer-action from 22 to 23 by @dependabot[bot] in https://github.com/nolabs-ai/nono/pull/1904
* build(deps): update rustls and chacha20 by @SequeI in https://github.com/nolabs-ai/nono/pull/1915
* chore(deps): bump DeterminateSystems/magic-nix-cache-action from 14 to 15 by @dependabot[bot] in https://github.com/nolabs-ai/nono/pull/1906
* chore(deps): bump aws-lc-rs from 1.18.0 to 1.18.1 by @dependabot[bot] in https://github.com/nolabs-ai/nono/pull/1907
* chore(deps): bump aws-config from 1.10.1 to 1.12.0 by @dependabot[bot] in https://github.com/nolabs-ai/nono/pull/1909
* chore(deps): bump jsonschema from 0.48.0 to 0.56.0 by @dependabot[bot] in https://github.com/nolabs-ai/nono/pull/1908
* chore(deps): bump ureq from 3.4.0 to 3.4.1 by @dependabot[bot] in https://github.com/nolabs-ai/nono/pull/1905
* chore(deps): bump landlock from 0.4.5 to 0.4.7 by @dependabot[bot] in https://github.com/nolabs-ai/nono/pull/1910
* fix(proxy): preserve query string on jwt-bearer token_url by @SebTardif in https://github.com/nolabs-ai/nono/pull/1913
* ci: add release runbook and preflight checks by @SequeI in https://github.com/nolabs-ai/nono/pull/1914
* chore: refresh maintainer guidance and remove stale references by @SequeI in https://github.com/nolabs-ai/nono/pull/1922
* fix(tool-sandbox): fall back to the interpreter's directory for RPATH-less ELF dependencies by @Ekleog in https://github.com/nolabs-ai/nono/pull/1650
* chore: release v0.78.0 by @SequeI in https://github.com/nolabs-ai/nono/pull/1928

## New Contributors
* @Ayush7614 made their first contribution in https://github.com/nolabs-ai/nono/pull/1860
* @domenkozar made their first contribution in https://github.com/nolabs-ai/nono/pull/1876
* @tim-nordell-nimbelink made their first contribution in https://github.com/nolabs-ai/nono/pull/1873
* @Ekleog made their first contribution in https://github.com/nolabs-ai/nono/pull/1650

**Full Changelog**: https://github.com/nolabs-ai/nono/compare/v0.76.0...v0.78.0
===== v0.79.0 =====
v0.79.0 (2026-09-30T14:57:50Z)
## Security Advisories

- [GHSA-q7m6-rr8w-vjff](https://github.com/nolabs-ai/nono/security/advisories/GHSA-q7m6-rr8w-vjff)

## What's Changed
* fix(cli): accept keyring:// URIs in custom credential_key by @jbtechie in https://github.com/nolabs-ai/nono/pull/1931
* fix(cli): show resolved session hooks in profile output by @MateSaary in https://github.com/nolabs-ai/nono/pull/1935
* ci: harden workflow permissions and add ShellCheck by @SequeI in https://github.com/nolabs-ai/nono/pull/1934
* fix: provide workflow scope by @SequeI in https://github.com/nolabs-ai/nono/pull/1937
* chore(nix): update prebuilt hashes for v0.78.0 by @SequeI in https://github.com/nolabs-ai/nono/pull/1936
* fix(cli): keep protected-root attempts out of actionable denial guidance by @SequeI in https://github.com/nolabs-ai/nono/pull/1941
* fix(policy): let man/apropos/whatis work on Linux by @david-a-wheeler in https://github.com/nolabs-ai/nono/pull/1953
* docs(sandbox): add docker tool sandbox prototype example  by @lukehinds in https://github.com/nolabs-ai/nono/pull/1955
* fix(exec): keep session temp files alive against the OS reaper by @panga in https://github.com/nolabs-ai/nono/pull/1942
* chore(deps): bump docker/build-push-action from 7.3.0 to 7.4.0 by @dependabot[bot] in https://github.com/nolabs-ai/nono/pull/1962
* chore(deps): bump docker/setup-buildx-action from 4.3.0 to 4.4.1 by @dependabot[bot] in https://github.com/nolabs-ai/nono/pull/1966
* chore(deps): bump docker/setup-qemu-action from 4.3.0 to 4.4.0 by @dependabot[bot] in https://github.com/nolabs-ai/nono/pull/1969
* chore(deps): bump typify from 0.7.0 to 0.8.0 by @dependabot[bot] in https://github.com/nolabs-ai/nono/pull/1965
* chore(deps): bump rcgen from 0.14.9 to 0.14.10 by @dependabot[bot] in https://github.com/nolabs-ai/nono/pull/1963
* chore(deps): bump syn from 3.0.3 to 3.0.6 by @dependabot[bot] in https://github.com/nolabs-ai/nono/pull/1967
* chore(deps): bump serde_json from 1.0.150 to 1.0.151 by @dependabot[bot] in https://github.com/nolabs-ai/nono/pull/1964
* chore(deps): bump uuid from 1.24.0 to 1.26.1 by @dependabot[bot] in https://github.com/nolabs-ai/nono/pull/1968
* ci: acquire test_env::ENV_LOCK before calling host git by @SequeI in https://github.com/nolabs-ai/nono/pull/1972
* feat(cli)!: remove legacy Claude hook cleanup by @SequeI in https://github.com/nolabs-ai/nono/pull/1973
* fix(aur): update upstream URLs to nolabs-ai by @sarovin in https://github.com/nolabs-ai/nono/pull/1979
* fix(proxy): decode chunked client-credentials token responses by @Gandem in https://github.com/nolabs-ai/nono/pull/1976
* fix(tool-sandbox): isolate network policy by effective command scope by @SequeI in https://github.com/nolabs-ai/nono/pull/1981
* feat(policy): add standalone Snap runtime group by @SequeI in https://github.com/nolabs-ai/nono/pull/1990
* fix(policy): allow Linux font configuration reads by @SequeI in https://github.com/nolabs-ai/nono/pull/1991
* docs(cli): correct credential flag source documentation by @Pybsama in https://github.com/nolabs-ai/nono/pull/1998
* docs: standardize sandbox policy taxonomy by @SequeI in https://github.com/nolabs-ai/nono/pull/1993
* fix(linux): preserve O_PATH in musl builds by @SequeI in https://github.com/nolabs-ai/nono/pull/2005
* feat(cli): render proxy network denials in diagnostic footer by @lukehinds in https://github.com/nolabs-ai/nono/pull/1992
* fix(cli): audit approval backend decisions prior to file operations by @lukehinds in https://github.com/nolabs-ai/nono/pull/2010
* fix(tool-sandbox): derive shim broker socket from executable path by @panga in https://github.com/nolabs-ai/nono/pull/2002
* fix(policy): allow reading Linux MIME types by @SequeI in https://github.com/nolabs-ai/nono/pull/2013
* fix(keystore): refuse empty sanitized PATH for host-side brokers by @SebTardif in https://github.com/nolabs-ai/nono/pull/1895
* docs(NEP): macOS keychain in nono-cli by @kurtisc in https://github.com/nolabs-ai/nono/pull/1982
* chore(deps): bump futures-util from 0.3.32 to 0.3.34 by @dependabot[bot] in https://github.com/nolabs-ai/nono/pull/2014
* chore(deps): bump dns-lookup from 2.1.1 to 4.0.1 by @dependabot[bot] in https://github.com/nolabs-ai/nono/pull/2015
* chore(deps): bump rand from 0.10.2 to 0.10.3 by @dependabot[bot] in https://github.com/nolabs-ai/nono/pull/2016
* chore(deps): bump clap from 4.6.6 to 4.6.7 by @dependabot[bot] in https://github.com/nolabs-ai/nono/pull/2017
* chore(deps): bump hyper-rustls from 0.27.9 to 0.27.10 by @dependabot[bot] in https://github.com/nolabs-ai/nono/pull/2018
* docs(neps): add nep 0004 for linux namespace isolation by @lukehinds in https://github.com/nolabs-ai/nono/pull/2021
* feat(cli): launch and attach to remote agent sessions by @lukehinds in https://github.com/nolabs-ai/nono/pull/2022
* feat(profile): add diagnostics.redaction.extra_env_vars by @christine-at-datadog in https://github.com/nolabs-ai/nono/pull/1917
* fix: file grants negate filesystem.deny - #1949 by @kurtisc in https://github.com/nolabs-ai/nono/pull/2019
* fix(macos): recursively block sockets under denied directories by @SequeI in https://github.com/nolabs-ai/nono/pull/2026
* chore: release v0.79.0 by @SequeI in https://github.com/nolabs-ai/nono/pull/2027

## New Contributors
* @jbtechie made their first contribution in https://github.com/nolabs-ai/nono/pull/1931
* @david-a-wheeler made their first contribution in https://github.com/nolabs-ai/nono/pull/1953
* @Gandem made their first contribution in https://github.com/nolabs-ai/nono/pull/1976
* @Pybsama made their first contribution in https://github.com/nolabs-ai/nono/pull/1998

**Full Changelog**: https://github.com/nolabs-ai/nono/compare/v0.78.0...v0.79.0
===== v0.80.0 =====
v0.80.0 (2026-10-13T08:27:17Z)
## What's Changed
* chore(nix): update prebuilt hashes for v0.79.0 by @github-actions[bot] in https://github.com/nolabs-ai/nono/pull/2028
* fix(cli): harden approval ids, orphan reaping and lexical why evaluation by @lukehinds in https://github.com/nolabs-ai/nono/pull/2033
* fix(linux): honour open ports in proxy fallback by @MateSaary in https://github.com/nolabs-ai/nono/pull/2042
* fix(macos): allow bypassed sockets under denied directories by @SequeI in https://github.com/nolabs-ai/nono/pull/2041
* docs(neps): add nep-0005 for windows enforcement backend by @lukehinds in https://github.com/nolabs-ai/nono/pull/2032
* fix(supervisor): separate network denial throttling from policy enforcement by @lukehinds in https://github.com/nolabs-ai/nono/pull/2047
* feat(tool-sandbox): per-command aws_auth + fix scoped-proxy CA env ordering by @nmgrenyi in https://github.com/nolabs-ai/nono/pull/2024
* docs(neps): add NEP-0002 for invocation-scoped commands by @lukehinds in https://github.com/nolabs-ai/nono/pull/1971
* chore(deps): bump clap_complete from 4.6.9 to 4.6.11 by @dependabot[bot] in https://github.com/nolabs-ai/nono/pull/2057
* chore(deps): bump der from 0.8.1 to 0.8.2 by @dependabot[bot] in https://github.com/nolabs-ai/nono/pull/2056
* chore(deps): bump thiserror from 2.0.20 to 2.0.21 by @dependabot[bot] in https://github.com/nolabs-ai/nono/pull/2058
* chore(deps): bump jsonc-parser from 0.33.1 to 0.34.0 by @dependabot[bot] in https://github.com/nolabs-ai/nono/pull/2059
* feat(cli): add command-level keychain_access grant for macOS by @lukehinds in https://github.com/nolabs-ai/nono/pull/2093
* fix(cli): keep Claude Code on its default Keychain service (#1950) by @ranguard in https://github.com/nolabs-ai/nono/pull/2085
* fix(proxy): add serverAuth EKU to minted TLS intercept leaf certificates by @polarctos in https://github.com/nolabs-ai/nono/pull/2068
* chore(deps): bump sigstore-sign from 0.11.0 to 0.14.0 by @dependabot[bot] in https://github.com/nolabs-ai/nono/pull/2060
* chore(deps): bump actions/upload-artifact from 7.0.1 to 7.0.2 by @dependabot[bot] in https://github.com/nolabs-ai/nono/pull/2102
* chore(deps): bump actions/download-artifact from 8.0.1 to 8.0.2 by @dependabot[bot] in https://github.com/nolabs-ai/nono/pull/2101
* chore(deps): bump zeroize from 1.9.0 to 1.9.1 by @dependabot[bot] in https://github.com/nolabs-ai/nono/pull/2096
* chore(deps): bump h2 from 0.4.19 to 0.4.20 by @dependabot[bot] in https://github.com/nolabs-ai/nono/pull/2099
* chore(deps): bump sha1 from 0.10.7 to 0.11.0 by @dependabot[bot] in https://github.com/nolabs-ai/nono/pull/2098
* chore(deps): bump ignore from 0.4.30 to 0.4.33 by @dependabot[bot] in https://github.com/nolabs-ai/nono/pull/2097
* chore(deps): bump tokio-rustls from 0.26.5 to 0.26.6 by @dependabot[bot] in https://github.com/nolabs-ai/nono/pull/2100
* docs: clarify OpenCode versions and refresh Pi quickstart by @SequeI in https://github.com/nolabs-ai/nono/pull/2103
* chore: release v0.80.0 by @SequeI in https://github.com/nolabs-ai/nono/pull/2104
* feat(command-policy): support SHA-256 executable pinning by @SequeI in https://github.com/nolabs-ai/nono/pull/2105
* chore(deps): bump quinn-proto to 0.11.18 by @SequeI in https://github.com/nolabs-ai/nono/pull/2106

## New Contributors
* @github-actions[bot] made their first contribution in https://github.com/nolabs-ai/nono/pull/2028
* @nmgrenyi made their first contribution in https://github.com/nolabs-ai/nono/pull/2024
* @polarctos made their first contribution in https://github.com/nolabs-ai/nono/pull/2068

**Full Changelog**: https://github.com/nolabs-ai/nono/compare/v0.79.0...v0.80.0
