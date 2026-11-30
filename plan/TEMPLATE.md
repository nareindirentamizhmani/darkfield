# P## — <feature name>

> ROADMAP items: #… · Wave: … · Effort: S/M/L · Depends on: P…/none · Parallel-safe with: …

## 1. Goal and user value
What the user gets, in one paragraph. Which workflow step it belongs to (Stack / Prepare / Background / Colour / Stretch / Finish / other) and how often it appears in the sources (ROADMAP "Findings", research/videos.md).

## 2. PixInsight reference (clean-room sources only)
- Tools/processes covered, with the doc path under `/Applications/PixInsight/doc/...` or "no local doc".
- Parameters and defaults from `research/oracle/process-parameters.md` (copy the relevant block).
- Algorithm as documented (doc), or the published paper it follows (with citation).
- What is unknown and must be found by the oracle (list the questions).

## 3. Scope
- **In:** numbered list of capabilities.
- **Out / deferred:** with reason.

## 4. Design
- Module(s) and public API (Rust signatures, frozen at the start of Part A).
- Algorithm steps with every constant labelled doc / [oracle] / design choice.
- Data dependencies (catalogues, models): size, licence, where they live, how they are fetched and cached.
- New dependencies, if any, with justification.
- Performance budget (16 MP RGB, release).

## 5. Oracle plan
Black-box ladder against PixInsight: synthetic inputs, which parameters each rung isolates, tolerance targets. Mark "no oracle possible" with the reason and the substitute check (paper's reference values, round-trip, invariants).

## 6. Tests
Unit tests (names and what each asserts), the oracle test, and `realdata_*` tests on Rosette/M101 with measurable acceptance numbers.

## 7. Part A: engine deliverables
Files to create, `pub mod` lines, tests, research note `research/oracle/<pkg>.md`.

## 8. Part B: GUI, SPEC, ROADMAP
- Which step and card, beginner control, primary button, Advanced contents, linear/non-linear rule, hint copy.
- SPEC.md section title and placement.
- ROADMAP progress line.

## 9. Acceptance
Checklist the reviewer verifies, each item measurable.

## 10. Risks and open questions
Including any decision only the user can make.
