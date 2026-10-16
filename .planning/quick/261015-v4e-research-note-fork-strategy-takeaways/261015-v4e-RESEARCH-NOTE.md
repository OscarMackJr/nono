# Research Note: Fork Strategy Takeaways (2026-10-15)

**Status:** operator assessment, recorded as a note. Not a decision record, and none of it is ratified as an ADR. Items that would change scope (2, 4, 5, 8) need an explicit operator decision before they enter a roadmap.

**Sources:**
- the operator's field observations this week: srt-win, MXC 0.8 to 1.0, and an independent tester's (Blair's) MXC runs;
- the NEP-0005 analysis in quick `261014-jtz`, and the feedback posted upstream as nolabs-ai/nono#2125;
- the fork's own specs.

**Evidence status legend:**
- **Measured:** the fork measured it.
- **Third-party:** observed in someone else's runs, not reproduced by the fork.
- **Code-read:** inferred from reading source.
- **Unmeasured:** a hypothesis.

The takeaways are ordered by how much they should shape where the fork goes next.

---

## 1. The fork's durable asset is verification, not enforcement mechanics

Two things broke silently in a single week:
- srt-win reported a half-set of filters as "installed";
- MXC went from 0.8 to 1.0 and refused a config that had worked on the same machine.

Microsoft is turning the confinement mechanics into an OS feature with an SDK on top. What doesn't get commoditized is the layer that checks whatever sits underneath and refuses to run when something is missing: the fail-direction contract, startup attestation and receipts. That is where the fork is ahead, and where further investment pays off.

- **Evidence:** third-party for the srt-win and MXC observations. The fork's own counterpart is the half-set risk class in `proj/SPEC-windows-verification-wave-1.md` WS1 (V4/V6 half-set fault injection). Its candidate F-1 (the daemon may treat `filtering-probe-failed` as installed) is **code-read, unconfirmed**. This means the fork may have the same silent-half-set class itself, until WS1 runs.
- **Fork assets:**
  - `proj/SPEC-windows-fail-direction-contract.md`;
  - startup attestation;
  - per-session enforcement receipts (v3.7 Phase 118, keyless SHA-256 chain; write-integrity only, read confidentiality not claimed);
  - `proj/ADR-119-windows-technique-decision-log.md`.
- **Implies:** run WS1 before claiming the advantage. A verification layer that has not itself been fault-injected is a claim, not an asset.

## 2. Expect MXC to absorb the AppContainer plumbing

Codex already runs on MXC, srt-win has MXC drafts open, and MXC's audit mode addresses the grant-every-path problem better than hand-maintained grant lists.

- Stop investing in bespoke AppContainer tooling beyond keeping it correct.
- Make the backend boundary clean enough that MXC can sit behind it.
- The egress fence is the part MXC doesn't provide. In Blair's runs, MXC enforced through capabilities and created no firewall rules. That fence is what distinguishes the fork.

- **Evidence:** third-party (MXC behaviour, adoption by Codex and srt-win).
- **Fork coverage:** none. No fork spec or ADR mentions MXC. The AppContainer lessons on file are profile registration via `CreateAppContainerProfile`, explicit read/traverse grants for the package SID, and cap-pipe reachability. These are exactly the plumbing MXC would replace.
- **Implies:**
  - A design item: define the Windows confinement backend boundary so a container provider (fork AppContainer today, MXC later) is swappable under an unchanged WFP fence, fail-direction contract and receipt layer.
  - Candidate home: an ADR in the style of ADR-116. It needs an operator call.

## 3. Package-SID keying is probably weaker than the NEP's user-SID keying against surrogates; say so

A scheduled task or a BITS job runs outside the container, under the user's identity, not the package SID. So if the confined child can get such a surrogate created, the surrogate's traffic doesn't match a package-SID-keyed filter. The NEP's dedicated account doesn't have that problem, because the surrogate still runs as that account. The fork's mitigation rests on AppContainer stopping the child from reaching those mechanisms at all. That is plausible, but it has not been measured.

- **Evidence:** **unmeasured.** The surrogate-spawn class is specified in the wave-1 SPEC WS3 (e.g. WS3-03-AC / WS3-03-LOWIL, BITS). Its hypotheses are marked ASSUMED, and the spec records that no surrogate-spawn test matrix existed in the fork before it.
- **Correction to standing wording:** framing the two designs as "same principle, different SID" overstates parity. The literal phrase is not in the fork's docs, but the parity framing is: quick `261014-jtz` and its summaries describe the NEP backend as "≈ fork design", with the difference reduced to "package SID vs user SID". Until WS3 is measured, fork documents and upstream comms should say:
  - the package-SID fence covers traffic from the child's own token;
  - service-mediated surrogates are out of its reach by construction;
  - the mitigation (AppContainer denying surrogate creation) is unmeasured;
  - a dedicated-user-SID design does not have this gap.
- **Implies:**
  - Correct the wording in fork docs now.
  - When WS3 runs, post the measured result upstream on #2125, in the same measurement format.

## 4. The interactive shell arm is the weakest point

It runs at Low-IL, without package-SID WFP, with AppID filtering only. It is also the arm a human is most likely to point at untrusted agent output. The deny-ACE result doesn't affect it, but its egress story is the thinnest in the fork. If one arm gets strengthened, it should be this one.

- **Evidence:** code-read and documented. The Low-IL PTY arm waiving SID-keyed WFP was disclosed upstream in #2125.
- **Related history:** the interactive TUI is OS-blocked under AppContainer (0xC0000142), which is why the Low-IL arm exists. Per-SID WFP is daemon-path only (`nono agent launch`), not direct `nono run`.
- **Implies:** a scoping item, which needs an operator call. Options include:
  - running the shell's egress through the proxy with a fence keyed on something the Low-IL token does carry;
  - a hard deny on direct egress for that arm;
  - an explicit "unconfined egress" banner and receipt row, so the weakness is at least visible at run time.

## 5. OS servicing level is now a managed dependency

The fork works on any current Windows 11. An MXC path wouldn't: on build 9457 it needed a launcher built from main, and on 9711 the signed release worked. Enterprise fleets lag on servicing.

- Keep the non-MXC path as a supported configuration, not legacy, for at least the next year.
- Before MXC becomes a default, settle who controls update rings on the TWG fleet.

- **Evidence:** third-party (build-specific MXC behaviour).
- **Implies:**
  - If MXC is adopted, the startup attestation must record the OS build and UBR, and refuse an MXC arm on an unsupported build. This is the same fail-direction rule as everything else.
  - Fleet update-ring ownership is an organisational question, outside the fork.

## 6. Most of the evidence so far comes from elevated contexts

Blair's launches were elevated, and GitHub's hosted runners are elevated. nono's real sessions aren't. AppContainer and integrity-level behaviour can differ for a standard token.

- **Evidence:** the wave-1 SPEC already encodes this:
  - environment tags `ci-elevated` / `dev-standard-user` / `manual-hardware`;
  - "a case that depends on token type is never marked verified from `ci-elevated` alone".
- **Implies:** audit the fork's existing published claims (`docs/cli/internals/security-boundary.mdx`, the ADR-119 table, phase VERIFICATION files) for claims supported only by elevated runs, and tag them. The standard-token constraints on this dev host are already known: a non-elevated domain account without take-ownership, restore or backup privileges, and WR-20 unverifiable here.

## 7. Treat DNS as an exfiltration path, not a detail

Name resolution goes through a system service (the DNS Client), so it falls into the same service-mediated class as BITS and SMB. A proxy-only model is cleanest if the child never resolves names itself and sends hostnames to the proxy via CONNECT. Any resolution the child can still do should be counted as a channel.

- **Evidence:** **no fork coverage.** Neither `SPEC-windows-fail-direction-contract.md` nor the wave-1 SPEC mentions DNS or name resolution.
- **Implies:** add a WS3 case (or a WS5) that measures whether a confined child on each arm can trigger resolution of an attacker-chosen name, and if so through which component. Record that resolution as a channel in the contract.

## 8. Upstream will take the fork's evidence and contract, not its code

NEP-0005 is likely to converge on something like a container backend plus a SID-keyed WFP fence. The fork won't merge. But the fail-direction contract and the receipt format are small, self-contained, and solve a problem the NEP explicitly leaves open: how a stale or partial install reports itself as not protected. Offering those as standalone proposals may influence upstream more than further field notes. Meanwhile, Blair is doing independent verification at no cost; posting the fork's own measured results in the same format keeps that going.

- **Evidence:** the NEP-0005 analysis is in quick `261014-jtz`, Section 4. Feedback was posted on #2125, which needs checking for maintainer replies first.
- **Implies:** two candidate upstream proposals, each requiring operator approval before posting:
  - (a) the fail-direction contract;
  - (b) the receipt format.

  Precondition: the push hold on this branch, and any outstanding upstream coordination, must be resolved first. Neither proposal depends on fork code.

---

## Follow-up candidates (none scheduled; operator to place)

| # | Item | Source takeaway | Depends on |
|---|------|-----------------|------------|
| F1 | Run wave-1 WS1 (half-set fault injection), including F-1 | 1 | SPEC approval + Q1/Q5 |
| F2 | ADR: swappable confinement-provider boundary (AppContainer / MXC) under a fixed fence, contract and receipts | 2, 5 | operator call |
| F3 | Replace the "≈ fork design" / "package SID vs user SID" parity framing (quick 261014-jtz and anything derived from it, including the #2125 thread) with the surrogate-gap statement, marked unmeasured | 3 | none for fork docs; operator approval for an upstream follow-up comment |
| F4 | Run WS3 surrogate matrix; post measured results upstream | 3, 8 | SPEC approval |
| F5 | Shell-arm egress strengthening options | 4 | operator call |
| F6 | Tag elevated-only claims in published docs and verification files | 6 | none |
| F7 | DNS-as-channel case(s) + contract entry | 7 | SPEC amendment |
| F8 | Standalone upstream proposals: fail-direction contract, receipt format | 8 | push hold / upstream coordination; operator approval |
