# P13 — Annotation, finding charts, text labels, extended-source catalogue

> ROADMAP items: #23 (AnnotateImage, FindingChart), #44 (Annotation), #46 (ExtendedSources/XESD-equivalent) · Wave: 4 (the #44 text-burn part has no astrometry dependency and may start in wave 1) · Effort: M–L · Depends on: P10 (WCS), P11 (Gaia/bright-star cone search); P05a for `raster::write_png` (lands in wave 1); **final API in §4** (`astrometry::{Wcs::{pix_to_sky, sky_to_pix, from_center, rotation_deg, flipped}, wcs_of, ConeFn}`; named bright stars are P13's own `skydata::bright_stars`; RECONCILE rows 2, 11, 28) · Parallel-safe with: P12, P14, P15

## 1. Goal and user value
**Annotation.** Once an image is solved, the user can label what is in it:
- NGC/IC/Messier objects, drawn as ellipses or nebula outlines with names
- bright named stars
- an RA/Dec grid
- constellation lines and borders

It exports as an annotated PNG, or as an SVG overlay for Photoshop or Inkscape.
- **Finding chart.** A wide chart shows where the image sits in the sky.
- **Text tool (#44).** Burns one free-text label with an optional leader line, for signatures, titles and pointers.
- **Workflow step:** Finish. These are the last cards, operating on a stretched image.
- **Frequency:** annotation is not counted in research/videos.md. It is a standard "share your image" step, and it is the visible payoff of plate solving.

## 2. PixInsight reference (clean-room sources only)

**Docs**
- `/Applications/PixInsight/doc/scripts/AnnotateImage/AnnotateImage.html` (read in full; eq. 1 rendered from SVG)
- `/Applications/PixInsight/doc/tools/Annotation/Annotation.html`
- `/Applications/PixInsight/doc/tools/ExtendedSources/ExtendedSources.html`
- FindingChart: **no local doc**. Its parameters come from the dump and its behaviour from the names.

**AnnotateImage (doc)**
- **Solution required.** The image must have an astrometric solution and the script refuses without one. Results are reproducible from the solution.
- **Layers** are drawn in list order:
  - geometric: grid, ecliptic, galactic equator, constellation lines, constellation borders
  - catalogue
  - text
  - **Labels are drawn after all markers and lines.**
- **Curves.** Grid lines and borders are polylines with steps small enough to show curvature. A segment is discarded if its endpoints straddle the projection boundary or the inverse transform cannot reproduce it.
- **Markers.**
  - An object with a size is an ellipse of its diameter, axis ratio and PA, corrected for field rotation and mirroring.
  - An object without a size is a **cross with a hole at its centre**.
  - A nebula with an outline is drawn as its polygon outline.
  - Outlines come from OpenNGC (CC BY-SA 4.0) at 3 brightness levels; the standard level is the default.
  - An outline is drawn whenever it crosses the image, even if the object centre is outside. The label goes on the nearest visible part.
- **Eq. 1, small-object enlargement.** For marker radius r below threshold t (px): `r' = r + 1.5·t·log10(t/r)`. The doc label is t = "small size threshold"; t = 0 disables it.
- **Labels.**
  - There are 8 label slots around a marker. A duplicate text in the same layer is not drawn twice.
  - The doc default font is Roboto Condensed (Open Sans SemiBold for constellation names).
- **Label placement.**
  - Each label is tried at 16 candidate positions: 4 primary and 12 displaced, all at equal distance, measured to the ink.
  - Among non-overlapping candidates, pick the one whose nearest neighbour is farthest.
  - Candidates are at equal distance measured to the *ink* nearest the marker (not the box), sized by the label's own text.
  - **Leader lines:** unplaced labels are tried on rings of increasing distance up to about 9× the label height, in 36 directions, with a thin line. The line must cross no marker, label or other leader (it may cross stars and background labels).
    - The nearest ring wins; on that ring, pick the position with the most room.
    - A line running nearly parallel over a constellation figure line counts as two rings farther.
    - An object's label fields are placed together as a block with a single line, or one by one if the block doesn't fit.
  - As a last resort, shrink the label: the "Reduction factor" defaults to 0.5 (1 disables it). The shipped HTML itself is cut at "at 90", so the intermediate steps are unknown (U2).
  - Background labels (grid coordinates, constellation names) can be overlapped when nothing else fits.
  - Repeat until no label moves, at most 20 passes. Then remove, reinsert and relocate the unplaced labels, and finish with a final pass.
  - A bucket quadtree holds all entities.
- **Duplicates.** Objects from different layers within 3″ (either point-like) or 10″ (both extended) are the same object, with the image resolution as a lower bound. The first layer keeps it.
- **Layer optimisation ("Optimize Layers").**
  - Demand of a region = (label + small-marker area) / region area.
  - Tile = min(image side)/6, clamped to 96–256 px.
  - A tile is crowded if its demand is > 35 %.
  - Readable when whole-image demand is ≤ 12 % and the crowded area is ≤ 10 %.
  - Minimum layer share 10 %. Small-marker radius 12 px. Max dropped labels 30% (< 5 always OK). Verification renditions 2.
  - While unreadable, thin the lowest layer with a significant share: its maximum magnitude becomes the median magnitude of its objects in that region.
  - Messier is never thinned. Floors: NGC-IC 8, NamedStars 2, Bright Stars 3 …
- **Rendering.**
  - Text scale default **2**. Graphics scale exists. Small size threshold eq. 1. Duplicate removal on. Placement on. Leader lines on (white).
  - **Drop shadow:** offset 1–8 px. The annotation is blurred by that offset and multiplied into the image before drawing. SVG has no shadow.
- **Output modes.**
  - Annotate image (an RGB copy).
  - Transparent overlay (RGBA).
  - **SVG overlay** with the same dimensions. Texts are converted to paths by default, otherwise kept as `<text>`.
  - "Apply STF before annotation" is default on, so linear images are drawn over the auto-stretch. The defaults are AutoSTF-like: shadows clipping −2.80 × (1.4826·MAD) from the median, target background 0.25.
- **Grid near the pole:** only the 0/6/12/18ʰ meridians reach the pole. Others end at distances proportional to the image size and inversely proportional to grid density.
- **Constellation names:** written where they fit inside the visible area, and only when the visible part is ≥ "Minimum area" (2 % of the image by default) or the whole constellation is visible. Uppercase is on by default. Placed after object labels, at the spot covering the least other graphics.
  - Other options: grayscale (mean of max and min RGB), invert, colour overlay `(1−a)v + ac`, and "write objects to a text file".
  - An annotated image keeps the solution only when scale = 1.
- **Custom catalogue CSV.** Header fields:
  - `alpha`, `delta` (degrees; required)
  - `id`, `magnitude`, `diameter` (arcmin), `axisRatio` (≥ 1), `posAngle` (deg N→E)
  - Synonyms: `name`, `ra`, `dec`.
  - Comma-separated, or tab-separated when the header has a tab.

**Annotation tool (doc)**
- One line of plain text, with an optional leader to a point.
- Font, size in pt, bold/italic/underline.
- Shadow: a **1-px black** shadow under the text and the leader.
- Colour and opacity 0–255.
- Main views only. If a mask is active, the tool offers to disable it.

**ExtendedSources (doc)**
- **Object model:** ICRS position; shape = point, circle, ellipse (semi-axes + PA N→E) or polygon rings (great-circle arcs, even-odd holes); bounding radius; type; primary magnitude; 32 flags; typed fields with roles.
- **Search.** Returns shapes intersecting a circle; radius 0 means "objects containing the centre". There is an exact-intersection option (default on). Results can be filtered by type, bounding radius (arcmin), magnitude (include no-magnitude by default) and flags, with a count limit.
  - Sort keys: RA, Dec, mag (default), id, radius descending.
  - Size classes: six, from < 30″ to > 2°.
- **21 standard object types** with codes: 0 Unknown, 1 Galaxy, 2 GalaxyPair, 3 GalaxyGroup, 4 Quasar, 5 OpenCluster, 6 GlobularCluster, 7 StarCloud, 8 Asterism, 9 PlanetaryNebula, 10 EmissionNebula, 11 ReflectionNebula, 12 DarkNebula, 13 SupernovaRemnant, 14 ClusterWithNebulosity, 15 MolecularCloud, 16 Nebula, 17 Star, 18 DoubleStar, 19 VariableStar, 20 Association.
- **XESD binary format:** XML header, quadtree, compressed blocks. It is **not documented** beyond that. DarkField defines its own simple format (§4) and does not read PixInsight's `rsc/esd/*.xesd` files, which are installed data and not docs.

**Parameters (`research/oracle/process-parameters.md`, verbatim; colours are ARGB uint32, e.g. annotationColor 4290822336 = 0xFFC0C0C0, imageRegionColor 1090453504 = 0x40FF0000, eclipticColor 2164237568 = 0x80FFA500, constellationLineColor 2364571776 = 0x8CF08080)**
```
## Annotation
annotationText = "Annotation"
annotationFont = "Lucida Grande"
annotationFontSize = 12
annotationFontBold = false
annotationFontItalic = false
annotationFontUnderline = false
annotationFontShadow = false
annotationColor = 4290822336
annotationPositionX = 0
annotationPositionY = 0
annotationShowLeader = false
annotationLeaderPositionX = 0
annotationLeaderPositionY = 0
annotationOpacity = 255
## ExtendedSources
command = "search"
database = ""
centerRA = 0
centerDec = 0
radius = 1
sizeMin = 0
sizeMax = 0
magnitudeLow = -100
magnitudeHigh = 100
includeNoMagnitude = true
objectTypes = ""
requiredFlags = 0
inclusionFlags = 0
exclusionFlags = 0
sourceLimit = 4294967295
exactIntersection = true
fieldIds = "*"
loadOutlines = false
sortBy = 3
verbosity = 2
## FindingChart
chartSize = 1024
autoChartResolution = true
chartResolution = 120
autoChartMaxMagnitude = true
chartMaxMagnitude = 7
drawGrid = true
drawEcliptic = true
drawGalacticEquator = true
drawConstellationBorders = true
drawConstellationLines = true
drawConstellationNames = true
drawStars = true
drawStarNames = true
colorStars = true
drawMessierObjects = true
drawNGCObjects = false
generateBitmapFile = false
outputDirectory = ""
outputSuffix = "_fc"
closeOutputWindow = true
imageRegionColor = 1090453504
imageRegionBorderColor = 2701066240
gridColor = 2147483647
gridTextColor = 4294967295
eclipticColor = 2164237568
eclipticTextColor = 2164237568
galacticEquatorColor = 2156383979
galacticEquatorTextColor = 2156383979
constellationBorderColor = 805371903
constellationLineColor = 2364571776
constellationTextColor = 1073807359
starTextColor = 4294956800
messierTextColor = 4286869759
ngcTextColor = 3033367871
```

**Unknowns → oracle**
- U1. FindingChart's `chartResolution = 120`: is it arcsec/px or px/deg? With auto on, how is it derived from the image FOV? Also the projection it uses and the star-dot size vs magnitude law.
- U2. AnnotateImage factory default layer set and colours, default grid density, default small-size threshold t, exact geometry of the 12 "displaced variants" (doc gives count and equal-distance-to-ink rule only), and the shrink sequence (doc text is cut at "at 90" in the shipped HTML itself, verified uncut).
- U3. The Annotation text baseline anchor: is the position the text box's top-left or its baseline?

## 3. Scope
**In**
1. **`annotate.rs` engine.** It is GUI-free and produces a resolution-independent **display list**: lines, polylines, ellipses, crosses and texts with style. Two back-ends:
   - (a) rasterise onto an RGB `Image`
   - (b) SVG writer
2. **Layers:**
   - equatorial grid with round intervals
   - ecliptic, galactic equator
   - constellation lines, constellation borders
   - Messier, NGC/IC (OpenNGC with outlines where available)
   - named bright stars (from P11)
   - custom CSV catalogue (doc format)
   - free text
3. Eq. 1 enlargement. Duplicate removal (3″/10″). The cross-with-hole marker. The ellipse PA corrected for rotation and flip.
4. Label placement: the 16 candidates, the farthest-nearest-neighbour choice, leader-line rings (36 directions, ≤ 9× height), shrink to 0.5, and ≤ 20 passes.
5. Output:
   - annotated RGB image (optionally over the auto-stretch for linear data)
   - transparent overlay (RGBA PNG)
   - SVG (texts kept as `<text>`, "convert to paths" deferred)
   - object list CSV
   - drop shadow (raster only)
6. Annotation tool (#44): one text and a leader, with font size, colour, opacity and the 1-px shadow, burned into pixels.
7. **Finding chart (#23):** a chart around the image centre, showing:
   - the image footprint (filled rectangle, 0x40 red)
   - stars to an auto magnitude
   - constellation lines, borders and names
   - grid, ecliptic and galactic equator
   - Messier objects

   It renders as its own RGB image with suffix `_fc` and uses the same engine with a synthetic TAN WCS.
8. **`xesd`-equivalent object DB (#46):** DarkField's own compact format plus a cone search with exact shape intersection. It feeds the catalogue layers.

**Out / deferred**
- Solar-system bodies, planets and asteroids (needs ephemerides; P17).
- The Optimize Layers dialog. Ship the simple rule "limit per layer by magnitude to ≤ 400 labels" and defer the demand-based optimiser: `// ponytail: fixed per-layer cap; add doc's demand/tile optimiser when dense fields complain`.
- Milky Way isophotes; PGC/SGA/Sharpless/LBN/LDN databases (no clean data identified yet, apart from Sharpless and LBN from VizieR, whose licences are unchecked).
- Text-to-path SVG; VizieR online catalogues.

## 4. Design

**API from P10/P11 (final; RECONCILE.md rows 2, 11)**
```rust
// P10
impl astrometry::Wcs {
    pub fn pix_to_sky(&self, x: f64, y: f64) -> Option<(f64, f64)>;
    pub fn sky_to_pix(&self, ra: f64, dec: f64) -> Option<(f64, f64)>;    // None = invalid/behind projection
    pub fn scale_arcsec(&self) -> f64; pub fn rotation_deg(&self) -> f64; pub fn flipped(&self) -> bool;
    pub fn from_center(proj: Projection, center: (f64, f64), scale_arcsec: f64, rotation_deg: f64, w: usize, h: usize, flipped: bool) -> Wcs; // for finding charts
}
pub fn astrometry::wcs_of(img: &Image) -> Option<Wcs>;
// faint stars (finding chart): a cone closure, built from P11's Store::cone(…, consent, progress)
cone: &mut astrometry::ConeFn   // (ra, dec, radius°, g_max) -> Result<Vec<catalog::Star>, String>
// P13 owns named bright stars (src/skydata.rs): bundled, licence check in §10
pub struct NamedStar { pub name: String, pub ra: f64, pub dec: f64, pub v: f32, pub b_v: f32 }
pub fn skydata::bright_stars(ra: f64, dec: f64, radius_deg: f64, v_max: f32) -> Vec<NamedStar>; // source proposal: d3-celestial stars.6.json (XHIP-based, BSD-3) or Yale BSC5 (VizieR V/50)
```
- P13 bundles the named bright stars in `skydata` (ledger reversed, RECONCILE §7); P11 has no BSC layer. The licence check stays in §10 (the §6 #18 decision is shared with P21d).

**Modules**
- `src/annotate.rs`: display list, layers, placement, raster and SVG back-ends.
- `src/skydata.rs`: bundled constellation, Messier and OpenNGC data, plus the object DB and search (#46).
- `src/text.rs`: the glyph rasteriser wrapper.

```rust
// src/skydata.rs  (#46)
pub enum Shape { Point, Circle { r_deg: f64 }, Ellipse { a_deg: f64, b_deg: f64, pa_deg: f64 }, Polygon { rings: Vec<Vec<(f64, f64)>> } }
pub struct Object { pub id: String, pub names: Vec<String>, pub ra: f64, pub dec: f64, pub shape: Shape, pub kind: u8 /* doc type codes 0..=20 */, pub mag: Option<f32>, pub catalog: &'static str }
pub struct Query { pub ra: f64, pub dec: f64, pub radius_deg: f64, pub size_min_arcmin: f64, pub size_max_arcmin: f64, pub mag: (f32, f32), pub include_no_mag: bool, pub kinds: Vec<u8>, pub exact: bool, pub limit: usize }
pub fn search(db: &[Object], q: &Query) -> Vec<&Object>;          // sorted by magnitude (doc default sortBy=3)
pub fn messier() -> &'static [Object];  pub fn ngc_ic() -> &'static [Object];
pub fn constellation_lines() -> &'static [(String, Vec<Vec<(f64, f64)>>)];
pub fn constellation_borders() -> &'static [(String, Vec<(f64, f64)>)];   // J2000 polygons
pub fn parse_custom_csv(text: &str) -> Result<Vec<Object>, String>;       // AnnotateImage custom catalogue format
// src/annotate.rs
pub struct Style { pub rgba: [u8; 4], pub width: f32, pub font_px: f32 }
pub enum Item { Polyline(Vec<(f32, f32)>, Style), Ellipse { c: (f32, f32), a: f32, b: f32, rot: f32, s: Style }, Cross { c: (f32, f32), r: f32, hole: f32, s: Style },
                Text { at: (f32, f32), text: String, s: Style, background: bool }, Leader((f32, f32), (f32, f32), Style) }
pub enum Layer { Grid { density: usize }, Ecliptic, GalacticEquator, ConstLines, ConstBorders, Messier, NgcIc { mag_max: f32 }, Stars { mag_max: f32 }, Custom(Vec<skydata::Object>), Text { at: (f32, f32), text: String } }
pub struct Params { pub layers: Vec<(Layer, Style, Style /*label*/)>, pub text_scale: f32, pub graphics_scale: f32, pub small_threshold: f32,
                    pub dedupe: bool, pub optimize: bool, pub leaders: bool, pub shadow: Option<u8>, pub stretch_linear: bool }
pub fn build(w: usize, h: usize, wcs: &astrometry::Wcs, p: &Params) -> Result<(Vec<Item>, Vec<skydata::Object>), String>;
pub fn place_labels(items: &mut Vec<Item>, w: usize, h: usize, leaders: bool);
pub fn rasterize(base: &Image, items: &[Item], shadow: Option<u8>) -> Result<Image, String>;   // RGB out
pub fn overlay_rgba(w: usize, h: usize, items: &[Item]) -> Vec<u8>;
pub fn to_svg(w: usize, h: usize, items: &[Item]) -> String;
// text_burn moved to src/text.rs as text::burn(img, text, at, leader, px, rgba, shadow) (P13-T, wave 1; annotate.rs imports astrometry::Wcs, which does not exist in wave 1)
pub fn finding_chart(img_w: usize, img_h: usize, wcs: &astrometry::Wcs, size: usize, p: &ChartParams) -> Result<Image, String>;
// src/text.rs
pub fn burn(img: &Image, text: &str, at: (f32, f32), leader: Option<(f32, f32)>, px: f32, rgba: [u8; 4], shadow: bool) -> Result<Image, String>; // #44, was annotate::text_burn
pub fn layout(text: &str, px: f32) -> (f32, f32 /*w,h*/, Vec<(f32, f32, f32)> /*coverage samples*/);
pub fn draw(dst: &mut [f32], w: usize, h: usize, ch: usize, text: &str, at: (f32, f32), px: f32, rgba: [f32; 4]);
```

**Algorithm**
1. **Projection of geometry.** A sky polyline is sampled every ≤ 0.25° and refined so the chord error is < 0.5 px (design).
   - A segment is dropped if either end is `None`, or if the pixel distance is > 0.5·image diagonal while the sky distance is small (it straddles the boundary). This follows the doc rule.
   - Clip to the image rectangle with Liang–Barsky.
2. **Grid.**
   - Target `density` lines across the image, default 8 (U2).
   - Near the pole, apply the doc's meridian rule (0/6/12/18ʰ reach the pole).
   - Pick the interval from the round set {1″, 2″, 5″, 10″, 15″, 30″, 1′, 2′, 5′, 10′, 15′, 30′, 1°, 2°, 5°, 10°, 15°, 30°} (RA in time units: 1ˢ…2ʰ) nearest to span/density. The doc says "round interval".
   - Near a pole, only the 0/6/12/18ʰ meridians reach it (doc).
   - Labels are "background" entities.
3. **Catalogue layers.**
   - Cone search with radius = WCS radius + 0.5°, so outlines whose centres are outside still draw (doc).
   - Ellipse: semi-axes via `scale_arcsec`. Position angle → image angle = PA + WCS rotation, mirrored if flipped (doc).
   - Below the threshold, apply eq. 1 with t = 8 px, a design default; the doc doesn't give one, see U2.
   - Polygons: project the vertices densely.
   - No size: a cross with arm length 8 px and a hole of 3 px (design).
4. **Dedupe.** Within 3″ if either is a point, 10″ if both are extended. Each tolerance is floored by `scale_arcsec`. The first layer wins (doc).
5. **Place labels.** Each label is a box (glyph extents from `text.rs`).
   - **Candidates:**
     - 4 primary positions: E, N, W, S of the marker.
     - 12 displaced positions: NE, NW, SW, SE plus 8 half-shifted.
     - All at distance = marker radius + 0.3·font px. The exact set is design until U2 resolves.
   - **Spatial index:** a uniform grid of buckets of 64 px. The doc uses a quadtree; the result is the same (ponytail).
   - **Choice:** the non-overlapping candidate with the maximal nearest-neighbour distance.
   - **Leaders (doc):** rings at k·h for k = 2..9 and 36 angles. The nearest ring wins; on it, take the most room. Lines must not cross markers, labels or leaders. A near-parallel run over a constellation line costs +2 rings.
   - **Shrink:** steps 0.9, 0.8 … down to the reduction factor 0.5. The first step, 90 %, is doc; the rest is design (U2).
   - **Constellation names (doc):** minimum visible area 2 %, uppercase, placed last at the least-covered spot.
   - **Passes:** ≤ 20; then reinsert the unplaced labels once (doc).
6. **Rasterise.** Base = the image, or an auto-stretch with shadows −2.80·(1.4826 MAD) and target 0.25 if linear and `stretch_linear` (doc "Apply STF" defaults). Reuse `process::auto_stretch_linked` with target 0.25 and check its clip constant (the display STF uses −1.25).
   - Lines: anti-aliased via Wu or coverage of a capsule SDF (design).
   - Text: `text.rs`.
   - Shadow (doc): render the item alpha → `mask::gaussian_blur(σ = offset)` → multiply `img *= 1 − 0.8·alpha_blur` → draw the items.
7. **SVG.** `<svg width height viewBox>` with `<polyline>`, `<ellipse transform>`, `<path>` for crosses and `<text font-family="sans-serif">`. Coordinates use 2 decimals. No shadow (doc).
8. **Text burn (#44).**
   - The position is the text box's top-left (U3).
   - The leader goes from the nearest box edge midpoint to the point.
   - Shadow = the same glyphs offset by (1, 1) in black (doc "one-pixel black shadow").
   - Opacity is a ∈ [0,255]/255 alpha blend.
9. **Finding chart.**
   - TAN centred on the image, size × size px (default 1024, params).
   - Auto resolution = 20 × image FOV across the chart, so the image covers about 1/20 of the chart width. This is a design rule until U1 resolves.
   - Stars to auto mag = 7 (params `chartMaxMagnitude` default 7). The dot radius is `max(1, 4 − 0.5·(m − 1))` px (design). B−V colour if `colorStars`.
   - The image footprint is a filled polygon (4 edges densely projected), with colours from the params.
10. **Object DB format (#46, DarkField design).** `assets/sky/objects.tsv.gz` is the bundled build of OpenNGC plus Messier, decompressed at startup with `flate2`. Columns:
    - id, names (`|`-separated), ra, dec, kind code
    - mag, maj_arcmin, min_arcmin, pa
    - outline_level, outline vertices (`ra,dec;…`)

    Search:
    - Load into memory (about 14 k objects, about 2 MB including outlines).
    - Use a declination-band index of 1° bands.
    - Test each object's bounding circle, then the exact shape when `exact`: ellipse via the tangent-plane test, polygon via the even-odd rule in the tangent plane at the query centre.
    - Fine for N ≈ 1e4: `// ponytail: dec-band index; use HEALPix/quadtree when catalogues exceed ~1e6 objects`.

**Data dependencies**
| Data | Source | Size | Licence | Notes |
|---|---|---|---|---|
| OpenNGC NGC/IC + addendum (Messier cross-ids, outlines) | https://github.com/mattiaverga/OpenNGC | ~4 MB CSV, ~1 MB gz | **CC BY-SA 4.0** (share-alike applies to the derived data file, not the code) | the doc itself uses OpenNGC outlines |
| Constellation lines | d3-celestial `constellations.lines.json` (from IAU pages, edited by O. Frohn) https://github.com/ofrohn/d3-celestial | ~100 kB | repo BSD-3-Clause; data licence not separately stated → verify | |
| Constellation borders | Davenhall & Leggett 1989, VizieR VI/49 `bound_20.dat` (J2000) https://cdsarc.cds.unistra.fr/viz-bin/ReadMe/VI/49 | ~200 kB | CDS VizieR terms (academic, attribution) → verify | the IAU constellation page cites this catalogue |
| Bright named stars | d3-celestial `stars.6.json` (XHIP, V ≤ 6) or BSC5 VizieR V/50; IAU WGSN names | ~0.5 MB | BSD-3 / CDS terms → verify | P11 may own this |
| Fonts | `epaint_default_fonts` (already in the lockfile): Ubuntu-Light (Ubuntu Font Licence), Hack (MIT/Bitstream) | 0 new | UFL / MIT | Roboto Condensed (Apache-2.0) optional if we bundle it |

- **Rule:** never read `/Applications/PixInsight/rsc/esd/*` or `objects-1.0.0.xoni`. They are installed data, not documentation.
- **Build script:** `tools/build_skydata.rs` (dev-only, or a `#[ignore]` test) converts the downloaded sources into `assets/sky/*.tsv.gz`. Each output carries a header line with source URL, date and licence.

**New dependencies (justification required)**
- **`ab_glyph` 0.2** (MIT/Apache-2.0, pure Rust, already compiled as a transitive eframe dependency, so no new download or build cost). It is needed for text rasterisation in a GUI-free engine; egui's painter is GUI-bound.
- **PNG writing:** call `raster::write_png` (P05a lands in wave 1, so P13 has no own writer and no direct `png` dependency; RECONCILE row 28).
- **`flate2`** for the .gz assets (the single deflate dependency, added by P05a; no direct `miniz_oxide`; RECONCILE §5).
- Promoting these three to direct deps in `Cargo.toml` is a controller merge item.

**Performance (16 MP RGB, release)**
| Task | Budget |
|---|---|
| Build the display list (≤ 2000 objects) | ≤ 50 ms |
| Label placement (≤ 1500 labels) | ≤ 300 ms |
| Raster with shadow | ≤ 400 ms |
| SVG | ≤ 50 ms |
| Finding chart 1024² | ≤ 150 ms |
| Object DB load (once) | ≤ 100 ms |

## 5. Oracle plan
- **Rung 0.** AnnotateImage is a script. Can it run headless with a parameter instance (doc: "non_interactive script parameter")? Note the doc explicitly mentions `non_interactive` and process-instance execution.
  - If yes, render on synthetic images carrying a TAN WCS in FITS keywords: a 2000×1500 field at 2″/px centred on M101, and a 6°×4° field on Orion.
- **Rung 1, geometry.**
  - Compare our ellipse centres for M101, NGC 5474, NGC 5477 and others against PixInsight's "write objects to a text file" output, after converting coordinates to pixels with our WCS.
  - Tolerance: centre ≤ 0.5 px (it tests the shared WCS maths and catalogue positions, not drawing).
- **Rung 2, eq. 1 and default threshold (U2).** Read the marker radii from the object file or overlay for small objects and solve for t.
- **Rung 3, grid interval (U2).** Grid density 8 on fields of 0.5°, 2° and 10°. Read the chosen interval from the labels.
- **Rung 4, FindingChart (U1).** Apply on the synthetic M101 image. Measure the footprint size in chart px, giving the resolution rule, and the faintest star drawn.
- **Rung 5, Annotation anchor (U3).** Burn "X" at (100,100) on a black 256² image, size 12. Find the ink bbox relative to (100,100). Also verify the shadow offset is (1,1).
- **No pixel-parity oracle** for fonts or anti-aliasing (different fonts and rasterisers). The substitute checks are geometric (centres, radii, intervals) and the SVG round-trip.

## 6. Tests
**Unit tests**
- `skydata::search_ellipse_exact_vs_bbox`: an elongated ellipse near the circle edge. Found with bbox, not found with exact.
- `skydata::radius_zero_contains`: radius 0 at the M42 centre returns objects containing that point (doc semantics).
- `skydata::custom_csv_formats`: comma and tab headers; synonyms name/ra/dec; `axisRatio` is case-sensitive (doc). Missing alpha gives Err.
- `annotate::eq1_enlargement`: r = 2, t = 8 gives r' = 2 + 12·log10(4) = 9.2247 (±1e-4). r ≥ t is unchanged. t = 0 is disabled.
- `annotate::dedupe_tolerances`: point-like at 2.9″ is merged; extended at 9″ merged, 11″ not; the floor is the pixel scale.
- `annotate::ellipse_pa_flip`: PA 30° on an unflipped north-up WCS gives image angle 30° from up toward the east side. A flipped WCS mirrors it.
- `annotate::grid_round_intervals`: chosen intervals ∈ the round set; ≥ 4 and ≤ 16 lines.
- `annotate::segment_straddle_dropped`: a CAR-like wrap and a TAN beyond 90° drop segments; there are no lines across the image.
- `annotate::labels_no_overlap`: 300 random markers in 800×600. After placement, no two placed boxes overlap. ≤ 10 % of labels are dropped or leadered. Leaders don't cross boxes.
- `annotate::svg_wellformed`: the output parses with `roxmltree` (existing dep). The count of `<ellipse>` equals the ellipse count.
- `text::burn_shadow_and_opacity`: opacity 128 gives a pixel 50 % blend ±1/255. The shadow pixel is at (+1,+1). Mono images become RGB only if the colour is not grey (design: keep mono for grey text).
- `annotate::no_wcs_errors`: Err "needs a plate-solved image", no panic. A 1×1 image and NaN pixels are handled.

**Real data (`#[ignore]`)**
- `realdata_annotate_m101`:
  - Input: M101 combine, solved by P10 (or a hand-entered truth WCS as in P14 when P10 is missing).
  - Expect M101/NGC 5457 labelled, and NGC 5474, 5477, 5473, 5485, 5486 if in the field, each label within 1 px of its marker ring.
  - Write PNG + SVG to temp. The SVG ellipse for M101 has a major axis = (OpenNGC MajAx of NGC 5457 read from the bundled data, in arcmin) × 60 / 0.5916″ px, ± 2 %. The test reads the size from the data and does not hard-code it. Runtime ≤ 1 s.
- `realdata_annotate_rosette`: the solved Rosette stack.
  - NGC 2244 marker within 30 px of the cluster centroid (brightest-star centroid).
  - NGC 2237/2238/2239/2246 outline or ellipse present.
  - Constellation layer shows "Monoceros".
  - Compare visually with `RosetteNebulaPost.jpg` in the click-through.
- `realdata_finding_chart_m101`: a 1024² chart. The image footprint polygon is in the centre ±5 px. Ursa Major lines are present.

## 7. Part A: engine deliverables
- **Files:**
  - `src/annotate.rs`, `src/skydata.rs`, `src/text.rs`
  - `assets/sky/` (objects.tsv.gz, constellations.tsv.gz, borders.tsv.gz, stars.tsv.gz) plus `assets/sky/README.md` (sources, dates, licences, attribution strings)
  - the skydata build test
  - `tests/oracle_annotate.rs`
  - `research/oracle/annotate.md`
- **`pub mod`:** `pub mod annotate; pub mod skydata; pub mod text;`.
- **Cargo.toml direct deps** (controller): `ab_glyph` only (`png` and `miniz_oxide` dropped: use `raster::write_png` and `flate2`).
- **Reuse:** `mask::gaussian_blur`, `process::auto_stretch_linked`, `histogram_transform`, `roxmltree` (tests), `edit::Rect`.

## 8. Part B: GUI, SPEC, ROADMAP
**Card 1: "Label objects"** (`t::card(.., "AnnotateImage", ..)`), on the Finish step near the end.
- **Beginner control:** a preset combo:
  - Deep-sky names (default: Messier + NGC/IC + grid off)
  - Names + grid
  - Constellations (wide field)
- **Primary button:** **Show labels**. This toggles a live overlay in the viewer: egui painter from the same `Item` list, nothing burned. The overlay is redrawn on zoom/pan using `edit::screen_to_pixel`.
- **Secondary buttons:** "Save annotated PNG…" and "Save SVG overlay…".
- **Advanced:**
  - layer checklist with colour pickers
  - NGC magnitude limit
  - text scale (default 2, doc)
  - small-object threshold
  - drop shadow offset
  - leader lines
  - grid density
  - custom catalogue CSV…
  - "Write object list…"
  - "draw over auto-stretch when linear"
- **Disabled when no WCS.** Hint: "Needs a plate-solved image (Prepare › Solve)."
- **Hint copy:** "Names galaxies, nebulae and stars from their sky coordinates. Labels move to avoid each other. Nothing is burned in until you save."

**Card 2: "Add text"** (Annotation).
- **Beginner control:** text field.
- **Primary button:** **Place text**. The user clicks on the image; a second click sets the leader end if "Leader" is checked.
- **Advanced:** size, colour, opacity, bold, shadow.
- Works on any image. **Burns pixels** (undoable via history).

**Card 3: "Finding chart"** (FindingChart).
- **Primary button:** **Make finding chart**. It opens a new image or saves a PNG.
- **Advanced:** chart size, magnitude limit, layer toggles.

**SPEC.md:** "Annotation and finding charts" section under Processes. It covers the doc rules (eq. 1, dedupe, placement), the design choices (fonts, offsets) and the data sources with licences and attribution text, which must also show in an About box.

**ROADMAP:** "#23/#44/#46 annotation (OpenNGC, constellations, grid), SVG/PNG export, text tool, finding chart, own object DB; not done: solar system, demand-based layer optimiser, PGC/Sharpless/LDN".
- Op variant `Op::<Tool>(…)` in `src/ops.rs` (5 arms + text form + round-trip test); GUI calls `apply_async` (RECONCILE row 33).

## 9. Acceptance
- [ ] Unit tests pass. `eq1_enlargement` exact. `labels_no_overlap` meets its bounds. The SVG parses.
- [ ] `realdata_annotate_m101` and `realdata_annotate_rosette` meet their §6 numbers. Outputs are written only to temp.
- [ ] Every bundled data file has a source, a licence and an attribution in `assets/sky/README.md`. Attribution is shown in the GUI About. OpenNGC CC BY-SA attribution text is present.
- [ ] No data comes from `/Applications/PixInsight/rsc` or `library`.
- [ ] The only new direct dep is `ab_glyph` (already in the lockfile), justified. The Windows check is warning-free.
- [ ] Budgets met (§4).
- [ ] Click-through with screenshots: overlay toggle, PNG and SVG saved and SVG opened in a browser, text tool, finding chart.

## 10. Risks and open questions
- **User decision, data licences.**
  - OpenNGC is CC BY-SA 4.0. That is fine for any use, but derived data files must stay CC BY-SA with attribution.
  - The d3-celestial data and CDS VI/49 terms need a read before bundling. The alternative is to fetch them at first use.
- **Bright-star ownership:** P11 vs P13. Proposal: P11 owns all star catalogues; P13 only owns non-stellar objects and constellations.
- **Fonts:** Roboto Condensed (doc default) is Apache-2.0 and can be bundled (~170 kB) if wanted. The default is the Ubuntu font already shipped by egui.
- **PNG ownership:** with P05; see §4.
- **The #44 text tool can ship in wave 1.** It has no astrometry dependency and needs only `text.rs`.
