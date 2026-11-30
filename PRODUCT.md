# DarkField — product context

**What:** a desktop astrophotography processor (Rust, egui) covering what PixInsight does — calibration, registration, stacking, gradient removal, colour, stretching, masks, finishing — reimplemented clean-room from public docs.

**Who:** from first-night beginners with a DSLR or a one-shot-colour astro camera, to experienced imagers who know PixInsight and want every parameter.

**Core promise (user's words):** "Make using DarkField very easy even for beginners, unlike PixInsight which is way too complex; experts should still be able to do fine tuning."

**Structure (user-chosen 2026-11-29):** Guided workflow — a step rail in processing order (Stack → Clean up → Stretch → Colour → Finish). Each tool shows a plain-language purpose, the 0–2 controls that matter, sensible defaults, and an "Advanced" fold-out with every parameter. Beginners follow the steps top to bottom; experts jump anywhere.

**Look (user-chosen):** Dark observatory — deep neutral dark chrome, dim and quiet so the image is the hero and night vision is preserved; one restrained accent colour.

**Mode:** Operate (tool / editor). Scanability, consistency, platform expectations over expression.

**Assumptions (inferred, not stated by the user):**
- Primary use is at a desk after the session, sometimes at the telescope at night (hence low-glare chrome).
- Desktop only (macOS, Windows), mouse + keyboard, windows 1280×800 and up.
- Plain-language labels first, the PixInsight-equivalent term second (e.g. "Remove light pollution (gradient)"), so PixInsight users can still find things.
- Every parameter that exists today stays reachable; simplification is by progressive disclosure, never by removal.
