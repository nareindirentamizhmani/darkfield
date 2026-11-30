# DarkField: plan for the remaining features

This plan covers everything DarkField still needs to reach parity with PixInsight. Each feature package in `plan/reqs/` is written so that one sub-agent can build it alone, in parallel with others that don't touch the same files.

- **Authority:** ROADMAP.md says *what* is missing and why. This folder says *how* each item gets built.
- **Rules:** SPEC.md stays the only implementation input. A requirement doc feeds SPEC; it never replaces it.
- **Status (2026-11-29):** done or partly done: #1–#13, #15, #16, #19a, #19d, plus channel combine and the CR2 reader (P00). Everything else is planned here.

## Files

| File | What it is |
|---|---|
| `RULES.md` | Global rules every implementer and reviewer follows (clean room, tests, style, data). |
| `TEMPLATE.md` | The shape of a requirement package. |
| `EXECUTION.md` | Dispatch and review prompts, wave procedure, fix loop, ledger. |
| `STATUS.md` | One line per package: wave, status, owner, links. |
| `DECISIONS.md` | User decisions binding on every package (licensing, data sources). |
| `RECONCILE.md` | Cross-package API contracts, edit order, final waves, ownership, open decisions. |
| `reqs/P##-name.md` | The requirement packages. |

## How to execute

1. Pick a **wave** (below). Inside a wave, run every package whose **Part A Touches** list doesn't overlap another running package (conflict matrix below).
2. Dispatch one implementer per package with `EXECUTION.md`.
3. Review each package against its **Acceptance** section. The fix loop is capped at 3 rounds; open items are then parked with a ruling.
4. Run Part B (GUI, SPEC, ROADMAP) for the wave's packages **one at a time**, then click through on both real datasets (Rosette, M101).

Every package is split in two so parallel work never collides on shared files:
- **Part A:** engine, tests, research notes. New files only, plus a `pub mod` line in `src/lib.rs` that the controller merges. Parallel-safe.
- **Part B:** GUI card(s), SPEC section, ROADMAP entry. Touches `src/gui/steps.rs`, `src/main.rs`, `SPEC.md`, `ROADMAP.md`. Serial.

## Waves

Final plan: `RECONCILE.md` §3 (ownership and API contracts in §1, shared-file edit order in §2). Summary:

| Wave | Part A (∥ = concurrent) | Part B order (serial) |
|---|---|---|
| 0 | P00 CR2 reader (**done**) | — |
| 0.5 foundation | controller W1-T + W-pre, then P25a ∥ P22-A0 ∥ P21a | P25a → P22-A0 → P21a |
| 1 finishing tools | P01 ∥ P02 ∥ P03 ∥ P04 ∥ P05a ∥ P05b ∥ P05c ∥ P13-T | P05a → P02 → P01 → P03 → P04 → P13-T → P05b → P05c |
| 2 engine upgrades | P08 ∥ P09 (M1–M4) ∥ P07a; then P06 and P07b after P08 + P09 merge | P09 → P08 → P07a → P06 → P07b |
| 3 astrometry base | P11 ∥ P10a, then P10b | P11 → P10 |
| 4 astrometry consumers | P12 ∥ P13 ∥ P14; P15 after P14 Part A | P12 → P13 → P14 → P15 |
| 5 ML | P16 (P16T gated on a training decision) | P16 |
| 6 specialist | controller W6-pre (`Image.icc`), then P17 ∥ P18 ∥ P19 ∥ P20 ∥ P21b ∥ P21c ∥ P21d ∥ P08F (∥ P26 if approved) | P18 → P17 → P20 → P21b → P21c → P21d → P08F |
| 7 platform | P25b ∥ P22 A1 ∥ P23 ∥ P24 rung 0 | P25b → P19 → P22 A1 → P23 → P24 (if rung 0 is a go) |
| deferred | P05d (CR3, compressed RAF); #40 INDI out of scope | — |

## Roadmap coverage

Full table in `RECONCILE.md` §4. Each open item has exactly one owner:

| ROADMAP # | Package |
|---|---|
| #1 rest | P15 (MGC), P16 (ML background) |
| #2 rest, #32 | P04 |
| #4 rest, #17, #35 | P03 |
| #6 rest | P25b |
| #8 rest, #42 | P02 (P08 adds Lanczos-5) |
| #10 rest, #11 rest | P09 |
| #12 rest | P08, P08F |
| #14, #25 | P06 |
| #15 rest | P07a |
| #13 rest (LDD), #34, #47 | P07b |
| #18 rest | P05a/b/c (P05d deferred) |
| #19 | P01 |
| #19b, #19c | P19 |
| #19d rest, #20 | P16 (+P16T) |
| #21 | P10 (P11 contributes) |
| #22, #33 | P12 |
| #23, #44, #46 | P13 (#44 = P13-T) |
| #24 | P14 |
| #26, #37 | P17 |
| #27, #36, #45 | P18 (owns B3E) |
| #28 | P20 |
| #29 | P22 |
| #30 | P24 |
| #31 | P21a, P21c |
| #38 | P21d |
| #39 | P21b |
| #41, #43 | P23 (P09 emits the run log) |
| orphans: DBE samples, dark-flats, StarMask/Morphology, DefectMap, #3/#5/#9/#16 rest | proposed P26 (open decision) |
| #40 | out of scope |

## Conflict matrix (Part A)

- `src/batch.rs`: P08 → P09 → P06 → P07b-B → P10-B → P23-B.
- `src/stack.rs`: P08 only. P06 and P14 make no edit.
- `src/integrate.rs`: P09 only. P06 calls `normalization()` and reads `stats.rescale`.
- `src/interp.rs`: P02, then P08 (adds Lanczos-5).
- `src/io.rs`, `src/lib.rs`, `Cargo.toml`: controller merges, in the order in `RECONCILE.md` §2.
- P12, P13, P14 code against P10a's frozen API; P15 needs P11 `hips_cutout`.
- Every other pair in the same wave is parallel-safe.
