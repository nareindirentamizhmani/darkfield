# Executing the plan with parallel sub-agents

The controller (the main session) runs this loop. Implementers and reviewers are sub-agents; they never spawn their own.

## Per wave

1. **Pick packages.** Take every package in the wave whose status is `ready` (STATUS.md). Check the conflict matrix in README.md and drop any whose Part A touches a file another running package touches.
2. **Snapshot.** Copy `src/ tests/ SPEC.md` to `<scratch>/<pkg>/base0` (the repo has no commits; diffs are made with `diff -ruN`).
3. **Dispatch Part A** for each package, in one message so they run concurrently (prompt below). Model: the most capable for L packages and for anything with an oracle ladder; mid-tier for S packages with complete specs.
4. **Review** each report as it arrives (reviewer prompt below). Fix loop: send findings back to the *same* implementer (SendMessage), up to 3 rounds. Then park the remaining items with a ruling in the ledger: `Ruling: <decision> — <why> — <cost if wrong>`.
5. **Merge `pub mod` lines** into `src/lib.rs` (controller only), then run `cargo test --release` and the Windows check.
6. **Part B, one package at a time:** the controller (or one implementer at a time) adds the GUI card, the SPEC section and the ROADMAP line. Click through on Rosette and M101, and save the screenshots.
7. **Update STATUS.md**, ROADMAP.md progress, and memory (`darkfield-project.md`, `gui-driving.md`).

## Memory safety (mandatory, after the 2026-11-29 incident)
A runaway test (an infinite loop growing a Vec) reached 27 GB on this 24 GB Mac and forced macOS to kill apps.
- Run every `cargo test` / test binary / long probe through `scripts/guard.sh MAX_MB MAX_SECS cmd…`
  (default `scripts/guard.sh 4000 900 cargo test --release`). It kills the whole process tree on breach.
- macOS has no `timeout` and ignores `ulimit -v`: never rely on either.
- At most two heavy agents (cargo builds/tests, oracle runs) at the same time.
- Loops in test fixtures must have a bound that the loop body is guaranteed to reach.

## Implementer dispatch (Part A)

```
You are implementing package <P##> for DarkField (<repo>).
Read first, in order:
1. plan/RULES.md — binding global rules (clean room, tests, data, process).
2. plan/reqs/<P##-name>.md — your requirements. §4 API and §9 Acceptance are the contract; §7 lists your deliverables.
Do Part A only (engine, tests, research note). Do not edit src/gui/*, src/main.rs, SPEC.md or ROADMAP.md; put the SPEC text you would add at the end of your report instead.
Add your module to src/lib.rs only as a `pub mod <name>;` line.
Interfaces from earlier packages: <list, or "none">.
Rulings on ambiguities: <list, or "none">.
Report file: <scratch>/<P##>/report.md. Return only status, files touched, one-line test summary, concerns.
```

## Reviewer dispatch

```
Read-only review of package <P##> in <repo>. Do not edit or spawn agents.
Inputs: requirements plan/reqs/<P##-name>.md; implementer report <scratch>/<P##>/report.md; diff <scratch>/<P##>/review-N.diff.
Global rules: plan/RULES.md.
Report (a) acceptance checklist §9, item by item ✅/❌ with evidence, and (b) findings, Critical / Important / Minor, each with file:line and a concrete failure scenario. Under 600 words.
```

## Fix loop
- Round 1–3: the same implementer gets a numbered list of findings (Critical and Important only; Minor goes to the ledger).
- A fix round ends with a scoped re-review of the fix diff only.
- After round 3: park, write the ruling, move on.

## Ledger
`<scratch>/plan-ledger.md`: one line per dispatch, report, review, ruling and completion. After a context reset, trust the ledger and STATUS.md over memory.

## Definition of done (per package)
- §9 Acceptance all ✅, or parked with a ruling.
- `cargo test --release` green; Windows check clean.
- Oracle and realdata tests run, with numbers in the report.
- Part B done: card clicked through on real data, SPEC section labelled, ROADMAP updated.
